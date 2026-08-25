//! A receiver let in from outside, over real sockets on the loopback
//! interface.
//!
//! Everything here runs against a rendezvous server the test owns. The real
//! one is another crate with its own tests, and what is being examined is the
//! host: whether it registers, whether it survives being introduced, whether
//! what it says to a remote receiver is what it says to a local one, and
//! whether removing one means anything when there is no address to refuse.
//!
//! Timing is real, so every wait is a deadline with a generous margin rather
//! than a fixed sleep: a slow machine should make these tests slower, never
//! flaky.

use super::*;

use ringbuf::HeapRb;
use ringbuf::traits::Split;

use crate::rendezvous::{FromServer, PeerId, RELAY_OVERHEAD, ToServer, decode, encode};

const RATE: u32 = 48_000;
const CH: u16 = 2;
const FRAMES: usize = 240;

fn a_key() -> RoomKey {
    RoomKey::generate().expect("the machine should have randomness")
}

/// A room with nothing feeding it.
///
/// The audio thread sends silence at the packet rate when the source is quiet,
/// which is exactly as much audio as these tests need: what is in the packets
/// is the protocol's business, and that a packet arrived at all is this
/// module's.
fn open_room(key: &RoomKey) -> (Room, ringbuf::HeapProd<f32>) {
    let (prod, cons) = HeapRb::<f32>::new(RATE as usize * 2).split();
    let cfg = RoomConfig {
        room: "Test Room".into(),
        key: key.clone(),
        control_port: 0,
        sample_rate: RATE,
        channels: CH,
        frames_per_packet: FRAMES,
        // Never put test traffic on a real network.
        advertise: false,
    };
    (Room::open(cfg, cons).expect("a room should open"), prod)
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

/* ---------------------------------------------------------- fake server -- */

/// Where one end of a room was last heard from.
struct Seat {
    address: SocketAddr,
    private: Vec<SocketAddr>,
    /// The name the peer registered under. A listener picks its own; a host
    /// always answers to the reserved one.
    id: PeerId,
}

/// The two ends of one room, as the server knows them.
#[derive(Default)]
struct Seats {
    host: Option<Seat>,
    guest: Option<Seat>,
}

impl Seats {
    fn of(&mut self, role: Role) -> &mut Option<Seat> {
        match role {
            Role::Host => &mut self.host,
            Role::Guest => &mut self.guest,
        }
    }
}

/// A rendezvous server just complete enough to introduce two peers.
///
/// It exists so the test decides when the introduction happens, and so nothing
/// here depends on a server being installed or reachable.
struct FakeServer {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeServer {
    fn start() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").expect("a loopback socket");
        socket
            .set_read_timeout(Some(Duration::from_millis(50)))
            .expect("a read timeout, so the server can be stopped");
        let address = socket.local_addr().expect("a bound address");
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let stop = Arc::clone(&stop);
            move || introduce_forever(socket, stop)
        });
        Self {
            address,
            stop,
            thread: Some(thread),
        }
    }

    fn address(&self) -> SocketAddr {
        self.address
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn introduce_forever(socket: UdpSocket, stop: Arc<AtomicBool>) {
    let mut rooms: HashMap<[u8; 16], Seats> = HashMap::new();
    let mut buf = [0u8; 4096];

    while !stop.load(Ordering::Relaxed) {
        let Ok((len, from)) = socket.recv_from(&mut buf) else {
            continue;
        };
        let datagram = &buf[..len];

        // A packet asked to be forwarded goes to whichever end did not send it.
        if let Some((room, _, _, payload)) = crate::rendezvous::unwrap_relay(datagram) {
            let Some(seats) = rooms.get(&room.0) else {
                continue;
            };
            let sender = [&seats.host, &seats.guest]
                .into_iter()
                .flatten()
                .find(|seat| seat.address == from)
                .map(|seat| seat.id);
            let Some(sender) = sender else {
                continue;
            };
            for seat in [&seats.host, &seats.guest].into_iter().flatten() {
                if seat.address == from {
                    continue;
                }
                let mut out = vec![0u8; RELAY_OVERHEAD + payload.len()];
                if crate::rendezvous::wrap_relay(&mut out, room, sender, seat.id, payload).is_ok() {
                    let _ = socket.send_to(&out, seat.address);
                }
            }
            continue;
        }

        let Ok(message) = decode::<ToServer>(datagram) else {
            continue;
        };
        match message {
            ToServer::Hello {
                room,
                role,
                peer,
                private,
            } => {
                let seats = rooms.entry(room.0).or_default();
                *seats.of(role) = Some(Seat {
                    address: from,
                    private,
                    id: peer,
                });
                say(&socket, from, &FromServer::Seen { public: from });
                introduce(&socket, seats);
            }
            ToServer::Keepalive { room, role, .. } => {
                let seats = rooms.entry(room.0).or_default();
                if let Some(seat) = seats.of(role).as_mut() {
                    seat.address = from;
                }
                introduce(&socket, seats);
            }
            ToServer::NeedRelay { room, .. } => {
                let Some(seats) = rooms.get(&room.0) else {
                    continue;
                };
                // Relaying is settled per pair, so each end is told the name of
                // the other rather than merely that something is being carried.
                let listener = seats.guest.as_ref().map(|seat| seat.id);
                for (seat, with) in [(&seats.host, listener), (&seats.guest, Some(PeerId::HOST))] {
                    if let (Some(seat), Some(with)) = (seat, with) {
                        say(&socket, seat.address, &FromServer::Relaying { with });
                    }
                }
            }
            ToServer::Bye { room, role, .. } => {
                if let Some(seats) = rooms.get_mut(&room.0) {
                    *seats.of(role) = None;
                }
            }
        }
    }
}

/// Tell each end about the other, or tell whoever is alone to keep waiting.
fn introduce(socket: &UdpSocket, seats: &Seats) {
    match (&seats.host, &seats.guest) {
        (Some(host), Some(guest)) => {
            say(
                socket,
                host.address,
                &FromServer::Peer {
                    role: Role::Guest,
                    peer: guest.id,
                    public: guest.address,
                    private: guest.private.clone(),
                },
            );
            say(
                socket,
                guest.address,
                &FromServer::Peer {
                    role: Role::Host,
                    peer: host.id,
                    public: host.address,
                    private: host.private.clone(),
                },
            );
        }
        (Some(alone), None) | (None, Some(alone)) => {
            say(socket, alone.address, &FromServer::Waiting)
        }
        (None, None) => {}
    }
}

fn say(socket: &UdpSocket, to: SocketAddr, message: &FromServer) {
    if let Ok(body) = encode(message) {
        let _ = socket.send_to(&body, to);
    }
}

/* ----------------------------------------------------------------- guest -- */

/// The receiver's half of a remote join, driven by hand.
///
/// The real receiver is somebody else's file. This is the smallest thing that
/// speaks the same wire, so a failure here is the host's.
struct Guest {
    rendezvous: Arc<Rendezvous>,
    inbox: wire::Inbox,
    link: Option<Arc<wire::Link>>,
}

impl Guest {
    fn arrive(server: SocketAddr, key: &RoomKey) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").expect("a loopback socket");
        let private = nat::private_addresses(&socket, server);
        let (sink, inbox) = wire::inbox();
        let rendezvous = Rendezvous::start(
            Arc::new(socket),
            nat::Membership {
                server,
                room: RoomId::of(key),
                role: Role::Guest,
                me: PeerId::generate().expect("randomness"),
                token: PunchToken::of(key),
                private,
            },
            sink,
        )
        .expect("the guest should register");
        Self {
            rendezvous: Arc::new(rendezvous),
            inbox,
            link: None,
        }
    }

    /// Be introduced, punch, and complete the handshake the host is answering.
    fn connect(&mut self, key: &RoomKey) {
        let peer = self
            .rendezvous
            .wait_for_peer(Duration::from_secs(10))
            .expect("the server should not refuse")
            .expect("the server never introduced the host");
        self.rendezvous.punch(&peer, Duration::from_secs(3));
        let session = wire::handshake_initiator(
            &self.rendezvous,
            &self.inbox,
            PeerId::HOST,
            key,
            Duration::from_secs(10),
        )
        .expect("the host should answer the handshake");
        self.link = Some(Arc::new(wire::Link::new(
            Arc::clone(&self.rendezvous),
            PeerId::HOST,
            session,
        )));
    }

    fn link(&self) -> &Arc<wire::Link> {
        self.link.as_ref().expect("the guest has no link yet")
    }

    /// Ask, and keep asking until an answer of the expected kind arrives.
    ///
    /// Repeating is the asker's job on this path, because a control message can
    /// be lost like any other datagram. The caller says what it is waiting for
    /// because the host may be answering a different question at the same time
    /// — a removal, say — and the two cross on the wire.
    fn ask(
        &self,
        request: &Request,
        patience: Duration,
        want: impl Fn(&Response) -> bool,
    ) -> Option<Response> {
        let deadline = Instant::now() + patience;
        while Instant::now() < deadline {
            let _ = self.link().send_control(request);
            let asked = Instant::now();
            while asked.elapsed() < wire::RETRY_EVERY {
                if let Some((_, Incoming::Control { counter, body })) =
                    self.inbox.recv(Duration::from_millis(50))
                    && let Ok(response) = self.link().open_control::<Response>(counter, &body)
                    && want(&response)
                {
                    return Some(response);
                }
            }
        }
        None
    }

    /// Say something without waiting to be answered.
    fn tell(&self, request: &Request) {
        let _ = self.link().send_control(request);
    }

    /// Wait for audio to arrive down the punched link, carrying this session.
    fn hears_audio(&self, session: u64, patience: Duration) -> bool {
        let deadline = Instant::now() + patience;
        while Instant::now() < deadline {
            if let Some((_, Incoming::Audio(packet))) = self.inbox.recv(Duration::from_millis(100))
                && let Ok(header) = protocol::decode_header(&packet)
                && header.session == session
            {
                return true;
            }
        }
        false
    }
}

