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
}

/// One room, as the server knows it: a host and however many are listening.
#[derive(Default)]
struct Seats {
    host: Option<Seat>,
    guests: HashMap<PeerId, Seat>,
}

impl Seats {
    fn take(&mut self, who: PeerId, seat: Seat) {
        if who.is_host() {
            self.host = Some(seat);
        } else {
            self.guests.insert(who, seat);
        }
    }

    fn seat(&self, who: PeerId) -> Option<&Seat> {
        if who.is_host() {
            return self.host.as_ref();
        }
        self.guests.get(&who)
    }

    fn seat_mut(&mut self, who: PeerId) -> Option<&mut Seat> {
        if who.is_host() {
            return self.host.as_mut();
        }
        self.guests.get_mut(&who)
    }

    fn named(&self, address: SocketAddr) -> Option<PeerId> {
        if self.host.as_ref().is_some_and(|s| s.address == address) {
            return Some(PeerId::HOST);
        }
        self.guests
            .iter()
            .find(|(_, seat)| seat.address == address)
            .map(|(id, _)| *id)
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
        if let Some((room, _, addressee, payload)) = crate::rendezvous::unwrap_relay(datagram) {
            let Some(seats) = rooms.get(&room.0) else {
                continue;
            };
            let Some(sender) = seats.named(from) else {
                continue;
            };
            let Some(seat) = seats.seat(addressee) else {
                continue;
            };
            let mut out = vec![0u8; RELAY_OVERHEAD + payload.len()];
            if crate::rendezvous::wrap_relay(&mut out, room, sender, addressee, payload).is_ok() {
                let _ = socket.send_to(&out, seat.address);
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
                let _ = role;
                let seats = rooms.entry(room.0).or_default();
                seats.take(
                    peer,
                    Seat {
                        address: from,
                        private,
                    },
                );
                say(&socket, from, &FromServer::Seen { public: from });
                introduce(&socket, seats, peer);
            }
            ToServer::Keepalive { room, peer, .. } => {
                let seats = rooms.entry(room.0).or_default();
                if let Some(seat) = seats.seat_mut(peer) {
                    seat.address = from;
                }
                introduce(&socket, seats, peer);
            }
            ToServer::NeedRelay {
                room, peer, with, ..
            } => {
                let Some(seats) = rooms.get(&room.0) else {
                    continue;
                };
                // Relaying is settled per pair, so each end is told the name of
                // the other rather than merely that something is being carried.
                let listener = if peer.is_host() { with } else { peer };
                if let Some(seat) = seats.seat(listener) {
                    say(
                        &socket,
                        seat.address,
                        &FromServer::Relaying { with: PeerId::HOST },
                    );
                }
                if let Some(host) = seats.host.as_ref() {
                    say(
                        &socket,
                        host.address,
                        &FromServer::Relaying { with: listener },
                    );
                }
            }
            ToServer::Bye { room, peer, .. } => {
                if let Some(seats) = rooms.get_mut(&room.0) {
                    if peer.is_host() {
                        seats.host = None;
                    } else {
                        seats.guests.remove(&peer);
                    }
                }
            }
        }
    }
}

/// Tell a peer who else is here, and tell them about it.
///
/// A listener's world is the host; the host's is every listener. Both ends are
/// told at once, so a host already waiting hears about a listener the moment it
/// arrives rather than on its next keepalive.
fn introduce(socket: &UdpSocket, seats: &Seats, asking: PeerId) {
    let Some(me) = seats.seat(asking) else {
        return;
    };

    let others: Vec<PeerId> = if asking.is_host() {
        seats.guests.keys().copied().collect()
    } else if seats.host.is_some() {
        vec![PeerId::HOST]
    } else {
        Vec::new()
    };

    if others.is_empty() {
        say(socket, me.address, &FromServer::Waiting);
        return;
    }

    for other_id in others {
        let Some(other) = seats.seat(other_id) else {
            continue;
        };
        say(
            socket,
            me.address,
            &FromServer::Peer {
                role: role_of(other_id),
                peer: other_id,
                public: other.address,
                private: other.private.clone(),
            },
        );
        say(
            socket,
            other.address,
            &FromServer::Peer {
                role: role_of(asking),
                peer: asking,
                public: me.address,
                private: me.private.clone(),
            },
        );
    }
}

