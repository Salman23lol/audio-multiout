use super::*;

use std::sync::mpsc::{Receiver, Sender, channel};

use crate::crypto::RoomKey;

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
    fn next_relayed(&self, patience: Duration) -> Option<(RoomId, Vec<u8>)> {
        let deadline = Instant::now() + patience;
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            let Ok((len, _)) = self.socket.recv_from(&mut buf) else {
                continue;
            };
            if let Some((room, payload)) = rendezvous::unwrap_relay(&buf[..len]) {
                return Some((room, payload.to_vec()));
            }
        }
        None
    }
}

/// A client, with everything its peer sent it collected for inspection.
struct Client {
    rendezvous: Rendezvous,
    from_peer: Receiver<Vec<u8>>,
}

impl Client {
    fn join(server: &FakeServer, room: RoomId, role: Role) -> Self {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let private = private_addresses(&socket, server.address());
        let (tx, from_peer): (Sender<Vec<u8>>, _) = channel();
        let rendezvous =
            Rendezvous::start(socket, server.address(), room, role, private, move |p| {
                let _ = tx.send(p.to_vec());
            })
            .unwrap();
        Self {
            rendezvous,
            from_peer,
        }
    }

    fn address(&self) -> SocketAddr {
        self.rendezvous.socket.local_addr().unwrap()
    }

