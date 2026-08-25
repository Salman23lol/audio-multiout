//! Playing a stream that did not come from a local device.
//!
//! The mirroring engine captures one device and feeds many. A receiver in a
//! network room has the second half of that problem and none of the first: it
//! is handed frames from somewhere else and has to get them out of a speaker,
//! in time, at whatever rate that speaker actually runs at.
//!
//! Rather than write a second output path for it, this reuses the one that
//! already works — [`crate::resample::Player`], the same channel mapping,
//! drift-corrected resampling, priming and underrun counting that every
//! mirrored device gets. What arrives over a network is then exactly as well
//! behaved as what arrives from a capture.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow};
use cpal::traits::StreamTrait;
use ringbuf::traits::Split;
use ringbuf::{HeapProd, HeapRb};

use crate::devices;
use crate::engine::{TargetShared, build_output};
use crate::resample::{Controls, Player};

/// What was actually opened, which may not be what was asked for.
#[derive(Clone, Debug)]
pub struct PlaybackInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
    /// True when the device would not run at the stream's rate and is being
    /// converted. Worth showing: it is a common source of "why does this one
    /// sound different".
    pub rate_converted: bool,
}

/// A device playing a stream fed from somewhere else.
///
/// Dropping it stops playback and releases the device.
pub struct Playback {
    info: PlaybackInfo,
    controls: Arc<Controls>,
    shared: Arc<TargetShared>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Playback {
    /// Open `device` and play whatever is written to the returned producer.
    ///
    /// `src_rate` and `src_channels` describe the incoming stream. `target_ms`
    /// is how much audio to keep buffered ahead of the device: enough to cover
    /// the gap between callbacks, and once a caller reports what it is holding
    /// through [`Playback::set_extra_buffered`] it is the depth of that whole
    /// queue, not of the ring buffer alone.
    pub fn open(
        device: &str,
        src_rate: u32,
        src_channels: u16,
        target_ms: u32,
    ) -> Result<(Self, HeapProd<f32>)> {
        let entries = devices::output_devices()?;
        let entry = entries
            .iter()
            .find(|e| e.name == device)
            .or_else(|| entries.iter().find(|e| e.is_default))
            .ok_or_else(|| anyhow!("no output device named \"{device}\""))?;

        let out_cfg = devices::choose_output_config(&entry.device, src_rate)?;
        let out_rate = out_cfg.sample_rate();
        let out_ch = out_cfg.channels() as usize;
        let src_ch = src_channels.max(1) as usize;

        let target_fill = (src_rate as u64 * target_ms.clamp(10, 1000) as u64 / 1000) as usize;
        let rb = HeapRb::<f32>::new(target_fill.max(1) * 4 * src_ch);
        let (prod, cons) = rb.split();

        let controls = Arc::new(Controls::new(1.0));
        let shared = Arc::new(TargetShared::new(entry.name.clone()));
        let info = PlaybackInfo {
            device: entry.name.clone(),
            sample_rate: out_rate,
            channels: out_cfg.channels(),
            sample_format: format!("{:?}", out_cfg.sample_format()),
            rate_converted: out_rate != src_rate,
        };

        let player = Player::new(
            cons,
            src_ch,
            out_ch,
            src_rate,
            out_rate,
            controls.clone(),
            target_fill,
        );

        // cpal's streams are `!Send`: they have to be created, played and
        // dropped on one thread, so that thread owns this one for its life.
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let name = entry.name.clone();
        let worker_stop = stop.clone();
        let worker_shared = shared.clone();

        let thread = std::thread::Builder::new()
            .name("multiout-playback".into())
            .spawn(move || {
                // Re-find the device here: the `Device` itself cannot cross
                // threads either.
                let opened = devices::output_devices()
                    .ok()
                    .and_then(|list| list.into_iter().find(|e| e.name == name))
                    .ok_or_else(|| format!("output device \"{name}\" disappeared"))
                    .and_then(|entry| {
                        let cfg = devices::choose_output_config(&entry.device, src_rate)
                            .map_err(|e| format!("{e:#}"))?;
                        build_output(&entry.device, &cfg, player, worker_shared)
                            .map_err(|e| format!("{e:#}"))
                    });

                let stream = match opened {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(format!("{e}")));
                    return;
                }
                if ready_tx.send(Ok(())).is_err() {
                    return;
                }
                while !worker_stop.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                // Dropped here, on the thread that made it.
                drop(stream);
            })
            .context("spawning the playback thread")?;

        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                return Err(anyhow!(e));
            }
            Err(_) => {
                let _ = thread.join();
                return Err(anyhow!("the playback thread stopped before it started"));
            }
        }

        Ok((
            Self {
                info,
                controls,
                shared,
                stop,
                thread: Some(thread),
            },
            prod,
        ))
    }

    pub fn info(&self) -> &PlaybackInfo {
        &self.info
    }

    pub fn set_gain(&self, gain: f32) {
        self.controls.set_gain(gain);
    }

    pub fn gain(&self) -> f32 {
        self.controls.gain()
    }

    pub fn set_muted(&self, muted: bool) {
        self.controls.set_muted(muted);
    }

    pub fn muted(&self) -> bool {
        self.controls.muted()
    }

    /// Report audio queued ahead of this device, in source frames.
    ///
    /// A network room holds arrivals in a jitter buffer before they reach the
    /// ring buffer here, and drift correction that cannot see that queue holds
    /// the ring at its target while the surplus accumulates upstream, until
    /// the jitter buffer hits its ceiling and starts discarding the oldest
    /// audio — which is heard. Reporting the depth lets the same
    /// fraction-of-a-percent change of ratio absorb the drift instead, and the
    /// queue settles at its target rather than grinding against the cap.
    ///
    /// Cheap enough to call from a timer: it is one atomic store, and the
    /// audio callback never waits on it.
    pub fn set_extra_buffered(&self, frames: usize) {
        self.controls.set_extra_buffered(frames);
    }

    /// Times the device asked for audio and there was none — the number that
    /// says whether a room is actually playing well.
    pub fn underruns(&self) -> u64 {
        self.shared.underruns()
    }

    /// Loudest sample since this was last called, so the interface can show
    /// that sound is genuinely arriving rather than merely being connected.
    pub fn take_peak(&self) -> f32 {
        self.shared.take_peak()
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