fn role_of(who: PeerId) -> Role {
    if who.is_host() {
        Role::Host
    } else {
        Role::Guest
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
            .unwrap_or_else(|| {
                panic!(
                    "the server never introduced the host; the guest got as far as {:?}",
                    self.rendezvous.status()
                )
            });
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

/* ----------------------------------------------------- more than one -- */

/// Bring a second listener into a room that already has one.
fn another_listener(server: &FakeServer, key: &RoomKey, name: &str) -> (Guest, u64) {
    let mut guest = Guest::arrive(server.address(), key);
    guest.connect(key);
    let answer = guest.ask(&joining(name), Duration::from_secs(10), |r| {
        matches!(r, Response::Joined { .. })
    });
    let Some(Response::Joined { session, .. }) = answer else {
        panic!("the host never let {name} in");
    };
    (guest, session)
}

#[test]
fn several_listeners_from_outside_are_admitted_at_once() {
    // The thing the whole naming exercise was for. A room used to hold one
    // peer from outside, and the second to arrive took the first one's place
    // at the rendezvous without either of them being told.
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod, _first, first_session) =
        a_room_and_a_remote_receiver(&server, &key, "Kitchen");
    let (_second, second_session) = another_listener(&server, &key, "Garage");
    let (_third, third_session) = another_listener(&server, &key, "Shed");

    wait_for("all three to be listed", Duration::from_secs(5), || {
        room.status().receivers.len() == 3
    });

    let listed: Vec<String> = room
        .status()
        .receivers
        .into_iter()
        .map(|receiver| receiver.name)
        .collect();
    for name in ["Kitchen", "Garage", "Shed"] {
        assert!(listed.iter().any(|had| had == name), "{name} is missing");
    }

    // Each has a session of its own, so one listener's packets are unreadable
    // to the others even though they arrive on the same socket.
    assert_ne!(first_session, second_session);
    assert_ne!(second_session, third_session);
    assert_ne!(first_session, third_session);
}

#[test]
fn every_listener_hears_the_room() {
    // Being admitted is not the same as being fed. The audio thread sends to
    // each of them separately, down a link sealed for that listener alone.
    let server = FakeServer::start();
    let key = a_key();
    let (_room, _prod, first, first_session) =
        a_room_and_a_remote_receiver(&server, &key, "Kitchen");
    let (second, second_session) = another_listener(&server, &key, "Garage");

    assert!(
        first.hears_audio(first_session, Duration::from_secs(5)),
        "the first listener heard nothing"
    );
    assert!(
        second.hears_audio(second_session, Duration::from_secs(5)),
        "the second listener heard nothing"
    );
}

#[test]
fn removing_one_listener_leaves_the_others_playing() {
    // With one listener, removing it and closing the room were the same thing.
    // With several they are not, and confusing them would silence a room
    // because somebody else was asked to leave.
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod, _first, _first_session) =
        a_room_and_a_remote_receiver(&server, &key, "Kitchen");
    let (second, second_session) = another_listener(&server, &key, "Garage");

    wait_for("both to be listed", Duration::from_secs(5), || {
        room.status().receivers.len() == 2
    });
    let kitchen = room
        .status()
        .receivers
        .into_iter()
        .find(|receiver| receiver.name == "Kitchen")
        .expect("the kitchen should be listed");

    assert!(room.remove(kitchen.id));
    wait_for("the kitchen to go", Duration::from_secs(5), || {
        room.status().receivers.len() == 1
    });
    assert_eq!(room.status().receivers[0].name, "Garage");

    // And the one that stayed is still being fed.
    assert!(
        second.hears_audio(second_session, Duration::from_secs(5)),
        "removing one listener stopped the audio to another"
    );
}

#[test]
fn a_removed_listener_is_refused_while_the_others_carry_on() {
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod, removed, _) = a_room_and_a_remote_receiver(&server, &key, "Kitchen");
    let (_staying, _) = another_listener(&server, &key, "Garage");

    wait_for("both to be listed", Duration::from_secs(5), || {
        room.status().receivers.len() == 2
    });
    let kitchen = room
        .status()
        .receivers
        .into_iter()
        .find(|receiver| receiver.name == "Kitchen")
        .expect("the kitchen should be listed");
    assert!(room.remove(kitchen.id));

    let refusal = removed.ask(&joining("Kitchen"), Duration::from_secs(5), |r| {
        matches!(r, Response::Refused { .. })
    });
    let Some(Response::Refused { reason }) = refusal else {
        panic!("a removed listener was let back in");
    };
    assert!(reason.contains("removed"), "unexpected refusal: {reason}");

    // The other one is untouched by any of it.
    wait_for(
        "the garage to be the only one",
        Duration::from_secs(5),
        || {
            let listed = room.status().receivers;
            listed.len() == 1 && listed[0].name == "Garage"
        },
    );
}

#[test]
fn one_listener_leaving_does_not_disturb_the_rest() {
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod, leaving, _) = a_room_and_a_remote_receiver(&server, &key, "Kitchen");
    let (staying, staying_session) = another_listener(&server, &key, "Garage");

    wait_for("both to be listed", Duration::from_secs(5), || {
        room.status().receivers.len() == 2
    });

    leaving.tell(&Request::Leave);
    wait_for("the kitchen to go", Duration::from_secs(5), || {
        let listed = room.status().receivers;
        listed.len() == 1 && listed[0].name == "Garage"
    });

    assert!(
        staying.hears_audio(staying_session, Duration::from_secs(5)),
        "one listener leaving stopped the audio to another"
    );
}

#[test]
fn the_status_counts_listeners_rather_than_naming_them_all() {
    // One is worth naming. Several are a number: a status line is read at a
    // glance, and the receivers panel below has every name in it anyway.
    let server = FakeServer::start();
    let key = a_key();
    let (room, _prod, _first, _) = a_room_and_a_remote_receiver(&server, &key, "Kitchen");
    wait_for("the first to show by name", Duration::from_secs(5), || {
        room.remote().peer.as_deref() == Some("Kitchen")
    });

    let (_second, _) = another_listener(&server, &key, "Garage");
    wait_for("the count to show instead", Duration::from_secs(5), || {
        room.remote().peer.as_deref() == Some("2 listening")
    });
    assert_eq!(room.remote().state, "connected");
}
