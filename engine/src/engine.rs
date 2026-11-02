//! Runs the capture/playback graph and exposes a thread-safe handle to it.
//!
//! cpal's WASAPI streams are `!Send`: they must be created, used and dropped on
//! one thread. So the engine owns a worker thread that holds every stream and
//! serves commands. Callers get an [`Engine`] handle that is `Send + Sync`,
//! talking to the worker over channels and reading counters through atomics.
//!
//! Targets can be added and removed while audio is flowing. The capture
//! callback must never block, so it is handed new ring buffers through a
//! channel it drains at the top of each block rather than through a lock.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, Sample, SampleFormat, Stream, StreamConfig};
use ringbuf::traits::{Observer, Producer, Split};
use ringbuf::{HeapCons, HeapRb};

use crate::devices::{self, Entry};
use crate::dsp::{EqSettings, Equalizer};
use crate::resample::{Controls, Player};

/// What to mirror where. Indices refer to [`crate::output_devices`] order.
#[derive(Clone, Debug)]
pub struct EngineConfig {
    /// Applied once to the captured stream, so every output hears the same
    /// processed audio — the same place FxSound sits in the chain.
    #[allow(clippy::struct_field_names)]
    pub eq: EqSettings,
    pub source: usize,
    /// Target device index paired with its gain (1.0 = unchanged).
    pub targets: Vec<(usize, f32)>,
    pub latency_ms: u32,
}

/// A target device as actually opened, which may differ from what was asked
/// for: a device that won't run at the source rate gets converted instead.
#[derive(Clone, Debug)]
pub struct TargetInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: String,
    /// Live volume, 1.0 being unchanged.
    pub gain: f32,
    pub muted: bool,
    /// Extra delay, for lining this device up against a slower one.
    pub delay_ms: u32,
    pub rate_converted: bool,
}

/// Whether each stream is still alive, for whoever keeps the graph running.
#[derive(Clone, Debug, Default)]
pub struct Health {
    /// The capture stream failed; nothing reaches any output any more.
    pub capture_fault: Option<String>,
    pub targets: Vec<TargetHealth>,
}

#[derive(Clone, Debug)]
pub struct TargetHealth {
    pub name: String,
    /// The stream reported an error it will not recover from by itself.
    pub fault: Option<String>,
    /// Callbacks so far. A number that stops moving means a stalled stream.
    pub callbacks: u64,
}

/// Whether a stream error means the stream is finished.
///
/// Glitches, a refused real-time boost and a reroute of a default-device
/// stream all leave the stream running; everything else does not.
pub(crate) fn is_fatal(kind: ErrorKind) -> bool {
    !matches!(
        kind,
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
    )
}

/// A point-in-time reading of how the graph is doing.
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub dropped: u64,
    pub gaps: u64,
    /// Loudest sample arriving from the source since the previous snapshot.
    pub source_peak: f32,
    pub targets: Vec<TargetSnapshot>,
}

#[derive(Clone, Debug)]
pub struct TargetSnapshot {
    pub name: String,
    /// Loudest sample since the previous snapshot, 0.0..=1.0.
    pub peak: f32,
    pub underruns: u64,
    pub rate_converted: bool,
}

/// Counters an output callback writes and the control side reads.
///
/// Shared with [`crate::playback`], which drives a device from a network
/// stream rather than from a capture but wants exactly the same readings.
pub(crate) struct TargetShared {
    pub(crate) name: String,
    /// Loudest sample since last read, as f32 bits. Non-negative floats order
    /// identically to their bit patterns, so `fetch_max` on u32 is correct.
    pub(crate) peak: AtomicU32,
    pub(crate) underruns: AtomicU64,
    /// Bumped by every callback, so a stream that has silently stopped being
    /// called — which is what Windows does to some devices across a reset or
    /// sleep — can be told apart from one that is merely playing silence.
    pub(crate) callbacks: AtomicU64,
    /// Set when this device's stream reports an error it cannot recover from.
    pub(crate) fault: Mutex<Option<String>>,
    /// A voicing waiting to be picked up by this device's own callback —
    /// per-device EQ, on top of the master chain every output shares.
    /// `try_lock` on the audio side, exactly as the capture callback treats
    /// the master curve: a missed block means the change lands a few
    /// milliseconds later, never that the callback waits.
    pub(crate) pending_eq: Mutex<Option<EqSettings>>,
}

