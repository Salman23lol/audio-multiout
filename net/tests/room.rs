//! A host and its receivers, over real sockets on the loopback interface.
//!
//! The unit tests prove the buffer and the wire format behave; these prove the
//! threads, sockets and handshakes fit together — and, most importantly, the
//! promise the brief makes about receivers: **one receiver must never be able
//! to affect another, or the host.**
//!
//! Timing is real here, so every wait is a deadline with a generous margin
//! rather than a fixed sleep: a slow machine should make these tests slower,
//! never flaky.

use std::io::Read;
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::{Duration, Instant};

use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Observer, Producer, Split};

use multiout_net::crypto::RoomKey;
use multiout_net::host::{Room, RoomConfig};
use multiout_net::receiver;

const RATE: u32 = 48_000;
const CH: u16 = 2;
const FRAMES: usize = 240;

/// Ports for test rooms, handed out so that no two of them can collide.
///
/// `control_port: 0` does not mean "any free port" — it means "start at the
/// well-known one and walk up twenty", which is right for an app where a
/// receiver has to be able to guess where a host is listening, and wrong for a
/// suite that opens twenty rooms at once. Sharing those twenty slots, one
/// test's receiver reaches another test's room, is correctly turned away for
/// not knowing its key, and reports "wrong room key" about a room it was never
/// looking for.
///
/// Spaced by more than the twenty a room may walk through, so the ranges cannot
/// overlap either.
static NEXT_ROOM_PORT: AtomicU16 = AtomicU16::new(46_000);

fn a_port() -> u16 {
    NEXT_ROOM_PORT.fetch_add(32, Ordering::Relaxed)
}

fn config(key: RoomKey) -> RoomConfig {
    RoomConfig {
        room: "Test Room".into(),
        key,
        control_port: a_port(),
        sample_rate: RATE,
        channels: CH,
        frames_per_packet: FRAMES,
        // Never put test traffic on a real network.
        advertise: false,
    }
}

