//! What has to be true before a room can be reached from outside the building.

use super::*;

/// Run a handshake between two sides to completion, or say why it stopped.
fn shake(host_key: &RoomKey, guest_key: &RoomKey) -> Result<(Session, Session), String> {
    let mut guest = Handshake::initiator(guest_key)?;
    let mut host = Handshake::responder(host_key)?;

    // NNpsk0 is two messages: the guest speaks, the host answers.
    let first = guest.write()?;
    host.read(&first)?;
    let second = host.write()?;
    guest.read(&second)?;

    assert!(guest.is_finished() && host.is_finished());
    Ok((host.into_session()?, guest.into_session()?))
}

fn key() -> RoomKey {
    RoomKey::generate().expect("the machine should have randomness")
}

/* ------------------------------------------------------------------ keys -- */

#[test]
fn a_key_survives_being_written_down_and_typed_back() {
    let original = key();
    let text = original.to_text();
    let parsed = RoomKey::parse(&text).expect("our own key should parse");
    assert_eq!(original, parsed);
}

#[test]
fn a_key_is_written_in_groups_people_can_follow() {
    let text = key().to_text();
    let bare: String = text.chars().filter(|c| *c != '-').collect();
    // 32 bytes is 256 bits, which is 52 base32 characters.
    assert_eq!(bare.len(), 52, "{text}");
    assert!(text.contains('-'), "not grouped: {text}");
    for ch in bare.chars() {
        assert!(
            ALPHABET.contains(&(ch as u8)),
            "{ch} is not in the alphabet"
        );
    }
}

#[test]
fn keys_are_not_the_same_key() {
    // A generator that returned a constant would pass every other test here.
    let mut seen = std::collections::HashSet::new();
    for _ in 0..50 {
        assert!(seen.insert(key().to_text()), "the same key came back twice");
    }
}

#[test]
fn a_key_is_read_back_however_it_was_written() {
    let original = key();
    let text = original.to_text();

    for variant in [
        text.to_lowercase(),
        text.replace('-', ""),
        text.replace('-', " "),
        format!("  {text}  "),
    ] {
        assert_eq!(
            RoomKey::parse(&variant).expect("should parse"),
            original,
            "failed on {variant:?}"
        );
    }
}

#[test]
fn letters_people_confuse_are_read_as_the_digits_they_look_like() {
    // The alphabet has no O, I or L precisely because they are mistaken for
    // zero and one. Somebody typing them out should be understood, not told
    // their key is wrong.
    let original = key();
    let text = original.to_text();
    let mistyped = text.replace('0', "O").replace('1', "I");
    assert_eq!(RoomKey::parse(&mistyped).unwrap(), original);
    assert_eq!(RoomKey::parse(&text.replace('1', "l")).unwrap(), original);
}

#[test]
fn something_that_is_not_a_key_is_refused_with_a_reason() {
    // Exactly 6 characters is a short room code; other lengths except 52 are refused.
    for bad in ["", "hello", "short", "ZZZZZZZ", &"Z".repeat(51), &"Z".repeat(60)] {
        let err = RoomKey::parse(bad).expect_err("{bad} should not parse");
        assert!(!err.is_empty());
    }
    assert!(RoomKey::parse("!!!!").unwrap_err().contains("not part of"));
}

#[test]
fn a_key_never_prints_itself() {
    // A secret that reaches a log file is not a secret, and `Debug` is exactly
    // how that happens.
    let k = key();
    let shown = format!("{k:?}");
    assert_eq!(shown, "RoomKey(hidden)");
    assert!(!shown.contains(&k.to_text()[..8]));
}

/* ------------------------------------------------------------- handshake -- */

#[test]
fn two_sides_with_the_same_key_agree() {
    let k = key();
    let (host, guest) = shake(&k, &k).expect("the same key should work");

    let plain = b"the quick brown fox";
    let mut sealed = vec![0u8; plain.len() + TAG_LEN];
    let n = host.seal_audio(7, plain, &mut sealed).unwrap();

    let mut opened = vec![0u8; n];
    let got = guest.open_audio(7, &sealed[..n], &mut opened).unwrap();
    assert_eq!(&opened[..got], plain);
}

