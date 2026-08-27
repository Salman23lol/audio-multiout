//! Per-target playback engine: pulls interleaved source frames out of a ring
//! buffer, rate-converts them to the target device's clock, and maps channels.
//!
//! Every output device runs on its own hardware clock. Even two devices that
//! both claim 48 kHz drift apart by a few samples per second, so a fixed
//! conversion ratio would slowly empty or overflow the buffer. We correct for
//! that by nudging the ratio based on how full the buffer actually is.
//!
//! "The buffer" means every frame still queued for the device, which is not
//! always the ring below. A network room parks arrivals in a jitter buffer
//! first, and steering on the ring alone holds the ring at its target while
//! the drift piles up upstream, unseen, until whatever owns that queue has to
//! throw the oldest audio away — a crackle, once per discard. Callers with
//! something queued in front of the ring report its depth through
//! [`Controls::set_extra_buffered`] so the correction can act on the lot.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use ringbuf::HeapCons;
use ringbuf::traits::{Consumer, Observer};

/// Longest per-device delay offered. Enough to line a Bluetooth headset up
/// with a wired one, which is what this is for.
pub const MAX_DELAY_MS: u32 = 500;

/// Live per-device controls, shared between the UI and the audio callback.
///
/// Atomics rather than a lock: the callback reads these on every block and
/// must never wait on whoever is dragging a slider.
#[derive(Debug)]
pub struct Controls {
    /// Linear gain, as f32 bits.
    gain: AtomicU32,
    muted: AtomicBool,
    /// Extra delay in output frames.
    delay_frames: AtomicUsize,
    /// Audio queued ahead of the ring buffer, in source frames.
    ///
    /// A locally mirrored device has nothing in front of its ring, leaves this
    /// at zero, and is steered on exactly the figure it always was.
    extra_buffered: AtomicUsize,
}

impl Controls {
    pub fn new(gain: f32) -> Self {
        Self {
            gain: AtomicU32::new(gain.to_bits()),
            muted: AtomicBool::new(false),
            delay_frames: AtomicUsize::new(0),
            extra_buffered: AtomicUsize::new(0),
        }
    }

    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }

    pub fn set_gain(&self, gain: f32) {
        let g = if gain.is_finite() { gain.clamp(0.0, 4.0) } else { 1.0 };
        self.gain.store(g.to_bits(), Ordering::Relaxed);
    }

    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn delay_frames(&self) -> usize {
        self.delay_frames.load(Ordering::Relaxed)
    }

    /// Set the delay in milliseconds, given the device's output rate.
    pub fn set_delay_ms(&self, ms: u32, out_rate: u32) {
        let ms = ms.min(MAX_DELAY_MS);
        let frames = (out_rate as u64 * ms as u64 / 1000) as usize;
        self.delay_frames.store(frames, Ordering::Relaxed);
    }

    /// Audio queued upstream of the ring buffer, in source frames.
    pub fn extra_buffered(&self) -> usize {
        self.extra_buffered.load(Ordering::Relaxed)
    }

    /// Report audio queued upstream of the ring buffer, in source frames.
    ///
    /// A plain store because the audio callback reads this on every block and
    /// must never wait on whoever is counting what has arrived.
    pub fn set_extra_buffered(&self, frames: usize) {
        self.extra_buffered.store(frames, Ordering::Relaxed);
    }

    pub fn delay_ms(&self, out_rate: u32) -> u32 {
        if out_rate == 0 {
            return 0;
        }
        (self.delay_frames() as u64 * 1000 / out_rate as u64) as u32
    }
}

/// How hard to correct clock drift. The ratio is scaled by at most
/// `MAX_TRIM` (0.2%), which is far below the audible pitch-shift threshold.
const MAX_TRIM: f64 = 0.002;
const TRIM_GAIN: f64 = 0.00002;

pub struct Player {
    cons: HeapCons<f32>,
    src_ch: usize,
    out_ch: usize,
    /// Source frames consumed per output frame, before drift trim.
    base_ratio: f64,
    /// Fractional position between `cur` and `nxt`.
    pos: f64,
    cur: Vec<f32>,
    nxt: Vec<f32>,
    /// Output channel -> source channel. Empty when downmixing to mono.
    map: Vec<usize>,
    downmix_mono: bool,
    /// Volume, mute and delay, adjustable while playing.
    controls: Arc<Controls>,
    /// Ring holding recent output frames, so a device can be held back to
    /// line up with a slower one.
    delay_buf: Vec<f32>,
    /// Write position, in frames.
    delay_pos: usize,
    /// Delay in force last block, to notice a change.
    delay_applied: usize,
    /// Fill (in source frames) we steer towards, counting everything queued
    /// for this device rather than the ring alone.
    target_fill: usize,
    /// While priming we emit silence and wait for the buffer to reach
    /// `target_fill`, so a single underrun doesn't turn into a crackle storm.
    priming: bool,
    underruns: u64,
}

