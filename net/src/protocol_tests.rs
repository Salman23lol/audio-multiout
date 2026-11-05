//! Packets arriving from a network are attacker-controlled input. These tests
//! exist mostly to prove that nothing here panics, over-allocates or reads past
//! the end when a packet lies about itself.

use super::*;

fn header(frames: u16, channels: u8) -> AudioHeader {
    AudioHeader {
        format: Format::PcmS16Le,
        channels,
        sample_rate: 48_000,
        session: 0x0123_4567_89ab_cdef,
        seq: 42,
        stamp_us: 1_234_567,
        frames,
    }
}

fn round_trip(samples: &[f32], channels: u8) -> (AudioHeader, Vec<f32>) {
    let frames = (samples.len() / channels as usize) as u16;
    let h = header(frames, channels);
    let mut buf = vec![0u8; MAX_PACKET];
    let len = encode(&mut buf, &h, samples);
    let got = decode_header(&buf[..len]).expect("our own packet should decode");
    let mut out = Vec::new();
    decode_samples(&buf[..len], &got, &mut out);
    (got, out)
}

#[test]
fn a_packet_survives_the_round_trip() {
    let samples: Vec<f32> = (0..480).map(|i| (i as f32 / 480.0) * 2.0 - 1.0).collect();
    let (got, out) = round_trip(&samples, 2);

    assert_eq!(got, header(240, 2));
    assert_eq!(out.len(), samples.len());
    for (a, b) in samples.iter().zip(&out) {
        // 16-bit quantisation is the only loss allowed.
        assert!((a - b).abs() < 1.0 / 32_000.0, "{a} became {b}");
    }
}

#[test]
fn full_scale_is_not_wrapped() {
    // Over-full-scale input must clamp. Wrapping would turn the loudest
    // moment in a track into a click at the far end.
    let (_, out) = round_trip(&[1.0, -1.0, 1.4, -1.4], 2);
    for v in out {
        assert!((-1.001..=1.001).contains(&v), "{v} escaped full scale");
    }
}

#[test]
fn a_packet_fits_inside_one_datagram() {
    let samples = vec![0.0f32; FRAMES_PER_PACKET * 2];
    let h = header(FRAMES_PER_PACKET as u16, 2);
    let mut buf = vec![0u8; MAX_PACKET];
    let len = encode(&mut buf, &h, &samples);
    // Comfortably inside a 1500-byte MTU, so IP never has to fragment audio.
    assert!(len <= 1200, "a packet is {len} bytes");
}

/* ------------------------------------------------------------- rejection -- */

#[test]
fn anything_shorter_than_a_header_is_refused() {
    for n in 0..HEADER_LEN {
        assert_eq!(decode_header(&vec![0u8; n]), Err(PacketError::TooShort));
    }
}

#[test]
fn traffic_that_is_not_ours_is_refused() {
    let mut buf = vec![0u8; MAX_PACKET];
    encode(&mut buf, &header(1, 2), &[0.0, 0.0]);
    buf[0] = b'X';
    assert_eq!(decode_header(&buf), Err(PacketError::BadMagic));
}

#[test]
fn a_future_version_is_refused_by_number() {
    let mut buf = vec![0u8; MAX_PACKET];
    encode(&mut buf, &header(1, 2), &[0.0, 0.0]);
    buf[4] = 9;
    assert_eq!(decode_header(&buf), Err(PacketError::Version(9)));
}

#[test]
fn impossible_claims_are_refused() {
    let mut base = vec![0u8; MAX_PACKET];
    encode(&mut base, &header(1, 2), &[0.0, 0.0]);

    let mut buf = base.clone();
    buf[6] = 200;
    assert_eq!(decode_header(&buf), Err(PacketError::UnknownFormat(200)));

    for bad in [0u8, (MAX_CHANNELS + 1) as u8, 255] {
        let mut buf = base.clone();
        buf[7] = bad;
        assert_eq!(decode_header(&buf), Err(PacketError::Channels(bad)));
    }

    for bad in [0u32, 1, MAX_SAMPLE_RATE + 1, u32::MAX] {
        let mut buf = base.clone();
        buf[8..12].copy_from_slice(&bad.to_le_bytes());
        assert_eq!(decode_header(&buf), Err(PacketError::SampleRate(bad)));
    }

    for bad in [0u16, (MAX_FRAMES + 1) as u16, u16::MAX] {
        let mut buf = base.clone();
        buf[32..34].copy_from_slice(&bad.to_le_bytes());
        assert_eq!(decode_header(&buf), Err(PacketError::Frames(bad)));
    }
}