impl TargetShared {
    pub(crate) fn new(name: String) -> Self {
        Self {
            name,
            peak: AtomicU32::new(0),
            underruns: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            fault: Mutex::new(None),
            pending_eq: Mutex::new(None),
        }
    }

    pub(crate) fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    /// Read and reset, so each caller sees the peak since it last looked.
    pub(crate) fn take_peak(&self) -> f32 {
        f32::from_bits(self.peak.swap(0, Ordering::Relaxed))
    }
}

struct TargetEntry {
    info: TargetInfo,
    shared: Arc<TargetShared>,
    /// Shared with this device's audio callback, so changes land without
    /// disturbing playback.
    controls: Arc<Controls>,
    /// Needed to turn a delay in milliseconds into frames.
    out_rate: u32,
}

struct Shared {
    dropped: AtomicU64,
    gaps: AtomicU64,
    /// A new EQ curve waiting to be picked up by the capture callback.
    /// `try_lock` there means the audio thread never waits on the UI.
    pending_eq: Mutex<Option<EqSettings>>,
    /// Loudest sample seen arriving from the source since the last snapshot,
    /// as f32 bits. Lets the UI answer "is anything actually being sent to the
    /// capture device?" — otherwise a silent output is indistinguishable from
    /// a broken route.
    source_peak: AtomicU32,
    /// Set if a stream fails after a successful start (device unplugged, etc).
    fault: Mutex<Option<String>>,
    /// Set only when the capture itself fails: the whole graph needs rebuilding.
    capture_fault: Mutex<Option<String>>,
    /// Only ever locked by the control side, never by an audio callback.
    targets: Mutex<Vec<TargetEntry>>,
}

/// Control messages for the worker thread.
enum Cmd {
    Add {
        name: String,
        gain: f32,
        reply: mpsc::Sender<Result<TargetInfo, String>>,
    },
    Remove {
        name: String,
        reply: mpsc::Sender<Result<(), String>>,
    },
    /// Take a share of the captured audio for something that is not a device.
    AddTap {
        /// Milliseconds of audio the tap's buffer can hold before the oldest
        /// is overwritten.
        buffer_ms: u32,
        reply: mpsc::Sender<Result<OpenedTap, String>>,
    },
    RemoveTap {
        id: u64,
    },
    /// Stop, now, whoever else still holds a sender.
    ///
    /// Closing down cannot rely on every sender being dropped: a `Tap` holds
    /// one for its whole life, so waiting for the channel to close would mean
    /// `stop()` blocking until the last room was closed — and blocking
    /// *inside* the call that was supposed to shut things down.
    Shutdown,
    /// Volume, mute and delay for one device.
    Configure {
        name: String,
        gain: Option<f32>,
        muted: Option<bool>,
        delay_ms: Option<u32>,
        reply: mpsc::Sender<Result<TargetInfo, String>>,
    },
}

/// What opening a tap yields: its id, the stream, and the format it is in.
type OpenedTap = (u64, HeapCons<f32>, u32, u16);

/// Handed to the capture callback, which drains it without blocking.
enum CaptureCmd {
    Add(u64, ringbuf::HeapProd<f32>),
    Remove(u64),
}

/// A share of the captured audio, for something that is not a speaker.
///
/// The engine equalises once and fans the result out to every target. A tap is
/// one of those targets, except that instead of a device callback draining it,
/// the caller does — which is what lets a network room be fed the same audio a
/// headset gets, through the same path, rather than a second copy of the
/// pipeline.
///
/// Dropping it removes the tap from the fan-out.
pub struct Tap {
    /// Taken out once, by whoever is going to read it. The tap itself stays
    /// behind as the handle whose lifetime keeps the stream flowing, which is
    /// why this cannot simply be a public field: moving the consumer out of a
    /// type with a `Drop` is not allowed, and the `Drop` is the whole point.
    audio: Option<HeapCons<f32>>,
    pub sample_rate: u32,
    pub channels: u16,
    id: u64,
    cmd: mpsc::Sender<Cmd>,
}

impl Tap {
    /// The captured, equalised stream: interleaved, `channels` wide.
    ///
    /// Available once. Keep the `Tap` for as long as the stream is wanted.
    pub fn take_audio(&mut self) -> Option<HeapCons<f32>> {
        self.audio.take()
    }

    /// Samples waiting to be read. Zero for a tap whose stream has been taken.
    pub fn buffered(&self) -> usize {
        self.audio.as_ref().map_or(0, |a| a.occupied_len())
    }