/// A room fed by a thread producing a steady tone, so what arrives can be
/// checked for being audio rather than silence.
struct Source {
    running: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Source {
    fn start(mut prod: ringbuf::HeapProd<f32>) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        let thread = std::thread::spawn(move || {
            let mut phase = 0.0f32;
            let block = vec![0.0f32; FRAMES * CH as usize];
            let mut block = block;
            while flag.load(Ordering::Relaxed) {
                for f in 0..FRAMES {
                    let v = (phase).sin() * 0.5;
                    phase += std::f32::consts::TAU * 440.0 / RATE as f32;
                    block[f * 2] = v;
                    block[f * 2 + 1] = v;
                }
                prod.push_slice(&block);
                // One packet's worth every 5 ms: the rate a real capture
                // would deliver it.
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        Self {
            running,
            thread: Some(thread),
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn a_key() -> RoomKey {
    RoomKey::generate().expect("the machine should have randomness")
}

fn open_room(key: &RoomKey) -> (Room, Source) {
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let room = Room::open(config(key.clone()), cons).expect("a room should open");
    (room, Source::start(prod))
}

/// Wait for something to become true, or fail saying what never happened.
fn wait_for(what: &str, timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {what}");
}

/// A receiver plus the ring buffer its "speaker" would drain.
struct Client {
    listener: receiver::Listener,
    cons: ringbuf::HeapCons<f32>,
}

fn join(room: &Room, key: &RoomKey, name: &str) -> Result<Client, String> {
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let addr = format!("127.0.0.1:{}", room.control_port());
    match receiver::join(&addr, key, name, prod) {
        Ok((listener, _)) => Ok(Client { listener, cons }),
        Err(e) => Err(format!("{e}")),
    }
}

/// `expect` needs `Debug`, and a `Client` owns threads and sockets that have
/// no business printing themselves. This says the same thing without it.
fn ok(result: Result<Client, String>) -> Client {
    match result {
        Ok(c) => c,
        Err(e) => panic!("could not join: {e}"),
    }
}

/* ------------------------------------------------------------ the basics -- */

#[test]
fn a_receiver_joins_and_hears_audio() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let mut client = ok(join(&room, &key, "Kitchen"));

    wait_for("audio to arrive", Duration::from_secs(10), || {
        client.cons.occupied_len() > FRAMES * CH as usize * 4
    });

    // What arrived has to be the tone, not silence: a receiver that plays
    // nothing at all would otherwise pass every test here.
    let mut buf = vec![0.0f32; FRAMES * CH as usize * 4];
    let got = client.cons.pop_slice(&mut buf);
    let peak = buf[..got].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(peak > 0.2, "what arrived was silence (peak {peak})");

    let status = client.listener.status();
    assert!(status.packets > 0, "no packets were counted");
    assert_eq!(status.room, "Test Room");
}

#[test]
fn the_host_sees_who_is_listening() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let _client = ok(join(&room, &key, "Front Room"));

    wait_for("the receiver to be listed", Duration::from_secs(5), || {
        room.status().receivers.len() == 1
    });
    let status = room.status();
    assert_eq!(status.receivers[0].name, "Front Room");

    // And its report reaches the host, so the UI can show buffer health.
    wait_for("a report from the receiver", Duration::from_secs(6), || {
        room.status().receivers[0].report.buffered_ms > 0
    });
}

#[test]
fn a_wrong_key_is_turned_away() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let err = join(&room, &a_key(), "Intruder")
        .err()
        .expect("a different key must not get in");
    assert!(err.contains("key"), "unhelpful refusal: {err}");

    // And nothing is left behind on the host.
    std::thread::sleep(Duration::from_millis(300));
    assert!(room.status().receivers.is_empty());
}

#[test]
fn the_host_can_remove_a_receiver() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let client = ok(join(&room, &key, "Uninvited"));
    wait_for("the receiver to appear", Duration::from_secs(5), || {
        room.status().receivers.len() == 1
    });

    let id = room.status().receivers[0].id;
    assert!(room.remove(id));

    wait_for("the receiver to be dropped", Duration::from_secs(8), || {
        room.status().receivers.is_empty()
    });
    // The receiver learns it was removed rather than retrying for ever.
    wait_for("the receiver to notice", Duration::from_secs(8), || {
        matches!(
            client.listener.status().state,
            receiver::Connection::Stopped(_)
        )
    });
}

/* --------------------------------------------------- more than one of them -- */

#[test]
fn several_receivers_are_served_at_once() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let mut a = ok(join(&room, &key, "One"));
    let b = ok(join(&room, &key, "Two"));
    let c = ok(join(&room, &key, "Three"));

    wait_for("all three to be listed", Duration::from_secs(6), || {
        room.status().receivers.len() == 3
    });

    let enough = FRAMES * CH as usize * 4;
    wait_for("all three to be playing", Duration::from_secs(12), || {
        a.cons.occupied_len() > enough
            && b.cons.occupied_len() > enough
            && c.cons.occupied_len() > enough
    });

    for (name, client) in [("One", &a), ("Two", &b), ("Three", &c)] {
        let s = client.listener.status();
        assert!(s.packets > 0, "{name} received nothing");
        assert_eq!(
            s.state,
            receiver::Connection::Playing,
            "{name} is not playing"
        );
    }

    // Draining one must not disturb the others.
    let mut sink = vec![0.0f32; enough];
    a.cons.pop_slice(&mut sink);
    assert!(b.cons.occupied_len() > 0 && c.cons.occupied_len() > 0);
}

#[test]
fn a_receiver_that_stops_draining_does_not_affect_the_others() {
    // The promise the whole design rests on. `slow` never empties its ring
    // buffer, which is what a machine whose audio device has stalled looks
    // like. `healthy` must keep playing regardless.
    let key = a_key();
    let (room, _src) = open_room(&key);
    let slow = ok(join(&room, &key, "Stalled"));
    let mut healthy = ok(join(&room, &key, "Fine"));

    wait_for("both to be listed", Duration::from_secs(6), || {
        room.status().receivers.len() == 2
    });

    // Let the stalled one fill up and stay full.
    wait_for(
        "the stalled receiver to fill",
        Duration::from_secs(10),
        || slow.cons.occupied_len() > 0,
    );

    let mut sink = vec![0.0f32; FRAMES * CH as usize];
    let mut drained = 0usize;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && drained < FRAMES * CH as usize * 20 {
        drained += healthy.cons.pop_slice(&mut sink);
        std::thread::sleep(Duration::from_millis(5));
    }

    assert!(
        drained >= FRAMES * CH as usize * 20,
        "the healthy receiver only got {drained} samples while another was stalled"
    );
    assert_eq!(
        healthy.listener.status().state,
        receiver::Connection::Playing
    );

    // And the host is still sending, not stuck behind the stalled one.
    let before = room.status().packets_sent;
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        room.status().packets_sent > before,
        "the host stopped sending while a receiver was stalled"
    );
}

