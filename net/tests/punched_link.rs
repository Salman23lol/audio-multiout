//! A room carried over one punched UDP socket, end to end.
//!
//! # What this proves
//!
//! The unit tests either side of this one prove their own halves: `nat` knows
//! how to talk to a rendezvous server, `wire` knows how to frame a datagram,
//! `crypto` knows how to seal one. None of them proves the thing the whole
//! design rests on — that a real server can introduce two real sockets, that
//! the hole punched between them is good enough to carry a Noise handshake,
//! and that both control and audio then fit down that single socket without
//! being mistaken for one another.
//!
//! That is what happens here, with the actual server binary running as its own
//! process and both peers on the loopback interface. Loopback is a kind lie —
//! there is no NAT to defeat and nothing is ever dropped — so what these tests
//! examine is the sequence rather than the adversity: who speaks first, what
//! they have to be told before they can, and whether the answer opens.
//!
//! # Why the relay is tested with the same assertions
//!
//! A room falls back to the relay whenever punching fails, which on the
//! internet is a large minority of the time. The path is meant to be invisible
//! above `Rendezvous::send_to_peer`, so the way to check that it is invisible
//! is to run the same conversation over it and expect the same outcome.
//!
//! # Timing
//!
//! Every wait here is a deadline with a generous margin rather than a sleep of
//! a guessed length, so a loaded machine makes these tests slower and never
//! flaky. Nothing loops without one.

use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;

use multiout_net::crypto::RoomKey;
use multiout_net::nat::{self, Rendezvous};
use multiout_net::protocol::{self, AudioHeader, Format, Request, Response};
use multiout_net::rendezvous::{self, PeerId, PunchToken, Role, RoomId, ToServer};
use multiout_net::wire::{self, Inbox, Incoming, Link};

/* --------------------------------------------------------------- patience -- */

/// How long the server is given to introduce the two ends to each other.
const FINDING: Duration = Duration::from_secs(15);

/// How long two peers probe at each other before giving up on a direct path.
const PUNCHING: Duration = Duration::from_secs(5);

/// How long a signal from the server — a relay decision, say — is waited for.
const SETTLING: Duration = Duration::from_secs(10);

/// How long a handshake is given once there is a path for it.
const SHAKING: Duration = Duration::from_secs(10);

/// How long a message is repeated before the test calls it lost.
const ARRIVING: Duration = Duration::from_secs(8);

/* ----------------------------------------------------------------- server -- */

/// Ports are handed out in sequence so tests running side by side never pick
/// the same one, and from a range of their own so they never collide with the
/// server's own tests either.
static NEXT_PORT: AtomicU16 = AtomicU16::new(47_300);

