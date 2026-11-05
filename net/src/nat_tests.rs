use super::*;

use std::sync::mpsc::{Receiver, Sender, channel};

use crate::crypto::RoomKey;
use crate::rendezvous::{PUNCH_LEN, Probe};

/// A rendezvous server the test drives by hand.
///
/// The real one has its own tests. What matters here is the client's half of
/// the conversation, and that is much easier to examine when the test decides
/// what the server says and when.
struct FakeServer {
    socket: UdpSocket,
}

impl FakeServer {
    fn new() -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        Self { socket }
    }

    fn address(&self) -> SocketAddr {
        self.socket.local_addr().unwrap()
    }

    /// The next thing a client says, and where it said it from.
    fn next(&self, patience: Duration) -> Option<(ToServer, SocketAddr)> {
        let deadline = Instant::now() + patience;
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            let Ok((len, from)) = self.socket.recv_from(&mut buf) else {
                continue;
            };
            if let Ok(message) = rendezvous::decode::<ToServer>(&buf[..len]) {
                return Some((message, from));
            }
        }
        None
    }

    fn expect(&self, what: &str) -> (ToServer, SocketAddr) {
        self.next(Duration::from_secs(3))
            .unwrap_or_else(|| panic!("the client never sent {what}"))
    }

    fn say(&self, to: SocketAddr, message: &FromServer) {
        let body = rendezvous::encode(message).unwrap();
        self.socket.send_to(&body, to).unwrap();
    }

    /// A packet the client asked to have forwarded.
    fn next_relayed(&self, patience: Duration) -> Option<(RoomId, PeerId, Vec<u8>)> {
        let deadline = Instant::now() + patience;
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            let Ok((len, _)) = self.socket.recv_from(&mut buf) else {
                continue;
            };
            if let Some((room, _, to, payload)) = rendezvous::unwrap_relay(&buf[..len]) {
                return Some((room, to, payload.to_vec()));
            }
        }
        None
    }
}

/// A client, with everything its peer sent it collected for inspection.
struct Client {
    rendezvous: Rendezvous,
    id: PeerId,
    from_peer: Receiver<(PeerId, Vec<u8>)>,
}

impl Client {
    /// Joins with the key rather than the room id: both the id and the punch
    /// token come out of it, and a client holding two that came from different
    /// keys is a client no test could reason about.
    fn join(server: &FakeServer, key: &RoomKey, role: Role) -> Self {
        let id = match role {
            Role::Host => PeerId::HOST,
            Role::Guest => PeerId::generate().unwrap(),
        };
        Self::named(server, key, role, id)
    }

    fn named(server: &FakeServer, key: &RoomKey, role: Role, id: PeerId) -> Self {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let private = private_addresses(&socket, server.address());
        let (tx, from_peer): (Sender<(PeerId, Vec<u8>)>, _) = channel();
        let rendezvous = Rendezvous::start(
            socket,
            Membership {
                server: server.address(),
                room: RoomId::of(key),
                role,
                me: id,
                token: PunchToken::of(key),
                private,
            },
            move |from, p| {
                let _ = tx.send((from, p.to_vec()));
            },
        )
        .unwrap();
        Self {
            rendezvous,
            id,
            from_peer,
        }
    }

    fn address(&self) -> SocketAddr {
        self.rendezvous.socket.local_addr().unwrap()
    }

    fn heard(&self, patience: Duration) -> Option<Vec<u8>> {
        self.from_peer.recv_timeout(patience).ok().map(|(_, p)| p)
    }

    /// Wait for something to become true, rather than sleeping a guess.
    fn until(&self, what: &str, mut done: impl FnMut(&Rendezvous) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if done(&self.rendezvous) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("never {what}");
    }
}

fn a_key() -> RoomKey {
    RoomKey::generate().unwrap()
}

fn a_room() -> RoomId {
    RoomId::of(&a_key())
}

/* --------------------------------------------------------- registration -- */

