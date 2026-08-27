//! Tests for the per-target playback engine.

use super::{Controls, Player};
use ringbuf::HeapRb;
use ringbuf::traits::{Producer, Split};

/// Build a player fed by a ring buffer pre-filled with `frames`.
fn player_with(
    src_ch: usize,
    out_ch: usize,
    src_rate: u32,
    out_rate: u32,
    target_fill: usize,
    frames: &[Vec<f32>],
) -> Player {
    let rb = HeapRb::<f32>::new(frames.len().max(1) * src_ch + src_ch);
    let (mut prod, cons) = rb.split();
    for f in frames {
        assert_eq!(f.len(), src_ch);
        prod.push_slice(f);
    }
    // Leak the producer so the buffer keeps the data we pushed.
    std::mem::forget(prod);
    Player::new(
        cons,
        src_ch,
        out_ch,
        src_rate,
        out_rate,
        std::sync::Arc::new(Controls::new(1.0)),
        target_fill,
    )
}

fn ramp(n: usize, ch: usize) -> Vec<Vec<f32>> {
    (0..n)
        .map(|i| (0..ch).map(|c| i as f32 + c as f32 * 1000.0).collect())
        .collect()
}

#[test]
fn passthrough_at_matching_rate_reproduces_input() {
    let frames = ramp(400, 2);
    // Fill exactly at target so the drift trim is zero and the ratio is 1.0;
    // otherwise passthrough is deliberately, inaudibly off-speed.
    let mut p = player_with(2, 2, 48_000, 48_000, frames.len(), &frames);

    let mut out = vec![0.0f32; 100 * 2];
    p.render(&mut out);

    // At a 1:1 ratio the output must be the input, sample for sample.
    for k in 0..100 {
        assert!(
            (out[k * 2] - k as f32).abs() < 1e-3,
            "frame {k}: got {}, want {k}",
            out[k * 2]
        );
        // Right channel carries the +1000 offset.
        assert!((out[k * 2 + 1] - (k as f32 + 1000.0)).abs() < 1e-3);
    }
    assert_eq!(p.underruns(), 0);
}

#[test]
fn downsampling_consumes_more_source_than_it_emits() {
    let frames = ramp(2000, 2);
    let mut p = player_with(2, 2, 48_000, 44_100, 8, &frames);
    let before = p.fill_frames();

    let out_frames = 441;
    let mut out = vec![0.0f32; out_frames * 2];
    p.render(&mut out);

    let consumed = before - p.fill_frames();
    // 441 output frames at 44.1 kHz should eat ~480 source frames at 48 kHz.
    assert!(
        (consumed as i64 - 480).abs() <= 3,
        "consumed {consumed}, expected ~480"
    );
    assert_eq!(p.underruns(), 0);
}

#[test]
fn upsampling_consumes_less_source_than_it_emits() {
    let frames = ramp(2000, 2);
    let mut p = player_with(2, 2, 44_100, 48_000, 8, &frames);
    let before = p.fill_frames();

    let mut out = vec![0.0f32; 480 * 2];
    p.render(&mut out);

    let consumed = before - p.fill_frames();
    assert!(
        (consumed as i64 - 441).abs() <= 3,
        "consumed {consumed}, expected ~441"
    );
    assert_eq!(p.underruns(), 0);
}

#[test]
fn interpolation_stays_monotonic_on_a_ramp() {
    // A resampled ramp must still be a ramp: no jumps backwards, which is what
    // a broken interpolator or a mishandled fractional position would produce.
    let frames = ramp(2000, 1);
    let mut p = player_with(1, 1, 48_000, 44_100, 8, &frames);

    let mut out = vec![0.0f32; 1000];
    p.render(&mut out);

    for w in out.windows(2) {
        assert!(w[1] >= w[0], "ramp went backwards: {} -> {}", w[0], w[1]);
    }
}