/// Where cargo left the rendezvous binary.
///
/// `CARGO_BIN_EXE_rendezvous` is only set for tests belonging to the crate that
/// declares the binary, and that crate depends on this one rather than the
/// other way about, so it cannot be reached from here. Working the path out
/// from where this test executable itself was put is the way back to it, and
/// building it first covers a checkout where nothing has ever built the server.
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
        assert!(
            server.is_file(),
            "the server was built but is not at {}",
            server.display()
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

    /// Poll until a hello is answered.
    ///
    /// Starting a process is not instant, and a test that registered into the
    /// void before then would fail for a reason that has nothing to do with
    /// what it was checking.
    fn wait_until_listening(&self) {
        let probe = UdpSocket::bind("127.0.0.1:0").expect("no socket");
        probe
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let hello = rendezvous::encode(&ToServer::Hello {
            room: RoomId::of(&a_key()),
            role: Role::Host,
            peer: PeerId::HOST,
            private: vec![],
            pairing: false,
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            let _ = probe.send_to(&hello, self.address);
            if probe.recv_from(&mut buf).is_ok() {
                return;
            }
        }
        panic!("the rendezvous server never answered on {}", self.address);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/* ------------------------------------------------------------------- ends -- */

/// One end of a room before it has a session: the registration, and the queue
/// behind the one socket both channels share.
struct End {
    rendezvous: Arc<Rendezvous>,
    inbox: Inbox,
}

impl End {
    /// Join with the key rather than with an id and a token separately: both of
    /// those are derived from it, and an end holding two that came from
    /// different keys is an end no test could reason about.
    fn join(server: &Server, key: &RoomKey, role: Role) -> Self {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").expect("no socket"));
        let private = nat::private_addresses(&socket, server.address);
        let (sink, inbox) = wire::inbox();
        let me = match role {
            Role::Host => PeerId::HOST,
            Role::Guest => PeerId::generate().expect("randomness"),
        };
        let rendezvous = Rendezvous::start(
            socket,
            nat::Membership {
                server: server.address,
                room: RoomId::of(key),
                role,
                me,
                token: PunchToken::of(key),
                private,
            },
            sink,
        )
        .expect("the registration should start");
        Self {
            rendezvous: Arc::new(rendezvous),
            inbox,
        }
    }

    fn peer(&self, who: &str) -> nat::Peer {
        match self.rendezvous.wait_for_peer(FINDING) {
            Ok(Some(peer)) => peer,
            Ok(None) => panic!("the {who} was never introduced to the other side"),
            Err(why) => panic!("the {who} was refused by the server: {why}"),
        }
    }
}

/// One end of a room once it has a session, which is when it becomes useful.
struct Side {
    link: Link,
    inbox: Inbox,
}

impl Side {
    /// The next sealed control message, opened, or `None` once patience runs
    /// out.
    ///
    /// Audio and repeated handshakes share this queue, so anything that is not
    /// a control message is passed over rather than complained about — the
    /// caller asked for an answer, not for the next datagram.
    fn control<T: DeserializeOwned>(&self, patience: Duration) -> Option<T> {
        let deadline = Instant::now() + patience;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            if let Some((_, Incoming::Control { counter, body })) = self.inbox.recv(left) {
                return Some(
                    self.link
                        .open_control(counter, &body)
                        .unwrap_or_else(|e| panic!("a control message would not open: {e}")),
                );
            }
        }
    }

    /// The next audio packet, with its header read and its samples expanded.
    fn audio(&self, patience: Duration) -> Option<(AudioHeader, Vec<f32>)> {
        let deadline = Instant::now() + patience;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let Some((_, Incoming::Audio(packet))) = self.inbox.recv(left) else {
                continue;
            };
            let header = protocol::decode_header(&packet)
                .unwrap_or_else(|e| panic!("an audio packet arrived malformed: {e}"));
            let mut scratch = Vec::new();
            let mut samples = Vec::new();
            protocol::decode_sealed(
                &packet,
                &header,
                self.link.session(),
                &mut scratch,
                &mut samples,
            )
            .unwrap_or_else(|e| panic!("an audio packet would not open: {e}"));
            return Some((header, samples));
        }
    }
}

/* --------------------------------------------------------------- the dance -- */

fn a_key() -> RoomKey {
    RoomKey::generate().expect("the machine should have randomness")
}

/// Register both ends of a room with the server.
///
/// Neither waits for the other here. Being introduced is what `End::peer`
/// waits on, and the callers below want that wait where they can see it.
fn a_pair(server: &Server, key: &RoomKey) -> (End, End) {
    let host = End::join(server, key, Role::Host);
    let guest = End::join(server, key, Role::Guest);
    (host, guest)
}

/// Open a direct path, with both sides probing at the same moment.
///
/// Neither first probe would arrive through a real router — each is dropped by
/// a far end that has never heard of the sender — so both sides have to be
/// probing at once for either to get through. Running one of them on a thread
/// beside the other is the only honest way to arrange that.
fn punch_between(host: &End, guest: &End) {
    // Each side aims at what *it* was told, and the roles are checked rather
    // than assumed: aiming at the address you were given for yourself succeeds
    // on loopback, because a probe carries the room's token and both ends use
    // the same one, so the mistake would otherwise pass for a punched hole.
    let towards_guest = host.peer("host");
    let towards_host = guest.peer("guest");
    assert_eq!(
        towards_guest.role,
        Role::Guest,
        "the host was introduced to something that was not the guest"
    );
    assert_eq!(
        towards_host.role,
        Role::Host,
        "the guest was introduced to something that was not the host"
    );

    let host_at = Arc::clone(&host.rendezvous);
    let guest_at = Arc::clone(&guest.rendezvous);

    std::thread::scope(|s| {
        let by_guest = s.spawn(|| guest_at.punch(&towards_host, PUNCHING));
        let by_host = host_at.punch(&towards_guest, PUNCHING);
        let by_guest = by_guest.join().expect("the guest's punch thread panicked");

        assert!(
            by_host.is_some(),
            "the host never opened a direct path to the guest"
        );
        assert!(
            by_guest.is_some(),
            "the guest never opened a direct path to the host"
        );
    });
}

/// Give up on a direct path and have the server carry the traffic instead.
///
/// Nothing punches here: on loopback a probe always gets through, so the only
/// way to see the relay is to never ask for a direct path in the first place.
fn fall_back_to_the_relay(host: &End, guest: &End) {
    // Both still have to have been introduced first. A server with only one
    // peer in a room has nowhere to forward to, so asking it to relay before
    // then would be answered with silence and waited out here.
    host.peer("host");
    guest.peer("guest");

    guest.rendezvous.request_relay(PeerId::HOST);
    for (who, end) in [("host", host), ("guest", guest)] {
        wait_for(
            &format!("the {who} to be told the server is carrying the traffic"),
            SETTLING,
            || end.rendezvous.relaying(),
        );
        assert!(
            end.rendezvous
                .peers()
                .iter()
                .all(|peer| end.rendezvous.direct_address(peer.id).is_none()),
            "the {who} settled on a direct path when the relay was the point"
        );
    }
}

/// Shake hands with both sides talking at once.
///
/// The initiator repeats itself until it is answered, so the responder must
/// already be listening when it starts; one of them therefore has to be on
/// another thread. The inbox goes with it and comes back afterwards, because a
/// queue has exactly one reader and this is a test that needs it back.
fn shake_hands(
    host: End,
    guest: End,
    host_key: &RoomKey,
    guest_key: &RoomKey,
    patience: Duration,
) -> (Result<Side, String>, Result<Side, String>) {
    let End {
        rendezvous: host_at,
        inbox: host_inbox,
    } = host;
    let End {
        rendezvous: guest_at,
        inbox: guest_inbox,
    } = guest;

    std::thread::scope(|s| {
        let guest_side = s.spawn(move || {
            let session = wire::handshake_initiator(
                &guest_at,
                &guest_inbox,
                PeerId::HOST,
                guest_key,
                patience,
            );
            session.map(|session| Side {
                link: Link::new(guest_at, PeerId::HOST, session),
                inbox: guest_inbox,
            })
        });

        let host_session = wire::handshake_responder(&host_at, &host_inbox, host_key, patience);
        let host_side = host_session.map(|(who, session)| Side {
            link: Link::new(host_at, who, session),
            inbox: host_inbox,
        });

        let guest_side = guest_side
            .join()
            .expect("the guest's handshake thread panicked");
        (host_side, guest_side)
    })
}

/// A pair that have found each other, opened a direct path and shaken hands.
fn a_direct_pair(server: &Server, key: &RoomKey) -> (Side, Side) {
    let (host, guest) = a_pair(server, key);
    punch_between(&host, &guest);
    finished(shake_hands(host, guest, key, key, SHAKING))
}

/// The same, except that the server is carrying every packet.
fn a_relayed_pair(server: &Server, key: &RoomKey) -> (Side, Side) {
    let (host, guest) = a_pair(server, key);
    fall_back_to_the_relay(&host, &guest);
    finished(shake_hands(host, guest, key, key, SHAKING))
}

fn finished(outcome: (Result<Side, String>, Result<Side, String>)) -> (Side, Side) {
    match outcome {
        (Ok(host), Ok(guest)) => (host, guest),
        (Err(why), _) => panic!("the host never completed the handshake: {why}"),
        (_, Err(why)) => panic!("the guest never completed the handshake: {why}"),
    }
}

/// Wait for something to become true, or fail saying what never happened.
fn wait_for(what: &str, patience: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + patience;
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

/* ------------------------------------------------------------ the traffic -- */

const RATE: u32 = 48_000;
const CH: u8 = 2;
const FRAMES: u16 = 240;

/// The session number a host would issue, chosen to be recognisable in a dump
/// rather than for any meaning.
const SESSION: u64 = 0x5163_71a1_0000_0007;

fn a_join() -> Request {
    Request::Join {
        name: "Kitchen".into(),
        audio_port: 45_779,
        protocol: protocol::VERSION,
    }
}

fn an_acceptance() -> Response {
    Response::Joined {
        session: SESSION,
        sample_rate: RATE,
        channels: CH,
        frames_per_packet: FRAMES,
        room: "Test Room".into(),
    }
}

/// A block of audio with a shape worth recognising, so what comes out of the
/// far end can be compared with what went in rather than merely counted.
fn a_block() -> Vec<f32> {
    (0..FRAMES as usize * CH as usize)
        .map(|i| (i as f32 * 0.017).sin() * 0.8)
        .collect()
}

fn a_header(seq: u32) -> AudioHeader {
    AudioHeader {
        format: Format::PcmS16Le,
        channels: CH,
        sample_rate: RATE,
        session: SESSION,
        seq,
        stamp_us: seq as u64 * 5_000,
        frames: FRAMES,
    }
}

/// Send a control message until the other side has it.
///
/// Repeating is not belt and braces: it is the rule the wire module states for
/// a control channel that can lose things, and a test that sent once would be
/// examining how reliable loopback is rather than whether the design works.
/// Both ends live in this process, so the repetition can be driven from one
/// thread — the far end's reader is filling its queue regardless.
fn arrives<T: DeserializeOwned>(from: &Side, message: &impl Serialize, to: &Side, what: &str) -> T {
    let deadline = Instant::now() + ARRIVING;
    while Instant::now() < deadline {
        from.link
            .send_control(message)
            .unwrap_or_else(|e| panic!("could not send {what}: {e}"));
        if let Some(answer) = to.control::<T>(wire::RETRY_EVERY) {
            return answer;
        }
    }
    panic!("{what} never arrived");
}

/// Seal a block of samples the way a host does, and send it until it lands.
///
/// A repeat is the same sealed bytes under the same sequence number, which is
/// exactly what a duplicate on the network looks like and opens just as well.
fn audio_arrives(from: &Side, to: &Side, header: &AudioHeader, samples: &[f32]) -> Vec<f32> {
    let mut bytes = vec![0u8; samples.len() * 2];
    let written = protocol::samples_to_bytes(samples, &mut bytes);
    let mut packet = vec![0u8; protocol::MAX_PACKET];
    let len = protocol::encode_sealed(&mut packet, header, &bytes[..written], from.link.session())
        .expect("a packet should seal");

    let deadline = Instant::now() + ARRIVING;
    while Instant::now() < deadline {
        from.link
            .send_audio(&packet[..len])
            .expect("the packet should go out");
        if let Some((arrived, got)) = to.audio(wire::RETRY_EVERY) {
            assert_eq!(
                arrived, *header,
                "the header changed on the way through the network"
            );
            return got;
        }
    }
    panic!("the audio packet never arrived");
}

/// Sixteen-bit samples come back very slightly changed, and that is the point
/// of using them: the wire halves the bandwidth for a difference nobody can
/// hear. Anything past a step of that quantisation is corruption, not the
/// format doing its job.
fn same_audio(sent: &[f32], got: &[f32]) {
    assert_eq!(got.len(), sent.len(), "the wrong number of samples arrived");
    let worst = sent
        .iter()
        .zip(got)
        .fold(0.0f32, |worst, (a, b)| worst.max((a - b).abs()));
    assert!(
        worst <= 2.0 / i16::MAX as f32,
        "the samples came back altered by {worst}, which is more than the wire's 16 bits explain"
    );
}

/* ------------------------------------------------------------ finding out -- */

#[test]
fn two_peers_find_each_other_and_punch_a_path_between_them() {
    // Everything else here rests on this: without an address neither side can
    // learn on its own, and a mapping open at both ends at once, there is
    // nothing for a handshake to travel over.
    let server = Server::start();
    let key = a_key();
    let (host, guest) = a_pair(&server, &key);

    // Each is told where the other is, and told its own address by the only
    // party in a position to know it — a machine cannot work that out alone.
    assert_eq!(host.peer("host").role, Role::Guest);
    assert_eq!(guest.peer("guest").role, Role::Host);
    for (who, end) in [("host", &host), ("guest", &guest)] {
        wait_for(
            &format!("the {who} to be told the address the world sees it at"),
            SETTLING,
            || end.rendezvous.public_address().is_some(),
        );
    }
    let host_at = host.rendezvous.public_address().unwrap();
    let guest_at = guest.rendezvous.public_address().unwrap();

    punch_between(&host, &guest);

    // A path is only a path once a packet has come back over it, and it has to
    // have come back from the *other side*. Merely having settled on some
    // address is not the same thing: a probe carries the room's token and both
    // ends use the same one, so an end aimed at itself would answer itself and
    // look perfectly well connected right up until the handshake.
    let guest_id = guest.rendezvous.me();
    assert_eq!(
        host.rendezvous.direct_address(guest_id),
        Some(guest_at),
        "the host settled on a path that does not lead to the guest"
    );
    assert_eq!(
        guest.rendezvous.direct_address(PeerId::HOST),
        Some(host_at),
        "the guest settled on a path that does not lead to the host"
    );
    assert!(
        !host.rendezvous.relaying() && !guest.rendezvous.relaying(),
        "a direct path was open and the room asked the server to relay anyway"
    );
}

#[test]
fn a_handshake_over_the_punched_path_leaves_both_sides_able_to_talk() {
    // The handshake is the first thing to use the hole for anything other than
    // proving it exists, and it is the only part of a room that cannot be
    // retried from scratch cheaply: get it wrong and there is no session.
    let server = Server::start();
    let key = a_key();
    let (host, guest) = a_direct_pair(&server, &key);

    // Both sides number their control messages from zero and send at the same
    // moment. That has to be safe, and it is only safe because the two
    // directions are sealed under different keys — a shared number space would
    // have both ends using nonce zero here, which is the one mistake that
    // breaks the cipher outright.
    let to_host: Request = arrives(&guest, &a_join(), &host, "the guest's first message");
    let to_guest: Response = arrives(&host, &an_acceptance(), &guest, "the host's first message");

    assert!(
        matches!(to_host, Request::Join { .. }),
        "the host opened the guest's first message as {to_host:?}"
    );
    assert!(
        matches!(to_guest, Response::Joined { .. }),
        "the guest opened the host's first message as {to_guest:?}"
    );
}

#[test]
fn a_join_and_its_answer_travel_sealed_over_the_one_socket() {
    // On a local network this exchange is a TCP conversation of its own. Here
    // it shares a socket with the audio and is told apart by a tag byte, so
    // what matters is that a real request and a real response survive the trip
    // intact and in the right direction.
    let server = Server::start();
    let key = a_key();
    let (host, guest) = a_direct_pair(&server, &key);

    let asked: Request = arrives(&guest, &a_join(), &host, "the join");
    match asked {
        Request::Join {
            name,
            audio_port,
            protocol: version,
        } => {
            assert_eq!(name, "Kitchen", "the host was told the wrong name");
            assert_eq!(audio_port, 45_779);
            assert_eq!(version, protocol::VERSION);
        }
        other => panic!("the host was sent {other:?} instead of a join"),
    }

    let answered: Response = arrives(&host, &an_acceptance(), &guest, "the acceptance");
    match answered {
        Response::Joined {
            session,
            sample_rate,
            channels,
            frames_per_packet,
            room,
        } => {
            assert_eq!(session, SESSION, "the guest was given the wrong session");
            assert_eq!(sample_rate, RATE);
            assert_eq!(channels, CH);
            assert_eq!(frames_per_packet, FRAMES);
            assert_eq!(room, "Test Room");
        }
        other => panic!("the guest was answered with {other:?} instead of an acceptance"),
    }
}

#[test]
fn an_audio_packet_arrives_with_its_samples_intact() {
    // The whole point of the room. A packet sealed by the protocol layer goes
    // down the same socket the handshake used, comes back out of the tag it
    // went in under, and still sounds like what was sent.
    let server = Server::start();
    let key = a_key();
    let (host, guest) = a_direct_pair(&server, &key);

    let sent = a_block();
    let got = audio_arrives(&host, &guest, &a_header(0), &sent);
    same_audio(&sent, &got);

    // And the stream goes on: a second packet under a different sequence
    // number is a different nonce, which is the part a single round trip
    // cannot show.
    let next: Vec<f32> = sent.iter().rev().copied().collect();
    let got = audio_arrives(&host, &guest, &a_header(1), &next);
    same_audio(&next, &got);
}

/* ------------------------------------------------------------ the fallback -- */

#[test]
fn the_same_room_works_when_the_server_is_carrying_the_packets() {
    // A large minority of real rooms end up here, and the path is meant to be
    // invisible above `send_to_peer`. So this is deliberately the same
    // conversation as the tests above, asserted the same way: if the relay
    // were not invisible, one of these lines would be the one that noticed.
    let server = Server::start();
    let key = a_key();
    let (host, guest) = a_relayed_pair(&server, &key);

    // The handshake itself has already been through the server by this point.
    assert!(
        host.link.rendezvous().relaying() && guest.link.rendezvous().relaying(),
        "the room stopped relaying before the test had started"
    );

    let asked: Request = arrives(&guest, &a_join(), &host, "the relayed join");
    assert!(
        matches!(asked, Request::Join { .. }),
        "the host was relayed {asked:?} instead of a join"
    );
    let answered: Response = arrives(&host, &an_acceptance(), &guest, "the relayed acceptance");
    assert!(
        matches!(answered, Response::Joined { .. }),
        "the guest was relayed {answered:?} instead of an acceptance"
    );

    let sent = a_block();
    let got = audio_arrives(&host, &guest, &a_header(0), &sent);
    same_audio(&sent, &got);

    // Still relayed at the end, so none of the above quietly found a direct
    // path and proved something easier than it was meant to.
    assert!(
        host.link
            .rendezvous()
            .direct_address(host.link.peer())
            .is_none()
            && guest
                .link
                .rendezvous()
                .direct_address(PeerId::HOST)
                .is_none(),
        "the traffic slipped onto a direct path partway through"
    );
}

/* -------------------------------------------------------------- refusal -- */

#[test]
fn a_wrong_key_is_turned_away_rather_than_waited_out() {
    // A room id and a punch token are both hashes of the key and both travel in
    // the clear, so anybody who has watched a room's traffic can arrive at the
    // right place holding the wrong secret. They must get no further, and —
    // just as important — the side they are pestering must not sit there for
    // ever: the responder says nothing at all to a bad handshake, so silence is
    // the only thing either end has to go on.
    let server = Server::start();
    let key = a_key();
    let (host, guest) = a_pair(&server, &key);
    punch_between(&host, &guest);

    let patience = Duration::from_secs(2);
    let started = Instant::now();
    let (host_side, guest_side) = shake_hands(host, guest, &key, &a_key(), patience);
    let waited = started.elapsed();

    assert!(
        host_side.is_err(),
        "the host accepted a handshake made with another key"
    );
    assert!(
        guest_side.is_err(),
        "the guest completed a handshake the host never answered"
    );
    assert!(
        waited < patience * 3,
        "a wrong key held both ends for {waited:?} against a patience of {patience:?}"
    );
}