#[test]
fn the_wrong_key_is_refused() {
    // The whole point: knowing the key is the authorisation, so not knowing it
    // must be the end of the conversation.
    let err = match shake(&key(), &key()) {
        Ok(_) => panic!("different keys must not agree"),
        Err(e) => e,
    };
    assert!(err.contains("room key"), "unhelpful: {err}");
}

#[test]
fn every_session_uses_fresh_keys() {
    // Ephemeral Diffie-Hellman on both sides, so recording today's traffic and
    // learning the room key tomorrow does not decrypt it.
    let k = key();
    let (host_a, _) = shake(&k, &k).unwrap();
    let (_, guest_b) = shake(&k, &k).unwrap();

    let plain = b"secret";
    let mut sealed = vec![0u8; plain.len() + TAG_LEN];
    let n = host_a.seal_audio(1, plain, &mut sealed).unwrap();

    // A session from a different handshake must not be able to read it, even
    // though the room key is the same.
    let mut out = vec![0u8; n];
    assert!(guest_b.open_audio(1, &sealed[..n], &mut out).is_err());
}

/* ----------------------------------------------------------------- audio -- */

#[test]
fn packets_decrypt_out_of_order() {
    // The reason the nonce is the sequence number rather than a running count:
    // UDP reorders, and a counter would disagree between the two ends the
    // first time it happened.
    let k = key();
    let (host, guest) = shake(&k, &k).unwrap();

    let mut sealed: Vec<(u32, Vec<u8>)> = Vec::new();
    for seq in [0u32, 1, 2, 3, 4] {
        let plain = format!("packet {seq}").into_bytes();
        let mut buf = vec![0u8; plain.len() + TAG_LEN];
        let n = host.seal_audio(seq, &plain, &mut buf).unwrap();
        buf.truncate(n);
        sealed.push((seq, buf));
    }

    // Deliver them backwards, and skip one entirely.
    for (seq, packet) in sealed.iter().rev() {
        if *seq == 2 {
            continue;
        }
        let mut out = vec![0u8; packet.len()];
        let n = guest.open_audio(*seq, packet, &mut out).unwrap();
        assert_eq!(&out[..n], format!("packet {seq}").as_bytes());
    }
}

#[test]
fn a_tampered_packet_is_rejected() {
    let k = key();
    let (host, guest) = shake(&k, &k).unwrap();

    let plain = b"original audio";
    let mut sealed = vec![0u8; plain.len() + TAG_LEN];
    let n = host.seal_audio(3, plain, &mut sealed).unwrap();

    for flip in [0usize, 4, n - 1] {
        let mut broken = sealed[..n].to_vec();
        broken[flip] ^= 0x01;
        let mut out = vec![0u8; n];
        assert!(
            guest.open_audio(3, &broken, &mut out).is_err(),
            "a packet altered at byte {flip} was accepted"
        );
    }
}

#[test]
fn a_packet_replayed_under_a_different_sequence_number_is_rejected() {
    // The sequence number is the nonce, so it is authenticated by being the
    // nonce. Moving a packet to a different slot in the stream breaks it,
    // which is what stops somebody rearranging somebody else's audio.
    let k = key();
    let (host, guest) = shake(&k, &k).unwrap();

    let plain = b"in its proper place";
    let mut sealed = vec![0u8; plain.len() + TAG_LEN];
    let n = host.seal_audio(10, plain, &mut sealed).unwrap();

    let mut out = vec![0u8; n];
    assert!(guest.open_audio(11, &sealed[..n], &mut out).is_err());
    // And still fine where it belongs.
    assert!(guest.open_audio(10, &sealed[..n], &mut out).is_ok());
}