/// A join as a receiver would send it.
fn joining(name: &str) -> Request {
    Request::Join {
        name: name.into(),
        // Meaningless on this path: the audio comes back down the link.
        audio_port: 0,
        protocol: protocol::VERSION,
    }
}

/// Bring a room and a remote receiver together, ready to be examined.
fn a_room_and_a_remote_receiver(
    server: &FakeServer,
    key: &RoomKey,
    name: &str,
) -> (Room, ringbuf::HeapProd<f32>, Guest, u64) {
    let (room, prod) = open_room(key);
    room.open_remote(server.address())
        .expect("the room should open to the internet");

    let mut guest = Guest::arrive(server.address(), key);
    guest.connect(key);

    let answer = guest.ask(&joining(name), Duration::from_secs(10), |r| {
        matches!(r, Response::Joined { .. })
    });
    let Some(Response::Joined { session, .. }) = answer else {
        panic!("the host never let the receiver in");
    };
    (room, prod, guest, session)
}

/* ----------------------------------------------------------------- tests -- */

#[test]
fn a_room_says_whether_it_is_open_to_the_internet() {
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod) = open_room(&key);

    let before = room.remote();
    assert!(!before.enabled, "a new room is not open to the internet");
    assert_eq!(before.state, "off");
    assert!(before.public.is_none());
    assert!(before.peer.is_none());

    room.open_remote(server.address())
        .expect("the room should open to the internet");

    wait_for(
        "the server to say what it saw",
        Duration::from_secs(5),
        || room.remote().public.is_some(),
    );
    let open = room.remote();
    assert!(open.enabled);
    assert!(!open.relaying, "loopback needs no relay");
    assert!(
        matches!(open.state.as_str(), "registering" | "waiting"),
        "unexpected state {}",
        open.state
    );

    // A second rendezvous would need a second socket, which is the one thing
    // NAT traversal cannot provide.
    assert!(room.open_remote(server.address()).is_err());

    room.close_remote();
    let shut = room.remote();
    assert!(!shut.enabled);
    assert_eq!(shut.state, "off");
    assert!(shut.peer.is_none());

    // Closing twice is somebody clicking twice, not an error.
    room.close_remote();
}