    /// Frames the ring buffer holds when full, so a caller can size its reads.
    pub fn capacity_frames(&self) -> usize {
        self.audio
            .as_ref()
            .map_or(0, |a| a.capacity().get() / self.channels.max(1) as usize)
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // The capture callback drains its command queue without blocking, so a
        // tap that goes away stops being fed within one block.
        let _ = self.cmd.send(Cmd::RemoveTap { id: self.id });
    }
}

/// A running mirror. Dropping it stops playback and releases every device.
pub struct Engine {
    shared: Arc<Shared>,
    source_name: String,
    source_rate: u32,
    source_channels: u16,
    latency_ms: u32,
    /// Dropping this ends the worker's command loop, which drops the streams.
    cmd: Option<mpsc::Sender<Cmd>>,
    handle: Option<JoinHandle<()>>,
}

/// Sent back from the worker once the graph is built.
struct Started {
    shared: Arc<Shared>,
    source_name: String,
    source_rate: u32,
    source_channels: u16,
}

impl Engine {
    /// Open every device and begin mirroring. Returns once audio is flowing,
    /// or with the error that stopped it from starting.
    pub fn start(cfg: EngineConfig) -> Result<Self> {
        if cfg.targets.is_empty() {
            bail!("no target devices selected");
        }
        if !(10..=2000).contains(&cfg.latency_ms) {
            bail!("latency must be between 10 and 2000 ms");
        }
        let latency_ms = cfg.latency_ms;

        let (ready_tx, ready_rx) = mpsc::channel::<Result<Started, String>>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();

        let handle = std::thread::Builder::new()
            .name("multiout-audio".into())
            .spawn(move || {
                // Every stream is created, held and dropped inside this
                // closure, so none of them ever crosses a thread boundary.
                let mut worker = match Worker::start(&cfg) {
                    Ok(w) => w,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("{e:#}")));
                        return;
                    }
                };
                let started = Started {
                    shared: worker.shared.clone(),
                    source_name: worker.source_name.clone(),
                    source_rate: worker.src_rate,
                    source_channels: worker.src_channels,
                };
                if ready_tx.send(Ok(started)).is_err() {
                    return; // caller gave up already
                }
                worker.serve(cmd_rx);
            })
            .context("spawning audio thread")?;

        match ready_rx.recv() {
            Ok(Ok(s)) => Ok(Self {
                shared: s.shared,
                source_name: s.source_name,
                source_rate: s.source_rate,
                source_channels: s.source_channels,
                latency_ms,
                cmd: Some(cmd_tx),
                handle: Some(handle),
            }),
            Ok(Err(msg)) => {
                let _ = handle.join();
                bail!(msg)
            }
            Err(_) => {
                let _ = handle.join();
                bail!("audio thread stopped before it could start")
            }
        }
    }

    pub fn source_name(&self) -> &str {
        &self.source_name
    }

    pub fn source_rate(&self) -> u32 {
        self.source_rate
    }

    pub fn source_channels(&self) -> u16 {
        self.source_channels
    }

    pub fn latency_ms(&self) -> u32 {
        self.latency_ms
    }

    /// Targets currently receiving audio.
    pub fn targets(&self) -> Vec<TargetInfo> {
        self.shared
            .targets
            .lock()
            .unwrap()
            .iter()
            .map(|t| t.info.clone())
            .collect()
    }

    /// Start sending to another device without interrupting the others.
    ///
    /// Identified by name rather than index because indices shift whenever a
    /// device is plugged in or removed.
    pub fn add_target(&self, name: &str, gain: f32) -> Result<TargetInfo> {
        let (reply, rx) = mpsc::channel();
        self.cmd
            .as_ref()
            .ok_or_else(|| anyhow!("engine is stopped"))?
            .send(Cmd::Add {
                name: name.to_string(),
                gain,
                reply,
            })
            .map_err(|_| anyhow!("audio thread is gone"))?;
        rx.recv()
            .map_err(|_| anyhow!("audio thread did not answer"))?
            .map_err(|e| anyhow!(e))
    }

    /// Set volume, mute and/or delay for one output. `None` leaves that
    /// setting alone.
    pub fn configure_target(
        &self,
        name: &str,
        gain: Option<f32>,
        muted: Option<bool>,
        delay_ms: Option<u32>,
    ) -> Result<TargetInfo> {
        let (reply, rx) = mpsc::channel();
        self.cmd
            .as_ref()
            .ok_or_else(|| anyhow!("engine is stopped"))?
            .send(Cmd::Configure {
                name: name.to_string(),
                gain,
                muted,
                delay_ms,
                reply,
            })
            .map_err(|_| anyhow!("audio thread is gone"))?;
        rx.recv()
            .map_err(|_| anyhow!("audio thread did not answer"))?
            .map_err(|e| anyhow!(e))
    }

    /// Stop sending to one device, leaving the rest playing.
    /// Take a share of the captured audio.
    ///
    /// The stream is what every speaker hears: captured, equalised once, and
    /// fanned out. `buffer_ms` bounds how far behind the caller may fall
    /// before audio is dropped — a network room that stalls must never be able
    /// to push back into the capture callback and disturb the speakers.
    pub fn add_tap(&self, buffer_ms: u32) -> Result<Tap> {
        let cmd = self
            .cmd
            .as_ref()
            .ok_or_else(|| anyhow!("engine is stopped"))?
            .clone();
        let (reply, rx) = mpsc::channel();
        cmd.send(Cmd::AddTap { buffer_ms, reply })
            .map_err(|_| anyhow!("audio thread is gone"))?;
        let (id, audio, sample_rate, channels) = rx
            .recv()
            .map_err(|_| anyhow!("audio thread did not answer"))?
            .map_err(|e| anyhow!(e))?;
        Ok(Tap {
            audio: Some(audio),
            sample_rate,
            channels,
            id,
            cmd,
        })
    }

    pub fn remove_target(&self, name: &str) -> Result<()> {
        let (reply, rx) = mpsc::channel();
        self.cmd
            .as_ref()
            .ok_or_else(|| anyhow!("engine is stopped"))?
            .send(Cmd::Remove {
                name: name.to_string(),
                reply,
            })
            .map_err(|_| anyhow!("audio thread is gone"))?;
        rx.recv()
            .map_err(|_| anyhow!("audio thread did not answer"))?
            .map_err(|e| anyhow!(e))
    }

    /// Error reported by a stream after startup, if any.
    pub fn fault(&self) -> Option<String> {
        self.shared.fault.lock().unwrap().clone()
    }

    /// Liveness of the capture and of every output, for recovery.
    pub fn health(&self) -> Health {
        Health {
            capture_fault: self.shared.capture_fault.lock().unwrap().clone(),
            targets: self
                .shared
                .targets
                .lock()
                .unwrap()
                .iter()
                .map(|t| TargetHealth {
                    name: t.info.name.clone(),
                    fault: t.shared.fault.lock().unwrap().clone(),
                    callbacks: t.shared.callbacks.load(Ordering::Relaxed),
                })
                .collect(),
        }
    }

    /// Swap the EQ curve without interrupting playback. Picked up by the
    /// capture callback on its next block.
    pub fn set_eq(&self, eq: EqSettings) {
        *self.shared.pending_eq.lock().unwrap() = Some(eq);
    }

    /// Give one output a voicing of its own, on top of the chain everything
    /// shares. A flat or disabled curve is how a device goes back to hearing
    /// only the master chain — the processor it builds bypasses itself.
    ///
    /// No worker round-trip: the settings go into the target's shared slot
    /// and its own callback collects them on the next block, exactly as the
    /// master curve reaches the capture.
    pub fn set_target_eq(&self, name: &str, eq: EqSettings) -> Result<()> {
        let targets = self.shared.targets.lock().unwrap();
        let t = targets
            .iter()
            .find(|t| t.info.name == name)
            .ok_or_else(|| anyhow!("\"{name}\" is not one of the outputs"))?;
        *t.shared.pending_eq.lock().unwrap() = Some(eq);
        Ok(())
    }

    /// Read the counters. Peak levels are reset by this call, so each snapshot
    /// reports the loudest sample since the previous one.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            dropped: self.shared.dropped.load(Ordering::Relaxed),
            gaps: self.shared.gaps.load(Ordering::Relaxed),
            source_peak: f32::from_bits(self.shared.source_peak.swap(0, Ordering::Relaxed)),
            targets: self
                .shared
                .targets
                .lock()
                .unwrap()
                .iter()
                .map(|t| TargetSnapshot {
                    name: t.shared.name.clone(),
                    peak: f32::from_bits(t.shared.peak.swap(0, Ordering::Relaxed)),
                    underruns: t.shared.underruns.load(Ordering::Relaxed),
                    rate_converted: t.info.rate_converted,
                })
                .collect(),
        }
    }

    /// Stop playback and wait for every device to be released.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(cmd) = self.cmd.take() {
            // Ask rather than wait. A tap outliving the engine is ordinary —
            // a room being closed a moment later — and must not be able to
            // hold the shutdown open.
            let _ = cmd.send(Cmd::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Lives entirely on the audio thread and owns every stream.
struct Worker {
    shared: Arc<Shared>,
    source_name: String,
    src_rate: u32,
    src_channels: u16,
    src_ch: usize,
    target_fill: usize,
    cap_tx: mpsc::Sender<CaptureCmd>,
    /// Kept alive; dropping a stream stops that device.
    capture: Option<Stream>,
    outputs: Vec<(String, u64, Stream)>,
    next_id: u64,
}

impl Worker {
    fn start(cfg: &EngineConfig) -> Result<Self> {
        let entries = devices::output_devices()?;
        let source: &Entry = entries
            .get(cfg.source)
            .with_context(|| format!("source index {} out of range", cfg.source))?;

        let src_cfg = source
            .device
            .default_output_config()
            .context("querying source device format")?;
        let src_rate = src_cfg.sample_rate();
        let src_ch = src_cfg.channels() as usize;

        let shared = Arc::new(Shared {
            dropped: AtomicU64::new(0),
            gaps: AtomicU64::new(0),
            source_peak: AtomicU32::new(0),
            pending_eq: Mutex::new(None),
            fault: Mutex::new(None),
            capture_fault: Mutex::new(None),
            targets: Mutex::new(Vec::new()),
        });

        let (cap_tx, cap_rx) = mpsc::channel::<CaptureCmd>();
        let capture = build_capture(
            &source.device,
            &src_cfg.config(),
            src_cfg.sample_format(),
            cap_rx,
            shared.clone(),
            cfg.eq.clone(),
        )
        .context("opening loopback capture on the source device")?;

        let mut worker = Self {
            shared,
            source_name: source.name.clone(),
            src_rate,
            src_channels: src_cfg.channels(),
            src_ch,
            target_fill: (src_rate as u64 * cfg.latency_ms as u64 / 1000) as usize,
            cap_tx,
            capture: Some(capture),
            outputs: Vec::new(),
            next_id: 0,
        };

        // Open the initial targets. One bad device should not sink the run, so
        // failures are collected and only reported if nothing at all worked.
        let mut failures = Vec::new();
        for &(index, gain) in &cfg.targets {
            let Some(entry) = entries.get(index) else {
                failures.push(format!("target index {index} out of range"));
                continue;
            };
            if index == cfg.source {
                continue; // already plays natively; mirroring it would double it
            }
            if let Err(e) = worker.add(&entry.name, gain) {
                failures.push(format!("{}: {e:#}", entry.name));
            }
        }

        if worker.outputs.is_empty() {
            if failures.is_empty() {
                bail!("no usable target devices (every selection was the source device)");
            }
            bail!(
                "could not open any target device\n  {}",
                failures.join("\n  ")
            );
        }
        if !failures.is_empty() {
            *worker.shared.fault.lock().unwrap() =
                Some(format!("some devices failed: {}", failures.join("; ")));
        }

        worker
            .capture
            .as_ref()
            .expect("capture built above")
            .play()
            .context("starting loopback capture")?;
        Ok(worker)
    }

    /// Handle commands until the Engine handle is dropped.
    fn serve(&mut self, cmd_rx: mpsc::Receiver<Cmd>) {
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                Cmd::Add { name, gain, reply } => {
                    let _ = reply.send(self.add(&name, gain).map_err(|e| format!("{e:#}")));
                }
                Cmd::Configure {
                    name,
                    gain,
                    muted,
                    delay_ms,
                    reply,
                } => {
                    let _ = reply.send(
                        self.configure(&name, gain, muted, delay_ms)
                            .map_err(|e| format!("{e:#}")),
                    );
                }
                Cmd::Remove { name, reply } => {
                    let _ = reply.send(self.remove(&name).map_err(|e| format!("{e:#}")));
                }
                Cmd::AddTap { buffer_ms, reply } => {
                    let _ = reply.send(self.add_tap(buffer_ms).map_err(|e| format!("{e:#}")));
                }
                Cmd::RemoveTap { id } => {
                    let _ = self.cap_tx.send(CaptureCmd::Remove(id));
                }
                Cmd::Shutdown => break,
            }
        }
        // Asked to stop, or every sender dropped: tear everything down here,
        // where it was created.
        self.outputs.clear();
        self.capture = None;
    }

    /// Splice a non-device consumer into the running capture.
    ///
    /// No output stream and no `Player`: whatever holds the other end decides
    /// its own timing. It is otherwise exactly a target, and is fed from the
    /// same fan-out, which is the whole point — the audio a room sends is the
    /// audio the speakers get, not a second rendering of it.
    fn add_tap(&mut self, buffer_ms: u32) -> Result<OpenedTap> {
        let ms = buffer_ms.clamp(20, 2_000) as u64;
        let frames = (self.src_rate as u64 * ms / 1000) as usize;
        let rb = HeapRb::<f32>::new(frames.max(self.target_fill) * self.src_ch);
        let (prod, cons) = rb.split();

        let id = self.next_id;
        self.next_id += 1;
        self.cap_tx
            .send(CaptureCmd::Add(id, prod))
            .map_err(|_| anyhow!("the capture stream has stopped"))?;
        Ok((id, cons, self.src_rate, self.src_channels))
    }

    /// Open one device and splice it into the running capture.
    fn add(&mut self, name: &str, gain: f32) -> Result<TargetInfo> {
        if name == self.source_name {
            bail!("that is the source device; it already plays on its own");
        }
        if self.outputs.iter().any(|(n, _, _)| n == name) {
            bail!("already sending to \"{name}\"");
        }

        // Enumerate fresh so a device plugged in after startup can be added.
        let entries = devices::output_devices()?;
        let entry = entries
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| anyhow!("no output device named \"{name}\""))?;

        let out_cfg = devices::choose_output_config(&entry.device, self.src_rate)?;
        let out_rate = out_cfg.sample_rate();
        let out_ch = out_cfg.channels() as usize;

        let rb = HeapRb::<f32>::new(self.target_fill * 4 * self.src_ch);
        let (prod, cons) = rb.split();
        let controls = Arc::new(Controls::new(gain));
        let player = Player::new(
            cons,
            self.src_ch,
            out_ch,
            self.src_rate,
            out_rate,
            controls.clone(),
            self.target_fill,
        );

        let shared = Arc::new(TargetShared::new(name.to_string()));

        let stream = build_output(&entry.device, &out_cfg, player, shared.clone())
            .with_context(|| format!("opening output device \"{name}\""))?;
        stream
            .play()
            .with_context(|| format!("starting playback on \"{name}\""))?;

        let info = TargetInfo {
            name: name.to_string(),
            sample_rate: out_rate,
            channels: out_cfg.channels(),
            sample_format: format!("{:?}", out_cfg.sample_format()),
            gain,
            muted: false,
            delay_ms: 0,
            rate_converted: out_rate != self.src_rate,
        };

        let id = self.next_id;
        self.next_id += 1;
        // Hand the ring buffer over before publishing the target, so the first
        // snapshot that mentions it is already being fed.
        let _ = self.cap_tx.send(CaptureCmd::Add(id, prod));
        self.shared.targets.lock().unwrap().push(TargetEntry {
            info: info.clone(),
            shared,
            controls,
            out_rate,
        });
        self.outputs.push((name.to_string(), id, stream));
        Ok(info)
    }

    /// Adjust one device's volume, mute or delay while it plays.
    fn configure(
        &mut self,
        name: &str,
        gain: Option<f32>,
        muted: Option<bool>,
        delay_ms: Option<u32>,
    ) -> Result<TargetInfo> {
        let mut targets = self.shared.targets.lock().unwrap();
        let entry = targets
            .iter_mut()
            .find(|t| t.info.name == name)
            .ok_or_else(|| anyhow!("\"{name}\" is not one of the outputs"))?;

        if let Some(g) = gain {
            entry.controls.set_gain(g);
            entry.info.gain = entry.controls.gain();
        }
        if let Some(m) = muted {
            entry.controls.set_muted(m);
            entry.info.muted = m;
        }
        if let Some(d) = delay_ms {
            entry.controls.set_delay_ms(d, entry.out_rate);
            entry.info.delay_ms = entry.controls.delay_ms(entry.out_rate);
        }
        Ok(entry.info.clone())
    }

    fn remove(&mut self, name: &str) -> Result<()> {
        let pos = self
            .outputs
            .iter()
            .position(|(n, _, _)| n == name)
            .ok_or_else(|| anyhow!("not sending to \"{name}\""))?;

        let (_, id, stream) = self.outputs.remove(pos);
        let _ = self.cap_tx.send(CaptureCmd::Remove(id));
        drop(stream); // stops and releases the device
        self.shared
            .targets
            .lock()
            .unwrap()
            .retain(|t| t.info.name != name);
        Ok(())
    }
}

