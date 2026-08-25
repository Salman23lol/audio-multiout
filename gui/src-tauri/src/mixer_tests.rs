//! What the mixer must never do to a room.
//!
//! The mixer sits between the engine and the network, so everything it gets
//! wrong is heard by somebody else and blamed on the network. Three things
//! matter: audio passes through untouched when nobody is talking, a voice
//! added on top cannot push the sum past full scale, and a microphone nobody
//! is draining cannot slow the room down or make it drift further behind by
//! the minute.
//!
//! Timing is real here — there is a thread doing the work — so every wait is a
//! deadline rather than a fixed sleep.

use std::time::{Duration, Instant};

use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapProd, HeapRb};

use super::Mixer;

const RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
/// One packet at the room's rate, the unit the mixer works in.
const BLOCK: usize = 240 * CHANNELS as usize;

fn ring(frames: usize) -> (HeapProd<f32>, ringbuf::HeapCons<f32>) {
    HeapRb::<f32>::new(frames * CHANNELS as usize).split()
}

/// Wait for `want` samples, or say what never arrived.
fn take(cons: &mut ringbuf::HeapCons<f32>, want: usize, what: &str) -> Vec<f32> {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = vec![0.0f32; want];
    let mut at = 0;
    while at < want {
        if Instant::now() > deadline {
            panic!("timed out waiting for {what}: {at} of {want} samples");
        }
        at += cons.pop_slice(&mut got[at..]);
        if at < want {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    got
}

#[test]
fn with_no_microphone_the_audio_passes_through_untouched() {
    let (mut system, captured) = ring(4_800);
    let (mixer, mut out) = Mixer::start(captured, RATE, CHANNELS, 200);

    // A ramp rather than a constant: a mixer that dropped or repeated a block
    // would still pass a constant, and this would not notice.
    let sent: Vec<f32> = (0..BLOCK).map(|i| (i as f32 / BLOCK as f32) - 0.5).collect();
    system.push_slice(&sent);

    let heard = take(&mut out, BLOCK, "the audio to come through");
    assert_eq!(heard, sent, "nothing may be altered when nobody is talking");
    drop(mixer);
}

#[test]
fn a_voice_is_added_without_pushing_the_sum_past_full_scale() {
    let (mut system, captured) = ring(4_800);
    let (mixer, mut out) = Mixer::start(captured, RATE, CHANNELS, 200);

    let (mut voice, mic) = ring(4_800);
    // Both at full scale, which is the case that clips: music this loud plus a
    // voice this loud is louder than anything can represent.
    voice.push_slice(&vec![1.0f32; BLOCK * 2]);
    mixer.set_microphone(Some(mic));
    system.push_slice(&vec![1.0f32; BLOCK * 2]);

    let heard = take(&mut out, BLOCK * 2, "the mixed audio");
    assert!(
        heard.iter().all(|s| (-1.0..=1.0).contains(s)),
        "the sum left full scale, which is a click rather than loudness"
    );
    assert!(
        heard.iter().any(|s| *s > 0.99),
        "the captured audio should still be at full scale under the voice"
    );

    // And the level meter saw the voice, so somebody can tell it is live.
    let deadline = Instant::now() + Duration::from_secs(2);
    while mixer.mic_level() < 0.9 {
        assert!(Instant::now() < deadline, "the meter never saw the voice");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(mixer);
}

/// The failure this exists to prevent: a microphone whose audio piles up, so
/// every word goes out later than the last until a listener is a minute
/// behind. The oldest is dropped instead.
#[test]
fn a_backlog_of_voice_is_dropped_rather_than_played_late() {
    let (mut system, captured) = ring(48_000);
    let (mixer, mut out) = Mixer::start(captured, RATE, CHANNELS, 200);

    let (mut voice, mic) = ring(48_000);
    // Half a second of voice arrives at once, far more than the mixer holds.
    voice.push_slice(&vec![0.5f32; RATE as usize / 2 * CHANNELS as usize]);
    mixer.set_microphone(Some(mic));

    // Drive a few blocks through and let the mixer settle.
    for _ in 0..8 {
        system.push_slice(&vec![0.0f32; BLOCK]);
        let _ = take(&mut out, BLOCK, "a block while the backlog is trimmed");
    }

    // Whatever is left must be within the mixer's own limit, not the half
    // second that was handed to it.
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let left = voice.occupied_len();
        if left <= RATE as usize / 4 * CHANNELS as usize {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the backlog was not trimmed: {left} samples still queued"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(mixer);
}

/// A microphone that stops delivering — unplugged, or a device that has
/// stalled — must cost silence, never the room.
#[test]
fn a_silent_microphone_does_not_hold_up_the_room() {
    let (mut system, captured) = ring(4_800);
    let (mixer, mut out) = Mixer::start(captured, RATE, CHANNELS, 200);

    let (_voice, mic) = ring(4_800);
    mixer.set_microphone(Some(mic));

    let sent = vec![0.25f32; BLOCK];
    system.push_slice(&sent);
    let heard = take(&mut out, BLOCK, "the audio to come through a dead microphone");
    assert_eq!(
        heard, sent,
        "a microphone delivering nothing should add nothing"
    );
    drop(mixer);
}

/// Switching the microphone off must leave the room playing, and leave the
/// meter saying nothing rather than whatever it last saw.
#[test]
fn turning_the_microphone_off_leaves_the_room_playing() {
    let (mut system, captured) = ring(4_800);
    let (mixer, mut out) = Mixer::start(captured, RATE, CHANNELS, 200);

    let (mut voice, mic) = ring(4_800);
    voice.push_slice(&vec![1.0f32; BLOCK]);
    mixer.set_microphone(Some(mic));
    system.push_slice(&vec![0.0f32; BLOCK]);
    let _ = take(&mut out, BLOCK, "the block carrying the voice");

    mixer.set_microphone(None);
    system.push_slice(&vec![0.25f32; BLOCK]);
    let heard = take(&mut out, BLOCK, "the block after the microphone went off");
    assert!(
        heard.iter().all(|s| (*s - 0.25).abs() < 1e-6),
        "the voice was still being mixed in after being switched off"
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    while mixer.mic_level() != 0.0 {
        assert!(Instant::now() < deadline, "the meter kept showing a level");
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(mixer);
}
