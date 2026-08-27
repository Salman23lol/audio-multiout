//! What a network actually does to audio, done deliberately.

use super::*;

const RATE: u32 = 48_000;
const FRAMES: usize = 240; // 5 ms
const CH: usize = 2;
const SESSION: u64 = 0xABCD;

fn buffer(target_ms: u32, max_ms: u32) -> JitterBuffer {
    JitterBuffer::new(SESSION, RATE, CH, FRAMES, target_ms, max_ms)
}

/// A packet carrying its own sequence number, so what comes out can be traced
/// back to what went in.
///
/// Split across two samples on purpose: `f32` has a 24-bit mantissa, so a
/// sequence number near `u32::MAX` would not survive a round trip through one
/// — which is precisely the range the wrap-around test cares about.
fn packet(seq: u32) -> Vec<f32> {
    let mut v = vec![0.0; FRAMES * CH];
    v[0] = (seq & 0xFFFF) as f32;
    v[1] = (seq >> 16) as f32;
    v
}

fn seq_of(samples: &[f32]) -> u32 {
    (samples[0] as u32) | ((samples[1] as u32) << 16)
}

/// Feed `seqs` in the order given, then drain, returning what played and
/// where the gaps fell (`None` is silence).
fn run(buf: &mut JitterBuffer, seqs: &[u32], pops: usize) -> Vec<Option<u32>> {
    for &s in seqs {
        buf.push(SESSION, s, &packet(s));
    }
    (0..pops).map(|_| buf.pop().map(|s| seq_of(&s))).collect()
}

#[test]
fn a_clean_stream_plays_in_order() {
    let mut b = buffer(20, 200);
    let played = run(&mut b, &[0, 1, 2, 3, 4, 5], 6);
    assert_eq!(
        played,
        vec![Some(0), Some(1), Some(2), Some(3), Some(4), Some(5)]
    );
    assert_eq!(b.stats(), Stats::default());
}

#[test]
fn nothing_plays_until_the_cushion_is_full() {
    // A 20 ms cushion at 5 ms a packet is four packets. Playing before that is
    // how a receiver ends up crackling on the very first note.
    let mut b = buffer(20, 200);
    for s in 0..3 {
        b.push(SESSION, s, &packet(s));
        assert!(!b.ready(), "started playing with only {} packets", s + 1);
        assert_eq!(b.pop(), None);
    }
    b.push(SESSION, 3, &packet(3));
    assert!(b.ready());
    assert_eq!(b.pop().map(|s| seq_of(&s)), Some(0));
}

#[test]
fn packets_that_overtake_each_other_still_play_in_order() {
    let mut b = buffer(20, 200);
    let played = run(&mut b, &[3, 1, 0, 2, 5, 4], 6);
    assert_eq!(
        played,
        vec![Some(0), Some(1), Some(2), Some(3), Some(4), Some(5)]
    );
    assert_eq!(b.stats().lost, 0);
    assert_eq!(b.stats().late, 0);
}

#[test]
fn a_lost_packet_becomes_silence_not_a_repeat() {
    // The rule that matters most: a hole must not be filled with the previous
    // packet. Repeating audio sounds worse than the gap and hides the fault.
    let mut b = buffer(10, 200);
    let played = run(&mut b, &[0, 1, 3, 4], 5);
    assert_eq!(played, vec![Some(0), Some(1), None, Some(3), Some(4)]);
    assert_eq!(b.stats().lost, 1);
}

#[test]
fn a_packet_that_arrives_after_its_slot_is_dropped() {
    let mut b = buffer(10, 200);
    run(&mut b, &[0, 1, 2], 3);
    // 1 turns up again, long after it played.
    assert!(!b.push(SESSION, 1, &packet(1)));
    assert_eq!(b.stats().late, 1);
}

