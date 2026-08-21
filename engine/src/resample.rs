//! Per-target playback engine: pulls interleaved source frames out of a ring
//! buffer, rate-converts them to the target device's clock, and maps channels.
//!
//! Every output device runs on its own hardware clock. Even two devices that
//! both claim 48 kHz drift apart by a few samples per second, so a fixed
//! conversion ratio would slowly empty or overflow the buffer. We correct for
//! that by nudging the ratio based on how full the buffer actually is.

use ringbuf::HeapCons;
use ringbuf::traits::{Consumer, Observer};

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
    gain: f32,
    /// Buffer fill (in source frames) we steer towards.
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
        gain: f32,
        target_fill: usize,
    ) -> Self {
        let downmix_mono = out_ch == 1 && src_ch >= 2;
        let map: Vec<usize> = if downmix_mono {
            Vec::new()
        } else {
            (0..out_ch).map(|i| i % src_ch).collect()
        };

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
            gain,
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
        let frames_avail = self.fill_frames();

        if self.priming {
            if frames_avail < self.target_fill {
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

        // Steer the buffer towards `target_fill`: too full -> read slightly
        // faster, too empty -> slightly slower.
        let error = frames_avail as f64 - self.target_fill as f64;
        let trim = (error * TRIM_GAIN).clamp(-MAX_TRIM, MAX_TRIM);
        let step = self.base_ratio * (1.0 + trim);

        let out_ch = self.out_ch;
        for f in 0..out.len() / out_ch {
            while self.pos >= 1.0 {
                if !self.advance() {
                    // Dry. Emit silence for the rest of this callback and
                    // re-prime rather than stuttering frame by frame.
                    self.underruns += 1;
                    self.priming = true;
                    out[f * out_ch..].fill(0.0);
                    return;
                }
                self.pos -= 1.0;
            }
            let frame = &mut out[f * out_ch..(f + 1) * out_ch];

            let t = self.pos as f32;
            if self.downmix_mono {
                let l = self.cur[0] + (self.nxt[0] - self.cur[0]) * t;
                let r = self.cur[1] + (self.nxt[1] - self.cur[1]) * t;
                frame[0] = (l + r) * 0.5 * self.gain;
            } else {
                for (o, &src) in frame.iter_mut().zip(&self.map) {
                    let a = self.cur[src];
                    let b = self.nxt[src];
                    *o = (a + (b - a) * t) * self.gain;
                }
            }
            self.pos += step;
        }
    }
}

#[cfg(test)]
#[path = "resample_tests.rs"]
mod tests;
