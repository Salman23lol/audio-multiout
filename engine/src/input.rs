//! Capturing a microphone, at the rate and channel count the caller wants.
//!
//! A network room carries one machine's audio to the others. To talk into that
//! room the host has to mix its own voice in, and a microphone is rarely in the
//! shape the room wants it: the room is stereo at 48 kHz and the headset is
//! very often mono at 44.1 kHz. So this module hides the difference. A caller
//! asks for a rate and a channel count and gets exactly that out of the ring
//! buffer, whatever the device underneath is doing.
//!
//! The conversion is [`crate::resample::Player`] — the same drift-corrected
//! interpolation, channel mapping and priming every mirrored output device
//! gets. `Player` was written for the fan-out's shape, where a device's own
//! callback pulls frames out of a ring buffer whenever its hardware clock says
//! so. A capture has no second clock to pull it: the device pushes. So the
//! capture callback plays both parts. It pushes the raw device frames into a
//! short internal ring buffer, then immediately renders out of that ring
//! buffer as though it were an output callback, and hands the result on. How
//! much to render is decided by how much the internal ring holds rather than
//! by an elapsed-time estimate, which makes the input clock the output clock
//! and leaves `Player`'s drift trim to absorb nothing worse than rounding.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, Sample, SampleFormat, Stream, SupportedStreamConfig};
use ringbuf::traits::{Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

use crate::resample::{Controls, Player};

/// A capture endpoint, as Windows presents it.
#[derive(Clone, Debug)]
pub struct InputDevice {
    pub name: String,
    pub is_default: bool,
}

/// What was actually opened, which is rarely what was asked for.
///
/// The figures describe the *device*: [`Microphone`] delivers the rate and
/// channel count the caller requested regardless. They are here so an
/// interface can explain itself — "44.1 kHz mono, converted" answers most of
/// the questions a user has about why their headset sounds as it does.
#[derive(Clone, Debug)]
pub struct MicInfo {
    pub device: String,
    /// The rate the device runs at, not the rate being delivered.
    pub sample_rate: u32,
    /// The channel count the device runs at, not the count being delivered.
    pub channels: u16,
    /// True when the device would not run at the requested rate and every
    /// sample is therefore being interpolated.
    pub rate_converted: bool,
}

/// Every capture endpoint currently available.
///
/// An empty list is a valid answer: a desktop with no microphone plugged in is
/// not a fault, and a caller that offers a device picker should show it empty
/// rather than an error.
pub fn input_devices() -> Result<Vec<InputDevice>> {
    Ok(input_entries()?
        .into_iter()
        .map(|(_, name, is_default)| InputDevice { name, is_default })
        .collect())
}

/// An open microphone, delivering samples at the rate and channel count the
/// caller asked for.
///
/// Dropping it stops the stream and releases the device.
pub struct Microphone {
    info: MicInfo,
    shared: Arc<MicShared>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Microphone {
    /// Open a capture device and deliver `channels` interleaved channels at
    /// `rate` through the returned ring buffer.
    ///
    /// `None` means whichever device Windows calls the default. A named device
    /// that is not there is an error rather than a silent fall back to the
    /// default: a microphone is not something to substitute behind a user's
    /// back.
    ///
    /// `buffer_ms` is how much audio the ring buffer will hold before the
    /// callback has to start discarding — the grace period a consumer gets
    /// before its lateness costs it samples.
    pub fn open(
        device: Option<&str>,
        rate: u32,
        channels: u16,
        buffer_ms: u32,
    ) -> Result<(Microphone, HeapCons<f32>)> {
        if rate == 0 {
            bail!("a microphone cannot be opened at 0 Hz");
        }
        if channels == 0 {
            bail!("a microphone cannot be opened with 0 channels");
        }

        let out_ch = channels as usize;
        let rb = HeapRb::<f32>::new(ring_capacity(rate, out_ch, buffer_ms));
        let (prod, cons) = rb.split();

        let shared = Arc::new(MicShared::default());
        let stop = Arc::new(AtomicBool::new(false));

        // cpal's streams are `!Send` on WASAPI: they have to be created,
        // started and dropped on one thread, so that thread owns this one for
        // its life. The device cannot cross threads either, which is why it is
        // looked up again inside rather than passed in.
        let (ready_tx, ready_rx) = mpsc::channel::<Result<MicInfo, String>>();
        let wanted = device.map(str::to_owned);
        let worker_stop = stop.clone();
        let worker_shared = shared.clone();

        let thread = std::thread::Builder::new()
            .name("multiout-microphone".into())
            .spawn(move || {
                let opened = open_stream(wanted.as_deref(), rate, out_ch, prod, worker_shared)
                    .map_err(|e| format!("{e:#}"));

                let (stream, info) = match opened {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(format!("starting the capture stream: {e}")));
                    return;
                }
                if ready_tx.send(Ok(info)).is_err() {
                    return;
                }
                while !worker_stop.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                // Dropped here, on the thread that made it.
                drop(stream);
            })
            .context("spawning the microphone thread")?;

        let info = match ready_rx.recv() {
            Ok(Ok(info)) => info,
            Ok(Err(e)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                return Err(anyhow!(e));
            }
            Err(_) => {
                let _ = thread.join();
                return Err(anyhow!("the microphone thread stopped before it started"));
            }
        };

        Ok((
            Self {
                info,
                shared,
                stop,
                thread: Some(thread),
            },
            cons,
        ))
    }

    /// What was actually opened.
    pub fn info(&self) -> MicInfo {
        self.info.clone()
    }

    /// Loudest sample since the last call, 0.0..=1.0.
    ///
    /// An atomic rather than a lock because a level meter reads this ten times
    /// a second and the capture callback must never wait on it. Reading resets
    /// it, so each caller sees the peak since it last looked.
    pub fn peak(&self) -> f32 {
        f32::from_bits(self.shared.peak.swap(0, Ordering::Relaxed)).min(1.0)
    }

    /// Samples the callback had to throw away because the ring buffer was
    /// full — that is, because nobody was draining it fast enough.
    ///
    /// Zero on a healthy capture. A number that keeps climbing says the
    /// consumer is too slow or has stopped, and that what it eventually reads
    /// will have a hole in it.
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Times the device itself reported a gap in the capture.
    ///
    /// Counted apart from [`Microphone::dropped`] because the two say
    /// different things: this one is audio lost before we ever saw it, and
    /// blaming the consumer for it would send somebody hunting the wrong bug.
    pub fn xruns(&self) -> u64 {
        self.shared.xruns.load(Ordering::Relaxed)
    }

    /// The error that killed the stream, if one has.
    ///
    /// A microphone can be unplugged mid-sentence. The stream then stops
    /// producing and nothing else says so, since a silent microphone and a
    /// vanished one look identical from the ring buffer.
    pub fn fault(&self) -> Option<String> {
        self.shared.fault.lock().ok().and_then(|f| f.clone())
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Counters the capture callback writes and the control side reads.
#[derive(Default)]
struct MicShared {
    /// Loudest sample since last read, as f32 bits. Non-negative floats order
    /// identically to their bit patterns, so `fetch_max` on u32 is correct.
    peak: AtomicU32,
    dropped: AtomicU64,
    xruns: AtomicU64,
    /// Only ever written by cpal's error callback, which is not the audio
    /// callback and may therefore take a lock.
    fault: Mutex<Option<String>>,
}

/// Every capture endpoint, paired with the device itself, in a stable order.
///
/// Separate from [`input_devices`] because a `cpal::Device` cannot cross
/// threads: the worker has to enumerate again for itself.
fn input_entries() -> Result<Vec<(cpal::Device, String, bool)>> {
    let host = cpal::default_host();
    let default_id = host.default_input_device().and_then(|d| d.id().ok());

    let mut out = Vec::new();
    for device in host.input_devices().context("enumerating input devices")? {
        let name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| "<unnamed device>".into());
        let is_default = match (&default_id, device.id().ok()) {
            (Some(a), Some(b)) => *a == b,
            _ => false,
        };
        out.push((device, name, is_default));
    }
    Ok(out)
}

/// Pick a capture config, preferring one that already runs at the requested
/// rate so no interpolation is needed at all.
///
/// Unlike a render endpoint, WASAPI will not resample a capture stream for us,
/// and cpal reflects that: for capture it probes each candidate rate with
/// `IsFormatSupported` rather than assuming, so anything this returns can
/// genuinely be opened. Channel count is never negotiable — shared mode gives
/// the endpoint's own — which is why the channel mapping below always runs.
fn choose_input_config(device: &cpal::Device, want_rate: u32) -> Result<SupportedStreamConfig> {
    let default = device
        .default_input_config()
        .context("querying default input config")?;

    if default.sample_rate() == want_rate {
        return Ok(default);
    }

    let mut best: Option<SupportedStreamConfig> = None;
    if let Ok(ranges) = device.supported_input_configs() {
        for range in ranges {
            if want_rate < range.min_sample_rate() || want_rate > range.max_sample_rate() {
                continue;
            }
            let Some(cfg) = range.try_with_sample_rate(want_rate) else {
                continue;
            };
            let better = match &best {
                None => true,
                Some(cur) => score(&cfg, &default) > score(cur, &default),
            };
            if better {
                best = Some(cfg);
            }
        }
    }

    Ok(best.unwrap_or(default))
}

/// Prefer a config that needs no sample conversion, then one that matches the
/// endpoint's own channel count.
fn score(cfg: &SupportedStreamConfig, default: &SupportedStreamConfig) -> i32 {
    let mut s = 0;
    if cfg.sample_format() == SampleFormat::F32 {
        s += 2;
    }
    if cfg.channels() == default.channels() {
        s += 1;
    }
    s
}

/// How many samples the ring buffer handed back to the caller should hold.
///
/// `buffer_ms` is clamped rather than rejected: a caller asking for 2 ms wants
/// "as little as possible", not an error, and one asking for a minute has
/// almost certainly confused the unit.
fn ring_capacity(rate: u32, channels: usize, buffer_ms: u32) -> usize {
    let ms = buffer_ms.clamp(20, 2000) as u64;
    let samples = rate as u64 * ms / 1000 * channels as u64;
    samples.max(1) as usize
}

/// How many output frames to render this block.
///
/// Everything above `target_fill` is surplus, so converting exactly that much
/// leaves the internal ring sitting on its target and makes the long-run
/// output rate track the input rate times `out_rate / dev_rate` without any
/// running total to drift. Truncating division is deliberate: the remainder
/// stays in the ring and is rendered next time rather than being lost.
fn renderable_frames(avail: usize, target_fill: usize, dev_rate: u32, out_rate: u32) -> usize {
    if dev_rate == 0 {
        return 0;
    }
    let spare = avail.saturating_sub(target_fill) as u64;
    (spare * out_rate as u64 / dev_rate as u64) as usize
}

/// Frames of device audio to keep buffered ahead of the converter.
///
/// The interpolator reads a frame or two beyond the one it is emitting, and a
/// capture block arrives all at once rather than smoothly, so it needs a
/// margin or it would underrun on every block boundary. Ten milliseconds is
/// small enough not to matter to a talker and large enough that it never has.
const CONVERTER_MARGIN_MS: u32 = 10;

/// The state one capture callback owns and mutates.
///
/// Everything it touches is allocated before the stream starts: the callback
/// runs on the audio thread, where an allocation is a missed deadline.
struct Capture {
    /// Feeds `player`; both ends live in the callback.
    raw: HeapProd<f32>,
    player: Player,
    /// The caller's end of the pipe.
    out: HeapProd<f32>,
    /// Rendered frames, staged here so the ring buffer sees whole blocks.
    scratch: Vec<f32>,
    out_ch: usize,
    dev_rate: u32,
    out_rate: u32,
    target_fill: usize,
    shared: Arc<MicShared>,
}

impl Capture {
    /// Take one block of interleaved device frames, already in f32.
    fn feed(&mut self, data: &[f32]) {
        // Measure what arrived rather than what is delivered, so the meter
        // still moves when the consumer has stalled and nothing is getting
        // through — which is exactly when somebody is asking why.
        let peak = data.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        self.shared
            .peak
            .fetch_max(peak.to_bits(), Ordering::Relaxed);

        let written = self.raw.push_slice(data);
        if written < data.len() {
            self.note_dropped(data.len() - written);
        }

        let avail = self.player.fill_frames();
        let mut frames = renderable_frames(avail, self.target_fill, self.dev_rate, self.out_rate);
        let chunk = self.scratch.len() / self.out_ch;
        while frames > 0 && chunk > 0 {
            let end = frames.min(chunk) * self.out_ch;
            self.player.render(&mut self.scratch[..end]);
            let written = self.out.push_slice(&self.scratch[..end]);
            if written < end {
                self.note_dropped(end - written);
            }
            frames -= end / self.out_ch;
        }
    }

    /// Count audio that could not be handed on.
    ///
    /// The ring buffer is single-producer, single-consumer: only the consumer
    /// can advance the read index, so the callback cannot evict what is
    /// already queued and the samples it discards are the ones it is holding.
    /// The freshness that costs is bounded by `buffer_ms` — the ring buffer
    /// cannot hold more than that — and the point is served either way: the
    /// device is never made to wait for a consumer that has stopped reading.
    fn note_dropped(&self, samples: usize) {
        self.shared
            .dropped
            .fetch_add(samples as u64, Ordering::Relaxed);
    }
}

/// Find the device, negotiate a config and build the stream. Runs on the
/// worker thread, because none of these values can be moved onto it.
fn open_stream(
    wanted: Option<&str>,
    rate: u32,
    out_ch: usize,
    out: HeapProd<f32>,
    shared: Arc<MicShared>,
) -> Result<(Stream, MicInfo)> {
    let entries = input_entries()?;
    let (device, name, _) = match wanted {
        None => entries
            .into_iter()
            .find(|(_, _, is_default)| *is_default)
            .ok_or_else(|| anyhow!("this machine has no default input device"))?,
        Some(want) => entries
            .into_iter()
            .find(|(_, name, _)| name == want || name.eq_ignore_ascii_case(want))
            .ok_or_else(|| anyhow!("no input device named \"{want}\""))?,
    };

    let supported = choose_input_config(&device, rate)?;
    let dev_rate = supported.sample_rate();
    let dev_ch = supported.channels() as usize;

    let info = MicInfo {
        device: name,
        sample_rate: dev_rate,
        channels: supported.channels(),
        rate_converted: dev_rate != rate,
    };

    let target_fill = ((dev_rate as u64 * CONVERTER_MARGIN_MS as u64 / 1000) as usize).max(1);
    // Room for the margin plus a generously large capture block, so a device
    // that hands over a quarter of a second at a time still fits.
    let raw_frames = (target_fill * 4).max(dev_rate as usize / 4);
    let (raw_prod, raw_cons) = HeapRb::<f32>::new(raw_frames * dev_ch).split();

    // Gain and mute belong to whoever mixes this into the room, so the
    // controls here stay at their defaults and exist only because `Player`
    // wants them.
    let player = Player::new(
        raw_cons,
        dev_ch,
        out_ch,
        dev_rate,
        rate,
        Arc::new(Controls::new(1.0)),
        target_fill,
    );

    let capture = Capture {
        raw: raw_prod,
        player,
        out,
        // Twenty milliseconds a pass; a longer block is rendered in several.
        scratch: vec![0.0; (rate as usize / 50).max(1) * out_ch],
        out_ch,
        dev_rate,
        out_rate: rate,
        target_fill,
        shared: shared.clone(),
    };

    let stream = build_capture(&device, &supported, capture, shared)?;
    Ok((stream, info))
}

fn build_capture(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    mut capture: Capture,
    shared: Arc<MicShared>,
) -> Result<Stream> {
    let mut config = supported.config();
    config.buffer_size = BufferSize::Default;
    let dev_ch = config.channels as usize;

    // An Xrun on a capture means the device dropped audio on the floor before
    // we ever saw it: a glitch, but not a reason to tear the stream down.
    // Anything else has stopped it and has to be reportable.
    let err = move |e: cpal::Error| {
        if e.kind() == ErrorKind::Xrun {
            shared.xruns.fetch_add(1, Ordering::Relaxed);
        } else if let Ok(mut slot) = shared.fault.lock() {
            *slot = Some(format!("capture: {e}"));
        }
    };

    // Whole frames only, so a chunked block never splits one down the middle.
    let mut convert = vec![0.0f32; dev_ch * 1024];

    macro_rules! capture {
        ($t:ty) => {{
            device.build_input_stream::<$t, _, _>(
                config,
                move |data: &[$t], _| {
                    crate::realtime::pro_audio();
                    for block in data.chunks(convert.len()) {
                        let n = block.len();
                        for (d, s) in convert[..n].iter_mut().zip(block) {
                            *d = s.to_sample::<f32>();
                        }
                        capture.feed(&convert[..n]);
                    }
                },
                err,
                None,
            )?
        }};
    }

    let stream = match supported.sample_format() {
        // Already f32: hand the samples straight on without copying them.
        SampleFormat::F32 => device.build_input_stream::<f32, _, _>(
            config,
            move |data: &[f32], _| {
                crate::realtime::pro_audio();
                capture.feed(data)
            },
            err,
            None,
        )?,
        SampleFormat::I16 => capture!(i16),
        SampleFormat::I32 => capture!(i32),
        SampleFormat::U16 => capture!(u16),
        SampleFormat::I8 => capture!(i8),
        SampleFormat::U8 => capture!(u8),
        other => bail!("unsupported capture sample format {other:?}"),
    };
    Ok(stream)
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