impl Player {
    pub fn new(
        cons: HeapCons<f32>,
        src_ch: usize,
        out_ch: usize,
        src_rate: u32,
        out_rate: u32,
        controls: Arc<Controls>,
        target_fill: usize,
    ) -> Self {
        let downmix_mono = out_ch == 1 && src_ch >= 2;
        let map: Vec<usize> = if downmix_mono {
            Vec::new()
        } else {
            (0..out_ch).map(|i| i % src_ch).collect()
        };

        // One allocation up front covers any delay the user can dial in;
        // resizing inside the audio callback is not an option.
        let capacity = (out_rate as u64 * MAX_DELAY_MS as u64 / 1000) as usize + 1;

        Self {
            cons,
            src_ch,
            out_ch,
            base_ratio: src_rate as f64 / out_rate as f64,
            pos: 0.0,
            cur: vec![0.0; src_ch],
            nxt: vec![0.0; src_ch],
            map,
            downmix_mono,
            controls,
            delay_buf: vec![0.0; capacity * out_ch],
            delay_pos: 0,
            delay_applied: 0,
            target_fill,
            priming: true,
            underruns: 0,
        }
    }

    pub fn underruns(&self) -> u64 {
        self.underruns
    }

    /// Occupied buffer depth in milliseconds of source audio.
    pub fn fill_frames(&self) -> usize {
        self.cons.occupied_len() / self.src_ch
    }

    /// Shift `nxt` into `cur` and pull one fresh source frame.
    /// Returns false when the ring buffer has run dry.
    fn advance(&mut self) -> bool {
        if self.cons.occupied_len() < self.src_ch {
            return false;
        }
        std::mem::swap(&mut self.cur, &mut self.nxt);
        let got = self.cons.pop_slice(&mut self.nxt);
        got == self.src_ch
    }

    /// Fill one output callback's worth of interleaved samples.
    pub fn render(&mut self, out: &mut [f32]) {
        let ring_frames = self.fill_frames();

        // Read once per block: the values cannot change mid-block, and this
        // keeps the per-sample path free of atomics.
        let gain = if self.controls.muted() {
            0.0
        } else {
            self.controls.gain()
        };
        let delay = self.controls.delay_frames();
        if delay != self.delay_applied {
            // Changing the delay jumps the read position, so drop the stale
            // audio rather than replaying a fragment of it.
            self.delay_buf.fill(0.0);
            self.delay_applied = delay;
        }

        if self.priming {
            // Priming watches the ring on its own: the interpolator can only
            // read what has actually arrived here, and starting on the promise
            // of frames still held upstream is how the first block underruns.
            if ring_frames < self.target_fill {
                out.fill(0.0);
                return;
            }
            // Prime the two-tap interpolator before the first real frame.
            self.priming = false;
            self.pos = 0.0;
            self.cur.fill(0.0);
            self.nxt.fill(0.0);
            self.advance();
            self.advance();
        }

        // Steer towards `target_fill`: too full -> read slightly faster, too
        // empty -> slightly slower. What counts as "full" is every frame still
        // waiting to be played, including any queued before the ring: drift
        // accumulates across the whole chain, so a controller that watches
        // only the last link pins that link to its target and lets the surplus
        // grow where it cannot see it. A local device has nothing in front of
        // its ring, reports zero, and takes precisely the ratio it took before
        // any of this existed — the behaviour that must not change.
        let error = (ring_frames + self.controls.extra_buffered()) as f64
            - self.target_fill as f64;
        let trim = (error * TRIM_GAIN).clamp(-MAX_TRIM, MAX_TRIM);
        let step = self.base_ratio * (1.0 + trim);

        let out_ch = self.out_ch;
        let capacity = self.delay_buf.len() / out_ch;
        let delay = if capacity > 0 { delay.min(capacity - 1) } else { 0 };
        for f in 0..out.len() / out_ch {
            while self.pos >= 1.0 {
                if !self.advance() {
                    // Dry. Emit silence for the rest of this callback and
                    // re-prime rather than stuttering frame by frame.
                    self.underruns += 1;
                    self.priming = true;
                    out[f * out_ch..].fill(0.0);
                    // Drop what the delay line is holding as well. Priming
                    // neither writes to that ring nor reads from it, so it
                    // keeps whatever played immediately before the gap — and
                    // the first block after the gap reads exactly that back
                    // out, at full scale, after a silence that makes sure it
                    // is noticed. A repeat is the one thing a hole must not
                    // turn into; silence is what the rest of this path
                    // already does with one.
                    self.delay_buf.fill(0.0);
                    return;
                }
                self.pos -= 1.0;
            }
            let frame = &mut out[f * out_ch..(f + 1) * out_ch];

            let t = self.pos as f32;
            if self.downmix_mono {
                let l = self.cur[0] + (self.nxt[0] - self.cur[0]) * t;
                let r = self.cur[1] + (self.nxt[1] - self.cur[1]) * t;
                frame[0] = (l + r) * 0.5 * gain;
            } else {
                for (o, &src) in frame.iter_mut().zip(&self.map) {
                    let a = self.cur[src];
                    let b = self.nxt[src];
                    *o = (a + (b - a) * t) * gain;
                }
            }
            self.pos += step;

            // Delay last, so it holds back exactly what would have played.
            if capacity > 0 {
                let start = f * out_ch;
                let w = self.delay_pos * out_ch;
                self.delay_buf[w..w + out_ch].copy_from_slice(&out[start..start + out_ch]);

                let read = (self.delay_pos + capacity - delay) % capacity;
                let r = read * out_ch;
                out[start..start + out_ch].copy_from_slice(&self.delay_buf[r..r + out_ch]);

                self.delay_pos = (self.delay_pos + 1) % capacity;
            }
        }
    }
}

#[cfg(test)]
#[path = "resample_tests.rs"]
mod tests;