#[test]
fn joining_introduces_us_to_the_server() {
    let server = FakeServer::new();
    let key = a_key();
    let room = RoomId::of(&key);
    let client = Client::join(&server, &key, Role::Guest);

    match server.expect("a hello") {
        (
            ToServer::Hello {
                room: said,
                role,
                peer,
                private,
                // A guest says it can be sent to a pair room, so a server
                // that can mint one knows it may.
                pairing: true,
            },
            from,
        ) => {
            assert_eq!(said, room);
            assert_eq!(role, Role::Guest);
            assert_eq!(peer, client.id);
            assert_eq!(from, client.address());
            // The private addresses are the point of sending them: a peer in
            // the same building should try the LAN before the internet.
            assert!(!private.is_empty(), "no private address was offered");
            assert!(private.iter().all(|a| a.port() == client.address().port()));
        }
        (other, _) => panic!("said {other:?} instead"),
    }
}

#[test]
fn the_server_is_the_only_way_to_learn_our_own_address() {
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Host);
    let (_, from) = server.expect("a hello");

    assert_eq!(client.rendezvous.public_address(), None);
    server.say(
        from,
        &FromServer::Seen {
            public: "203.0.113.7:9999".parse().unwrap(),
        },
    );
    client.until("learned its public address", |r| {
        r.public_address() == Some("203.0.113.7:9999".parse().unwrap())
    });
}

#[test]
fn waiting_becomes_found_when_the_other_side_arrives() {
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Guest);
    let (_, from) = server.expect("a hello");

    server.say(from, &FromServer::Waiting);
    client.until("waited", |r| r.status() == Status::Waiting);

    let named = PeerId::HOST;
    server.say(
        from,
        &FromServer::Peer {
            role: Role::Host,
            peer: named,
            public: "203.0.113.9:45778".parse().unwrap(),
            private: vec!["192.168.1.4:45778".parse().unwrap()],
            pair: None,
        },
    );
    let peer = client
        .rendezvous
        .wait_for_peer(Duration::from_secs(3))
        .unwrap()
        .expect("the peer never arrived");
    assert_eq!(peer.role, Role::Host);
    assert_eq!(peer.public, "203.0.113.9:45778".parse().unwrap());
}

#[test]
fn a_late_wait_does_not_forget_the_peer_we_already_have() {
    // `Waiting` and an introduction cross on the wire all the time — the server
    // answers a keepalive that was sent before the other side turned up. Taking
    // the later message at face value would restart the whole dance.
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Host);
    let (_, from) = server.expect("a hello");

    let named = PeerId::generate().unwrap();
    server.say(
        from,
        &FromServer::Peer {
            role: Role::Guest,
            peer: named,
            public: "203.0.113.9:45778".parse().unwrap(),
            private: vec![],
            pair: None,
        },
    );
    client.until("found the peer", |r| matches!(r.status(), Status::Found(_)));

    server.say(from, &FromServer::Waiting);
    std::thread::sleep(Duration::from_millis(200));
    assert!(matches!(client.rendezvous.status(), Status::Found(_)));
}

#[test]
fn a_refusal_is_reported_rather_than_waited_out() {
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Guest);
    let (_, from) = server.expect("a hello");

    server.say(
        from,
        &FromServer::Refused {
            reason: "this server is full".into(),
        },
    );

    let started = Instant::now();
    let outcome = client.rendezvous.wait_for_peer(Duration::from_secs(30));
    assert_eq!(outcome, Err("this server is full".into()));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "waited out a refusal that would never change"
    );
}

#[test]
fn a_forgotten_room_is_rejoined_rather_than_kept_alive() {
    // A server that restarted has no idea who we are. Going on sending
    // keepalives into it would leave both peers waiting for ever.
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Guest);
    let (_, from) = server.expect("a hello");
    server.say(
        from,
        &FromServer::Refused {
            reason: "unknown room; say hello again".into(),
        },
    );
    client.until("noticed the refusal", |r| {
        matches!(r.status(), Status::Refused(_))
    });

    let (message, _) = server
        .next(KEEPALIVE * 2)
        .expect("the client went quiet after a refusal");
    assert!(
        matches!(message, ToServer::Hello { .. }),
        "sent {message:?} to a server that has forgotten it"
    );
}