#[test]
fn a_duplicate_is_counted_and_ignored() {
    let mut b = buffer(20, 200);
    for s in [0u32, 1, 2, 3] {
        b.push(SESSION, s, &packet(s));
    }
    assert!(!b.push(SESSION, 2, &packet(2)), "a duplicate was accepted");
    assert_eq!(b.stats().duplicates, 1);
    let played: Vec<_> = (0..4).map(|_| b.pop().map(|s| seq_of(&s))).collect();
    assert_eq!(played, vec![Some(0), Some(1), Some(2), Some(3)]);
}

#[test]
fn audio_from_another_session_is_refused() {
    // Somebody else's room, or a spoofed sender. Either way it must not reach
    // the speakers.
    let mut b = buffer(10, 200);
    assert!(!b.push(0xDEAD, 0, &packet(0)));
    assert!(
        b.stats() == Stats::default(),
        "a rejected session changed the counters"
    );
    assert_eq!(b.pop(), None);
}

/* --------------------------------------------------------------- limits -- */

#[test]
fn the_buffer_is_bounded_however_much_arrives() {
    // A receiver that stops draining must not grow this without limit. The
    // brief's rule: a slow receiver must never take anything else down.
    let mut b = buffer(20, 100); // 100 ms cap = 20 packets
    for s in 0..10_000u32 {
        b.push(SESSION, s, &packet(s));
    }
    assert!(b.buffered_ms() <= 105, "held {} ms", b.buffered_ms());
    assert!(b.stats().overflows > 0, "the cap never engaged");
}

#[test]
fn a_receiver_that_falls_behind_catches_up_to_the_present() {
    // After an overflow the next thing played must be recent audio, not the
    // stale audio at the front of the queue — otherwise the delay never
    // recovers and the room drifts further behind forever.
    let mut b = buffer(20, 50); // 50 ms cap = 10 packets
    for s in 0..200u32 {
        b.push(SESSION, s, &packet(s));
    }
    let played = b.pop().map(|s| seq_of(&s)).expect("something should play");
    assert!(played > 150, "played {played}, which is far in the past");
}

#[test]
fn a_pause_is_not_treated_as_loss() {
    // The host stops sending — somebody hit pause. That is not packet loss,
    // and reporting it as loss would make a quiet room look broken.
    let mut b = buffer(10, 200);
    run(&mut b, &[0, 1], 2);
    assert_eq!(b.pop(), None);
    assert_eq!(b.stats().lost, 0);
    assert_eq!(b.stats().starved, 1);

    // And when it comes back, it plays.
    for s in 2..6u32 {
        b.push(SESSION, s, &packet(s));
    }
    assert_eq!(b.pop().map(|s| seq_of(&s)), Some(2));
}

#[test]
fn a_sender_that_restarts_is_followed_rather_than_mourned() {
    let mut b = buffer(10, 200);
    run(&mut b, &[1000, 1001], 2);
    // The host restarted: sequence numbers begin again.
    b.push(SESSION, 0, &packet(0));
    b.push(SESSION, 1, &packet(1));
    assert_eq!(b.stats().resyncs, 1);
    assert_eq!(
        b.stats().lost,
        0,
        "a restart was counted as a thousand lost packets"
    );
    assert_eq!(b.pop().map(|s| seq_of(&s)), Some(0));
}

#[test]
fn sequence_numbers_wrapping_round_are_not_a_restart() {
    // u32 runs out after about 2.8 years at this packet rate, but a receiver
    // that joined late can meet the wrap at any time.
    let mut b = buffer(10, 200);
    let near = u32::MAX - 2;
    for s in [near, near + 1, near + 2] {
        b.push(SESSION, s, &packet(s));
    }
    for s in [0u32, 1] {
        b.push(SESSION, s, &packet(s));
    }
    let played: Vec<_> = (0..5).map(|_| b.pop().map(|s| seq_of(&s))).collect();
    assert_eq!(
        played,
        vec![Some(near), Some(near + 1), Some(near + 2), Some(0), Some(1)]
    );
    assert_eq!(b.stats().resyncs, 0, "a wrap was mistaken for a restart");
    assert_eq!(b.stats().lost, 0);
}