#[test]
fn a_receiver_from_outside_is_admitted_and_fed() {
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod) = open_room(&key);
    room.open_remote(server.address())
        .expect("the room should open to the internet");

    let mut guest = Guest::arrive(server.address(), &key);
    guest.connect(&key);

    let answer = guest.ask(&joining("Kitchen"), Duration::from_secs(10), |r| {
        matches!(r, Response::Joined { .. })
    });
    let Some(Response::Joined {
        session,
        sample_rate,
        channels,
        frames_per_packet,
        room: name,
    }) = answer
    else {
        panic!("the host never let the receiver in");
    };

    // The same acceptance a receiver on the local network is sent: it drives
    // the same player and sizes its buffers from exactly these numbers.
    assert_eq!(sample_rate, RATE);
    assert_eq!(channels, CH as u8);
    assert_eq!(frames_per_packet, FRAMES as u16);
    assert_eq!(name, "Test Room");

    wait_for("the receiver to be listed", Duration::from_secs(5), || {
        room.status().receivers.len() == 1
    });
    let listed = room.status().receivers.remove(0);
    assert_eq!(listed.name, "Kitchen");
    assert!(
        listed.address.contains("127.0.0.1"),
        "a punched receiver shows the address it was punched at, not {}",
        listed.address
    );
    assert_eq!(room.remote().peer.as_deref(), Some("Kitchen"));
    assert_eq!(room.remote().state, "connected");

    assert!(
        guest.hears_audio(session, Duration::from_secs(5)),
        "no audio came down the punched link"
    );

    let acked = guest.ask(
        &Request::Report(ReceiverReport {
            buffered_ms: 42,
            ..ReceiverReport::default()
        }),
        Duration::from_secs(5),
        |r| matches!(r, Response::Ack),
    );
    assert!(acked.is_some(), "a report was never acknowledged");
    wait_for("the report to be shown", Duration::from_secs(5), || {
        room.status()
            .receivers
            .first()
            .is_some_and(|r| r.report.buffered_ms == 42)
    });

    guest.tell(&Request::Leave);
    wait_for(
        "the receiver to be forgotten",
        Duration::from_secs(5),
        || room.status().receivers.is_empty(),
    );
    assert!(room.remote().peer.is_none());
}

