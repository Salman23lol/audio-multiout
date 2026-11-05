use super::*;

fn key() -> RoomKey {
    RoomKey::generate().unwrap()
}

/* -------------------------------------------------------------- room id -- */

#[test]
fn the_same_key_gives_the_same_room_id_on_both_machines() {
    // The whole point: two peers who share the key arrive at the same
    // identifier without ever sending it.
    let k = key();
    let text = k.to_text();
    let from_the_other_machine = RoomKey::parse(&text).unwrap();
    assert_eq!(RoomId::of(&k), RoomId::of(&from_the_other_machine));
}

#[test]
fn different_keys_give_different_room_ids() {
    let mut seen = std::collections::HashSet::new();
    for _ in 0..50 {
        assert!(
            seen.insert(RoomId::of(&key()).to_hex()),
            "two rooms collided"
        );
    }
}

#[test]
fn the_room_id_does_not_carry_the_key() {
    // A server that could work backwards from the identifier to the key would
    // be a server you had to trust. It cannot: this is a hash, and the key is
    // 256 bits of randomness.
    let k = key();
    let id = RoomId::of(&k);
    let key_text = k.to_text();

    // The obvious failure would be an "identifier" that is just the key, or a
    // prefix of it.
    assert_ne!(&id.0[..], &k.as_bytes()[..16]);
    assert!(!id.to_hex().contains(&key_text[..5].to_lowercase()));
}

#[test]
fn the_room_id_is_domain_separated() {
    // Hashing the key for two different purposes without separating them is
    // how one use leaks into another. This pins the derivation so a future
    // second use cannot silently collide with it.
    let k = key();
    let id = RoomId::of(&k);

    let mut plain = blake2::Blake2s::<U16>::new();
    plain.update(k.as_bytes());
    let unsalted = plain.finalize();
    assert_ne!(&id.0[..], &unsalted[..], "the id is a bare hash of the key");
}

