//! Tests for the per-target playback engine.

use super::Player;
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
    Player::new(cons, src_ch, out_ch, src_rate, out_rate, 1.0, target_fill)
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

    let mut p = Player::new(cons, 2, 2, 48_000, 48_000, 0.25, 8);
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