#[test]
fn a_header_promising_more_than_it_delivers_is_refused() {
    // The one that matters: believe this and a receiver reads past the end of
    // the datagram it was handed.
    let mut buf = vec![0u8; MAX_PACKET];
    let len = encode(&mut buf, &header(240, 2), &vec![0.0; 480]);
    let truncated = &buf[..len - 100];
    match decode_header(truncated) {
        Err(PacketError::Truncated { want, got }) => {
            assert_eq!(want, 960);
            assert_eq!(got, 860);
        }
        other => panic!("truncation was not caught: {other:?}"),
    }
}

#[test]
fn a_bigger_packet_than_claimed_is_still_read_correctly() {
    // Trailing bytes are somebody else's problem, not a reason to drop audio.
    let mut buf = vec![7u8; MAX_PACKET];
    let len = encode(&mut buf, &header(2, 2), &[0.5, -0.5, 0.25, -0.25]);
    let h = decode_header(&buf[..len + 64]).expect("padding is not corruption");
    let mut out = Vec::new();
    decode_samples(&buf, &h, &mut out);
    assert_eq!(out.len(), 4);
    assert!((out[0] - 0.5).abs() < 1e-3);
}

#[test]
fn no_random_bytes_ever_panic() {
    // A crude sweep: every packet-shaped run of bytes must come back as either
    // a header or an error, never a panic.
    let mut state = 0x1234_5678u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for _ in 0..2_000 {
        let len = (next() as usize) % (MAX_PACKET + 8);
        let mut buf: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        // Half of them wear our magic, so validation is actually reached.
        if len >= HEADER_LEN && next() % 2 == 0 {
            buf[0..4].copy_from_slice(&MAGIC);
            buf[4] = VERSION;
        }
        if let Ok(h) = decode_header(&buf) {
            let mut out = Vec::new();
            decode_samples(&buf, &h, &mut out);
            assert_eq!(out.len(), h.frames as usize * h.channels as usize);
        }
    }
}

/* --------------------------------------------------------------- control -- */

#[test]
fn control_messages_survive_json() {
    let join = Request::Join {
        name: "Studio PC".into(),
        audio_port: 45_555,
        protocol: VERSION,
    };
    let text = serde_json::to_string(&join).unwrap();
    assert!(text.contains("\"type\":\"join\""), "{text}");
    match serde_json::from_str::<Request>(&text).unwrap() {
        Request::Join {
            name, audio_port, ..
        } => {
            assert_eq!(name, "Studio PC");
            assert_eq!(audio_port, 45_555);
        }
        other => panic!("came back as {other:?}"),
    }
}

#[test]
fn an_unknown_control_message_is_an_error_not_a_panic() {
    assert!(serde_json::from_str::<Request>("{\"type\":\"detonate\"}").is_err());
    assert!(serde_json::from_str::<Request>("not json at all").is_err());
    assert!(serde_json::from_str::<Response>("{}").is_err());
}

#[test]
fn an_advert_never_carries_anything_secret() {
    let advert = Advert {
        magic: ADVERT_MAGIC.into(),
        room: "Living room".into(),
        control_port: 45_000,
        sample_rate: 48_000,
        channels: 2,
        receivers: 2,
    };
    let text = serde_json::to_string(&advert).unwrap();
    assert!(text.contains("Living room"));
    // Broadcast reaches the whole subnet. It may say a room exists and how to
    // reach it; it must never carry what would let somebody in.
    for secret in ["key", "code", "psk", "secret"] {
        assert!(!text.contains(secret), "advert mentions {secret}: {text}");
    }
}