/// Take a new curve if one is waiting. Never blocks: a missed block just
/// means the change lands a few milliseconds later.
fn refresh_eq(eq: &mut Equalizer, shared: &Shared, rate: u32, channels: usize) {
    if let Ok(mut slot) = shared.pending_eq.try_lock()
        && let Some(settings) = slot.take()
    {
        *eq = Equalizer::new(&settings, rate, channels);
    }
}

fn build_capture(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    cap_rx: mpsc::Receiver<CaptureCmd>,
    shared: Arc<Shared>,
    eq_settings: EqSettings,
) -> Result<Stream> {
    let mut config = *config;
    config.buffer_size = BufferSize::Default;
    let eq_rate = config.sample_rate;
    let eq_channels = config.channels as usize;

    // WASAPI marks a loopback stream discontinuous every time the source device
    // goes idle and starts again, which cpal surfaces as `Xrun`. On loopback
    // that is routine — it just means nothing was playing — so count it instead
    // of treating it as a fault.
    let err_shared = shared.clone();
    let err = move |e: cpal::Error| {
        if e.kind() == ErrorKind::Xrun {
            err_shared.gaps.fetch_add(1, Ordering::Relaxed);
        } else if is_fatal(e.kind()) {
            *err_shared.fault.lock().unwrap() = Some(format!("capture: {e}"));
            *err_shared.capture_fault.lock().unwrap() = Some(e.to_string());
        }
    };

    macro_rules! capture {
        ($t:ty) => {{
            let mut prods: Vec<(u64, ringbuf::HeapProd<f32>)> = Vec::new();
            let mut scratch: Vec<f32> = Vec::new();
            let mut eq = Equalizer::new(&eq_settings, eq_rate, eq_channels);
            device.build_input_stream::<$t, _, _>(
                config,
                move |data: &[$t], _| {
                    crate::realtime::pro_audio();
                    drain(&cap_rx, &mut prods);
                    refresh_eq(&mut eq, &shared, eq_rate, eq_channels);
                    scratch.clear();
                    scratch.extend(data.iter().map(|s| s.to_sample::<f32>()));
                    eq.process(&mut scratch);
                    fanout(&mut prods, &scratch, &shared);
                },
                err,
                None,
            )?
        }};
    }

    let stream = match format {
        SampleFormat::F32 => {
            let mut prods: Vec<(u64, ringbuf::HeapProd<f32>)> = Vec::new();
            let mut scratch: Vec<f32> = Vec::new();
            let mut eq = Equalizer::new(&eq_settings, eq_rate, eq_channels);
            device.build_input_stream::<f32, _, _>(
                config,
                move |data: &[f32], _| {
                    crate::realtime::pro_audio();
                    drain(&cap_rx, &mut prods);
                    refresh_eq(&mut eq, &shared, eq_rate, eq_channels);
                    if eq.is_bypassed() {
                        // Flat EQ costs nothing: hand the samples straight on
                        // without copying them.
                        fanout(&mut prods, data, &shared);
                    } else {
                        scratch.clear();
                        scratch.extend_from_slice(data);
                        eq.process(&mut scratch);
                        fanout(&mut prods, &scratch, &shared);
                    }
                },
                err,
                None,
            )?
        }
        SampleFormat::I16 => capture!(i16),
        SampleFormat::I32 => capture!(i32),
        SampleFormat::U16 => capture!(u16),
        SampleFormat::I8 => capture!(i8),
        SampleFormat::U8 => capture!(u8),
        other => bail!("unsupported capture sample format {other:?}"),
    };
    Ok(stream)
}