#[test]
fn a_hello_nobody_answered_is_said_again_quickly() {
    // The first packet out through a mapping that has only just been created is
    // the likeliest one to be lost, and it is also the one a join waits on.
    // Repeating it on the keepalive interval would make an unlucky join take
    // five seconds, and a twice-unlucky one ten.
    let server = FakeServer::new();
    let _client = Client::join(&server, &a_key(), Role::Guest);

    let first = server.expect("a hello");
    assert!(matches!(first.0, ToServer::Hello { .. }));

    let (again, _) = server
        .next(KEEPALIVE)
        .expect("nothing was said again while the server stayed silent");
    assert!(
        matches!(again, ToServer::Hello { .. }),
        "sent {again:?} to a server that has never answered"
    );
}

#[test]
fn once_the_server_answers_the_hellos_stop() {
    // Repeating an introduction the server has already acted on is noise, and
    // on a busy server it is noise multiplied by everybody in every room.
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Guest);
    let (_, from) = server.expect("a hello");
    server.say(from, &FromServer::Waiting);
    client.until("heard the server", |r| r.status() == Status::Waiting);

    // Long enough for several of the hurried hellos, had they kept coming.
    let mut hellos = 0;
    let deadline = Instant::now() + HELLO_AGAIN * 4;
    while Instant::now() < deadline {
        if let Some((ToServer::Hello { .. }, _)) = server.next(HELLO_AGAIN) {
            hellos += 1;
        }
    }
    assert_eq!(hellos, 0, "still introducing itself after being answered");
}

#[test]
fn the_mapping_is_held_open_without_being_asked() {
    // The whole reason this module exists. A home router drops an idle UDP
    // mapping in well under a minute, and the address the peer was given goes
    // with it.
    let server = FakeServer::new();
    // Held, not used: the keepalives stop the moment this is dropped.
    let _client = Client::join(&server, &a_key(), Role::Host);
    let (_, from) = server.expect("a hello");
    server.say(from, &FromServer::Waiting);

    let (message, _) = server
        .next(KEEPALIVE * 2)
        .expect("nothing was sent, so the mapping would have closed");
    assert!(matches!(message, ToServer::Keepalive { .. }), "{message:?}");
}

#[test]
fn leaving_says_so() {
    let server = FakeServer::new();
    let mut client = Client::join(&server, &a_key(), Role::Guest);
    server.expect("a hello");

    client.rendezvous.stop();
    let (message, _) = server.expect("a goodbye");
    assert!(matches!(message, ToServer::Bye { .. }), "{message:?}");
}

/* ----------------------------------------------------------- peer traffic -- */

#[test]
fn a_packet_straight_from_a_recognised_peer_is_handed_over_untouched() {
    let server = FakeServer::new();
    let key = a_key();
    let client = Client::join(&server, &key, Role::Host);
    server.expect("a hello");

    // Recognised means it has probed first, which is the real order of events:
    // punching settles a path before any audio travels down it. A datagram
    // carries no name, so the address it came from is the only way to know
    // whose audio it is.
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    let listener = PeerId::generate().unwrap();
    let mut probe = [0u8; PUNCH_LEN];
    rendezvous::write_punch(&mut probe, Probe::Ping, &PunchToken::of(&key), listener);
    peer.send_to(&probe, client.address()).unwrap();
    client.until("recognised the peer", |r| {
        r.direct_address(listener).is_some()
    });

    peer.send_to(b"sealed audio", client.address()).unwrap();

    assert_eq!(
        client.heard(Duration::from_secs(3)).as_deref(),
        Some(&b"sealed audio"[..])
    );
}

#[test]
fn a_packet_from_a_stranger_never_reaches_the_audio() {
    // This socket is reachable from the internet once a path is punched, so it
    // will be sent things. Handing them on would put junk through a decryption
    // that must fail and have it counted as a lost packet.
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Host);
    server.expect("a hello");

    let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
    stranger
        .send_to(b"not from anybody", client.address())
        .unwrap();

    assert_eq!(client.heard(Duration::from_millis(600)), None);
}