    fn heard(&self, patience: Duration) -> Option<Vec<u8>> {
        self.from_peer.recv_timeout(patience).ok()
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

fn a_room() -> RoomId {
    RoomId::of(&RoomKey::generate().unwrap())
}

/* --------------------------------------------------------- registration -- */

#[test]
fn joining_introduces_us_to_the_server() {
    let server = FakeServer::new();
    let room = a_room();
    let client = Client::join(&server, room, Role::Guest);

    match server.expect("a hello") {
        (
            ToServer::Hello {
                room: said,
                role,
                private,
            },
            from,
        ) => {
            assert_eq!(said, room);
            assert_eq!(role, Role::Guest);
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
    let client = Client::join(&server, a_room(), Role::Host);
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
    let client = Client::join(&server, a_room(), Role::Guest);
    let (_, from) = server.expect("a hello");

    server.say(from, &FromServer::Waiting);
    client.until("waited", |r| r.status() == Status::Waiting);

    server.say(
        from,
        &FromServer::Peer {
            role: Role::Host,
            public: "203.0.113.9:45778".parse().unwrap(),
            private: vec!["192.168.1.4:45778".parse().unwrap()],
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
    let client = Client::join(&server, a_room(), Role::Host);
    let (_, from) = server.expect("a hello");

    server.say(
        from,
        &FromServer::Peer {
            role: Role::Guest,
            public: "203.0.113.9:45778".parse().unwrap(),
            private: vec![],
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
    let client = Client::join(&server, a_room(), Role::Guest);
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
    let room = a_room();
    let client = Client::join(&server, room, Role::Guest);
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
fn the_mapping_is_held_open_without_being_asked() {
    // The whole reason this module exists. A home router drops an idle UDP
    // mapping in well under a minute, and the address the peer was given goes
    // with it.
    let server = FakeServer::new();
    // Held, not used: the keepalives stop the moment this is dropped.
    let _client = Client::join(&server, a_room(), Role::Host);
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
    let mut client = Client::join(&server, a_room(), Role::Guest);
    server.expect("a hello");

    client.rendezvous.stop();
    let (message, _) = server.expect("a goodbye");
    assert!(matches!(message, ToServer::Bye { .. }), "{message:?}");
}

/* ----------------------------------------------------------- peer traffic -- */

#[test]
fn a_packet_straight_from_the_peer_is_handed_over_untouched() {
    let server = FakeServer::new();
    let client = Client::join(&server, a_room(), Role::Host);
    server.expect("a hello");

    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.send_to(b"sealed audio", client.address()).unwrap();

    assert_eq!(
        client.heard(Duration::from_secs(3)).as_deref(),
        Some(&b"sealed audio"[..])
    );
}

#[test]
fn a_relayed_packet_is_unwrapped_before_it_is_handed_over() {
    // It arrives from the server's address wearing a relay header. The audio
    // layer should never have to know which way a packet came.
    let server = FakeServer::new();
    let room = a_room();
    let client = Client::join(&server, room, Role::Guest);
    let (_, from) = server.expect("a hello");

    let mut wire = vec![0u8; rendezvous::RELAY_OVERHEAD + 5];
    let len = rendezvous::wrap_relay(&mut wire, room, b"audio").unwrap();
    server.socket.send_to(&wire[..len], from).unwrap();

    assert_eq!(
        client.heard(Duration::from_secs(3)).as_deref(),
        Some(&b"audio"[..])
    );
}

#[test]
fn a_relayed_packet_for_another_room_is_dropped() {
    let server = FakeServer::new();
    let client = Client::join(&server, a_room(), Role::Guest);
    let (_, from) = server.expect("a hello");

    let mut wire = vec![0u8; rendezvous::RELAY_OVERHEAD + 9];
    let len = rendezvous::wrap_relay(&mut wire, a_room(), b"not yours").unwrap();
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
    let client = Client::join(&server, a_room(), Role::Host);
    server.expect("a hello");

    client.rendezvous.send_to_peer(b"audio").unwrap();
    assert_eq!(server.next_relayed(Duration::from_millis(400)), None);
}

#[test]
fn a_confirmed_direct_address_is_used_in_preference_to_the_server() {
    let server = FakeServer::new();
    let client = Client::join(&server, a_room(), Role::Host);
    server.expect("a hello");

    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    client.rendezvous.use_direct(peer.local_addr().unwrap());
    client.rendezvous.send_to_peer(b"straight there").unwrap();

    let mut buf = [0u8; 64];
    let (len, from) = peer.recv_from(&mut buf).expect("nothing arrived directly");
    assert_eq!(&buf[..len], b"straight there");
    assert_eq!(from, client.address());
    assert_eq!(server.next_relayed(Duration::from_millis(300)), None);
}

#[test]
fn traffic_goes_through_the_server_once_it_says_to() {
    let server = FakeServer::new();
    let room = a_room();
    let client = Client::join(&server, room, Role::Guest);
    let (_, from) = server.expect("a hello");

    server.say(from, &FromServer::Relaying);
    client.until("started relaying", |r| r.relaying());

    client
        .rendezvous
        .send_to_peer(b"through the middle")
        .unwrap();
    let (said, payload) = server
        .next_relayed(Duration::from_secs(3))
        .expect("nothing was relayed");
    assert_eq!(said, room);
    assert_eq!(payload, b"through the middle");
}

#[test]
fn a_direct_path_takes_over_from_a_relay_when_one_is_found() {
    // Punching can succeed after the fallback has already started. Staying on
    // the relay would keep paying for a server that is no longer needed.
    let server = FakeServer::new();
    let client = Client::join(&server, a_room(), Role::Host);
    let (_, from) = server.expect("a hello");
    server.say(from, &FromServer::Relaying);
    client.until("started relaying", |r| r.relaying());

    let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    client.rendezvous.use_direct(peer.local_addr().unwrap());
    assert!(!client.rendezvous.relaying());

    client.rendezvous.send_to_peer(b"direct now").unwrap();
    let mut buf = [0u8; 64];
    let (len, _) = peer.recv_from(&mut buf).expect("nothing arrived directly");
    assert_eq!(&buf[..len], b"direct now");
}

#[test]
fn giving_up_on_punching_asks_for_a_relay() {
    let server = FakeServer::new();
    let room = a_room();
    let client = Client::join(&server, room, Role::Guest);
    server.expect("a hello");

    client.rendezvous.request_relay();
    let (message, _) = server.expect("a relay request");
    match message {
        ToServer::NeedRelay { room: said, role } => {
            assert_eq!(said, room);
            assert_eq!(role, Role::Guest);
        }
        other => panic!("asked with {other:?}"),
    }
}

#[test]
fn something_too_big_to_relay_is_an_error_rather_than_a_silent_loss() {
    let server = FakeServer::new();
    let client = Client::join(&server, a_room(), Role::Guest);
    let (_, from) = server.expect("a hello");
    server.say(from, &FromServer::Relaying);
    client.until("started relaying", |r| r.relaying());

    let huge = vec![0u8; MAX_RELAY_PAYLOAD + 1];
    assert!(client.rendezvous.send_to_peer(&huge).is_err());
}

/* ---------------------------------------------------------- candidates -- */

#[test]
fn the_local_network_is_tried_before_the_internet() {
    let peer = Peer {
        role: Role::Host,
        public: "203.0.113.9:45778".parse().unwrap(),
        private: vec![
            "192.168.1.4:45778".parse().unwrap(),
            "10.0.0.2:45778".parse().unwrap(),
        ],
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
        public: same,
        private: vec![same],
    };
    assert_eq!(peer.candidates(), vec![same]);
}
