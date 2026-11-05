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
        // Off here so these tests measure the filter itself, not the filter
        // plus the headroom trim. The trim has its own tests.
        auto_headroom: false,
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

// ============================================================== distortion
//
// These exist because the first version of the reverb ran ~40% past full
// scale and the chain hard-clipped it, which is audible as harsh cracking.
// Level and clipping were never asserted, so nothing failed.

/// Energy at one frequency, via the Goertzel algorithm. Enough to compare a
/// fundamental against its harmonics without pulling in an FFT.
fn energy_at(samples: &[f32], hz: f32) -> f32 {
    let k = std::f32::consts::TAU * hz / FS as f32;
    let coeff = 2.0 * k.cos();
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for x in samples {
        let s0 = x + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0).sqrt()
}

/// Harmonic distortion of a processed sine, as a share of the fundamental.
fn distortion(settings: &EqSettings, hz: f32, amp: f32) -> f32 {
    let mut audio = sine(hz, amp);
    Processor::new(settings, FS, 1).process(&mut audio);
    // Skip the settling time so the reverb tail and filter transients are not
    // mistaken for distortion.
    let tail = &audio[FS as usize / 2..];
    let fundamental = energy_at(tail, hz);
    let harmonics =
        energy_at(tail, hz * 2.0) + energy_at(tail, hz * 3.0) + energy_at(tail, hz * 5.0);
    harmonics / fundamental.max(1e-9)
}

fn count_clipped(samples: &[f32]) -> usize {
    samples.iter().filter(|s| s.abs() >= 0.9999).count()
}

#[test]
fn ambience_does_not_raise_the_output_level() {
    // A comb's steady-state gain is 1/(1 - feedback). Without normalising
    // that away, the reverb alone multiplied the signal several times over.
    let input = sine(500.0, 0.5);
    let mut out = input.clone();
    Processor::new(&fx(|s| s.ambience = 10.0), FS, 1).process(&mut out);

    let peak_in = input.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let peak_out = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        peak_out < peak_in * 1.3,
        "ambience should not inflate the level: {peak_in:.3} -> {peak_out:.3}"
    );
}

#[test]
fn a_loud_signal_is_not_hard_clipped() {
    // Hard clipping shows up as samples pinned at exactly full scale. The
    // limiter should duck the gain instead, leaving none.
    let mut out = sine(200.0, 0.85);
    Processor::new(&fx(|s| s.ambience = 10.0), FS, 1).process(&mut out);
    assert_eq!(
        count_clipped(&out),
        0,
        "output is being clipped rather than limited"
    );
}

#[test]
fn everything_at_maximum_still_does_not_clip() {
    let s = fx(|s| {
        s.clarity = 10.0;
        s.ambience = 10.0;
        s.surround = 10.0;
        s.dynamic_boost = 10.0;
        s.bass_boost = 10.0;
    });
    let mut out: Vec<f32> = sine(300.0, 0.8).iter().flat_map(|v| [*v, *v * 0.8]).collect();
    Processor::new(&s, FS, 2).process(&mut out);

    assert_eq!(count_clipped(&out), 0, "every effect at once clips the output");
    assert!(out.iter().all(|v| v.is_finite()));
}

#[test]
fn the_eq_stays_clean_on_a_loud_signal() {
    // A pure sine through a boosted band should come out a pure sine. Any
    // meaningful harmonic content means the chain is distorting it.
    //
    // Headroom on, as it is in the app: that is what gives the boost somewhere
    // to go on material this loud.
    let mut s = only(4, 10.0);
    s.auto_headroom = true;
    let thd = distortion(&s, 500.0, 0.8);
    assert!(
        thd < 0.02,
        "EQ is distorting a loud sine: harmonics are {:.1}% of the fundamental",
        thd * 100.0
    );
}

#[test]
fn a_quiet_signal_passes_through_the_limiter_untouched() {
    // Nothing near full scale, so the limiter must not be reducing gain and
    // colouring quiet material.
    let input = sine(1000.0, 0.2);
    let mut out = input.clone();
    let mut s = fx(|_| {});
    s.preamp_db = 0.0;
    s.gains_db[5] = 0.0;
    s.bass_boost = 0.0;
    s.clarity = 0.1; // engage the chain without changing much
    Processor::new(&s, FS, 1).process(&mut out);

    let peak_in = input.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let peak_out = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        peak_out > peak_in * 0.9,
        "the limiter is pulling down audio that never approached full scale"
    );
}

#[test]
fn auto_headroom_makes_room_for_the_biggest_boost() {
    let mut s = only(4, 9.0);
    s.auto_headroom = true;
    // A +9 dB band means the chain is pulled down by 9 dB first, so the
    // boosted band lands back at roughly the original level.
    assert!((s.headroom_db() + 9.0).abs() < 0.01, "got {}", s.headroom_db());

    let at_band = gain_at(&s, 500.0);
    assert!(
        at_band.abs() < 1.5,
        "the boosted band should end up near unity, measured {at_band:.2} dB"
    );

    // Everything else drops instead — a boost changes tone, not level.
    let elsewhere = gain_at(&s, 4000.0);
    assert!(
        elsewhere < -5.0,
        "untouched frequencies should sit below the boost, measured {elsewhere:.2} dB"
    );
}

