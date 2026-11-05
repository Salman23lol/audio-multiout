//! Framing, and what happens to a datagram that is not one of ours.

use super::*;

#[test]
fn each_kind_survives_a_round_trip() {
    let handshake = encode_handshake(b"noise message");
    match classify(&handshake) {
        Some(Incoming::Handshake(body)) => assert_eq!(body, b"noise message"),
        other => panic!("expected a handshake, got {other:?}"),
    }

    let control = encode_control(7, b"sealed json");
    match classify(&control) {
        Some(Incoming::Control { counter, body }) => {
            assert_eq!(counter, 7);
            assert_eq!(body, b"sealed json");
        }
        other => panic!("expected a control message, got {other:?}"),
    }

    let audio = encode_audio(b"sealed packet");
    match classify(&audio) {
        Some(Incoming::Audio(body)) => assert_eq!(body, b"sealed packet"),
        other => panic!("expected audio, got {other:?}"),
    }
}

/// The counter is the nonce, so it has to survive exactly — including the
/// values where a smaller integer would have been enough right up until it
/// was not.
#[test]
fn the_counter_survives_its_whole_range() {
    for counter in [0, 1, 255, 256, u32::MAX as u64, u64::MAX] {
        let framed = encode_control(counter, b"x");
        match classify(&framed) {
            Some(Incoming::Control { counter: got, .. }) => assert_eq!(got, counter),
            other => panic!("expected a control message, got {other:?}"),
        }
    }
}

/// This socket is reachable from the internet and will be sent rubbish.
/// Nothing it receives may panic, and nothing unrecognised may be accepted.
#[test]
fn rubbish_is_dropped_rather_than_believed() {
    assert!(
        classify(&[]).is_none(),
        "an empty datagram is not a message"
    );
    assert!(
        classify(&[TAG_HANDSHAKE]).is_none(),
        "a tag alone is not a message"
    );
    assert!(classify(&[TAG_AUDIO]).is_none());
    assert!(
        classify(&[TAG_CONTROL, 0, 0, 0, 0, 0, 0, 0, 0]).is_none(),
        "a counter with no body"
    );
    assert!(classify(&[99, 1, 2, 3]).is_none(), "an unknown tag");

    // A sweep that must never panic, whatever it contains.
    let mut seed = 0x5eed_u32;
    for len in 0..64usize {
        let mut datagram = vec![0u8; len];
        for byte in &mut datagram {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (seed >> 24) as u8;
        }
        let _ = classify(&datagram);
    }
}

/// The reader thread hands everything through one callback, so the queue
/// behind it has to keep order and skip what it cannot parse.
#[test]
fn the_inbox_keeps_order_and_skips_junk() {
    let (mut sink, inbox) = inbox();
    sink(&encode_audio(b"first"));
    sink(&[42, 42, 42]);
    sink(&encode_audio(b"second"));

    let patience = Duration::from_millis(50);
    match inbox.recv(patience) {
        Some(Incoming::Audio(body)) => assert_eq!(body, b"first"),
        other => panic!("expected the first packet, got {other:?}"),
    }
    match inbox.recv(patience) {
        Some(Incoming::Audio(body)) => assert_eq!(body, b"second"),
        other => panic!("expected the second packet, got {other:?}"),
    }
    assert!(inbox.recv(patience).is_none(), "nothing else was sent");
}