#[test]
fn a_hostile_stream_of_nonsense_cannot_exhaust_memory() {
    // Random sequence numbers from a session we accept: the worst an attacker
    // who knows the session can do is waste our time.
    let mut state = 0x9E3779B9u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let mut b = buffer(20, 100);
    for _ in 0..20_000 {
        b.push(SESSION, next(), &packet(0));
        b.pop();
    }
    assert!(b.buffered_ms() <= 105, "held {} ms", b.buffered_ms());
}

/* ----------------------------------------------------------------- drift -- */

#[test]
fn a_sender_running_fast_is_absorbed_then_capped() {
    // Two machines' clocks are never identical. A sender a little fast fills
    // the buffer; the cap is what stops the delay growing without bound.
    let mut b = buffer(20, 60); // 60 ms cap = 12 packets
    let mut seq = 0u32;
    for _ in 0..500 {
        // Three in, two out: the sender is running 50% fast, far worse than
        // any real clock, so the cap has to be what holds the line.
        for _ in 0..3 {
            b.push(SESSION, seq, &packet(seq));
            seq += 1;
        }
        b.pop();
        b.pop();
    }
    assert!(
        b.buffered_ms() <= 65,
        "the delay grew to {} ms",
        b.buffered_ms()
    );
}

#[test]
fn a_sender_running_slow_starves_rather_than_stretching() {
    // The opposite: fewer packets than frames wanted. The buffer must report
    // starvation so the caller emits silence, not play something invalid.
    let mut b = buffer(10, 200);
    let mut seq = 0u32;
    for _ in 0..4 {
        b.push(SESSION, seq, &packet(seq));
        seq += 1;
    }
    let mut silences = 0;
    for _ in 0..100 {
        if b.pop().is_none() {
            silences += 1;
        }
        if seq < 20 {
            b.push(SESSION, seq, &packet(seq));
            seq += 1;
        }
    }
    assert!(silences > 0, "a starving stream never reported a gap");
    assert_eq!(b.stats().lost, 0, "starvation was miscounted as loss");
}

#[test]
fn the_reported_depth_matches_what_is_held() {
    let mut b = buffer(20, 500);
    assert_eq!(b.buffered_ms(), 0);
    for s in 0..8u32 {
        b.push(SESSION, s, &packet(s));
    }
    // Eight 5 ms packets.
    assert_eq!(b.buffered_ms(), 40);
}

#[test]
fn a_gap_is_a_whole_packet_of_silence() {
    let b = buffer(20, 200);
    assert_eq!(b.gap_frames(), FRAMES);
    assert_eq!(b.channels(), CH);
}

#[test]
fn a_dropout_costs_the_dropout_and_not_twice_over() {
    // Wi-Fi goes away for two seconds while the host keeps sending. Nothing
    // arrives, so the buffer starves; when the network comes back the stream
    // resumes 400 packets further on than where it stopped.
    //
    // The receiver should pick the stream up where it now is. Replaying the
    // whole gap as silence first would mean a two-second dropout costing four
    // seconds of quiet, and would report four hundred lost packets for a
    // network that dropped nothing we could have played.
    let mut b = buffer(10, 200);
    run(&mut b, &[0, 1], 2);
    assert_eq!(b.pop(), None, "the buffer should starve");
    assert_eq!(b.stats().starved, 1);

    let resumed = 402u32; // 400 packets, well inside RESYNC_DISTANCE
    for s in resumed..resumed + 4 {
        b.push(SESSION, s, &packet(s));
    }

    assert_eq!(
        b.pop().map(|s| seq_of(&s)),
        Some(resumed),
        "the receiver did not pick the stream up where it resumed"
    );
    assert_eq!(
        b.stats().lost,
        0,
        "a dropout was counted as hundreds of lost packets"
    );
}