#[test]
fn cuts_alone_need_no_headroom() {
    // Nothing is boosted, so there is nothing to make room for.
    let mut s = only(4, -9.0);
    s.auto_headroom = true;
    assert!(s.headroom_db().abs() < 0.01, "cuts should not trim the level");
}

// The complaint that produced these: turning an effect up made everything
// quieter, because headroom was being applied to the effect shelves too.

/// Effect settings with the app's real defaults, headroom included.
fn fx_live(f: impl Fn(&mut EqSettings)) -> EqSettings {
    let mut s = EqSettings {
        enabled: true,
        ..Default::default()
    };
    f(&mut s);
    assert!(s.auto_headroom, "these test the shipping configuration");
    s
}

#[test]
fn bass_boost_adds_bass_rather_than_lowering_everything_else() {
    let s = fx_live(|s| s.bass_boost = 10.0);
    let low = gain_at(&s, 60.0);
    let mid = gain_at(&s, 1000.0);

    assert!(low > 3.0, "60 Hz should actually rise, measured {low:.2} dB");
    assert!(
        mid > -1.5,
        "the rest of the spectrum should stay put, measured {mid:.2} dB"
    );
}

#[test]
fn clarity_adds_treble_rather_than_lowering_everything_else() {
    let s = fx_live(|s| s.clarity = 10.0);
    let high = gain_at(&s, 8000.0);
    let mid = gain_at(&s, 300.0);

    assert!(high > 3.0, "8 kHz should actually rise, measured {high:.2} dB");
    assert!(
        mid > -1.5,
        "the rest of the spectrum should stay put, measured {mid:.2} dB"
    );
}

#[test]
fn dynamic_boost_makes_quiet_material_louder_in_the_shipping_config() {
    let s = fx_live(|s| s.dynamic_boost = 10.0);
    let quiet = sine(1000.0, 0.03);
    let mut out = quiet.clone();
    Processor::new(&s, FS, 1).process(&mut out);

    let lift = rms_db(&out[4800..]) - rms_db(&quiet[4800..]);
    assert!(lift > 2.0, "expected a lift, measured {lift:.2} dB");
}

#[test]
fn ambience_is_audible_in_the_shipping_config() {
    // Normalising the combs must not have made the effect inaudible.
    let s = fx_live(|s| s.ambience = 10.0);
    let mut audio = sine(1000.0, 0.3);
    audio.extend(std::iter::repeat_n(0.0, FS as usize / 2));
    let mut out = audio.clone();
    Processor::new(&s, FS, 1).process(&mut out);

    let tail = rms_db(&out[FS as usize + 2_000..]);
    assert!(tail > -70.0, "no audible tail, measured {tail:.1} dBFS");
}

#[test]
fn manual_bands_still_get_their_headroom() {
    // The trim belongs here and must not have been lost.
    let mut s = EqSettings {
        enabled: true,
        ..Default::default()
    };
    s.gains_db[5] = 9.0;
    assert!((s.headroom_db() + 9.0).abs() < 0.01, "got {}", s.headroom_db());
}

// Turning a control up must not turn the sound down. Each of these failed at
// some point: headroom was applied to the effect shelves, the compressor's
// make-up did not match its own gain reduction, and the ambience crossfade
// was linear so the dry signal dropped in proportion to the wet.

/// Level change for a steady tone at a realistic listening level.
fn level_change(s: &EqSettings, hz: f32, amp: f32) -> f32 {
    let input = sine(hz, amp);
    let mut out = input.clone();
    Processor::new(s, FS, 1).process(&mut out);
    rms_db(&out[8_000..]) - rms_db(&input[8_000..])
}

#[test]
fn dynamic_boost_does_not_make_loud_material_quieter() {
    // Compression without matching make-up reads as "the control lowers the
    // volume", which is not what it says on the slider.
    let s = fx_live(|s| s.dynamic_boost = 10.0);
    let loud = level_change(&s, 1000.0, 0.6);
    assert!(
        loud > -3.0,
        "loud material dropped {loud:.1} dB with dynamic boost at maximum"
    );

    let quiet = level_change(&s, 1000.0, 0.03);
    assert!(
        quiet > 4.0,
        "quiet material should rise clearly, measured {quiet:+.1} dB"
    );
}

#[test]
fn ambience_costs_almost_no_level() {
    // Some drop is inherent to any wet/dry mix; a lot means the crossfade is
    // wrong.
    let s = fx_live(|s| s.ambience = 10.0);
    let change = level_change(&s, 1000.0, 0.3);
    assert!(
        change > -3.0,
        "ambience cost {change:.1} dB, which is audible as a volume drop"
    );
}