/// Apply any pending target changes. Never blocks: `try_recv` returns
/// immediately when there is nothing to do, which is the usual case.
fn drain(rx: &mpsc::Receiver<CaptureCmd>, prods: &mut Vec<(u64, ringbuf::HeapProd<f32>)>) {
    while let Ok(cmd) = rx.try_recv() {
        match cmd {
            CaptureCmd::Add(id, prod) => prods.push((id, prod)),
            CaptureCmd::Remove(id) => prods.retain(|(i, _)| *i != id),
        }
    }
}

/// Copy one capture block into every target's ring buffer. A slow or stalled
/// target only ever loses its own samples; the others are unaffected.
fn fanout(prods: &mut [(u64, ringbuf::HeapProd<f32>)], data: &[f32], shared: &Shared) {
    // Measure what arrived before handing it on, so the level reflects the
    // source even when there are no targets to copy it to.
    let peak = data.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    shared
        .source_peak
        .fetch_max(peak.to_bits(), Ordering::Relaxed);

    for (_, prod) in prods.iter_mut() {
        let written = prod.push_slice(data);
        if written < data.len() {
            shared
                .dropped
                .fetch_add((data.len() - written) as u64, Ordering::Relaxed);
        }
    }
}

pub(crate) fn build_output(
    device: &cpal::Device,
    supported: &cpal::SupportedStreamConfig,
    player: Player,
    shared: Arc<TargetShared>,
) -> Result<Stream> {
    let mut config = supported.config();
    config.buffer_size = BufferSize::Default;
    let out_rate = config.sample_rate;
    let out_ch = config.channels as usize;
    // Recorded rather than printed: a tray app has no console, and an error
    // nobody can see is how "running but silent" happened.
    let err_shared = shared.clone();
    let err = move |e: cpal::Error| {
        if is_fatal(e.kind())
            && let Ok(mut slot) = err_shared.fault.lock()
        {
            *slot = Some(e.to_string());
        }
    };

    // The player is only ever touched from this device's audio callback; the
    // Mutex is there to satisfy Send and is never contended.
    let player = Mutex::new(player);

    // This device's own voicing, after the rendered audio and before the
    // meter, so what the meter shows is what the speaker gets. None until a
    // curve arrives; a flat one that arrives bypasses itself per block.
    // Built at the device's rate and width, because that is what the samples
    // are by the time they get here.
    macro_rules! output {
        ($t:ty) => {{
            let mut scratch: Vec<f32> = Vec::new();
            let mut voicing: Option<Equalizer> = None;
            device.build_output_stream::<$t, _, _>(
                config,
                move |data: &mut [$t], _| {
                    crate::realtime::pro_audio();
                    shared.callbacks.fetch_add(1, Ordering::Relaxed);
                    scratch.clear();
                    scratch.resize(data.len(), 0.0);
                    {
                        let mut p = player.lock().unwrap();
                        p.render(&mut scratch);
                        shared.underruns.store(p.underruns(), Ordering::Relaxed);
                    }
                    refresh_voicing(&mut voicing, &shared, out_rate, out_ch);
                    if let Some(v) = voicing.as_mut() {
                        v.process(&mut scratch);
                    }
                    note_peak(&scratch, &shared.peak);
                    for (o, s) in data.iter_mut().zip(&scratch) {
                        *o = s.to_sample::<$t>();
                    }
                },
                err,
                None,
            )?
        }};
    }

    let stream = match supported.sample_format() {
        SampleFormat::F32 => {
            let mut voicing: Option<Equalizer> = None;
            device.build_output_stream::<f32, _, _>(
                config,
                move |data: &mut [f32], _| {
                    crate::realtime::pro_audio();
                    shared.callbacks.fetch_add(1, Ordering::Relaxed);
                    {
                        let mut p = player.lock().unwrap();
                        p.render(data);
                        shared.underruns.store(p.underruns(), Ordering::Relaxed);
                    }
                    refresh_voicing(&mut voicing, &shared, out_rate, out_ch);
                    if let Some(v) = voicing.as_mut() {
                        v.process(data);
                    }
                    note_peak(data, &shared.peak);
                },
                err,
                None,
            )?
        }
        SampleFormat::I16 => output!(i16),
        SampleFormat::I32 => output!(i32),
        SampleFormat::U16 => output!(u16),
        SampleFormat::I8 => output!(i8),
        SampleFormat::U8 => output!(u8),
        other => bail!("unsupported output sample format {other:?}"),
    };
    Ok(stream)
}

/// Take a per-device curve if one is waiting. Never blocks, and never touches
/// the slot in the steady state beyond one uncontended try_lock.
fn refresh_voicing(
    voicing: &mut Option<Equalizer>,
    shared: &TargetShared,
    rate: u32,
    channels: usize,
) {
    if let Ok(mut slot) = shared.pending_eq.try_lock()
        && let Some(settings) = slot.take()
    {
        *voicing = Some(Equalizer::new(&settings, rate, channels));
    }
}

/// Record the loudest sample in a rendered block.
fn note_peak(samples: &[f32], peak: &AtomicU32) {
    let p = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    peak.fetch_max(p.to_bits(), Ordering::Relaxed);
}