#[test]
fn encryption_costs_one_tag_per_packet() {
    // Budgeting: a 960-byte stereo packet must still fit inside an MTU once
    // it is encrypted, or every packet gets fragmented.
    let k = key();
    let (host, _) = shake(&k, &k).unwrap();

    let plain = vec![0u8; crate::protocol::FRAMES_PER_PACKET * 2 * 2];
    let mut sealed = vec![0u8; plain.len() + TAG_LEN];
    let n = host.seal_audio(0, &plain, &mut sealed).unwrap();

    assert_eq!(n, plain.len() + TAG_LEN);
    let on_the_wire = crate::protocol::HEADER_LEN + n;
    assert!(
        on_the_wire <= 1200,
        "an encrypted packet is {on_the_wire} bytes"
    );
}

#[test]
fn rubbish_is_rejected_rather_than_panicking() {
    let k = key();
    let (_, guest) = shake(&k, &k).unwrap();
    let mut out = vec![0u8; 2048];

    for len in [0usize, 1, TAG_LEN - 1, TAG_LEN, 100, 1024] {
        let junk = vec![0xABu8; len];
        let _ = guest.open_audio(0, &junk, &mut out);
    }
}

#[test]
fn audio_and_control_can_never_pick_the_same_nonce() {
    // The one mistake that breaks this cipher outright is using a nonce twice
    // with the same key: it leaks the plaintext, not merely the integrity.
    // Audio numbers itself by sequence and control by message count, so
    // without separating them the fifth packet and the fifth control message
    // would collide.
    let k = key();
    let (host, guest) = shake(&k, &k).unwrap();

    let audio = b"audio five";
    let control = b"control five";
    let mut sealed_audio = vec![0u8; audio.len() + TAG_LEN];
    let mut sealed_control = vec![0u8; control.len() + TAG_LEN];
    let a = host.seal_audio(5, audio, &mut sealed_audio).unwrap();
    let c = host.seal_control(5, control, &mut sealed_control).unwrap();

    // Neither can be opened as the other, which is what proves the number
    // spaces are separate.
    let mut out = vec![0u8; 128];
    assert!(guest.open_control(5, &sealed_audio[..a], &mut out).is_err());
    assert!(guest.open_audio(5, &sealed_control[..c], &mut out).is_err());

    // And each opens correctly in its own space.
    let n = guest.open_audio(5, &sealed_audio[..a], &mut out).unwrap();
    assert_eq!(&out[..n], audio);
    let n = guest
        .open_control(5, &sealed_control[..c], &mut out)
        .unwrap();
    assert_eq!(&out[..n], control);
}

#[test]
fn control_messages_are_ordered_by_their_count() {
    let k = key();
    let (host, guest) = shake(&k, &k).unwrap();
    let mut out = vec![0u8; 256];

    for count in 0..5u64 {
        let plain = format!("message {count}").into_bytes();
        let mut sealed = vec![0u8; plain.len() + TAG_LEN];
        let n = host.seal_control(count, &plain, &mut sealed).unwrap();
        let got = guest.open_control(count, &sealed[..n], &mut out).unwrap();
        assert_eq!(&out[..got], plain.as_slice());
        // Read under the wrong number and it is refused, so a message cannot
        // be moved or replayed elsewhere in the conversation.
        assert!(
            guest
                .open_control(count + 1, &sealed[..n], &mut out)
                .is_err()
        );
    }
}

#[test]
fn short_codes_round_trip_and_forgive_typing() {
    let (code, key) = crate::RoomKey::generate_code().unwrap();
    assert_eq!(code.len(), crate::crypto::SHORT_LEN);
    assert_eq!(crate::RoomKey::parse(&code).unwrap(), key);
    assert_eq!(crate::RoomKey::parse(&code.to_lowercase()).unwrap(), key);
    let spaced = format!("{}-{}", &code[..3], &code[3..]);
    assert_eq!(crate::RoomKey::parse(&spaced).unwrap(), key);
    assert!(crate::RoomKey::parse("AB!CDE").unwrap_err().contains("not part of"));
}
