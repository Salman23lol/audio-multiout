//! The processing chain applied to captured audio before it reaches any
//! output: a ten-band equaliser plus the five voicing effects.
//!
//! Everything here is IIR or short-delay, so latency is either zero (filters,
//! compressor, widener) or confined to the ambience tail. That matters because
//! any added delay shows up directly as the mirrored devices drifting further
//! behind the source.
//!
//! Filters are the standard Audio EQ Cookbook forms (RBJ). Nothing in this
//! module touches the OS, so all of it is measurable in tests.

use serde::{Deserialize, Serialize};

/// Centre frequencies, one octave apart, the usual graphic-EQ layout.
pub const BANDS_HZ: [f32; 10] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

/// Q for one-octave-wide bands. Adjacent bands overlap slightly, which is what
/// makes a graphic EQ sum smoothly instead of showing ripples between sliders.
const BAND_Q: f32 = 1.41;

/// The most a band or the preamp may be moved, in decibels.
pub const MAX_GAIN_DB: f32 = 12.0;

/// Effects are dialled 0..=10, matching the scale users already know.
pub const MAX_EFFECT: f32 = 10.0;

/// An EQ curve and effect set, as stored in config. Independent of sample rate
/// and channel count, so a saved preset applies to any device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EqSettings {
    #[serde(default)]
    pub enabled: bool,
    /// Applied before everything else, to leave headroom when boosting.
    #[serde(default)]
    pub preamp_db: f32,
    /// Ten gains, one per entry in [`BANDS_HZ`].
    #[serde(default = "flat_gains")]
    pub gains_db: Vec<f32>,

    // --- voicing effects, all 0..=10 ---
    /// Presence lift: a high shelf that makes detail easier to pick out.
    #[serde(default)]
    pub clarity: f32,
    /// A short room around the sound, from a small reverb.
    #[serde(default)]
    pub ambience: f32,
    /// Stereo width, by scaling the side signal against the mid.
    #[serde(default)]
    pub surround: f32,
    /// Compression with make-up gain: lifts quiet passages toward the loud
    /// ones so nothing gets lost.
    #[serde(default)]
    pub dynamic_boost: f32,
    /// Low shelf under the bass.
    #[serde(default)]
    pub bass_boost: f32,
    /// 8D: the sound circles slowly around the listener's head.
    #[serde(default)]
    pub rotation: f32,

    /// Automatically pull the level down by the largest boost in the chain.
    ///
    /// Without it, boosting a band on material that is already near full
    /// scale has nowhere to go and the limiter has to work, which is audible.
    /// With it, a boost changes the tone rather than the level.
    #[serde(default = "yes")]
    pub auto_headroom: bool,
}

fn yes() -> bool {
    true
}

fn flat_gains() -> Vec<f32> {
    vec![0.0; BANDS_HZ.len()]
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            preamp_db: 0.0,
            gains_db: flat_gains(),
            clarity: 0.0,
            ambience: 0.0,
            surround: 0.0,
            dynamic_boost: 0.0,
            bass_boost: 0.0,
            rotation: 0.0,
            auto_headroom: true,
        }
    }
}

impl EqSettings {
    /// True when this would leave the audio untouched, so the whole chain can
    /// be skipped.
    pub fn is_flat(&self) -> bool {
        if !self.enabled {
            return true;
        }
        self.preamp_db.abs() < 0.01
            && self.gains_db.iter().all(|g| g.abs() < 0.01)
            && self.effects().iter().all(|e| *e < 0.01)
    }

    fn effects(&self) -> [f32; 6] {
        [
            self.clarity,
            self.ambience,
            self.surround,
            self.dynamic_boost,
            self.bass_boost,
            self.rotation,
        ]
    }