#[test]
fn a_peer_whose_mapping_moved_is_still_heard() {
    // A router can renumber a mapping under a peer. Its probes keep arriving
    // and keep naming it, so its audio should keep being recognised — going
    // deaf until the path is renegotiated would be a silence nobody could
    // explain.
    let server = FakeServer::new();
    let key = a_key();
    let client = Client::join(&server, &key, Role::Host);
    server.expect("a hello");
    let listener = PeerId::generate().unwrap();

    let mut probe = [0u8; PUNCH_LEN];
    rendezvous::write_punch(&mut probe, Probe::Ping, &PunchToken::of(&key), listener);

    let first = UdpSocket::bind("127.0.0.1:0").unwrap();
    first.send_to(&probe, client.address()).unwrap();
    client.until("settled a path", |r| r.direct_address(listener).is_some());
    let settled = client.rendezvous.direct_address(listener);

    // The same peer, now arriving from somewhere else.
    let moved = UdpSocket::bind("127.0.0.1:0").unwrap();
    moved.send_to(&probe, client.address()).unwrap();
    moved.send_to(b"still me", client.address()).unwrap();

    assert_eq!(
        client.heard(Duration::from_secs(3)).as_deref(),
        Some(&b"still me"[..])
    );
    // The path it sends on does not chase every new address, though: that is
    // first-answer-wins, and a later answer is usually the slower route.
    assert_eq!(client.rendezvous.direct_address(listener), settled);
}

#[test]
fn a_relayed_packet_is_unwrapped_before_it_is_handed_over() {
    // It arrives from the server's address wearing a relay header. The audio
    // layer should never have to know which way a packet came.
    let server = FakeServer::new();
    let key = a_key();
    let room = RoomId::of(&key);
    let client = Client::join(&server, &key, Role::Guest);
    let (_, from) = server.expect("a hello");

    let mut wire = vec![0u8; rendezvous::RELAY_OVERHEAD + 5];
    let len = rendezvous::wrap_relay(&mut wire, room, PeerId::HOST, client.id, b"audio").unwrap();
    server.socket.send_to(&wire[..len], from).unwrap();

    assert_eq!(
        client.heard(Duration::from_secs(3)).as_deref(),
        Some(&b"audio"[..])
    );
}

#[test]
fn a_relayed_packet_for_another_room_is_dropped() {
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Guest);
    let (_, from) = server.expect("a hello");

    let mut wire = vec![0u8; rendezvous::RELAY_OVERHEAD + 9];
    let len =
        rendezvous::wrap_relay(&mut wire, a_room(), PeerId::HOST, client.id, b"not yours").unwrap();
    server.socket.send_to(&wire[..len], from).unwrap();

    assert_eq!(client.heard(Duration::from_millis(500)), None);
}

/* ------------------------------------------------------------- the path -- */

#[test]
fn nothing_is_sent_until_there_is_somewhere_to_send_it() {
    // Before a path is settled there is no address to use. Silently dropping is
    // right: the audio for those first moments is stale by the time anything
    // could carry it.
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Host);
    server.expect("a hello");

    client.rendezvous.send_to_peer(b"audio").unwrap();
    assert_eq!(server.next_relayed(Duration::from_millis(400)), None);
}

#[test]
fn a_confirmed_direct_address_is_used_in_preference_to_the_server() {
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Host);
    server.expect("a hello");

    let listener = PeerId::generate().unwrap();
    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    client
        .rendezvous
        .use_direct(listener, peer.local_addr().unwrap());
    client
        .rendezvous
        .send_to(listener, b"straight there")
        .unwrap();

    let mut buf = [0u8; 64];
    let (len, from) = peer.recv_from(&mut buf).expect("nothing arrived directly");
    assert_eq!(&buf[..len], b"straight there");
    assert_eq!(from, client.address());
    assert_eq!(server.next_relayed(Duration::from_millis(300)), None);
}

#[test]
fn traffic_goes_through_the_server_once_it_says_to() {
    let server = FakeServer::new();
    let key = a_key();
    let room = RoomId::of(&key);
    let client = Client::join(&server, &key, Role::Guest);
    let (_, from) = server.expect("a hello");

    server.say(from, &FromServer::Relaying { with: PeerId::HOST });
    client.until("started relaying", |r| r.relaying());

    client
        .rendezvous
        .send_to_peer(b"through the middle")
        .unwrap();
    let (said, to, payload) = server
        .next_relayed(Duration::from_secs(3))
        .expect("nothing was relayed");
    assert_eq!(said, room);
    assert_eq!(to, PeerId::HOST, "a listener relays only to the host");
    assert_eq!(payload, b"through the middle");
}

