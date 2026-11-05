//! A whole room across a rendezvous, host and receiver as the app runs them.
//!
//! The other tests each prove one half. `punched_link` proves the transport —
//! two sockets finding each other and talking sealed. `room` proves a host and
//! its receivers over the loopback interface, on the local network path. This
//! proves the seam that the internet feature actually rests on: **a real
//! `Room::open_remote` and a real `receiver::join_remote`, introduced by a real
//! rendezvous server, carrying real audio.**
//!
//! What it cannot prove is the routers. Everything here happens on one machine,
//! so both peers punch on the first attempt and a relay is never needed —
//! `punched_link` covers the relayed path explicitly, and the two together are
//! as close to an office and a house as a test on one computer gets.
//!
//! Timing is real, so every wait is a deadline with a generous margin rather
//! than a fixed sleep: a slow machine should make these tests slower, never
//! flaky.

use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use ringbuf::HeapRb;
use ringbuf::traits::{Observer, Producer, Split};

use multiout_net::crypto::RoomKey;
use multiout_net::host::{Room, RoomConfig};
use multiout_net::receiver;
use multiout_net::rendezvous::{self, PeerId, RoomId, ToServer};

const RATE: u32 = 48_000;
const CH: u16 = 2;
const FRAMES: usize = 240;

/// Long enough for registration, a punch burst and a handshake on a machine
/// that is also compiling something.
const PATIENCE: Duration = Duration::from_secs(20);

/// Ports from a range of this file's own, so tests running beside each other
/// never land on the same one.
static NEXT_PORT: AtomicU16 = AtomicU16::new(47_400);

/* ----------------------------------------------------------------- server -- */