    /// Clamp anything a config file or UI might hand us into a sane range.
    pub fn sanitised(&self) -> EqSettings {
        let mut gains: Vec<f32> = self
            .gains_db
            .iter()
            .map(|g| clamp_db(*g))
            .take(BANDS_HZ.len())
            .collect();
        gains.resize(BANDS_HZ.len(), 0.0);
        EqSettings {
            enabled: self.enabled,
            preamp_db: clamp_db(self.preamp_db),
            gains_db: gains,
            clarity: clamp_effect(self.clarity),
            ambience: clamp_effect(self.ambience),
            surround: clamp_effect(self.surround),
            dynamic_boost: clamp_effect(self.dynamic_boost),
            bass_boost: clamp_effect(self.bass_boost),
            rotation: clamp_effect(self.rotation),
            auto_headroom: self.auto_headroom,
        }
    }

    /// The chain's magnitude response at each frequency, in decibels.
    ///
    /// Includes the preamp and the automatic headroom, so the drawn curve
    /// matches what the audio actually does — including the fact that boosting
    /// a band pulls everything else down.
    pub fn response_db(&self, sample_rate: u32, freqs: &[f32]) -> Vec<f32> {
        let s = self.sanitised();
        let fs = sample_rate as f32;

        let mut chain: Vec<Biquad> = BANDS_HZ
            .iter()
            .zip(&s.gains_db)
            .map(|(hz, gain)| Biquad::peaking(fs, *hz, BAND_Q, *gain))
            .collect();
        if s.bass_boost > 0.0 {
            chain.push(Biquad::low_shelf(fs, 100.0, s.bass_boost * 1.1));
        }
        if s.clarity > 0.0 {
            chain.push(Biquad::high_shelf(fs, 3500.0, s.clarity * 0.9));
        }

        let offset = s.preamp_db + s.headroom_db();
        freqs
            .iter()
            .map(|hz| {
                if *hz <= 0.0 || *hz >= fs * 0.5 {
                    return offset;
                }
                let w = std::f32::consts::TAU * hz / fs;
                offset + chain.iter().map(|b| b.magnitude_db(w)).sum::<f32>()
            })
            .collect()
    }

    /// How far the chain is pulled down to make room for its biggest boost.
    ///
    /// Only the manual bands count. Shaping a curve should change tone rather
    /// than level, so trimming there is right — but Bass Boost and Clarity are
    /// asking for *more* of something, and trimming those just makes
    /// everything else quieter, which is not what the control says. The
    /// limiter handles whatever they overshoot by.
    pub fn headroom_db(&self) -> f32 {
        if !self.auto_headroom {
            return 0.0;
        }
        let peak = self
            .sanitised()
            .gains_db
            .iter()
            .cloned()
            .fold(0.0f32, f32::max);
        -peak.max(0.0)
    }
}

fn clamp_db(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-MAX_GAIN_DB, MAX_GAIN_DB)
    } else {
        0.0
    }
}

fn clamp_effect(v: f32) -> f32 {
    if v.is_finite() { v.clamp(0.0, MAX_EFFECT) } else { 0.0 }
}

/* ------------------------------------------------------------------ biquad */

/// A single second-order section, transposed direct form II — the form that
/// behaves best in f32, because the state variables stay near signal level.
#[derive(Clone, Copy, Debug, Default)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

/// Shared guard: a filter only makes sense below Nyquist.
fn usable(sample_rate: f32, f0: f32, gain_db: f32) -> bool {
    f0.is_finite() && f0 > 0.0 && f0 < sample_rate * 0.5 && gain_db.is_finite()
}

impl Biquad {
    /// Peaking EQ section: boosts or cuts around `f0`, leaving the rest alone.
    pub fn peaking(sample_rate: f32, f0: f32, q: f32, gain_db: f32) -> Self {
        if !usable(sample_rate, f0, gain_db) {
            return Self::identity();
        }
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * f0 / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        let alpha = sin_w0 / (2.0 * q);

        Self::normalised(
            1.0 + alpha * a,
            -2.0 * cos_w0,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos_w0,
            1.0 - alpha / a,
        )
    }

