//! Tests for the equaliser.
//!
//! Filters are measured, not eyeballed: each test drives a sine wave through
//! and compares its level against the same wave unfiltered.

use super::*;

const FS: u32 = 48_000;

/// RMS level of a block, in dBFS.
fn rms_db(samples: &[f32]) -> f32 {
    let sum: f64 = samples.iter().map(|s| (*s as f64) * (*s as f64)).sum();
    let rms = (sum / samples.len() as f64).sqrt();
    20.0 * (rms.max(1e-12)).log10() as f32
}

/// A mono sine at `hz`, one second long, at -20 dBFS so boosts have headroom.
fn sine(hz: f32, amp: f32) -> Vec<f32> {
    (0..FS)
        .map(|n| (std::f32::consts::TAU * hz * n as f32 / FS as f32).sin() * amp)
        .collect()
}

/// Level change the EQ applies to a sine at `hz`, in dB.
fn gain_at(settings: &EqSettings, hz: f32) -> f32 {
    let input = sine(hz, 0.1);
    let mut output = input.clone();
    Equalizer::new(settings, FS, 1).process(&mut output);
    // Skip the filter's settling time so the reading is steady state.
    let skip = 4_800;
    rms_db(&output[skip..]) - rms_db(&input[skip..])
}

fn settings(gains: Vec<f32>) -> EqSettings {
    EqSettings {
        enabled: true,
        preamp_db: 0.0,
        gains_db: gains,
        ..Default::default()
    }
}

fn only(band: usize, gain: f32) -> EqSettings {
    let mut g = vec![0.0; BANDS_HZ.len()];
    g[band] = gain;
    settings(g)
}

// ------------------------------------------------------------- pass-through

#[test]
fn a_flat_curve_changes_nothing() {
    let s = settings(vec![0.0; BANDS_HZ.len()]);
    let input = sine(1000.0, 0.25);
    let mut output = input.clone();
    Equalizer::new(&s, FS, 1).process(&mut output);
    assert_eq!(input, output, "a flat EQ must be sample-for-sample identical");
}

#[test]
fn a_flat_curve_bypasses_the_filters_entirely() {
    let s = settings(vec![0.0; BANDS_HZ.len()]);
    assert!(Equalizer::new(&s, FS, 2).is_bypassed());

    // Disabled counts as flat however the sliders are set.
    let mut off = only(4, 9.0);
    off.enabled = false;
    assert!(Equalizer::new(&off, FS, 2).is_bypassed());
}

// ------------------------------------------------------------------- bands

#[test]
fn boosting_a_band_raises_that_frequency() {
    // 1 kHz is band 5. A +8 dB peak should land close to +8 dB at its centre.
    let g = gain_at(&only(5, 8.0), 1000.0);
    assert!(
        (g - 8.0).abs() < 1.0,
        "expected about +8 dB at 1 kHz, measured {g:.2} dB"
    );
}

#[test]
fn cutting_a_band_lowers_that_frequency() {
    let g = gain_at(&only(5, -8.0), 1000.0);
    assert!(
        (g + 8.0).abs() < 1.0,
        "expected about -8 dB at 1 kHz, measured {g:.2} dB"
    );
}

#[test]
fn a_band_leaves_distant_frequencies_alone() {
    // Boosting 1 kHz must not noticeably move 31 Hz or 16 kHz.
    let s = only(5, 12.0);
    for hz in [31.25, 16_000.0] {
        let g = gain_at(&s, hz);
        assert!(
            g.abs() < 1.5,
            "boosting 1 kHz moved {hz} Hz by {g:.2} dB, which is too much"
        );
    }
}

#[test]
fn every_band_affects_its_own_centre_frequency() {
    // Skips the top band: 16 kHz sits close enough to Nyquist that the
    // measurement is dominated by the filter's edge behaviour.
    for (i, hz) in BANDS_HZ.iter().enumerate().take(BANDS_HZ.len() - 1) {
        let g = gain_at(&only(i, 6.0), *hz);
        assert!(
            g > 3.0,
            "band {i} at {hz} Hz barely moved: {g:.2} dB for a +6 dB setting"
        );
    }
}

#[test]
fn adjacent_bands_add_up() {
    let mut g = vec![0.0; BANDS_HZ.len()];
    g[4] = 6.0; // 500 Hz
    g[5] = 6.0; // 1 kHz
    let both = gain_at(&settings(g), 1000.0);
    let one = gain_at(&only(5, 6.0), 1000.0);
    assert!(
        both > one,
        "two overlapping boosts should exceed one: {both:.2} vs {one:.2} dB"
    );
}