/* ------------------------------------------------------------- recovery -- */

#[test]
fn a_receiver_reconnects_when_the_host_comes_back() {
    // Wi-Fi drops, a host restarts. Nobody should have to click Join again.
    //
    // The key outlives the room deliberately: the same room reopening is the
    // same room, and a receiver that had to be told a new secret every time
    // its host restarted would not be reconnecting in any useful sense.
    let key = a_key();
    let port;
    let mut client;
    {
        let (room, _src) = open_room(&key);
        port = room.control_port();
        client = ok(join(&room, &key, "Persistent"));
        wait_for("audio before the drop", Duration::from_secs(10), || {
            client.cons.occupied_len() > FRAMES * CH as usize
        });
        // Room closes here, taking every thread with it.
    }

    wait_for("the receiver to notice", Duration::from_secs(20), || {
        matches!(
            client.listener.status().state,
            receiver::Connection::Reconnecting(_) | receiver::Connection::Stopped(_)
        )
    });

    // The host returns on the same port.
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let mut cfg = config(key.clone());
    cfg.control_port = port;
    let room = Room::open(cfg, cons).expect("the room should reopen");
    let _src = Source::start(prod);

    // The state goes in the message because "it did not come back" is not a
    // finding: reconnecting is a receiver still trying, stopped is one that
    // gave up, and those want opposite investigations.
    let deadline = Instant::now() + Duration::from_secs(30);
    while client.listener.status().state != receiver::Connection::Playing {
        assert!(
            Instant::now() < deadline,
            "the receiver never came back; it got as far as {:?}",
            client.listener.status().state
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        client.listener.status().reconnects >= 1,
        "it never counted a reconnection"
    );

    // Drain whatever was buffered from before, then prove fresh audio flows.
    let mut sink = vec![0.0f32; 1 << 16];
    while client.cons.pop_slice(&mut sink) > 0 {}
    wait_for("audio after the reconnect", Duration::from_secs(15), || {
        client.cons.occupied_len() > FRAMES * CH as usize
    });
    assert_eq!(room.status().receivers.len(), 1);
}

#[test]
fn leaving_a_room_removes_you_from_it() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let client = ok(join(&room, &key, "Passing Through"));
    wait_for("to be listed", Duration::from_secs(5), || {
        room.status().receivers.len() == 1
    });

    client.listener.leave();

    wait_for("to be gone", Duration::from_secs(8), || {
        room.status().receivers.is_empty()
    });
}

/* --------------------------------------------------------------- refusal -- */

#[test]
fn a_host_that_is_not_there_fails_immediately_rather_than_hanging() {
    // Port 1 is never one of ours; this must come back as an error quickly,
    // not sit in a retry loop while somebody waits.
    let started = Instant::now();
    let (prod, _cons) = HeapRb::<f32>::new(1024).split();
    let err = match receiver::join("127.0.0.1:1", &a_key(), "Nobody", prod) {
        Ok(_) => panic!("something answered on a port nothing should be on"),
        Err(e) => e,
    };
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "it hung for {:?}",
        started.elapsed()
    );
    assert!(!format!("{err}").is_empty());
}

#[test]
fn an_address_off_the_local_network_is_refused_before_connecting() {
    let (prod, _cons) = HeapRb::<f32>::new(1024).split();
    let err = match receiver::join("8.8.8.8:45778", &a_key(), "Remote", prod) {
        Ok(_) => panic!("a room reached off the local network"),
        Err(e) => e,
    };
    assert!(format!("{err}").contains("local network"), "{err}");
}

/// The engine can stop and start under a room — changing the buffer size is
/// exactly that — and the tap the room was opened with dies with it. What the
/// listeners must hear is a pause and then the music, not silence forever.
#[test]
fn a_room_follows_the_engine_being_restarted() {
    let key = a_key();
    let (room, first) = open_room(&key);
    let mut client = ok(join(&room, &key, "Kitchen"));

    wait_for("audio before the restart", Duration::from_secs(10), || {
        client.cons.occupied_len() > FRAMES * CH as usize * 4
    });

    // The old source goes away, exactly as it does when the engine is stopped.
    drop(first);
    std::thread::sleep(Duration::from_millis(300));
    client.cons.clear();

    // A new source, as a restarted engine would hand over.
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    room.replace_source(cons)
        .expect("the room should take a new source");
    let _second = Source::start(prod);

    wait_for("audio after the restart", Duration::from_secs(10), || {
        client.cons.occupied_len() > FRAMES * CH as usize * 4
    });

    // And nobody was thrown out along the way.
    assert_eq!(
        room.status().receivers.len(),
        1,
        "the receiver should have stayed through the interruption"
    );
}

