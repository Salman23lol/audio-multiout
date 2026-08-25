//! Tests for microphone capture.
//!
//! Enumeration is exercised for real: it has to survive a machine with no
//! microphone at all, and that is the case a unit test cannot fake. Opening a
//! device is `#[ignore]`d in the manner of `engine/tests/`, and run with
//! `cargo test -- --ignored`.

use super::{Microphone, input_devices, renderable_frames, ring_capacity};

use std::sync::Arc;

use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapRb};

use crate::resample::{Controls, Player};

/// Build a converter fed by a ring buffer pre-filled with `frames`, in the
/// same shape the capture callback builds one.
fn player_with(
    dev_ch: usize,
    out_ch: usize,
    dev_rate: u32,
    out_rate: u32,
    target_fill: usize,
    frames: &[Vec<f32>],
) -> Player {
    let rb = HeapRb::<f32>::new(frames.len().max(1) * dev_ch + dev_ch);
    let (mut prod, cons) = rb.split();
    for f in frames {
        assert_eq!(f.len(), dev_ch);
        prod.push_slice(f);
    }
    // Leak the producer so the buffer keeps the data we pushed.
    std::mem::forget(prod);
    Player::new(
        cons,
        dev_ch,
        out_ch,
        dev_rate,
        out_rate,
        Arc::new(Controls::new(1.0)),
        target_fill,
    )
}

/// A steady signal, so the interpolator's position cannot affect the answer
/// and the assertion is about channel mapping alone.
fn steady(n: usize, sample: &[f32]) -> Vec<Vec<f32>> {
    (0..n).map(|_| sample.to_vec()).collect()
}

#[test]
fn a_mono_microphone_is_heard_in_both_ears() {
    let mut player = player_with(1, 2, 48_000, 48_000, 0, &steady(256, &[0.7]));
    let mut out = vec![0.0f32; 64 * 2];
    player.render(&mut out);

    for frame in out.chunks(2) {
        assert!(
            (frame[0] - 0.7).abs() < 1e-6,
            "left was {} rather than the mono sample",
            frame[0]
        );
        assert!(
            (frame[1] - frame[0]).abs() < 1e-6,
            "right was {} while left was {}",
            frame[1],
            frame[0]
        );
    }
}

#[test]
fn a_stereo_microphone_asked_for_mono_is_averaged_rather_than_halved() {
    let mut player = player_with(2, 1, 48_000, 48_000, 0, &steady(256, &[1.0, 0.0]));
    let mut out = vec![0.0f32; 64];
    player.render(&mut out);

    for &s in &out {
        assert!((s - 0.5).abs() < 1e-6, "expected the average, got {s}");
    }
}

#[test]
fn a_four_channel_microphone_fills_a_stereo_request_from_its_first_two() {
    let mut player = player_with(4, 2, 48_000, 48_000, 0, &steady(256, &[0.1, 0.2, 0.3, 0.4]));
    let mut out = vec![0.0f32; 64 * 2];
    player.render(&mut out);

    for frame in out.chunks(2) {
        assert!((frame[0] - 0.1).abs() < 1e-6);
        assert!((frame[1] - 0.2).abs() < 1e-6);
    }
}

#[test]
fn nothing_is_rendered_until_the_margin_is_covered() {
    assert_eq!(renderable_frames(0, 480, 48_000, 48_000), 0);
    assert_eq!(renderable_frames(479, 480, 48_000, 48_000), 0);
    assert_eq!(renderable_frames(480, 480, 48_000, 48_000), 0);
    assert_eq!(renderable_frames(481, 480, 48_000, 48_000), 1);
}

#[test]
fn a_matched_rate_renders_every_surplus_frame() {
    assert_eq!(renderable_frames(1920, 480, 44_100, 44_100), 1440);
}

#[test]
fn forty_four_one_becomes_forty_eight() {
    // A tenth of a second of surplus at 44.1 kHz is a tenth of a second at 48.
    assert_eq!(renderable_frames(4410, 0, 44_100, 48_000), 4800);
    // The remainder is left in the ring buffer rather than invented or lost.
    assert_eq!(renderable_frames(1, 0, 48_000, 44_100), 0);
}

#[test]
fn a_vanished_rate_renders_nothing_rather_than_dividing_by_zero() {
    assert_eq!(renderable_frames(4410, 0, 0, 48_000), 0);
}

/// Run the callback's arithmetic over a long capture and check the output
/// keeps pace with the input instead of slowly running away from it.
#[test]
fn the_converted_rate_holds_over_a_long_capture() {
    let (dev_rate, out_rate) = (44_100u32, 48_000u32);
    let target_fill = (dev_rate / 100) as usize;
    let block = (dev_rate / 100) as usize;
    let blocks = 6_000; // a minute of ten-millisecond blocks

    let mut fill = 0usize;
    let mut rendered = 0usize;
    for _ in 0..blocks {
        fill += block;
        let frames = renderable_frames(fill, target_fill, dev_rate, out_rate);
        // What the converter consumes to produce them, to the nearest frame.
        fill -= (frames as u64 * dev_rate as u64 / out_rate as u64) as usize;
        rendered += frames;
    }

    let expected = (blocks * block) as u64 * out_rate as u64 / dev_rate as u64;
    let drift = rendered as i64 - expected as i64;
    assert!(
        drift.abs() < expected as i64 / 1000,
        "rendered {rendered} frames against an expected {expected}"
    );
    // And the margin is still there, so the next block cannot underrun.
    assert!(
        fill >= target_fill,
        "the margin was eaten: {fill} frames left"
    );
}