#[test]
fn a_room_id_reads_as_hex() {
    let id = RoomId::of(&key());
    let hex = id.to_hex();
    assert_eq!(hex.len(), 32);
    assert!(hex.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(format!("{id:?}"), format!("RoomId({hex})"));
}

/* ------------------------------------------------------------- messages -- */

#[test]
fn messages_survive_the_round_trip() {
    let id = RoomId::of(&key());
    let hello = ToServer::Hello {
        room: id,
        role: Role::Host,
        peer: PeerId::HOST,
        private: vec![
            "192.168.1.20:45778".parse().unwrap(),
            "10.0.0.5:45778".parse().unwrap(),
        ],
        pairing: true,
    };

    let wire = encode(&hello).unwrap();
    match decode::<ToServer>(&wire).unwrap() {
        ToServer::Hello {
            room,
            role,
            peer,
            private,
            pairing,
        } => {
            assert_eq!(room, id);
            assert_eq!(role, Role::Host);
            assert!(peer.is_host());
            assert_eq!(private.len(), 2);
            assert!(pairing, "the flag must survive the trip");
        }
        other => panic!("came back as {other:?}"),
    }
}

#[test]
fn a_room_id_survives_json_as_hex() {
    let id = RoomId::of(&key());
    let text = serde_json::to_string(&id).unwrap();
    assert!(text.contains(&id.to_hex()), "{text}");
    assert_eq!(serde_json::from_str::<RoomId>(&text).unwrap(), id);
}

#[test]
fn a_malformed_room_id_is_refused() {
    for bad in [
        "\"\"",
        "\"zz\"",
        "\"gggggggggggggggggggggggggggggggg\"",
        "\"abc\"",
        "5",
    ] {
        assert!(
            serde_json::from_str::<RoomId>(bad).is_err(),
            "{bad} was accepted"
        );
    }
}

#[test]
fn traffic_that_is_not_ours_is_refused() {
    assert!(decode::<ToServer>(b"").is_err());
    assert!(decode::<ToServer>(b"MO").is_err());
    assert!(decode::<ToServer>(b"XXXX{}").is_err());
    // Right magic, wrong contents.
    let mut wrong = MAGIC.to_vec();
    wrong.extend_from_slice(b"not json");
    assert!(decode::<ToServer>(&wrong).is_err());
}

#[test]
fn random_datagrams_never_panic() {
    let mut state = 0x2545_F491u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for _ in 0..2_000 {
        let len = (next() as usize) % 600;
        let mut buf: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        if len >= 4 && next() % 2 == 0 {
            buf[..4].copy_from_slice(&MAGIC);
        }
        let _ = decode::<ToServer>(&buf);
        let _ = decode::<FromServer>(&buf);
        let _ = unwrap_relay(&buf);
    }
}

#[test]
fn the_two_roles_are_opposites() {
    assert_eq!(Role::Host.other(), Role::Guest);
    assert_eq!(Role::Guest.other(), Role::Host);
}

/* ---------------------------------------------------------------- relay -- */

#[test]
fn a_relayed_packet_keeps_its_contents() {
    let id = RoomId::of(&key());
    let payload: Vec<u8> = (0..900u32).map(|i| i as u8).collect();

    let listener = PeerId::generate().unwrap();
    let mut wire = vec![0u8; RELAY_OVERHEAD + payload.len()];
    let n = wrap_relay(&mut wire, id, listener, PeerId::HOST, &payload).unwrap();

    let (room, from, to, got) = unwrap_relay(&wire[..n]).expect("should unwrap");
    assert_eq!(room, id);
    assert_eq!(from, listener);
    assert_eq!(to, PeerId::HOST);
    assert_eq!(got, &payload[..]);
}

#[test]
fn a_relayed_packet_is_told_apart_from_a_control_message() {
    // A relay handles one of these every few milliseconds per pair, so telling
    // them apart has to be a comparison rather than a parse.
    let id = RoomId::of(&key());
    let control = encode(&ToServer::Keepalive {
        room: id,
        role: Role::Guest,
        peer: PeerId::generate().unwrap(),
    })
    .unwrap();
    assert!(unwrap_relay(&control).is_none());

    let mut relayed = vec![0u8; RELAY_OVERHEAD + 4];
    let n = wrap_relay(&mut relayed, id, PeerId::HOST, PeerId::HOST, b"beep").unwrap();
    assert!(decode::<ToServer>(&relayed[..n]).is_err());
}

#[test]
fn a_short_relay_packet_is_refused_rather_than_read_past() {
    for len in 0..RELAY_OVERHEAD {
        let mut buf = vec![0u8; len];
        if len >= 4 {
            buf[..4].copy_from_slice(&RELAY_MAGIC);
        }
        assert!(unwrap_relay(&buf).is_none(), "accepted a {len}-byte packet");
    }
}

#[test]
fn relaying_leaves_room_for_an_audio_packet_inside_one_datagram() {
    // Relay overhead is added to a packet that was already sized to fit an
    // MTU. If the total no longer fits, every relayed packet fragments.
    let biggest = crate::protocol::HEADER_LEN
        + crate::protocol::FRAMES_PER_PACKET * 2 * 2
        + crate::crypto::TAG_LEN;
    let relayed = RELAY_OVERHEAD + biggest;
    assert!(relayed <= 1200, "a relayed packet is {relayed} bytes");
}

#[test]
fn a_relay_buffer_that_is_too_small_is_an_error_not_a_panic() {
    let id = RoomId::of(&key());
    let mut tiny = vec![0u8; 8];
    assert!(wrap_relay(&mut tiny, id, PeerId::HOST, PeerId::HOST, b"payload").is_err());
}

/* -------------------------------------------------------------- punching -- */

#[test]
fn the_punch_token_is_not_the_room_id() {
    // Both come from the same key, and both travel in the clear. If they were
    // the same value, seeing one on the wire would hand over the other.
    let k = key();
    assert_ne!(PunchToken::of(&k).0, RoomId::of(&k).0);
}

#[test]
fn the_punch_token_is_not_the_key() {
    let k = key();
    assert_ne!(&PunchToken::of(&k).0[..], &k.as_bytes()[..16]);
}

#[test]
fn both_sides_of_a_room_derive_the_same_token() {
    let k = key();
    let elsewhere = RoomKey::parse(&k.to_text()).unwrap();
    assert_eq!(PunchToken::of(&k), PunchToken::of(&elsewhere));
}

#[test]
fn a_punch_token_is_never_printed() {
    // It ends up in log lines and bug reports otherwise.
    let printed = format!("{:?}", PunchToken::of(&key()));
    assert_eq!(printed, "PunchToken(hidden)");
}

#[test]
fn a_probe_survives_the_round_trip() {
    let token = PunchToken::of(&key());
    for probe in [Probe::Ping, Probe::Pong] {
        let me = PeerId::generate().unwrap();
        let mut wire = [0u8; PUNCH_LEN];
        write_punch(&mut wire, probe, &token, me);
        assert_eq!(read_punch(&wire), Some((probe, token, me)));
    }
}

#[test]
fn a_probe_is_told_apart_from_everything_else_on_the_socket() {
    let id = RoomId::of(&key());
    let control = encode(&ToServer::Keepalive {
        room: id,
        role: Role::Host,
        peer: PeerId::HOST,
    })
    .unwrap();
    assert!(read_punch(&control).is_none());

    let mut relayed = vec![0u8; RELAY_OVERHEAD + 4];
    let n = wrap_relay(&mut relayed, id, PeerId::HOST, PeerId::HOST, b"beep").unwrap();
    assert!(read_punch(&relayed[..n]).is_none());

    let mut probe = [0u8; PUNCH_LEN];
    write_punch(
        &mut probe,
        Probe::Ping,
        &PunchToken::of(&key()),
        PeerId::HOST,
    );
    assert!(unwrap_relay(&probe).is_none());
    assert!(decode::<ToServer>(&probe).is_err());
}

#[test]
fn a_malformed_probe_is_refused_rather_than_guessed_at() {
    let token = PunchToken::of(&key());
    let mut good = [0u8; PUNCH_LEN];
    write_punch(&mut good, Probe::Ping, &token, PeerId::HOST);

    // Wrong length either way.
    assert!(read_punch(&good[..PUNCH_LEN - 1]).is_none());
    let mut long = good.to_vec();
    long.push(0);
    assert!(read_punch(&long).is_none());

    // A direction nobody has defined.
    let mut odd = good;
    odd[4] = 7;
    assert!(read_punch(&odd).is_none());
}