/// A host that goes away mid-sentence must not look like a wrong key.
///
/// Both end the same way — the connection is taken and then dropped without a
/// word, because a host given the wrong key deliberately says nothing at all —
/// and one of them is terminal while the other must be retried. Telling them
/// apart by whether the key has ever worked is the whole of the fix; getting it
/// wrong stops a receiver for ever because its host restarted at an awkward
/// moment.
#[test]
fn a_host_that_hangs_up_without_a_word_is_not_a_wrong_key() {
    let key = a_key();
    let port;
    let client;
    {
        let (room, _src) = open_room(&key);
        port = room.control_port();
        client = ok(join(&room, &key, "Persistent"));
        wait_for("the first connection", Duration::from_secs(10), || {
            client.listener.status().state == receiver::Connection::Playing
        });
    }

    // Something is listening on the port and hangs up on everybody, which is
    // exactly what a host on its way down does to a join that arrives a moment
    // too late.
    // The receiver will only ever come back to the address it joined, so this
    // has to be that exact port. Windows can hold a just-closed one for a
    // moment, so it is worth waiting for rather than asserting about.
    let door = {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match TcpListener::bind(("127.0.0.1", port)) {
                Ok(door) => break door,
                Err(e) if Instant::now() >= deadline => {
                    panic!("the room's port never came free again: {e}")
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    };
    let closing = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        door.set_nonblocking(true).expect("nonblocking");
        while Instant::now() < deadline {
            match door.accept() {
                // Read what was said, then hang up without answering — which
                // is precisely what a host does when the key is wrong, and
                // what one on its way down does to a join that arrived a
                // moment too late. Reading first matters: closing on unread
                // data resets the connection instead, and a reset is an error
                // rather than the silence this is about.
                Ok((mut stream, _)) => {
                    let mut swallow = [0u8; 1024];
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                    let _ = stream.read(&mut swallow);
                    drop(stream);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    });

    // It must keep trying rather than deciding the key went wrong.
    let deadline = Instant::now() + Duration::from_secs(12);
    while Instant::now() < deadline {
        if let receiver::Connection::Stopped(reason) = client.listener.status().state {
            panic!("it gave up on a host that merely hung up: {reason}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        matches!(
            client.listener.status().state,
            receiver::Connection::Reconnecting(_)
        ),
        "it should still be trying"
    );

    closing.join().expect("the door should close");
}

/// The first time, though, silence is the only answer a wrong key ever gets.
#[test]
fn a_wrong_key_still_gives_up_at_once() {
    let (room, _src) = open_room(&a_key());
    // `expect_err` needs `Debug` on the success type, and a `Client` owns
    // threads that have no business printing themselves.
    let said = match join(&room, &RoomKey::generate().unwrap(), "Chancer") {
        Err(said) => said,
        Ok(_) => panic!("a stranger got in"),
    };
    assert!(said.contains("wrong room key"), "unhelpful refusal: {said}");
}

/// A source that plays nothing at all, at the rate a real capture would.
///
/// Silence is not a rare state. It is a paused track, a gap between them, a
/// muted app, and a laptop sitting on a desk all afternoon with a room open.
struct Quiet {
    running: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Quiet {
    fn start(mut prod: ringbuf::HeapProd<f32>) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        let thread = std::thread::spawn(move || {
            let block = vec![0.0f32; FRAMES * CH as usize];
            while flag.load(Ordering::Relaxed) {
                prod.push_slice(&block);
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        Self {
            running,
            thread: Some(thread),
        }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A room nobody is playing anything into should cost almost nothing to keep
/// open, and must still be a room.
#[test]
fn a_silent_room_costs_almost_nothing_to_hold_open() {
    let key = a_key();
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let room = Room::open(config(key.clone()), cons).expect("the room should open");
    let _quiet = Quiet::start(prod);
    let client = ok(join(&room, &key, "Idle"));

    wait_for("the receiver to settle", Duration::from_secs(10), || {
        client.listener.status().state == receiver::Connection::Playing
    });

    // Measure over a stretch long enough for the average to mean something.
    let before = room.status();
    std::thread::sleep(Duration::from_secs(2));
    let after = room.status();

    let packets = after.packets_sent - before.packets_sent;
    let bytes = after.bytes_sent - before.bytes_sent;
    assert!(
        packets > 100,
        "a silent room stopped sending altogether ({packets} packets), \
         which is indistinguishable from a broken one"
    );

    let each = bytes / packets;
    assert!(
        each < 120,
        "silence still cost {each} bytes a packet, so it is being spelled out"
    );

    // And it is still a room: the listener is playing, not merely connected.
    assert_eq!(
        client.listener.status().state,
        receiver::Connection::Playing
    );
    assert_eq!(room.status().receivers.len(), 1);
}

/// The saving has to be a saving, not a change of subject: a room with music
/// in it still sends the music.
#[test]
fn audio_still_costs_what_audio_costs() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let client = ok(join(&room, &key, "Listening"));

    wait_for("audio to flow", Duration::from_secs(10), || {
        client.cons.occupied_len() > FRAMES * CH as usize
    });

    let before = room.status();
    std::thread::sleep(Duration::from_secs(2));
    let after = room.status();

    let packets = after.packets_sent - before.packets_sent;
    assert!(
        packets > 100,
        "the room stopped sending ({packets} packets)"
    );
    let each = (after.bytes_sent - before.bytes_sent) / packets;
    assert!(
        each > 900,
        "a tone was sent in {each} bytes a packet, so something is being dropped"
    );
}

/// The figure a host is shown has to be what the room costs now, not what it
/// has averaged since it opened — those are wildly different for a room that
/// played for an hour and has been paused for ten minutes, and the one worth
/// showing is the one that answers "does this fit down my upload".
#[test]
fn the_rate_reported_is_the_rate_now() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let client = ok(join(&room, &key, "Listening"));

    wait_for("audio to flow", Duration::from_secs(10), || {
        client.cons.occupied_len() > FRAMES * CH as usize
    });
    // The rate is measured over the last second, so there has to have been one.
    wait_for("a rate to be measured", Duration::from_secs(10), || {
        room.status().bits_per_second > 0
    });

    let playing = room.status().bits_per_second;
    // Stereo 48 kHz in 16-bit is about 1.6 Mbit/s, and this is one listener.
    assert!(
        (1_000_000..3_000_000).contains(&playing),
        "a playing room reported {playing} bit/s, which is not what stereo \
         48 kHz costs"
    );
}

/// And it has to come back down. A rate that only moved while sending would
/// freeze at its last value the moment a room went quiet, which is exactly
/// when somebody looking at it wants the truth.
#[test]
fn the_rate_falls_when_the_room_goes_quiet() {
    let key = a_key();
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let room = Room::open(config(key.clone()), cons).expect("the room should open");
    let src = Source::start(prod);
    let client = ok(join(&room, &key, "Listening"));

    wait_for("audio to flow", Duration::from_secs(10), || {
        client.cons.occupied_len() > FRAMES * CH as usize
    });
    wait_for("a playing rate", Duration::from_secs(10), || {
        room.status().bits_per_second > 1_000_000
    });

    // The music stops. What is left is the keepalive, which is now a header
    // and a tag rather than a thousand bytes of zeros.
    drop(src);
    wait_for("the rate to fall", Duration::from_secs(10), || {
        let now = room.status().bits_per_second;
        now > 0 && now < 400_000
    });

    // Still a room, though: it went quiet, it did not go away.
    assert_eq!(
        client.listener.status().state,
        receiver::Connection::Playing
    );
    assert!(
        room.status().bits_per_second > 0,
        "the room stopped sending"
    );
}

/// Removal, though, is meant to stick.
///
/// It can afford to be terminal because it does not rely on the message
/// arriving: the host holds the receiver out and refuses the rejoin, so a lost
/// goodbye ends the same way.
#[test]
fn a_removed_receiver_still_stops_for_good() {
    let key = a_key();
    let (room, _src) = open_room(&key);
    let client = ok(join(&room, &key, "Unwanted"));

    wait_for("the receiver to be listed", Duration::from_secs(10), || {
        room.status().receivers.len() == 1
    });
    let id = room.status().receivers[0].id;
    assert!(room.remove(id));

    wait_for("the receiver to be told", Duration::from_secs(15), || {
        matches!(
            client.listener.status().state,
            receiver::Connection::Stopped(_)
        )
    });

    let state = client.listener.status().state;
    let receiver::Connection::Stopped(why) = state else {
        panic!("a removed receiver did not stop: {state:?}");
    };
    assert!(why.contains("removed"), "unhelpful reason: {why}");

    // And it stays stopped rather than quietly coming back.
    std::thread::sleep(Duration::from_secs(2));
    assert!(matches!(
        client.listener.status().state,
        receiver::Connection::Stopped(_)
    ));
    assert!(room.status().receivers.is_empty());
}

/* ------------------------------------------------- a host that says goodbye */

/// A host that lets one receiver in, says a particular goodbye, and then stays
/// where it is.
///
/// The real room cannot be made to do this on demand: its goodbye is one packet
/// sent while everything is being torn down, and whether the receiver reads it
/// before the socket dies is a race. That race is the bug — it decided whether
/// a restart reconnected or stopped for ever — so testing the decision means
/// taking the race out and delivering the message every time.
struct Farewell {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Farewell {
    fn saying(key: &RoomKey, reason: &'static str, permanent: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let key = key.clone();
        let flag = Arc::clone(&stop);

        let thread = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let Ok(cloned) = stream.try_clone() else {
                return;
            };
            let mut reader = std::io::BufReader::new(cloned);

            // The receiver speaks first, being the side making contact.
            let mut shake = multiout_net::crypto::Handshake::responder(&key).expect("responder");
            let Ok(Some(opening)) = multiout_net::lan::read_frame(&mut reader) else {
                return;
            };
            if shake.read(&opening).is_err() {
                return;
            }
            let answer = shake.write().expect("an answer");
            if multiout_net::lan::write_frame(&mut stream, &answer).is_err() {
                return;
            }
            let Ok(cipher) = shake.into_session() else {
                return;
            };

            let mut sending = multiout_net::lan::Counter::default();
            let mut receiving = multiout_net::lan::Counter::default();

            // Whatever it asks, the answer is yes.
            let Ok(Some(_)) = multiout_net::lan::read_sealed::<multiout_net::protocol::Request, _>(
                &mut reader,
                &cipher,
                &mut receiving,
            ) else {
                return;
            };
            let welcome = multiout_net::protocol::Response::Joined {
                session: 1,
                sample_rate: RATE,
                channels: CH as u8,
                frames_per_packet: FRAMES as u16,
                room: "Farewell".into(),
            };
            if multiout_net::lan::send_sealed(&mut stream, &cipher, &mut sending, &welcome).is_err()
            {
                return;
            }

            // The point of the whole exercise.
            let goodbye = multiout_net::protocol::Response::Closed {
                reason: reason.into(),
                permanent,
            };
            let _ = multiout_net::lan::send_sealed(&mut stream, &cipher, &mut sending, &goodbye);

            // And then stay, so the receiver reads it rather than discovering a
            // dead socket and drawing its own conclusion.
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
        });

        Self {
            port,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Farewell {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn join_at(port: u16, key: &RoomKey, name: &str) -> Result<Client, String> {
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    match receiver::join(&format!("127.0.0.1:{port}"), key, name, prod) {
        Ok((listener, _)) => Ok(Client { listener, cons }),
        Err(e) => Err(format!("{e}")),
    }
}

#[test]
fn a_room_that_is_merely_closing_is_worth_waiting_for() {
    let key = a_key();
    let host = Farewell::saying(&key, "the host closed the room", false);
    let client = ok(join_at(host.port, &key, "Patient"));

    wait_for("the goodbye to land", Duration::from_secs(10), || {
        !matches!(
            client.listener.status().state,
            receiver::Connection::Playing
        )
    });

    let state = client.listener.status().state;
    assert!(
        matches!(state, receiver::Connection::Reconnecting(_)),
        "a room that is only closing stopped its listener for good: {state:?}"
    );
}

#[test]
fn being_removed_is_not_worth_waiting_for() {
    let key = a_key();
    let host = Farewell::saying(&key, "removed by the host", true);
    let client = ok(join_at(host.port, &key, "Unwanted"));

    wait_for("the goodbye to land", Duration::from_secs(10), || {
        matches!(
            client.listener.status().state,
            receiver::Connection::Stopped(_)
        )
    });

    let receiver::Connection::Stopped(why) = client.listener.status().state else {
        panic!("a removed receiver kept trying");
    };
    assert!(why.contains("removed"), "unhelpful reason: {why}");
}