/// The wire layer repeats a question until it is answered, so the host has to
/// tell a lost acceptance apart from a second receiver.
#[test]
fn a_repeated_join_is_answered_again_rather_than_admitted_twice() {
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod, guest, session) = a_room_and_a_remote_receiver(&server, &key, "Study");

    let again = guest.ask(&joining("Study"), Duration::from_secs(5), |r| {
        matches!(r, Response::Joined { .. })
    });
    let Some(Response::Joined {
        session: repeat, ..
    }) = again
    else {
        panic!("the host did not answer the repeated join");
    };

    assert_eq!(
        repeat, session,
        "a repeated join must keep the session, or the audio in flight becomes unreadable"
    );
    assert_eq!(
        room.status().receivers.len(),
        1,
        "one receiver asked twice is still one receiver"
    );
}

/// A remote receiver has no address to refuse, and it is already repeating its
/// join, so removing it has to mean something all by itself.
#[test]
fn a_removed_remote_receiver_is_not_let_straight_back_in() {
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod, guest, _session) = a_room_and_a_remote_receiver(&server, &key, "Garage");

    let id = room.status().receivers[0].id;
    assert!(room.remove(id));
    wait_for("the receiver to be dropped", Duration::from_secs(5), || {
        room.status().receivers.is_empty()
    });

    let refusal = guest.ask(&joining("Garage"), Duration::from_secs(5), |r| {
        matches!(r, Response::Refused { .. })
    });
    let Some(Response::Refused { reason }) = refusal else {
        panic!("the host let a removed receiver back in");
    };
    assert!(reason.contains("removed"), "unexpected refusal: {reason}");
    assert!(room.status().receivers.is_empty());
}

/// A copy that speaks a different protocol is told so, rather than being fed
/// packets it cannot read.
#[test]
fn a_receiver_speaking_another_protocol_is_refused() {
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod) = open_room(&key);
    room.open_remote(server.address())
        .expect("the room should open to the internet");

    let mut guest = Guest::arrive(server.address(), &key);
    guest.connect(&key);

    let refusal = guest.ask(
        &Request::Join {
            name: "Ancient".into(),
            audio_port: 0,
            protocol: protocol::VERSION.wrapping_add(1),
        },
        Duration::from_secs(10),
        |r| matches!(r, Response::Refused { .. }),
    );
    assert!(refusal.is_some(), "the host never refused an old copy");
    assert!(room.status().receivers.is_empty());
}

/// Closing the remote half is what an operator does to stop the room being
/// reachable at all, so nothing may be left being fed afterwards.
#[test]
fn closing_the_remote_half_drops_the_receiver_it_let_in() {
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod, _guest, _session) = a_room_and_a_remote_receiver(&server, &key, "Loft");

    room.close_remote();

    assert!(
        room.status().receivers.is_empty(),
        "a remote receiver must go with the rendezvous that let it in"
    );
    let shut = room.remote();
    assert!(!shut.enabled);
    assert_eq!(shut.state, "off");
    assert!(shut.peer.is_none());
}