#[test]
fn a_direct_path_takes_over_from_a_relay_when_one_is_found() {
    // Punching can succeed after the fallback has already started. Staying on
    // the relay would keep paying for a server that is no longer needed.
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Host);
    let (_, from) = server.expect("a hello");
    let listener = PeerId::generate().unwrap();
    server.say(from, &FromServer::Relaying { with: listener });
    client.until("started relaying", |r| r.relaying());

    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    client
        .rendezvous
        .use_direct(listener, peer.local_addr().unwrap());
    assert!(!client.rendezvous.relaying());

    client.rendezvous.send_to(listener, b"direct now").unwrap();
    let mut buf = [0u8; 64];
    let (len, _) = peer.recv_from(&mut buf).expect("nothing arrived directly");
    assert_eq!(&buf[..len], b"direct now");
}

#[test]
fn giving_up_on_punching_asks_for_a_relay() {
    let server = FakeServer::new();
    let key = a_key();
    let room = RoomId::of(&key);
    let client = Client::join(&server, &key, Role::Guest);
    server.expect("a hello");

    client.rendezvous.request_relay(PeerId::HOST);
    let (message, _) = server.expect("a relay request");
    match message {
        ToServer::NeedRelay {
            room: said,
            role,
            peer,
            with,
        } => {
            assert_eq!(said, room);
            assert_eq!(role, Role::Guest);
            assert_eq!(peer, client.id);
            assert_eq!(with, PeerId::HOST);
        }
        other => panic!("asked with {other:?}"),
    }
}

#[test]
fn something_too_big_to_relay_is_an_error_rather_than_a_silent_loss() {
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Guest);
    let (_, from) = server.expect("a hello");
    server.say(from, &FromServer::Relaying { with: PeerId::HOST });
    client.until("started relaying", |r| r.relaying());

    let huge = vec![0u8; MAX_RELAY_PAYLOAD + 1];
    assert!(client.rendezvous.send_to_peer(&huge).is_err());
}

/* ---------------------------------------------------------- candidates -- */

#[test]
fn the_local_network_is_tried_before_the_internet() {
    let peer = Peer {
        role: Role::Host,
        id: PeerId::HOST,
        public: "203.0.113.9:45778".parse().unwrap(),
        private: vec![
            "192.168.1.4:45778".parse().unwrap(),
            "10.0.0.2:45778".parse().unwrap(),
        ],
        pair: None,
    };
    let order = peer.candidates();
    assert_eq!(order.len(), 3);
    assert_eq!(&order[..2], &peer.private[..]);
    assert_eq!(order[2], peer.public);
}

#[test]
fn an_address_is_not_tried_twice() {
    // On a machine with a public address of its own, the private and public
    // candidates are the same thing.
    let same: SocketAddr = "203.0.113.9:45778".parse().unwrap();
    let peer = Peer {
        role: Role::Guest,
        id: PeerId::generate().unwrap(),
        public: same,
        private: vec![same],
        pair: None,
    };
    assert_eq!(peer.candidates(), vec![same]);
}

/* -------------------------------------------------------------- punching -- */

/// The other side, described the way the server would describe it.
fn peer_at(role: Role, id: PeerId, address: SocketAddr) -> Peer {
    Peer {
        role,
        id,
        public: address,
        private: vec![],
        pair: None,
    }
}

#[test]
fn two_peers_probing_at_once_find_each_other() {
    // Neither first probe arrives — each is dropped by a router that has never
    // heard of the sender. Sending it is still the point: it opens the mapping
    // the probe coming the other way needs.
    let server = FakeServer::new();
    let key = a_key();
    let host = Client::join(&server, &key, Role::Host);
    let guest = Client::join(&server, &key, Role::Guest);

    let host_at = host.address();
    let guest_at = guest.address();

    std::thread::scope(|s| {
        let found_by_guest = s.spawn(|| {
            guest.rendezvous.punch(
                &peer_at(Role::Host, PeerId::HOST, host_at),
                Duration::from_secs(3),
            )
        });
        let found_by_host = host.rendezvous.punch(
            &peer_at(Role::Guest, guest.id, guest_at),
            Duration::from_secs(3),
        );

        assert_eq!(found_by_host, Some(guest_at));
        assert_eq!(found_by_guest.join().unwrap(), Some(host_at));
    });
}