#[test]
fn stereo_downmixes_to_mono_by_averaging() {
    let frames: Vec<Vec<f32>> = (0..200).map(|_| vec![1.0, -1.0]).collect();
    let mut p = player_with(2, 1, 48_000, 48_000, 8, &frames);

    let mut out = vec![0.0f32; 50];
    p.render(&mut out);

    for (i, s) in out.iter().enumerate() {
        assert!(s.abs() < 1e-6, "sample {i} = {s}, expected silence");
    }
}

#[test]
fn mono_source_duplicates_across_output_channels() {
    let frames: Vec<Vec<f32>> = (0..200).map(|i| vec![i as f32]).collect();
    let mut p = player_with(1, 2, 48_000, 48_000, 8, &frames);

    let mut out = vec![0.0f32; 50 * 2];
    p.render(&mut out);

    for k in 0..50 {
        assert_eq!(out[k * 2], out[k * 2 + 1], "channels differ at frame {k}");
    }
}

#[test]
fn surround_source_maps_first_channels_to_a_stereo_device() {
    let frames: Vec<Vec<f32>> = (0..200).map(|_| vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]).collect();
    let mut p = player_with(6, 2, 48_000, 48_000, 8, &frames);

    let mut out = vec![0.0f32; 20 * 2];
    p.render(&mut out);

    for k in 0..20 {
        assert!((out[k * 2] - 1.0).abs() < 1e-6);
        assert!((out[k * 2 + 1] - 2.0).abs() < 1e-6);
    }
}

#[test]
fn gain_scales_the_output() {
    let rb = HeapRb::<f32>::new(512);
    let (mut prod, cons) = rb.split();
    let block: Vec<f32> = (0..200).flat_map(|_| [1.0f32, 1.0]).collect();
    prod.push_slice(&block);
    std::mem::forget(prod);

    let mut p = Player::new(
        cons,
        2,
        2,
        48_000,
        48_000,
        std::sync::Arc::new(Controls::new(0.25)),
        8,
    );
    let mut out = vec![0.0f32; 40 * 2];
    p.render(&mut out);

    for s in &out {
        assert!((s - 0.25).abs() < 1e-6, "got {s}, expected 0.25");
    }
}

#[test]
fn empty_buffer_yields_silence_and_stays_primed() {
    let mut p = player_with(2, 2, 48_000, 48_000, 8, &[]);

    let mut out = vec![1.0f32; 64 * 2];
    p.render(&mut out);

    assert!(out.iter().all(|s| *s == 0.0), "expected silence while priming");
    // Still priming, so this counts as waiting rather than an underrun.
    assert_eq!(p.underruns(), 0);
}

#[test]
fn running_dry_mid_callback_silences_the_rest_and_counts_an_underrun() {
    // Enough to prime and emit a few frames, then nothing.
    let frames = ramp(20, 2);
    let mut p = player_with(2, 2, 48_000, 48_000, 8, &frames);

    let mut out = vec![9.0f32; 200 * 2];
    p.render(&mut out);

    assert_eq!(p.underruns(), 1);
    // Everything after the dry point must be zeroed, never left as stale data.
    let tail = &out[100 * 2..];
    assert!(
        tail.iter().all(|s| *s == 0.0),
        "stale samples left after underrun"
    );
}

#[test]
fn drift_correction_pulls_a_too_full_buffer_back_down() {
    // Buffer far above target: the player should read slightly faster than
    // nominal, consuming more than one source frame per output frame.
    let frames = ramp(20_000, 2);
    let mut p = player_with(2, 2, 48_000, 48_000, 100, &frames);

    let before = p.fill_frames();
    let mut out = vec![0.0f32; 10_000 * 2];
    p.render(&mut out);
    let consumed = before - p.fill_frames();

    assert!(
        consumed > 10_000,
        "expected to consume more than 10000 frames when over-full, got {consumed}"
    );
    // ...but only slightly: the trim is capped at 0.2%.
    assert!(
        consumed <= 10_000 + 10_000 / 400,
        "drift correction overshot: consumed {consumed}"
    );
}

