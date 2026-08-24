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

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
struct Msg {
    n: u32,
    text: String,
}

#[test]
fn messages_are_recovered_from_a_stream_that_split_them() {
    // TCP does not preserve message boundaries. Two messages arriving as one
    // read, split anywhere, must still come back as two.
    let wire = b"{\"n\":1,\"text\":\"one\"}\n{\"n\":2,\"text\":\"two\"}\n";
    let mut reader = BufReader::new(Cursor::new(&wire[..]));

    let a: Msg = read_json(&mut reader).unwrap().unwrap();
    let b: Msg = read_json(&mut reader).unwrap().unwrap();
    assert_eq!(
        a,
        Msg {
            n: 1,
            text: "one".into()
        }
    );
    assert_eq!(
        b,
        Msg {
            n: 2,
            text: "two".into()
        }
    );

    // And a clean close reads as "no more", not as an error.
    assert!(read_json::<Msg, _>(&mut reader).unwrap().is_none());
}

#[test]
fn a_truncated_message_is_an_error_not_a_silent_success() {
    let mut reader = BufReader::new(Cursor::new(&b"{\"n\":1,\"tex"[..]));
    assert!(read_json::<Msg, _>(&mut reader).is_err());
}

#[test]
fn a_peer_that_never_sends_a_newline_cannot_exhaust_memory() {
    // Without a cap this is a one-line denial of service: keep sending, never
    // terminate, watch the buffer grow until the process dies.
    let flood = vec![b'x'; MAX_CONTROL_LINE * 4];
    let mut reader = BufReader::new(Cursor::new(flood));
    let err = read_json::<Msg, _>(&mut reader).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn rubbish_on_the_control_channel_is_an_error() {
    let mut reader = BufReader::new(Cursor::new(&b"not json at all\n"[..]));
    assert!(read_json::<Msg, _>(&mut reader).is_err());
}

/* ------------------------------------------------------------------ code -- */

#[test]
fn a_code_is_matched_the_way_people_read_it_out() {
    assert!(code_matches("412908", "412908"));
    assert!(code_matches("412908", "412 908"));
    assert!(code_matches("412 908", "412-908"));
    assert!(code_matches("Blue Room", "blueroom"));
    assert!(code_matches("abc", "ABC"));
}

#[test]
fn a_wrong_code_is_refused() {
    assert!(!code_matches("412908", "412907"));
    assert!(!code_matches("412908", ""));
    assert!(!code_matches("412908", "41290"));
}

#[test]
fn a_room_with_no_code_is_open() {
    assert!(code_matches("", "anything"));
    assert!(code_matches("   ", ""));
}