// ------------------------------------------------------------------ preamp

#[test]
fn the_preamp_scales_everything_evenly() {
    let s = EqSettings {
        enabled: true,
        preamp_db: -6.0,
        gains_db: vec![0.0; BANDS_HZ.len()],
        ..Default::default()
    };
    for hz in [100.0, 1000.0, 5000.0] {
        let g = gain_at(&s, hz);
        assert!(
            (g + 6.0).abs() < 0.5,
            "preamp should be flat at {hz} Hz, measured {g:.2} dB"
        );
    }
}

// ---------------------------------------------------------------- channels

#[test]
fn channels_are_filtered_independently() {
    // Left carries a tone, right is silent. Right must stay silent: if the
    // filters shared state, energy would bleed across.
    let tone = sine(1000.0, 0.3);
    let mut interleaved = Vec::with_capacity(tone.len() * 2);
    for s in &tone {
        interleaved.push(*s);
        interleaved.push(0.0);
    }

    Equalizer::new(&only(5, 10.0), FS, 2).process(&mut interleaved);

    let right: Vec<f32> = interleaved.iter().skip(1).step_by(2).copied().collect();
    assert!(
        right.iter().all(|s| s.abs() < 1e-6),
        "a silent channel must stay silent"
    );
    let left: Vec<f32> = interleaved.iter().step_by(2).copied().collect();
    assert!(left.iter().any(|s| s.abs() > 0.01), "the tone should survive");
}

// ------------------------------------------------------------- robustness

#[test]
fn output_never_leaves_full_scale() {
    // Loud input plus a big boost would overshoot; it must clip, not wrap.
    let mut loud = sine(1000.0, 0.99);
    Equalizer::new(&only(5, 12.0), FS, 1).process(&mut loud);
    assert!(
        loud.iter().all(|s| (-1.0..=1.0).contains(s)),
        "samples escaped full scale"
    );
    assert!(loud.iter().all(|s| s.is_finite()), "non-finite sample");
}

#[test]
fn nonsense_settings_are_clamped_rather_than_trusted() {
    let wild = EqSettings {
        enabled: true,
        preamp_db: f32::NAN,
        gains_db: vec![1e9, f32::INFINITY, -1e9],
        ..Default::default()
    };
    let s = wild.sanitised();
    assert_eq!(s.gains_db.len(), BANDS_HZ.len(), "must pad to every band");
    assert!(s.preamp_db.abs() < 0.01, "NaN preamp should become zero");
    assert!(s.gains_db.iter().all(|g| g.abs() <= MAX_GAIN_DB));

    let mut audio = sine(1000.0, 0.5);
    Equalizer::new(&wild, FS, 1).process(&mut audio);
    assert!(audio.iter().all(|s| s.is_finite()), "produced non-finite audio");
}

#[test]
fn a_band_above_nyquist_is_ignored_not_unstable() {
    // 16 kHz has nowhere to sit at 22.05 kHz sample rate on some devices; the
    // section must degrade to a pass-through instead of blowing up.
    let mut audio = sine(1000.0, 0.4);
    let before = audio.clone();
    Equalizer::new(&only(9, 12.0), 22_050, 1).process(&mut audio);
    assert!(audio.iter().all(|s| s.is_finite()));
    assert!(
        rms_db(&audio[4800..]) - rms_db(&before[4800..]) < 6.0,
        "a near-Nyquist band should not run away"
    );
}

#[test]
fn resetting_clears_filter_memory() {
    let mut eq = Equalizer::new(&only(5, 10.0), FS, 1);
    let mut first = sine(1000.0, 0.3);
    eq.process(&mut first);

    eq.reset();
    let mut a = sine(1000.0, 0.3);
    eq.process(&mut a);

    let mut fresh = Equalizer::new(&only(5, 10.0), FS, 1);
    let mut b = sine(1000.0, 0.3);
    fresh.process(&mut b);

    // After a reset the filter must behave exactly like a new one.
    assert_eq!(a, b, "reset did not fully clear filter state");
}

// =========================================================== voicing effects

fn fx(f: impl Fn(&mut EqSettings)) -> EqSettings {
    let mut s = settings(vec![0.0; BANDS_HZ.len()]);
    f(&mut s);
    s
}

// ------------------------------------------------------------- bass boost

#[test]
fn bass_boost_lifts_the_low_end() {
    let s = fx(|s| s.bass_boost = 8.0);
    let low = gain_at(&s, 60.0);
    assert!(low > 3.0, "60 Hz should rise clearly, measured {low:.2} dB");
}