#[test]
fn drift_correction_is_bounded_when_buffer_is_near_target() {
    let frames = ramp(5_000, 2);
    let mut p = player_with(2, 2, 48_000, 48_000, 4_800, &frames);

    let before = p.fill_frames();
    let mut out = vec![0.0f32; 1_000 * 2];
    p.render(&mut out);
    let consumed = before - p.fill_frames();

    assert!(
        (consumed as i64 - 1_000).abs() <= 5,
        "near target the ratio should be ~1.0, consumed {consumed}"
    );
}

// ------------------------------------------------------ per-device controls

/// A player wired to controls we can change mid-flight, fed `frames`.
fn player_with_controls(
    controls: std::sync::Arc<Controls>,
    frames: &[Vec<f32>],
) -> Player {
    let ch = 1;
    let rb = HeapRb::<f32>::new(frames.len().max(1) * ch + ch);
    let (mut prod, cons) = rb.split();
    for f in frames {
        prod.push_slice(f);
    }
    std::mem::forget(prod);
    Player::new(cons, ch, ch, 48_000, 48_000, controls, frames.len())
}

#[test]
fn muting_silences_the_device_without_stopping_it() {
    let controls = std::sync::Arc::new(Controls::new(1.0));
    let frames = ramp(400, 1);
    let mut p = player_with_controls(controls.clone(), &frames);

    controls.set_muted(true);
    let mut out = vec![0.0f32; 64];
    p.render(&mut out);
    assert!(out.iter().all(|s| *s == 0.0), "muted output must be silent");

    // The stream is still consuming, so unmuting resumes immediately rather
    // than having to re-prime.
    controls.set_muted(false);
    let mut out2 = vec![0.0f32; 64];
    p.render(&mut out2);
    assert!(out2.iter().any(|s| *s != 0.0), "unmuting should restore audio");
}

#[test]
fn gain_changes_apply_to_the_next_block() {
    let controls = std::sync::Arc::new(Controls::new(1.0));
    let frames: Vec<Vec<f32>> = (0..400).map(|_| vec![1.0]).collect();
    let mut p = player_with_controls(controls.clone(), &frames);

    let mut full = vec![0.0f32; 32];
    p.render(&mut full);
    assert!((full[8] - 1.0).abs() < 1e-6, "expected unity gain");

    controls.set_gain(0.25);
    let mut quiet = vec![0.0f32; 32];
    p.render(&mut quiet);
    assert!(
        (quiet[8] - 0.25).abs() < 1e-6,
        "expected 0.25 after the change, got {}",
        quiet[8]
    );
}

#[test]
fn gain_is_clamped_to_something_sane() {
    let c = Controls::new(1.0);
    c.set_gain(-3.0);
    assert!(c.gain() >= 0.0, "negative gain would invert the signal");
    c.set_gain(1e9);
    assert!(c.gain() <= 4.0, "runaway gain must be capped");
    c.set_gain(f32::NAN);
    assert!(c.gain().is_finite(), "NaN gain must not reach the audio path");
}

#[test]
fn delay_holds_the_output_back_by_the_requested_frames() {
    let controls = std::sync::Arc::new(Controls::new(1.0));
    // 10 ms at 48 kHz is 480 frames.
    controls.set_delay_ms(10, 48_000);
    assert_eq!(controls.delay_frames(), 480);

    let frames = ramp(2_000, 1);
    let mut p = player_with_controls(controls.clone(), &frames);

    let mut out = vec![0.0f32; 1_000];
    p.render(&mut out);

    // The first 480 frames are the empty delay line, then the ramp appears.
    assert!(
        out[..480].iter().all(|s| *s == 0.0),
        "the delay should start with silence"
    );
    assert!(
        (out[480] - 0.0).abs() < 1e-3,
        "ramp should begin right after the delay, got {}",
        out[480]
    );
    assert!(
        (out[600] - 120.0).abs() < 1e-3,
        "sample 600 should carry ramp value 120, got {}",
        out[600]
    );
}