/// Where cargo left the rendezvous binary.
///
/// `CARGO_BIN_EXE_rendezvous` is only set for tests in the crate that declares
/// the binary, and that crate depends on this one rather than the other way
/// about — so the path is worked out from where this test executable itself
/// was put, and built on demand for a checkout that has never built it.
fn server_binary() -> &'static PathBuf {
    static FOUND: OnceLock<PathBuf> = OnceLock::new();
    FOUND.get_or_init(|| {
        let me = std::env::current_exe().expect("a test knows where it is");
        let build = me
            .parent()
            .and_then(|deps| deps.parent())
            .expect("a test executable lives under the build directory")
            .to_path_buf();
        let server = build.join(format!("rendezvous{}", std::env::consts::EXE_SUFFIX));
        if server.is_file() {
            return server;
        }
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let built = Command::new(cargo)
            .args(["build", "-p", "multiout-rendezvous", "--bin", "rendezvous"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("cargo should be on the path");
        assert!(
            built.status.success(),
            "could not build the rendezvous server:\n{}",
            String::from_utf8_lossy(&built.stderr)
        );
        server
    })
}

/// A rendezvous server of this test's own, stopped when the test ends however
/// it ends.
struct Server {
    child: Child,
    address: SocketAddr,
}

impl Server {
    fn start() -> Self {
        let port = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let child = Command::new(server_binary())
            .args(["--port", &port.to_string()])
            .stdout(Stdio::null())
            .spawn()
            .expect("could not start the rendezvous server");
        let me = Self {
            child,
            address: format!("127.0.0.1:{port}").parse().unwrap(),
        };
        me.wait_until_listening();
        me
    }

    /// Poll until a hello is answered: starting a process is not instant, and
    /// a peer that registered into the void would fail for the wrong reason.
    fn wait_until_listening(&self) {
        let probe = UdpSocket::bind("127.0.0.1:0").expect("a socket to probe with");
        probe
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let hello = rendezvous::encode(&ToServer::Hello {
            room: RoomId([0u8; 16]),
            role: rendezvous::Role::Host,
            peer: PeerId::HOST,
            private: Vec::new(),
            pairing: false,
        })
        .expect("a hello encodes");

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut buf = [0u8; 512];
        while Instant::now() < deadline {
            let _ = probe.send_to(&hello, self.address);
            if probe.recv_from(&mut buf).is_ok() {
                return;
            }
        }
        panic!("the rendezvous server never started answering");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/* ------------------------------------------------------------------- room -- */

fn config(key: RoomKey) -> RoomConfig {
    RoomConfig {
        room: "Office".into(),
        key,
        control_port: 0,
        sample_rate: RATE,
        channels: CH,
        frames_per_packet: FRAMES,
        // Never put test traffic on a real network.
        advertise: false,
    }
}

/// A room fed a steady tone, so what arrives can be told from silence.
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
            let mut block = vec![0.0f32; FRAMES * CH as usize];
            while flag.load(Ordering::Relaxed) {
                for f in 0..FRAMES {
                    let v = phase.sin() * 0.5;
                    phase += std::f32::consts::TAU * 440.0 / RATE as f32;
                    block[f * 2] = v;
                    block[f * 2 + 1] = v;
                }
                prod.push_slice(&block);
                // One packet's worth every 5 ms: the rate a real capture would
                // deliver it at.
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

fn open_room(key: &RoomKey) -> (Room, Source) {
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let room = Room::open(config(key.clone()), cons).expect("a room should open");
    (room, Source::start(prod))
}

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

/* ------------------------------------------------------------------ tests -- */

/// The whole point of the feature, in one test: a machine that never learns
/// the other's address hears what it is playing.
#[test]
fn a_receiver_from_outside_hears_the_room() {
    let server = Server::start();
    let key = a_key();
    let (room, _src) = open_room(&key);

    room.open_remote(server.address)
        .expect("the room should register with the rendezvous");

    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let (listener, joined) = receiver::join_remote(server.address, &key, "Home", prod, PATIENCE)
        .expect("the guest should be introduced to the host and admitted");

    // What the host promised must be what the host has: a receiver playing at
    // a different rate to the one being sent would be a fault nobody hears
    // until it is a fault everybody hears.
    assert_eq!(joined.sample_rate, RATE, "the room's rate");
    assert_eq!(joined.channels, CH, "the room's channels");

    wait_for(
        "audio to arrive from across the rendezvous",
        PATIENCE,
        || cons.occupied_len() > FRAMES * CH as usize * 4,
    );

    // And the host knows who it is serving, which is what the page shows.
    wait_for("the host to list its remote receiver", PATIENCE, || {
        room.status().receivers.iter().any(|r| r.name == "Home")
    });

    let remote = room.remote();
    assert!(
        remote.enabled,
        "the room should still be open to the internet"
    );
    assert_eq!(remote.state, "connected", "state was {}", remote.state);
    assert!(
        remote.public.is_some(),
        "the server tells every peer its own public address"
    );

    listener.leave();
    wait_for("the host to notice the receiver leaving", PATIENCE, || {
        room.status().receivers.is_empty()
    });
}

/// The key is the whole of the secret. Somebody who reaches the same room at
/// the rendezvous — the id is only a hash, and a guess is cheap — must still
/// get nothing, and must be told so rather than left hanging.
#[test]
fn the_wrong_key_gets_nowhere_even_with_the_right_server() {
    let server = Server::start();
    let key = a_key();
    let (room, _src) = open_room(&key);
    room.open_remote(server.address).expect("registered");

    let (prod, cons) = HeapRb::<f32>::new(RATE as usize).split();
    let started = Instant::now();
    let result = receiver::join_remote(
        server.address,
        &a_key(),
        "Impostor",
        prod,
        Duration::from_secs(6),
    );

    assert!(result.is_err(), "a wrong key must not be admitted");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "a refusal must be prompt, not a hang"
    );
    assert_eq!(cons.occupied_len(), 0, "not one sample may reach it");
    assert!(
        room.status().receivers.is_empty(),
        "the host must not have listed it"
    );
}

/// Closing internet access closes it: the room carries on locally, and the
/// receiver that was admitted through the rendezvous is dropped rather than
/// left playing silence forever.
#[test]
fn closing_internet_access_drops_the_remote_receiver() {
    let server = Server::start();
    let key = a_key();
    let (room, _src) = open_room(&key);
    room.open_remote(server.address).expect("registered");

    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let _listener = receiver::join_remote(server.address, &key, "Home", prod, PATIENCE)
        .expect("admitted")
        .0;
    wait_for("audio to arrive", PATIENCE, || {
        cons.occupied_len() > FRAMES * CH as usize
    });

    room.close_remote();

    wait_for("the host to drop the remote receiver", PATIENCE, || {
        room.status().receivers.is_empty()
    });
    let remote = room.remote();
    assert!(!remote.enabled, "internet access should be off");
    assert_eq!(remote.state, "off", "state was {}", remote.state);
}

fn a_key() -> RoomKey {
    RoomKey::generate().expect("the machine should have randomness")
}

#[test]
fn two_receivers_from_outside_hear_the_room_at_once() {
    // The reason pair rooms exist. The first guest is sent off to a room of
    // its own, which frees the lobby, and the second is met exactly as the
    // first was — by a host that is already busy serving somebody else.
    let server = Server::start();
    let key = a_key();
    let (room, _src) = open_room(&key);
    room.open_remote(server.address).expect("registered");

    let (prod_a, cons_a) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let (listener_a, _) = receiver::join_remote(server.address, &key, "First", prod_a, PATIENCE)
        .expect("the first guest should be admitted");

    let (prod_b, cons_b) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let (listener_b, _) = receiver::join_remote(server.address, &key, "Second", prod_b, PATIENCE)
        .expect("the second guest should be admitted while the first is playing");

    // Both at once, not in turns: each must keep receiving after the other
    // arrived, or "two receivers" is really one receiver twice.
    wait_for("audio to reach the first guest", PATIENCE, || {
        cons_a.occupied_len() > FRAMES * CH as usize * 4
    });
    wait_for("audio to reach the second guest", PATIENCE, || {
        cons_b.occupied_len() > FRAMES * CH as usize * 4
    });

    wait_for("the host to list both remote receivers", PATIENCE, || {
        let names: Vec<String> = room
            .status()
            .receivers
            .iter()
            .map(|r| r.name.clone())
            .collect();
        names.contains(&"First".to_string()) && names.contains(&"Second".to_string())
    });

    // One leaving must not take the other's audio with it.
    listener_a.leave();
    wait_for("the host to notice the first guest leaving", PATIENCE, || {
        room.status().receivers.len() == 1
    });
    let before = cons_b.occupied_len();
    wait_for("the second guest to keep receiving", PATIENCE, || {
        cons_b.occupied_len() != before
    });

    listener_b.leave();
    wait_for("the room to empty", PATIENCE, || {
        room.status().receivers.is_empty()
    });
}