#[test]
fn a_probe_without_the_token_is_ignored() {
    // A room id travels in the clear, and an address can be guessed. If a probe
    // alone were enough to claim the far end, anybody could have a room's audio
    // pointed at them.
    let server = FakeServer::new();
    let client = Client::join(&server, &a_key(), Role::Host);

    let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
    stranger
        .set_read_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    let mut probe = [0u8; PUNCH_LEN];
    let stranger_id = PeerId::generate().unwrap();
    rendezvous::write_punch(
        &mut probe,
        Probe::Ping,
        &PunchToken::of(&a_key()),
        stranger_id,
    );
    stranger.send_to(&probe, client.address()).unwrap();

    let mut buf = [0u8; 64];
    assert!(stranger.recv_from(&mut buf).is_err(), "it answered");
    assert_eq!(client.rendezvous.direct_address(stranger_id), None);
}

#[test]
fn a_probe_is_answered_so_the_other_side_learns_its_path_works() {
    let server = FakeServer::new();
    let key = a_key();
    let client = Client::join(&server, &key, Role::Guest);

    let other = UdpSocket::bind("127.0.0.1:0").unwrap();
    other
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut probe = [0u8; PUNCH_LEN];
    rendezvous::write_punch(&mut probe, Probe::Ping, &PunchToken::of(&key), PeerId::HOST);
    other.send_to(&probe, client.address()).unwrap();

    let mut buf = [0u8; 64];
    let (len, from) = other.recv_from(&mut buf).expect("no answer came back");
    assert_eq!(from, client.address());
    let answer = rendezvous::read_punch(&buf[..len]).expect("not a probe");
    assert_eq!(answer.0, Probe::Pong);
    // The answer names the answerer, so whoever probed knows whose address it
    // has just learned.
    assert_eq!(answer.2, client.id);
}

#[test]
fn probes_never_reach_the_audio() {
    // They arrive on the same socket as everything else. Handing one to the
    // audio layer would put a packet through a decryption that must fail, and
    // count it as a loss.
    let server = FakeServer::new();
    let key = a_key();
    let client = Client::join(&server, &key, Role::Host);

    let other = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut probe = [0u8; PUNCH_LEN];
    rendezvous::write_punch(
        &mut probe,
        Probe::Pong,
        &PunchToken::of(&key),
        PeerId::generate().unwrap(),
    );
    other.send_to(&probe, client.address()).unwrap();

    assert_eq!(client.heard(Duration::from_millis(500)), None);
}

#[test]
fn punching_at_nobody_falls_back_to_the_relay() {
    let server = FakeServer::new();
    let key = a_key();
    let room = RoomId::of(&key);
    let client = Client::join(&server, &key, Role::Guest);
    server.expect("a hello");

    // An address on this machine with nothing listening: the probes go out and
    // nothing ever comes back, which is what a symmetric NAT looks like from
    // here.
    let nowhere = UdpSocket::bind("127.0.0.1:0").unwrap();
    let address = nowhere.local_addr().unwrap();
    drop(nowhere);

    let found = client.rendezvous.punch(
        &peer_at(Role::Host, PeerId::HOST, address),
        Duration::from_millis(600),
    );
    assert_eq!(found, None);

    let (message, _) = server.expect("a relay request");
    match message {
        ToServer::NeedRelay { room: said, .. } => assert_eq!(said, room),
        other => panic!("gave up with {other:?}"),
    }
}

#[test]
fn punching_stops_as_soon_as_a_path_is_known() {
    // It is a burst, not a background activity: once something has answered
    // there is nothing left to open.
    let server = FakeServer::new();
    let key = a_key();
    let host = Client::join(&server, &key, Role::Host);
    let guest = Client::join(&server, &key, Role::Guest);
    let guest_at = guest.address();

    let started = Instant::now();
    let found = host.rendezvous.punch(
        &peer_at(Role::Guest, guest.id, guest_at),
        Duration::from_secs(10),
    );
    assert_eq!(found, Some(guest_at));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "kept probing after the path was open"
    );
}