#[test]
fn zero_delay_passes_straight_through() {
    let controls = std::sync::Arc::new(Controls::new(1.0));
    let frames = ramp(400, 1);
    let mut p = player_with_controls(controls, &frames);

    let mut out = vec![0.0f32; 100];
    p.render(&mut out);
    // Same expectation as a player with no delay line at all.
    for (i, v) in out.iter().enumerate() {
        assert!((v - i as f32).abs() < 1e-3, "frame {i} was {v}");
    }
}

#[test]
fn delay_is_capped_rather_than_overrunning_its_buffer() {
    let c = Controls::new(1.0);
    c.set_delay_ms(10_000, 48_000);
    assert!(
        c.delay_ms(48_000) <= crate::resample::MAX_DELAY_MS,
        "delay must be clamped to the allocated buffer"
    );
}

#[test]
fn changing_the_delay_does_not_replay_stale_audio() {
    let controls = std::sync::Arc::new(Controls::new(1.0));
    let frames: Vec<Vec<f32>> = (0..4_000).map(|_| vec![1.0]).collect();
    let mut p = player_with_controls(controls.clone(), &frames);

    let mut out = vec![0.0f32; 500];
    p.render(&mut out);

    // Introducing a delay mid-stream jumps the read position; the buffer is
    // cleared so nothing from before is heard twice.
    controls.set_delay_ms(5, 48_000);
    let mut out2 = vec![0.0f32; 500];
    p.render(&mut out2);
    assert!(
        out2[..240].iter().all(|s| *s == 0.0),
        "a fresh delay should start silent, not replay old audio"
    );
}

// ----------------------------------------------------- audio queued upstream

/// A mono 1:1 player holding `frames`, wired to controls the test can report
/// an upstream queue through.
///
/// Matching rates mean any departure from one source frame per output frame
/// came from the drift correction and nothing else, so what is consumed reads
/// directly as what the ratio did.
fn player_steered_by(
    controls: std::sync::Arc<Controls>,
    target_fill: usize,
    frames: &[Vec<f32>],
) -> Player {
    let rb = HeapRb::<f32>::new(frames.len() + 1);
    let (mut prod, cons) = rb.split();
    for f in frames {
        prod.push_slice(f);
    }
    std::mem::forget(prod);
    Player::new(cons, 1, 1, 48_000, 48_000, controls, target_fill)
}

/// Source frames eaten by rendering `out_frames` output frames.
fn consumed_rendering(p: &mut Player, out_frames: usize) -> i64 {
    let before = p.fill_frames();
    let mut out = vec![0.0f32; out_frames];
    p.render(&mut out);
    assert_eq!(p.underruns(), 0, "the ring was meant to outlast the block");
    (before - p.fill_frames()) as i64
}

#[test]
fn audio_queued_upstream_makes_the_player_read_faster() {
    // The ring is exactly on target, so with nothing reported upstream the
    // ratio would be nominal. Fifty frames waiting in front of it is the
    // surplus that clock drift builds up, and it has to be drunk down here:
    // 50 frames at a trim gain of 0.00002 is 0.1%, or twenty extra frames
    // across a twenty-thousand-frame block.
    let frames = ramp(30_000, 1);
    let controls = std::sync::Arc::new(Controls::new(1.0));
    controls.set_extra_buffered(50);
    // The ring starts on its target, so nothing but the upstream report can
    // move the ratio.
    let mut p = player_steered_by(controls, frames.len(), &frames);

    let consumed = consumed_rendering(&mut p, 20_000);
    assert!(
        (consumed - 20_021).abs() <= 3,
        "expected ~20021 frames consumed for a 0.1% trim, got {consumed}"
    );
}