#[test]
fn bass_boost_leaves_the_top_end_alone() {
    let s = fx(|s| s.bass_boost = 10.0);
    let high = gain_at(&s, 8000.0);
    assert!(
        high.abs() < 1.5,
        "8 kHz should be untouched by a bass shelf, measured {high:.2} dB"
    );
}

// ---------------------------------------------------------------- clarity

#[test]
fn clarity_lifts_the_top_end() {
    let s = fx(|s| s.clarity = 8.0);
    let high = gain_at(&s, 8000.0);
    assert!(high > 3.0, "8 kHz should rise, measured {high:.2} dB");
}

#[test]
fn clarity_leaves_the_bass_alone() {
    let s = fx(|s| s.clarity = 10.0);
    let low = gain_at(&s, 60.0);
    assert!(
        low.abs() < 1.5,
        "60 Hz should be untouched by a presence shelf, measured {low:.2} dB"
    );
}

// --------------------------------------------------------------- surround

/// Split interleaved stereo into mid and side energy.
fn mid_side_energy(stereo: &[f32]) -> (f32, f32) {
    let mut mid = 0.0f64;
    let mut side = 0.0f64;
    for f in stereo.chunks(2) {
        let m = ((f[0] + f[1]) * 0.5) as f64;
        let s = ((f[0] - f[1]) * 0.5) as f64;
        mid += m * m;
        side += s * s;
    }
    (mid as f32, side as f32)
}

/// Stereo where the two channels differ, so there is a side signal to widen.
fn stereo_pair() -> Vec<f32> {
    let l = sine(440.0, 0.2);
    let r = sine(660.0, 0.2);
    l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect()
}

#[test]
fn surround_widens_the_stereo_image() {
    let input = stereo_pair();
    let (mid_in, side_in) = mid_side_energy(&input);

    let mut out = input.clone();
    Processor::new(&fx(|s| s.surround = 10.0), FS, 2).process(&mut out);
    let (mid_out, side_out) = mid_side_energy(&out);

    // Widening means more side relative to mid.
    let before = side_in / mid_in;
    let after = side_out / mid_out;
    assert!(
        after > before * 1.2,
        "side/mid should grow: {before:.3} -> {after:.3}"
    );
}

#[test]
fn surround_leaves_mono_material_mono() {
    // Both channels identical means no side signal at all, and scaling zero
    // must stay zero rather than inventing width.
    let tone = sine(440.0, 0.3);
    let mut out: Vec<f32> = tone.iter().flat_map(|s| [*s, *s]).collect();
    Processor::new(&fx(|s| s.surround = 10.0), FS, 2).process(&mut out);

    for f in out.chunks(2) {
        assert!(
            (f[0] - f[1]).abs() < 1e-6,
            "a mono source must stay mono, got {} vs {}",
            f[0],
            f[1]
        );
    }
}

#[test]
fn surround_is_ignored_when_there_is_no_stereo_pair() {
    // Nothing to widen on a mono device; it must not corrupt the audio.
    let mut out = sine(440.0, 0.3);
    let before = out.clone();
    Processor::new(&fx(|s| s.surround = 10.0), FS, 1).process(&mut out);
    assert_eq!(before, out, "mono output should be untouched by surround");
}

// ---------------------------------------------------------- dynamic boost

#[test]
fn dynamic_boost_lifts_quiet_material() {
    let quiet = sine(1000.0, 0.02); // about -34 dBFS
    let mut out = quiet.clone();
    Processor::new(&fx(|s| s.dynamic_boost = 10.0), FS, 1).process(&mut out);

    let lift = rms_db(&out[4800..]) - rms_db(&quiet[4800..]);
    assert!(lift > 2.0, "quiet audio should come up, measured {lift:.2} dB");
}

#[test]
fn dynamic_boost_narrows_the_gap_between_loud_and_quiet() {
    // The point of compression: the two should end up closer together.
    let loud = sine(1000.0, 0.7);
    let quiet = sine(1000.0, 0.05);

    let mut lo = loud.clone();
    let mut qo = quiet.clone();
    Processor::new(&fx(|s| s.dynamic_boost = 10.0), FS, 1).process(&mut lo);
    Processor::new(&fx(|s| s.dynamic_boost = 10.0), FS, 1).process(&mut qo);

    let before = rms_db(&loud[4800..]) - rms_db(&quiet[4800..]);
    let after = rms_db(&lo[4800..]) - rms_db(&qo[4800..]);
    assert!(
        after < before,
        "dynamic range should shrink: {before:.1} dB -> {after:.1} dB"
    );
}