#[test]
fn the_ring_buffer_holds_what_was_asked_for() {
    assert_eq!(ring_capacity(48_000, 2, 100), 9_600);
    assert_eq!(ring_capacity(44_100, 1, 1_000), 44_100);
}

#[test]
fn an_absurd_buffer_length_is_clamped_rather_than_refused() {
    // Below the floor and above the ceiling both land on the bound.
    assert_eq!(ring_capacity(48_000, 2, 0), ring_capacity(48_000, 2, 20));
    assert_eq!(
        ring_capacity(48_000, 2, 60_000),
        ring_capacity(48_000, 2, 2_000)
    );
}

#[test]
fn enumeration_survives_whatever_this_machine_has() {
    let devices = match input_devices() {
        Ok(d) => d,
        // No audio subsystem at all is not this module's failure to report.
        Err(e) => {
            eprintln!("skipping: {e:#}");
            return;
        }
    };

    for device in &devices {
        assert!(!device.name.is_empty(), "an input device came back unnamed");
    }
    let defaults = devices.iter().filter(|d| d.is_default).count();
    assert!(
        defaults <= 1,
        "Windows named {defaults} default microphones"
    );
}

/// The handle has to cross threads, because the thing mixing the microphone
/// into a room is never the thread that opened it.
#[test]
fn the_handle_and_the_ring_buffer_can_be_moved_between_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    fn assert_send<T: Send>() {}
    assert_send_sync::<Microphone>();
    assert_send::<HeapCons<f32>>();
}

#[test]
fn a_nonsensical_request_is_an_error_rather_than_a_panic() {
    assert!(Microphone::open(None, 0, 2, 100).is_err());
    assert!(Microphone::open(None, 48_000, 0, 100).is_err());
}

#[test]
fn a_device_that_is_not_there_is_an_error_rather_than_the_wrong_microphone() {
    let name = "no such microphone: 6b1f0c9e-not-a-device";
    assert!(Microphone::open(Some(name), 48_000, 2, 100).is_err());
}

#[test]
#[ignore = "needs a real microphone"]
fn the_default_microphone_delivers_the_requested_shape() {
    let Some((mic, cons)) = open_default(48_000, 2, 1_000) else {
        return;
    };

    let info = mic.info();
    assert!(!info.device.is_empty());
    assert!(info.sample_rate > 0);
    assert!(info.channels > 0);

    let elapsed = wait(300);

    // A loose floor on purpose. The device takes a moment to start, and a
    // machine running the rest of the suite alongside this can stretch a
    // three-hundred-millisecond wait considerably; what is being tested is
    // that audio arrives at all and arrives in whole stereo frames.
    let got = cons.occupied_len();
    assert!(got > 4_000, "only {got} samples arrived in {elapsed:?}");
    assert_eq!(got % 2, 0, "a stereo frame was split in half");
    assert!(mic.fault().is_none(), "{:?}", mic.fault());
    assert!((0.0..=1.0).contains(&mic.peak()));
}

#[test]
#[ignore = "needs a real microphone"]
fn a_microphone_asked_for_a_converted_rate_still_keeps_time() {
    let Some((mic, cons)) = open_default(22_050, 1, 1_000) else {
        return;
    };

    let elapsed = wait(400);

    // The ceiling is what matters here: the converter must not manufacture
    // more audio than the wait could possibly have captured. It is measured
    // rather than assumed, because a sleep can overrun and a fixed figure
    // would then fail for the wrong reason.
    let got = cons.occupied_len();
    let ceiling = (elapsed.as_secs_f64() * 22_050.0) as usize + 1_000;
    assert!(got > 2_000, "only {got} samples arrived in {elapsed:?}");
    assert!(
        got <= ceiling,
        "{got} samples in {elapsed:?} is more than were captured"
    );
    assert!(mic.info().rate_converted || mic.info().sample_rate == 22_050);
    assert!(mic.fault().is_none(), "{:?}", mic.fault());
}

#[test]
#[ignore = "needs a real microphone"]
fn a_microphone_nobody_reads_does_not_wedge_the_device() {
    // Deliberately the shortest buffer on offer, so it is certainly full
    // long before the wait is over.
    let Some((mic, cons)) = open_default(48_000, 2, 20) else {
        return;
    };

    std::thread::sleep(std::time::Duration::from_millis(600));

    assert!(
        mic.dropped() > 0,
        "a twenty-millisecond buffer left undrained for six hundred should have overflowed"
    );
    assert!(mic.fault().is_none(), "{:?}", mic.fault());

    // The stream is still running rather than blocked behind the full ring
    // buffer: draining it lets fresh audio through again.
    let mut sink = vec![0.0f32; cons.occupied_len()];
    let mut cons = cons;
    cons.pop_slice(&mut sink);
    let before = cons.occupied_len();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        cons.occupied_len() > before,
        "nothing arrived after the buffer was drained"
    );
}

/// Sleep, and report how long it really took: a live test that assumes its
/// own sleep was exact fails on a busy machine for reasons of its own making.
fn wait(ms: u64) -> std::time::Duration {
    let started = std::time::Instant::now();
    std::thread::sleep(std::time::Duration::from_millis(ms));
    started.elapsed()
}

/// Open the default microphone, or say why the test cannot run.
fn open_default(rate: u32, channels: u16, buffer_ms: u32) -> Option<(Microphone, HeapCons<f32>)> {
    match input_devices() {
        Ok(d) if d.is_empty() => {
            eprintln!("skipping: this machine has no microphone");
            return None;
        }
        Ok(_) => {}
        Err(e) => {
            eprintln!("skipping: {e:#}");
            return None;
        }
    }
    match Microphone::open(None, rate, channels, buffer_ms) {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("skipping: {e:#}");
            None
        }
    }
}