#[test]
fn a_device_with_nothing_upstream_is_steered_exactly_as_before() {
    // The regression that matters: a locally mirrored device has no queue in
    // front of its ring, so reporting zero must be indistinguishable from
    // never reporting at all, and both must leave the ratio nominal.
    let frames = ramp(30_000, 1);

    let untouched = std::sync::Arc::new(Controls::new(1.0));
    let mut a = player_steered_by(untouched, frames.len(), &frames);
    let silent = consumed_rendering(&mut a, 20_000);

    let zeroed = std::sync::Arc::new(Controls::new(1.0));
    zeroed.set_extra_buffered(0);
    let mut b = player_steered_by(zeroed, frames.len(), &frames);
    let reported = consumed_rendering(&mut b, 20_000);

    assert_eq!(
        silent, reported,
        "reporting zero upstream changed the ratio: {silent} vs {reported}"
    );
    assert!(
        (silent - 20_001).abs() <= 5,
        "on target the ratio should be ~1.0, consumed {silent}"
    );
}

#[test]
fn a_large_upstream_queue_stays_inside_the_drift_clamp() {
    // A second of audio stuck upstream is an enormous error, and the trim is
    // still capped at 0.2%: correction has to stay below the pitch shift a
    // listener would hear, however far behind the receiver has fallen. Getting
    // back in step is the cap's job, slowly, not the resampler's, audibly.
    let frames = ramp(30_000, 1);
    let controls = std::sync::Arc::new(Controls::new(1.0));
    controls.set_extra_buffered(48_000);
    let mut p = player_steered_by(controls, frames.len(), &frames);

    let consumed = consumed_rendering(&mut p, 20_000);
    assert!(consumed > 20_001, "a full queue must read faster, got {consumed}");
    assert!(
        consumed <= 20_000 + 20_000 / 500 + 5,
        "the trim exceeded 0.2% and would be heard: consumed {consumed}"
    );
}

#[test]
fn audio_queued_upstream_does_not_end_priming_early() {
    // Priming waits for the ring, not for the total: frames still upstream
    // cannot feed the interpolator, and starting on the strength of them would
    // underrun on the very first block.
    let controls = std::sync::Arc::new(Controls::new(1.0));
    controls.set_extra_buffered(48_000);
    let mut p = player_steered_by(controls, 4_800, &[]);

    let mut out = vec![1.0f32; 64];
    p.render(&mut out);

    assert!(
        out.iter().all(|s| *s == 0.0),
        "an empty ring must stay silent whatever is queued upstream"
    );
    assert_eq!(p.underruns(), 0);
}

#[test]
fn an_underrun_does_not_replay_stale_audio_through_the_delay_line() {
    // A device held back to line up with a slower one keeps the last few
    // milliseconds of its output in a ring. Running dry stops that ring being
    // written to and stops it being read from, so what is sitting in it is
    // whatever played just before the gap. Resuming without clearing it plays
    // that again — the repeat the jitter buffer refuses to make, made here
    // instead, and after a silence that draws attention to it.
    let controls = std::sync::Arc::new(Controls::new(1.0));
    controls.set_delay_ms(5, 48_000); // 240 frames

    let ch = 1;
    let rb = HeapRb::<f32>::new(4_000);
    let (mut prod, cons) = rb.split();
    let loud = vec![1.0f32; 1_000];
    prod.push_slice(&loud);
    let mut p = Player::new(cons, ch, ch, 48_000, 48_000, controls, 500);

    // Play past priming, then keep asking until the ring runs dry.
    let mut out = vec![0.0f32; 600];
    p.render(&mut out); // primes, then plays
    p.render(&mut out); // runs out part way through
    assert!(p.underruns() > 0, "the player should have run dry");

    // Fresh, quiet audio arrives. Nothing loud is queued any more.
    prod.push_slice(&vec![0.0f32; 2_000]);
    let mut resumed = vec![0.0f32; 600];
    p.render(&mut resumed);

    let loudest = resumed.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        loudest < 0.01,
        "audio from before the underrun was played again at {loudest}"
    );
}