#[test]
fn no_effect_at_maximum_lowers_the_volume_much() {
    // A blanket guard: whatever else changes, turning any single control to
    // maximum must not quietly duck the signal.
    for (name, s) in [
        ("clarity", fx_live(|s| s.clarity = 10.0)),
        ("ambience", fx_live(|s| s.ambience = 10.0)),
        ("surround", fx_live(|s| s.surround = 10.0)),
        ("dynamic_boost", fx_live(|s| s.dynamic_boost = 10.0)),
        ("bass_boost", fx_live(|s| s.bass_boost = 10.0)),
    ] {
        let change = level_change(&s, 1000.0, 0.3);
        assert!(
            change > -3.0,
            "{name} at 10 dropped a 1 kHz tone by {change:.1} dB"
        );
    }
}

#[test]
fn surround_needs_a_stereo_difference_to_work_on() {
    // Not a defect, but the reason it can feel dead: centred material has no
    // side signal, so there is nothing to widen. Worth asserting so the
    // behaviour is understood rather than rediscovered.
    let tone = sine(440.0, 0.3);
    let mut centred: Vec<f32> = tone.iter().flat_map(|s| [*s, *s]).collect();
    Processor::new(&fx_live(|s| s.surround = 10.0), FS, 2).process(&mut centred);
    assert!(
        centred.chunks(2).all(|f| (f[0] - f[1]).abs() < 1e-6),
        "centred content cannot be widened"
    );

    // Give it a real stereo difference and it does work.
    let other = sine(660.0, 0.3);
    let stereo: Vec<f32> = tone.iter().zip(&other).flat_map(|(a, b)| [*a, *b]).collect();
    let mut wide = stereo.clone();
    Processor::new(&fx_live(|s| s.surround = 10.0), FS, 2).process(&mut wide);
    let spread = |v: &[f32]| v.chunks(2).map(|f| (f[0] - f[1]).abs()).fold(0.0f32, f32::max);
    assert!(
        spread(&wide) > spread(&stereo) * 1.2,
        "true stereo should widen"
    );
}

// ------------------------------------------------------------- response curve

#[test]
fn the_drawn_curve_matches_what_the_filters_do() {
    // The curve is only worth showing if it agrees with the audio. Compare
    // the analytic response against a measured sine at the same frequency.
    let mut s = only(5, 8.0);
    s.auto_headroom = false;

    // Includes the low end, where an f32 magnitude formula loses precision
    // badly enough to draw a visibly jagged curve.
    for hz in [31.25f32, 62.5, 125.0, 500.0, 1000.0, 4000.0] {
        let drawn = s.response_db(FS, &[hz])[0];
        let measured = gain_at(&s, hz);
        assert!(
            (drawn - measured).abs() < 1.0,
            "at {hz} Hz the curve says {drawn:+.2} dB but the filter does {measured:+.2} dB"
        );
    }
}

#[test]
fn the_curve_includes_headroom_and_preamp() {
    // What is drawn has to account for the trim, or a boosted band would look
    // like a lift when it actually leaves the level alone.
    let mut s = only(5, 9.0);
    s.auto_headroom = true;
    let at_band = s.response_db(FS, &[1000.0])[0];
    assert!(
        at_band.abs() < 1.5,
        "with headroom the boosted band should sit near unity, curve says {at_band:+.2} dB"
    );

    let elsewhere = s.response_db(FS, &[60.0])[0];
    assert!(
        elsewhere < -5.0,
        "untouched frequencies should sit below it, curve says {elsewhere:+.2} dB"
    );
}

#[test]
fn a_flat_chain_draws_a_flat_line() {
    let s = settings(vec![0.0; BANDS_HZ.len()]);
    for db in s.response_db(FS, &[31.25, 200.0, 1000.0, 9000.0]) {
        assert!(db.abs() < 0.01, "flat should be flat, got {db:+.3} dB");
    }
}

#[test]
fn the_response_is_finite_everywhere_including_the_edges() {
    let s = fx_live(|s| {
        s.bass_boost = 10.0;
        s.clarity = 10.0;
    });
    let freqs = [1.0f32, 20.0, 1000.0, 20_000.0, 24_000.0, 48_000.0];
    for (hz, db) in freqs.iter().zip(s.response_db(FS, &freqs)) {
        assert!(db.is_finite(), "response at {hz} Hz was {db}");
    }
}

#[test]
fn a_block_that_ends_mid_frame_does_not_bring_the_process_down() {
    // Every sane driver hands over whole frames, so this never happens on a
    // machine that is working. It is here because of what it costs when it
    // does: this runs on the audio callback, the release profile aborts on
    // panic, and an out-of-range index would take the whole app out rather
    // than glitching one block of audio.
    let mut p = Processor::new(&wide(), 48_000, 2);
    let mut odd = vec![0.25f32; 9]; // four stereo frames and a stray sample
    p.process(&mut odd);
    assert!(odd.iter().all(|s| s.is_finite()));
}

/// Settings that switch on every stage of the chain, widening included.
fn wide() -> EqSettings {
    EqSettings {
        enabled: true,
        preamp_db: 2.0,
        gains_db: vec![3.0; BANDS_HZ.len()],
        clarity: 5.0,
        ambience: 4.0,
        surround: 8.0,
        dynamic_boost: 6.0,
        bass_boost: 5.0,
        rotation: 0.0,
        auto_headroom: true,
    }
}
