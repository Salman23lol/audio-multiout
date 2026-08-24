use super::*;
use std::io::Cursor;
use std::net::Ipv6Addr;

#[test]
fn local_addresses_are_recognised() {
    for ip in [
        "192.168.1.40",
        "10.0.0.1",
        "172.16.5.9",
        "172.31.255.255",
        "127.0.0.1",
        "169.254.10.2",
        "100.100.0.1", // carrier-grade NAT range, used by mesh VPNs
    ] {
        assert!(is_lan(ip.parse().unwrap()), "{ip} should be local");
    }
    assert!(is_lan(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    assert!(is_lan("fe80::1".parse().unwrap()));
    assert!(is_lan("fd00::1".parse().unwrap()));
}

#[test]
fn everything_else_is_refused() {
    // The point of the check: an audio room must never talk to the internet.
    for ip in [
        "8.8.8.8",
        "1.1.1.1",
        "172.32.0.1", // just outside the private range
        "172.15.0.1", // just below it
        "203.0.113.5",
        "99.99.99.99",
        "100.128.0.1", // just outside the CGNAT range
    ] {
        assert!(!is_lan(ip.parse().unwrap()), "{ip} should be refused");
    }
    assert!(!is_lan("2001:4860:4860::8888".parse().unwrap()));
}

/* --------------------------------------------------------------- framing -- */

use crate::crypto::RoomKey;

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
struct Msg {
    n: u32,
    text: String,
}

/// A pair of sessions that have already agreed, for exercising the framing.
fn sessions() -> (crate::crypto::Session, crate::crypto::Session) {
    let key = RoomKey::generate().unwrap();
    let mut guest = crate::crypto::Handshake::initiator(&key).unwrap();
    let mut host = crate::crypto::Handshake::responder(&key).unwrap();
    let first = guest.write().unwrap();
    host.read(&first).unwrap();
    let second = host.write().unwrap();
    guest.read(&second).unwrap();
    (host.into_session().unwrap(), guest.into_session().unwrap())
}

#[test]
fn frames_are_recovered_from_a_stream_that_split_them() {
    // TCP does not preserve message boundaries. A length prefix is what makes
    // messages out of bytes again — and unlike a delimiter it works for
    // encrypted payloads, which can contain any byte at all, newline included.
    let mut wire = Vec::new();
    for body in [
        b"first".as_slice(),
        b"second",
        b"",
        b"


",
    ] {
        wire.extend_from_slice(&(body.len() as u32).to_le_bytes());
        wire.extend_from_slice(body);
    }

    let mut reader = BufReader::new(Cursor::new(wire));
    assert_eq!(read_frame(&mut reader).unwrap().unwrap(), b"first");
    assert_eq!(read_frame(&mut reader).unwrap().unwrap(), b"second");
    assert_eq!(read_frame(&mut reader).unwrap().unwrap(), b"");
    assert_eq!(
        read_frame(&mut reader).unwrap().unwrap(),
        b"


"
    );
    // A clean close reads as "no more", not as an error.
    assert!(read_frame(&mut reader).unwrap().is_none());
}

#[test]
fn a_truncated_frame_is_an_error_not_a_silent_success() {
    let mut wire = 10u32.to_le_bytes().to_vec();
    wire.extend_from_slice(b"only four");
    let mut reader = BufReader::new(Cursor::new(wire));
    assert!(read_frame(&mut reader).is_err());
}

#[test]
fn a_peer_claiming_an_enormous_frame_is_refused_before_allocating() {
    // The length is the peer's claim, not a fact. Believing it is how a
    // four-byte header becomes a four-gigabyte allocation.
    let wire = u32::MAX.to_le_bytes().to_vec();
    let mut reader = BufReader::new(Cursor::new(wire));
    let err = read_frame(&mut reader).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(format!("{err}").contains("announced"), "{err}");
}

#[test]
fn a_sealed_message_survives_the_round_trip() {
    let (host, guest) = sessions();
    let mut sending = Counter::default();
    let mut receiving = Counter::default();

    let mut wire = Vec::new();
    let plain = Msg {
        n: 7,
        text: "hello".into(),
    };
    let bytes = serde_json::to_vec(&plain).unwrap();
    let mut sealed = vec![0u8; bytes.len() + crate::crypto::TAG_LEN];
    let n = host
        .seal_control(sending.take(), &bytes, &mut sealed)
        .unwrap();
    wire.extend_from_slice(&(n as u32).to_le_bytes());
    wire.extend_from_slice(&sealed[..n]);

    let mut reader = BufReader::new(Cursor::new(wire));
    let got: Msg = read_sealed(&mut reader, &guest, &mut receiving)
        .unwrap()
        .unwrap();
    assert_eq!(got, plain);
}

#[test]
fn a_sealed_message_that_was_tampered_with_is_refused() {
    let (host, guest) = sessions();
    let mut sending = Counter::default();
    let mut receiving = Counter::default();

    let bytes = serde_json::to_vec(&Msg {
        n: 1,
        text: "x".into(),
    })
    .unwrap();
    let mut sealed = vec![0u8; bytes.len() + crate::crypto::TAG_LEN];
    let n = host
        .seal_control(sending.take(), &bytes, &mut sealed)
        .unwrap();
    sealed[4] ^= 0x01;

    let mut wire = (n as u32).to_le_bytes().to_vec();
    wire.extend_from_slice(&sealed[..n]);
    let mut reader = BufReader::new(Cursor::new(wire));
    assert!(read_sealed::<Msg, _>(&mut reader, &guest, &mut receiving).is_err());
}

#[test]
fn counters_number_messages_in_order() {
    let mut c = Counter::default();
    assert_eq!(c.take(), 0);
    assert_eq!(c.take(), 1);
    assert_eq!(c.take(), 2);
}
