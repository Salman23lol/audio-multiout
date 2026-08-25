//! The whole path, on real hardware: capture, equalise, send, receive, play.
//!
//! The other tests prove each half in isolation — the wire format and jitter
//! buffer without a network, the host and receiver over loopback without an
//! audio device. This one proves the seam between them, which is the claim the
//! feature actually rests on: **a room carries the same audio the speakers
//! get, through the same engine, and comes out of a real device at the other
//! end.**
//!
//! It opens real Windows audio endpoints, so it is `#[ignore]`d and runs with
//! `cargo test -- --ignored`.

use std::time::{Duration, Instant};

/// Progress markers.
///
/// A hardware test that can hang is very hard to diagnose from a bare timeout;
/// these turn "it stopped somewhere" into "it stopped after opening playback".
/// That is exactly how the shutdown deadlock below was found.
macro_rules! step {
    ($($arg:tt)*) => { eprintln!("[step] {}", format_args!($($arg)*)) };
}

use multiout_engine::{Engine, EngineConfig, Playback, devices};
use multiout_net::crypto::RoomKey;
use multiout_net::host::{Room, RoomConfig};
use multiout_net::receiver;

/// Start the engine on whichever device will actually let us capture it.
///
/// A source has to be opened for loopback, and a device another program holds
/// exclusively cannot be — which on a machine somebody is using is common
/// enough that trying only the default one would make this test a coin toss.
/// Each device is tried in turn, and the reasons are printed if none work.
fn start_engine() -> Option<Engine> {
    let entries = devices::output_devices().ok()?;
    if entries.len() < 2 {
        eprintln!("skipping: fewer than two output devices");
        return None;
    }

    let mut refusals = Vec::new();
    for source in 0..entries.len() {
        let target = (0..entries.len()).find(|i| *i != source)?;
        match Engine::start(EngineConfig {
            eq: Default::default(),
            source,
            targets: vec![(target, 1.0)],
            latency_ms: 80,
        }) {
            Ok(engine) => {
                eprintln!(
                    "capturing \"{}\", mirroring to \"{}\"",
                    entries[source].name, entries[target].name
                );
                return Some(engine);
            }
            Err(e) => refusals.push(format!("  {}: {e:#}", entries[source].name)),
        }
    }

    eprintln!("skipping: no device could be captured");
    for line in &refusals {
        eprintln!("{line}");
    }
    None
}

fn wait_for(what: &str, timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!("timed out waiting for {what}");
    false
}

#[test]
#[ignore = "needs two real output devices"]
fn a_room_carries_engine_audio_to_a_real_speaker() {
    let Some(engine) = start_engine() else {
        return;
    };

    // Hosting: a share of the same fan-out that feeds the speaker.
    step!("engine started");
    let mut tap = engine.add_tap(500).expect("a tap should open");
    step!("tap opened: {} Hz, {} ch", tap.sample_rate, tap.channels);
    let rate = tap.sample_rate;
    let channels = tap.channels;
    let audio = tap.take_audio().expect("the tap should carry audio");

    let key = RoomKey::generate().expect("randomness");
    let room = Room::open(
        RoomConfig {
            room: "End To End".into(),
            key: key.clone(),
            control_port: 0,
            sample_rate: rate,
            channels,
            frames_per_packet: multiout_net::protocol::FRAMES_PER_PACKET,
            advertise: false,
        },
        audio,
    )
    .expect("the room should open");

    step!("room open on port {}", room.control_port());

    // Receiving: a real device, driven through the same Player a mirrored
    // output uses.
    let (playback, prod) = Playback::open("", rate, channels, 40).expect("an output should open");
    step!("playback opened on \"{}\"", playback.info().device);
    let (listener, joined) = receiver::join(
        &format!("127.0.0.1:{}", room.control_port()),
        &key,
        "Loopback",
        prod,
    )
    .expect("joining should work");

    step!("joined");
    assert_eq!(joined.sample_rate, rate, "the room changed the sample rate");
    assert_eq!(
        joined.channels, channels,
        "the room changed the channel count"
    );

    assert!(
        wait_for(
            "the host to see the receiver",
            Duration::from_secs(10),
            || { room.status().receivers.len() == 1 }
        ),
        "the receiver never appeared on the host"
    );

    assert!(
        wait_for(
            "audio to cross the network",
            Duration::from_secs(15),
            || { listener.status().packets > 50 }
        ),
        "no audio reached the receiver: a room must keep sending even when the          source is quiet, or a paused host cannot be told from a broken one"
    );

    // Steady state, not the first packet to arrive: what matters is that the
    // cushion fills and stays filled, which is what makes a late or reordered
    // packet repairable.
    assert!(
        wait_for("the jitter buffer to fill", Duration::from_secs(10), || {
            listener.status().buffered_ms > 0
        }),
        "the cushion never filled: {:?}",
        listener.status()
    );

    let status = listener.status();
    assert_eq!(
        status.state,
        receiver::Connection::Playing,
        "the receiver is not playing: {:?}",
        status.state
    );
    assert_eq!(status.lost, 0, "audio was lost over loopback: {status:?}");

    // And the speaker at the far end is being fed.
    //
    // Not zero dropouts: whichever device this ends up capturing may have
    // nothing playing into it. What would be a fault is permanent starvation,
    // which at one packet every 5 ms would be around 400 dropouts in two
    // seconds. Twenty tells the two apart with room to spare.
    std::thread::sleep(Duration::from_secs(2));
    let settled = playback.underruns();
    std::thread::sleep(Duration::from_secs(2));
    let dropouts = playback.underruns() - settled;
    assert!(
        dropouts < 20,
        "the speaker ran dry {dropouts} times in two seconds — the chain is not keeping up"
    );

    assert!(
        engine.fault().is_none(),
        "the engine faulted: {:?}",
        engine.fault()
    );

    step!("assertions passed; tearing down");
    listener.leave();
    step!("listener left");
    room.close();
    step!("room closed");
    drop(playback);
    step!("playback dropped");
    engine.stop();
}