    /// Lifts or drops everything below `f0` — what a bass control is.
    pub fn low_shelf(sample_rate: f32, f0: f32, gain_db: f32) -> Self {
        if !usable(sample_rate, f0, gain_db) {
            return Self::identity();
        }
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * f0 / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        // Shelf slope S = 1, the steepest that stays free of overshoot. The
        // cookbook's alpha reduces to this once (1/S - 1) drops out.
        let alpha = sin_w0 / 2.0 * std::f32::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        Self::normalised(
            a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
            a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
            (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
            (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
        )
    }

    /// Lifts or drops everything above `f0` — a presence or treble control.
    pub fn high_shelf(sample_rate: f32, f0: f32, gain_db: f32) -> Self {
        if !usable(sample_rate, f0, gain_db) {
            return Self::identity();
        }
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = std::f32::consts::TAU * f0 / sample_rate;
        let (sin_w0, cos_w0) = w0.sin_cos();
        // Same S = 1 shelf slope as the low shelf above.
        let alpha = sin_w0 / 2.0 * std::f32::consts::SQRT_2;
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;

        Self::normalised(
            a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
            a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
            (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
            2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
            (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
        )
    }

    fn normalised(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        if !a0.is_finite() || a0.abs() < 1e-12 {
            return Self::identity();
        }
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// A section that passes audio through unchanged.
    pub fn identity() -> Self {
        Self {
            b0: 1.0,
            ..Default::default()
        }
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    /// Magnitude response at angular frequency `w`, in decibels.
    ///
    /// Evaluated straight from the coefficients, so a curve drawn from this is
    /// the filter that is actually running rather than a redrawing of the
    /// slider positions.
    pub fn magnitude_db(&self, w: f32) -> f32 {
        // In f64. At low frequencies the coefficients approach (1, -2, 1) and
        // this expression subtracts nearly equal numbers — in f32 the
        // cancellation is large enough to show as visible noise on a drawn
        // curve below a few hundred hertz.
        let (b0, b1, b2) = (self.b0 as f64, self.b1 as f64, self.b2 as f64);
        let (a1, a2) = (self.a1 as f64, self.a2 as f64);
        let w = w as f64;
        let (cos_w, cos_2w) = (w.cos(), (2.0 * w).cos());

        let num = b0 * b0 + b1 * b1 + b2 * b2
            + 2.0 * (b0 * b1 + b1 * b2) * cos_w
            + 2.0 * b0 * b2 * cos_2w;
        let den = 1.0 + a1 * a1 + a2 * a2
            + 2.0 * (a1 + a1 * a2) * cos_w
            + 2.0 * a2 * cos_2w;

        if den <= 0.0 || num <= 0.0 {
            return 0.0;
        }
        (10.0 * (num / den).log10()) as f32
    }
}

/* -------------------------------------------------------------- compressor */

/// Feed-forward compressor with make-up gain, driving "Dynamic Boost".
///
/// Channels share one gain so the stereo image cannot wander when one side is
/// louder than the other.
#[derive(Clone, Debug)]
struct Compressor {
    threshold: f32,
    ratio: f32,
    makeup: f32,
    attack: f32,
    release: f32,
    env: f32,
}

impl Compressor {
    fn new(sample_rate: f32, amount: f32) -> Self {
        // Make-up has to cancel the reduction this compressor actually
        // applies, or turning the control up makes everything quieter. It is
        // derived from the threshold and ratio rather than guessed: at a
        // typical listening level the loud parts come out roughly where they
        // went in, and the quiet parts rise toward them.
        let threshold_db = -12.0 - amount * 1.2;
        let ratio = 1.0 + amount * 0.2;
        let makeup_db = if ratio > 1.0 {
            (1.0 - 1.0 / ratio) * (-threshold_db) * 0.7
        } else {
            0.0
        };
        Self {
            threshold: 10f32.powf(threshold_db / 20.0),
            ratio,
            makeup: 10f32.powf(makeup_db / 20.0),
            attack: time_coefficient(sample_rate, 0.005),
            release: time_coefficient(sample_rate, 0.120),
            env: 0.0,
        }
    }

    /// Gain to apply to one frame, from the loudest channel in it.
    fn gain_for(&mut self, peak: f32) -> f32 {
        let coeff = if peak > self.env { self.attack } else { self.release };
        self.env = coeff * self.env + (1.0 - coeff) * peak;

        let over = self.env / self.threshold;
        let reduction = if over > 1.0 {
            over.powf(1.0 / self.ratio - 1.0)
        } else {
            1.0
        };
        reduction * self.makeup
    }

    fn reset(&mut self) {
        self.env = 0.0;
    }
}

/// One-pole smoothing coefficient for a given time constant.
fn time_coefficient(sample_rate: f32, seconds: f32) -> f32 {
    if sample_rate <= 0.0 || seconds <= 0.0 {
        return 0.0;
    }
    (-1.0 / (seconds * sample_rate)).exp()
}

/* ---------------------------------------------------------------- ambience */

/// Feedback comb, the building block of a Schroeder reverb.
#[derive(Clone, Debug)]
struct Comb {
    buf: Vec<f32>,
    pos: usize,
    feedback: f32,
    /// A feedback comb has a steady-state gain of 1/(1 - feedback) — at 0.8
    /// that is five times the input. Scaling the input back by (1 - feedback)
    /// keeps the section at unity, which is what stops the reverb piling up
    /// past full scale and clipping.
    norm: f32,
}

impl Comb {
    fn new(len: usize, feedback: f32) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            pos: 0,
            feedback,
            norm: 1.0 - feedback,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let out = self.buf[self.pos];
        self.buf[self.pos] = x * self.norm + out * self.feedback;
        self.pos = (self.pos + 1) % self.buf.len();
        out
    }
}

/// Allpass section: smears the combs' echoes into something that sounds like a
/// room rather than a set of discrete repeats.
#[derive(Clone, Debug)]
struct Allpass {
    buf: Vec<f32>,
    pos: usize,
    g: f32,
}

impl Allpass {
    fn new(len: usize, g: f32) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            pos: 0,
            g,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let buffered = self.buf[self.pos];
        let out = -x + buffered;
        self.buf[self.pos] = x + buffered * self.g;
        self.pos = (self.pos + 1) % self.buf.len();
        out
    }
}

/// A small room, per channel. Deliberately short: this is ambience, not a
/// concert hall, and a long tail would smear dialogue.
#[derive(Clone, Debug)]
struct Ambience {
    combs: Vec<Comb>,
    allpasses: Vec<Allpass>,
    dry_gain: f32,
    wet_gain: f32,
}

impl Ambience {
    /// Comb delays in samples at 44.1 kHz, mutually prime so their repeats do
    /// not line up into an audible pitch.
    const COMB_44K: [usize; 4] = [1116, 1188, 1277, 1356];
    const ALLPASS_44K: [usize; 2] = [556, 441];

    fn new(sample_rate: f32, amount: f32, channel: usize) -> Self {
        let scale = sample_rate / 44_100.0;
        // Offsetting one channel decorrelates the two, which is what makes the
        // result feel wide instead of centred.
        let stagger = if channel % 2 == 1 { 23 } else { 0 };
        let feedback = 0.62 + amount * 0.018;
        let mix = (amount / MAX_EFFECT) * 0.32;

        Self {
            combs: Self::COMB_44K
                .iter()
                .map(|d| Comb::new((*d as f32 * scale) as usize + stagger, feedback))
                .collect(),
            allpasses: Self::ALLPASS_44K
                .iter()
                .map(|d| Allpass::new((*d as f32 * scale) as usize + stagger, 0.5))
                .collect(),
            dry_gain: (1.0 - mix).sqrt(),
            wet_gain: mix.sqrt(),
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let mut wet = 0.0;
        for c in &mut self.combs {
            wet += c.process(x);
        }
        wet /= self.combs.len() as f32;
        for a in &mut self.allpasses {
            wet = a.process(wet);
        }
        // Constant power, not a linear blend: a linear crossfade drops the
        // dry signal in proportion to the wet, so turning ambience up made
        // everything quieter.
        x * self.dry_gain + wet * self.wet_gain
    }

    fn reset(&mut self) {
        for c in &mut self.combs {
            c.buf.fill(0.0);
        }
        for a in &mut self.allpasses {
            a.buf.fill(0.0);
        }
    }
}

/* ---------------------------------------------------------------- limiter */

/// Catches whatever the chain overshoots by, so peaks are ducked rather than
/// squared off. Hard clipping is what makes a boosted signal sound cracked;
/// this pulls the gain down for a few milliseconds instead.
#[derive(Clone, Debug)]
struct Limiter {
    threshold: f32,
    attack: f32,
    release: f32,
    env: f32,
}

impl Limiter {
    fn new(sample_rate: f32) -> Self {
        Self {
            // Just under full scale, leaving room for the output stage.
            threshold: 0.985,
            // Fast enough to catch a transient, slow enough not to distort
            // low frequencies by moving within one cycle.
            attack: time_coefficient(sample_rate, 0.0015),
            release: time_coefficient(sample_rate, 0.080),
            env: 0.0,
        }
    }

    /// Gain for one frame, from its loudest channel.
    #[inline]
    fn gain_for(&mut self, peak: f32) -> f32 {
        let coeff = if peak > self.env { self.attack } else { self.release };
        self.env = coeff * self.env + (1.0 - coeff) * peak;
        if self.env > self.threshold {
            self.threshold / self.env
        } else {
            1.0
        }
    }

    fn reset(&mut self) {
        self.env = 0.0;
    }
}

/// Rounds off whatever the limiter could not catch in time.
///
/// A limiter needs a moment to react, so the very first transient can still
/// overshoot. Hard clipping squares that off, which is the harsh sound;
/// this curve bends smoothly toward full scale instead and never reaches it.
/// Below the knee it is exactly the identity, so ordinary audio is untouched.
#[inline]
fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.9;
    const ROOM: f32 = 1.0 - KNEE;

    let a = x.abs();
    if a <= KNEE {
        return x;
    }
    let over = a - KNEE;
    // Slope is 1 at the knee, so there is no corner to hear.
    let squashed = KNEE + ROOM * (over / (over + ROOM));
    if x < 0.0 { -squashed } else { squashed }
}

/* --------------------------------------------------------------- processor */

/// The whole chain applied to one stream.
pub struct Processor {
    /// `sections[channel]` — each channel needs its own filter state.
    sections: Vec<Vec<Biquad>>,
    ambience: Vec<Ambience>,
    compressor: Option<Compressor>,
    limiter: Limiter,
    /// Side-signal multiplier: 1.0 leaves the image alone.
    width: f32,
    preamp: f32,
    /// 8D depth, 0..1, and where in its circle the sound is.
    rotation: f32,
    phase: f32,
    phase_step: f32,
    channels: usize,
    bypass: bool,
}

impl Processor {
    pub fn new(settings: &EqSettings, sample_rate: u32, channels: usize) -> Self {
        let s = settings.sanitised();
        let bypass = s.is_flat();
        let fs = sample_rate as f32;
        let channels = channels.max(1);

        // Order: bands shape the tone, then the two shelves voice it.
        let mut chain: Vec<Biquad> = BANDS_HZ
            .iter()
            .zip(&s.gains_db)
            .map(|(hz, gain)| Biquad::peaking(fs, *hz, BAND_Q, *gain))
            .collect();

        if s.bass_boost > 0.0 {
            // Under the bass rather than in it: 100 Hz keeps it warm instead
            // of muddy.
            chain.push(Biquad::low_shelf(fs, 100.0, s.bass_boost * 1.1));
        }
        if s.clarity > 0.0 {
            chain.push(Biquad::high_shelf(fs, 3500.0, s.clarity * 0.9));
        }

        Self {
            sections: vec![chain; channels],
            ambience: if s.ambience > 0.0 {
                (0..channels)
                    .map(|c| Ambience::new(fs, s.ambience, c))
                    .collect()
            } else {
                Vec::new()
            },
            compressor: if s.dynamic_boost > 0.0 {
                Some(Compressor::new(fs, s.dynamic_boost))
            } else {
                None
            },
            limiter: Limiter::new(fs),
            // Widening only has meaning for a stereo pair.
            width: if channels == 2 {
                1.0 + (s.surround / MAX_EFFECT) * 1.2
            } else {
                1.0
            },
            // The user's preamp, plus whatever headroom the boosts need.
            preamp: 10f32.powf((s.preamp_db + s.headroom_db()) / 20.0),
            rotation: if channels == 2 { s.rotation / MAX_EFFECT } else { 0.0 },
            phase: 0.0,
            // One trip around the head every eight seconds.
            phase_step: std::f32::consts::TAU / (8.0 * fs.max(1.0)),
            channels,
            bypass,
        }
    }

    pub fn is_bypassed(&self) -> bool {
        self.bypass
    }

    /// Filter a block of interleaved samples in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        if self.bypass {
            return;
        }
        let ch = self.channels;

        for frame in samples.chunks_mut(ch) {
            // 1. preamp, EQ bands and shelves, per channel
            for (c, x) in frame.iter_mut().enumerate() {
                let mut v = *x * self.preamp;
                for section in &mut self.sections[c] {
                    v = section.process(v);
                }
                *x = v;
            }

            // 2. dynamic boost, one gain across the frame so the image holds
            if let Some(comp) = &mut self.compressor {
                let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
                let gain = comp.gain_for(peak);
                for x in frame.iter_mut() {
                    *x *= gain;
                }
            }

            // 3. ambience, per channel
            for (c, x) in frame.iter_mut().enumerate() {
                if let Some(room) = self.ambience.get_mut(c) {
                    *x = room.process(*x);
                }
            }

            // 4. stereo widening, via mid/side
            //
            // Keyed on the frame rather than on the channel count: a block
            // whose length is not a whole number of frames leaves a short one
            // at the end, and reaching for the right channel of a frame that
            // has only a left one would abort the process from inside the
            // audio callback. Everything above this point is per-channel and
            // already copes; only the pair does not.
            if frame.len() == 2 && (self.width - 1.0).abs() > 1e-6 {
                let (l, r) = (frame[0], frame[1]);
                let mid = (l + r) * 0.5;
                let side = (l - r) * 0.5 * self.width;
                frame[0] = mid + side;
                frame[1] = mid - side;
            }

            // 4b. 8D: pan the centre of the mix around the head with an
            //     equal-power law, keeping the side signal where it was.
            if frame.len() == 2 && self.rotation > 0.0 {
                let (l, r) = (frame[0], frame[1]);
                let mid = (l + r) * 0.5;
                let side = (l - r) * 0.5;
                let pan = self.rotation * self.phase.sin();
                let a = (pan + 1.0) * std::f32::consts::FRAC_PI_4;
                let s2 = std::f32::consts::SQRT_2;
                frame[0] = mid * a.cos() * s2 + side;
                frame[1] = mid * a.sin() * s2 - side;
                self.phase += self.phase_step;
                if self.phase > std::f32::consts::TAU {
                    self.phase -= std::f32::consts::TAU;
                }
            }

            // 5. Anything above can overshoot. Duck it smoothly rather than
            //    clipping, which is audible as harsh distortion.
            for x in frame.iter_mut() {
                if !x.is_finite() {
                    *x = 0.0;
                }
            }
            let peak = frame.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            let gain = self.limiter.gain_for(peak);
            for x in frame.iter_mut() {
                *x = soft_clip(*x * gain);
            }
        }
    }

    /// Forget all state, so a restart doesn't ring with stale audio.
    pub fn reset(&mut self) {
        for ch in &mut self.sections {
            for s in ch {
                s.reset();
            }
        }
        for a in &mut self.ambience {
            a.reset();
        }
        if let Some(c) = &mut self.compressor {
            c.reset();
        }
        self.limiter.reset();
    }
}

/// The chain was an equaliser before it grew effects; the old name still works.
pub type Equalizer = Processor;

#[cfg(test)]
#[path = "dsp_tests.rs"]
mod tests;