#[test]
fn dynamic_boost_does_not_overshoot_full_scale() {
    let mut loud = sine(1000.0, 0.95);
    Processor::new(&fx(|s| s.dynamic_boost = 10.0), FS, 1).process(&mut loud);
    assert!(loud.iter().all(|s| (-1.0..=1.0).contains(s)));
    assert!(loud.iter().all(|s| s.is_finite()));
}

// --------------------------------------------------------------- ambience

#[test]
fn ambience_keeps_sounding_after_the_input_stops() {
    // A room has a tail: feed a burst, then silence, and there should still be
    // energy coming out.
    let mut audio = sine(1000.0, 0.4);
    audio.extend(std::iter::repeat_n(0.0, FS as usize / 2));

    let mut out = audio.clone();
    Processor::new(&fx(|s| s.ambience = 10.0), FS, 1).process(&mut out);

    let tail = &out[FS as usize + 2_000..];
    let energy = rms_db(tail);
    assert!(
        energy > -70.0,
        "expected a decaying tail, measured {energy:.1} dBFS"
    );
}

#[test]
fn ambience_decays_rather_than_building_up() {
    // Feedback below one: the tail must fall, not run away.
    let mut audio = sine(1000.0, 0.4);
    audio.extend(std::iter::repeat_n(0.0, FS as usize));
    let mut out = audio.clone();
    Processor::new(&fx(|s| s.ambience = 10.0), FS, 1).process(&mut out);

    let start = rms_db(&out[FS as usize + 1_000..FS as usize + 6_000]);
    let later = rms_db(&out[FS as usize + 30_000..FS as usize + 35_000]);
    assert!(
        later < start,
        "tail should decay: {start:.1} dB -> {later:.1} dB"
    );
    assert!(out.iter().all(|s| s.is_finite()));
}

#[test]
fn zero_ambience_costs_nothing() {
    // The chain is active because of another effect, so this proves ambience
    // itself is absent rather than the whole processor being bypassed.
    let mut out = sine(1000.0, 0.3);
    let mut s = fx(|s| s.ambience = 0.0);
    s.preamp_db = -3.0;
    let mut expected = out.clone();
    let gain = 10f32.powf(-3.0 / 20.0);
    for v in &mut expected {
        *v *= gain;
    }
    Processor::new(&s, FS, 1).process(&mut out);
    for (a, b) in out.iter().zip(&expected) {
        assert!((a - b).abs() < 1e-6, "ambience at zero altered the signal");
    }
}

// ------------------------------------------------------------ interactions

#[test]
fn effects_at_zero_leave_a_flat_chain_bypassed() {
    let s = fx(|_| {});
    assert!(Processor::new(&s, FS, 2).is_bypassed());
}

#[test]
fn any_single_effect_takes_the_chain_out_of_bypass() {
    for (name, set) in [
        ("clarity", fx(|s| s.clarity = 1.0)),
        ("ambience", fx(|s| s.ambience = 1.0)),
        ("surround", fx(|s| s.surround = 1.0)),
        ("dynamic_boost", fx(|s| s.dynamic_boost = 1.0)),
        ("bass_boost", fx(|s| s.bass_boost = 1.0)),
    ] {
        assert!(
            !Processor::new(&set, FS, 2).is_bypassed(),
            "{name} should engage the chain"
        );
    }
}

#[test]
fn everything_at_once_stays_finite_and_bounded() {
    let s = fx(|s| {
        s.clarity = 10.0;
        s.ambience = 10.0;
        s.surround = 10.0;
        s.dynamic_boost = 10.0;
        s.bass_boost = 10.0;
        s.preamp_db = 12.0;
    });
    let mut out: Vec<f32> = sine(200.0, 0.9).iter().flat_map(|v| [*v, *v * 0.7]).collect();
    Processor::new(&s, FS, 2).process(&mut out);
    assert!(out.iter().all(|v| v.is_finite()), "produced non-finite audio");
    assert!(
        out.iter().all(|v| (-1.0..=1.0).contains(v)),
        "escaped full scale"
    );
}

#[test]
fn effect_amounts_are_clamped() {
    let wild = fx(|s| {
        s.bass_boost = 1e6;
        s.clarity = -5.0;
        s.ambience = f32::NAN;
    });
    let s = wild.sanitised();
    assert!(s.bass_boost <= MAX_EFFECT);
    assert!(s.clarity >= 0.0);
    assert!(s.ambience.abs() < 0.01, "NaN should become zero");
}
