//! The rendezvous server, driven the way two real peers drive it.
//!
//! These start the actual binary and talk to it over a socket, because the
//! things worth checking here are not internal: whether a peer is told the
//! other's address, whether a stranger can make the server forward traffic for
//! them, whether a restart is survivable. None of that is visible from inside a
//! function.

use std::net::{SocketAddr, UdpSocket};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

use multiout_net::crypto::RoomKey;
use multiout_net::rendezvous::{self, FromServer, PeerId, RELAY_OVERHEAD, Role, RoomId, ToServer};

/// Ports are handed out in sequence so two tests running at once never pick the
/// same one. Bound to 0.0.0.0 by the server, so this has to be a real port.
static NEXT_PORT: AtomicU16 = AtomicU16::new(47_100);

/// The server under test, stopped when the test ends however it ends.
struct Server {
    child: Child,
    addr: SocketAddr,
}

impl Server {
    fn start() -> Self {
        let port = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
        let child = Command::new(env!("CARGO_BIN_EXE_rendezvous"))
            .args(["--port", &port.to_string()])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("could not start the server");
        let me = Self {
            child,
            addr: format!("127.0.0.1:{port}").parse().unwrap(),
        };
        me.wait_until_listening();
        me
    }

    /// Poll until a Hello is answered. Starting a process is not instant, and a
    /// test that sends into the void before then fails for the wrong reason.
    fn wait_until_listening(&self) {
        let probe = Peer::new("probe", Role::Host);
        let room = RoomId::of(&RoomKey::generate().unwrap());
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            probe.hello(self, room);
            if probe.next().is_some() {
                return;
            }
        }
        panic!("the server never answered");
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// One end of a room, as far as the server is concerned.
struct Peer {
    socket: UdpSocket,
    role: Role,
    /// The name this peer registers under. A room may hold several listeners,
    /// so a role no longer identifies anybody.
    id: PeerId,
    name: &'static str,
}

impl Peer {
    fn new(name: &'static str, role: Role) -> Self {
        let id = match role {
            Role::Host => PeerId::HOST,
            Role::Guest => PeerId::generate().expect("randomness"),
        };
        let socket = UdpSocket::bind("127.0.0.1:0").expect("no socket");
        socket
            .set_read_timeout(Some(Duration::from_millis(400)))
            .unwrap();
        Self {
            socket,
            role,
            id,
            name,
        }
    }

    fn address(&self) -> SocketAddr {
        self.socket.local_addr().unwrap()
    }

    fn send(&self, server: &Server, message: &ToServer) {
        let body = rendezvous::encode(message).unwrap();
        self.socket.send_to(&body, server.addr).unwrap();
    }

    fn hello(&self, server: &Server, room: RoomId) {
        self.send(
            server,
            &ToServer::Hello {
                room,
                role: self.role,
                peer: self.id,
                private: vec![self.address()],
            },
        );
    }

    fn next(&self) -> Option<FromServer> {
        let mut buf = [0u8; 2048];
        let (len, _) = self.socket.recv_from(&mut buf).ok()?;
        rendezvous::decode::<FromServer>(&buf[..len]).ok()
    }

    /// Read until a message the caller cares about turns up.
    ///
    /// The server is chatty — `Seen` and `Peer` and `Relaying` can all arrive
    /// from one exchange, in whatever order the network hands them over — so a
    /// test that insists on the very next datagram is testing the ordering of
    /// UDP rather than the server.
    fn expect<T>(&self, what: &str, mut pick: impl FnMut(FromServer) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some(message) = self.next()
                && let Some(found) = pick(message)
            {
                return found;
            }
        }
        panic!("{} never got {what}", self.name);
    }

    /// Nothing was forwarded here. Control messages are read past: a peer that
    /// joined a moment ago has a `Seen` and a `Waiting` waiting for it, and
    /// neither is what this is asking about.
    fn expect_no_relay(&self) {
        let deadline = Instant::now() + Duration::from_millis(600);
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            let Ok((len, _)) = self.socket.recv_from(&mut buf) else {
                continue;
            };
            if rendezvous::unwrap_relay(&buf[..len]).is_some() {
                panic!(
                    "{} was forwarded a packet it should not have been",
                    self.name
                );
            }
        }
    }

    /// Ask for the pair between this peer and the host to be carried.
    fn ask_to_relay(&self, server: &Server, room: RoomId, with: PeerId) {
        self.send(
            server,
            &ToServer::NeedRelay {
                room,
                role: self.role,
                peer: self.id,
                with,
            },
        );
    }

    fn relay(&self, server: &Server, room: RoomId, to: PeerId, payload: &[u8]) {
        let mut out = vec![0u8; RELAY_OVERHEAD + payload.len()];
        let len = rendezvous::wrap_relay(&mut out, room, self.id, to, payload).unwrap();
        self.socket.send_to(&out[..len], server.addr).unwrap();
    }

    fn expect_relayed(&self, room: RoomId) -> Vec<u8> {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            let Ok((len, _)) = self.socket.recv_from(&mut buf) else {
                continue;
            };
            if let Some((got, _, to, payload)) = rendezvous::unwrap_relay(&buf[..len]) {
                assert_eq!(got, room, "{} got a packet from another room", self.name);
                assert_eq!(to, self.id, "{} got somebody else's packet", self.name);
                return payload.to_vec();
            }
        }
        panic!("{} never got a relayed packet", self.name);
    }
}

fn a_room() -> RoomId {
    RoomId::of(&RoomKey::generate().unwrap())
}

fn public(message: FromServer) -> Option<SocketAddr> {
    match message {
        FromServer::Seen { public } => Some(public),
        _ => None,
    }
}

fn peer(message: FromServer) -> Option<(Role, SocketAddr)> {
    match message {
        FromServer::Peer { role, public, .. } => Some((role, public)),
        _ => None,
    }
}

fn named_peer(message: FromServer) -> Option<(PeerId, SocketAddr)> {
    match message {
        FromServer::Peer { peer, public, .. } => Some((peer, public)),
        _ => None,
    }
}

/* ------------------------------------------------------------ the basics -- */

#[test]
fn a_peer_is_told_the_address_the_world_sees() {
    // This is the STUN half of the job. A machine cannot work out its own
    // public address; the only way to learn it is to be told by somebody who
    // received a packet from it.
    let server = Server::start();
    let host = Peer::new("host", Role::Host);
    host.hello(&server, a_room());

    let seen = host.expect("its own address", public);
    assert_eq!(seen, host.address());
}

#[test]
fn a_peer_alone_in_a_room_is_told_to_wait() {
    let server = Server::start();
    let host = Peer::new("host", Role::Host);
    host.hello(&server, a_room());

    host.expect("a wait", |m| matches!(m, FromServer::Waiting).then_some(()));
}

#[test]
fn two_peers_in_a_room_are_introduced_to_each_other() {
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let guest = Peer::new("guest", Role::Guest);

    host.hello(&server, room);
    host.expect("a wait", |m| matches!(m, FromServer::Waiting).then_some(()));
    guest.hello(&server, room);

    // The guest learns of the host it arrived to find...
    let (role, address) = guest.expect("the host", peer);
    assert_eq!(role, Role::Host);
    assert_eq!(address, host.address());

    // ...and the host, which was already waiting, is told without having to ask
    // again. Waiting for the next keepalive would add seconds to every join.
    let (role, address) = host.expect("the guest", peer);
    assert_eq!(role, Role::Guest);
    assert_eq!(address, guest.address());
}

#[test]
fn a_peer_learns_the_other_sides_private_addresses_too() {
    // Two machines in the same building often reach the server by different
    // public addresses and could never punch to each other, while the LAN
    // between them was available the whole time.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let guest = Peer::new("guest", Role::Guest);

    host.hello(&server, room);
    guest.hello(&server, room);

    let private = guest.expect("the host's private addresses", |m| match m {
        FromServer::Peer { private, .. } => Some(private),
        _ => None,
    });
    assert_eq!(private, vec![host.address()]);
}

#[test]
fn rooms_do_not_leak_into_each_other() {
    let server = Server::start();
    let host = Peer::new("host", Role::Host);
    let stranger = Peer::new("stranger", Role::Guest);

    host.hello(&server, a_room());
    stranger.hello(&server, a_room());

    // Both are alone, whatever it looks like from the server's map.
    host.expect("a wait", |m| matches!(m, FromServer::Waiting).then_some(()));
    stranger.expect("a wait", |m| matches!(m, FromServer::Waiting).then_some(()));
}

#[test]
fn a_keepalive_follows_a_peer_whose_address_moved() {
    // A router can renumber a mapping under a peer. If the server keeps handing
    // out the address it first saw, the other side goes on punching at nothing.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let guest = Peer::new("guest", Role::Guest);

    host.hello(&server, room);
    guest.hello(&server, room);
    guest.expect("the host", peer);

    // The host reappears from somewhere else, as it would after its mapping
    // changed.
    let moved = Peer::new("host-again", Role::Host);
    moved.send(
        &server,
        &ToServer::Keepalive {
            room,
            role: Role::Host,
            peer: PeerId::HOST,
        },
    );

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Some((_, address)) = guest.next().and_then(peer)
            && address == moved.address()
        {
            return;
        }
    }
    panic!("the guest was never told the host had moved");
}

#[test]
fn a_keepalive_for_a_room_that_is_gone_says_so() {
    // Silence would leave a peer waiting for ever on a server that restarted.
    let server = Server::start();
    let host = Peer::new("host", Role::Host);
    host.send(
        &server,
        &ToServer::Keepalive {
            room: a_room(),
            role: Role::Host,
            peer: PeerId::HOST,
        },
    );

    let reason = host.expect("a refusal", |m| match m {
        FromServer::Refused { reason } => Some(reason),
        _ => None,
    });
    assert!(reason.contains("hello"), "unhelpful refusal: {reason}");
}

#[test]
fn leaving_empties_the_room() {
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let guest = Peer::new("guest", Role::Guest);

    host.hello(&server, room);
    guest.hello(&server, room);
    guest.expect("the host", peer);

    host.send(
        &server,
        &ToServer::Bye {
            room,
            role: Role::Host,
            peer: PeerId::HOST,
        },
    );

    // With the host gone the room is empty, so the guest's next keepalive is
    // answered as an unknown room rather than with a stale address.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        guest.send(
            &server,
            &ToServer::Keepalive {
                room,
                role: Role::Guest,
                peer: guest.id,
            },
        );
        match guest.next() {
            Some(FromServer::Refused { .. }) | Some(FromServer::Waiting) => return,
            _ => continue,
        }
    }
    panic!("the room outlived both of its peers");
}

/* ---------------------------------------------------------------- relay -- */

#[test]
fn the_server_carries_packets_when_asked_to() {
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let guest = Peer::new("guest", Role::Guest);

    host.hello(&server, room);
    guest.hello(&server, room);
    guest.expect("the host", peer);

    guest.send(
        &server,
        &ToServer::NeedRelay {
            room,
            role: Role::Guest,
            peer: guest.id,
            with: PeerId::HOST,
        },
    );
    // Both ends are told, because relaying is a property of the pair: if one of
    // them cannot be punched to, neither can reach the other directly.
    for who in [&host, &guest] {
        who.expect("the relay signal", |m| {
            matches!(m, FromServer::Relaying { .. }).then_some(())
        });
    }

    host.relay(&server, room, guest.id, b"sealed audio goes here");
    assert_eq!(guest.expect_relayed(room), b"sealed audio goes here");

    // And the other way, since audio is only one direction of a room's traffic.
    guest.relay(&server, room, PeerId::HOST, b"control");
    assert_eq!(host.expect_relayed(room), b"control");
}

#[test]
fn the_server_does_not_carry_packets_for_a_stranger() {
    // A room id is not a secret — it travels to the server in the clear. If
    // knowing one were enough to make the server forward traffic, anybody who
    // saw one could push their own bandwidth through it.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let guest = Peer::new("guest", Role::Guest);
    let stranger = Peer::new("stranger", Role::Guest);

    host.hello(&server, room);
    guest.hello(&server, room);
    guest.expect("the host", peer);

    stranger.relay(&server, room, PeerId::HOST, b"free bandwidth please");
    host.expect_no_relay();
    guest.expect_no_relay();
}

#[test]
fn a_relayed_packet_arrives_exactly_as_it_was_sent() {
    // The server is meant to be a length of wire. A packet that came back
    // altered would fail its authentication tag at the far end and be dropped
    // as if the network had corrupted it, which is a miserable thing to debug.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let guest = Peer::new("guest", Role::Guest);

    host.hello(&server, room);
    guest.hello(&server, room);
    guest.expect("the host", peer);

    guest.ask_to_relay(&server, room, PeerId::HOST);
    guest.expect("the relay signal", |m| {
        matches!(m, FromServer::Relaying { .. }).then_some(())
    });

    let payload: Vec<u8> = (0..1_000u32).map(|i| (i * 7) as u8).collect();
    host.relay(&server, room, guest.id, &payload);
    assert_eq!(guest.expect_relayed(room), payload);
}

#[test]
fn relaying_into_a_room_that_does_not_exist_is_ignored() {
    let server = Server::start();
    let nobody = Peer::new("nobody", Role::Host);
    nobody.relay(&server, a_room(), PeerId::HOST, b"hello?");
    nobody.expect_no_relay();
}

/* ----------------------------------------------------------- misbehaving -- */

#[test]
fn rubbish_on_the_port_does_not_stop_the_server() {
    // The port is open to the internet by definition. Scanners will find it.
    let server = Server::start();
    let noise = Peer::new("noise", Role::Host);
    for junk in [
        &b""[..],
        &b"GET / HTTP/1.1\r\n\r\n"[..],
        &b"MOR1"[..],
        &b"MOR1 not json at all"[..],
        &b"MORX"[..],
        &[0xffu8; 1500][..],
    ] {
        noise.socket.send_to(junk, server.addr).unwrap();
    }

    // Still answering afterwards is the whole assertion.
    let host = Peer::new("host", Role::Host);
    host.hello(&server, a_room());
    assert_eq!(host.expect("its own address", public), host.address());
}

#[test]
fn the_number_of_rooms_is_capped() {
    // Without a cap, anybody who can send a datagram can make the server
    // allocate until it dies.
    let port = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
    let child = Command::new(env!("CARGO_BIN_EXE_rendezvous"))
        .args(["--port", &port.to_string(), "--max-rooms", "2"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("could not start the server");
    let server = Server {
        child,
        addr: format!("127.0.0.1:{port}").parse().unwrap(),
    };
    server.wait_until_listening();

    let flood = Peer::new("flood", Role::Host);
    let mut refusals = 0;
    for _ in 0..8 {
        flood.hello(&server, a_room());
        while let Some(message) = flood.next() {
            if matches!(message, FromServer::Refused { .. }) {
                refusals += 1;
            }
        }
    }
    assert!(refusals > 0, "the server took every room it was offered");
}

/* ------------------------------------------------------- several guests -- */

#[test]
fn a_host_is_introduced_to_every_listener() {
    // The whole point of naming peers. A room used to hold two, and the second
    // listener to arrive simply took the first one's place.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let one = Peer::new("one", Role::Guest);
    let two = Peer::new("two", Role::Guest);
    let three = Peer::new("three", Role::Guest);

    host.hello(&server, room);
    for guest in [&one, &two, &three] {
        guest.hello(&server, room);
    }

    let mut met = std::collections::HashSet::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while met.len() < 3 && Instant::now() < deadline {
        if let Some((who, _)) = host.next().and_then(named_peer) {
            met.insert(who.to_hex());
        }
    }
    for guest in [&one, &two, &three] {
        assert!(
            met.contains(&guest.id.to_hex()),
            "the host was never told about {}",
            guest.name
        );
    }
}

#[test]
fn a_listener_is_told_about_the_host_and_nobody_else() {
    // A listener has no business knowing who else is in the room: it would be a
    // way to enumerate the other people listening, and it has nothing to send
    // them in any case.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let one = Peer::new("one", Role::Guest);
    let two = Peer::new("two", Role::Guest);

    host.hello(&server, room);
    one.hello(&server, room);
    two.hello(&server, room);

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut heard_about_the_host = false;
    while Instant::now() < deadline {
        if let Some((who, _)) = one.next().and_then(named_peer) {
            assert!(who.is_host(), "a listener was told about another listener");
            heard_about_the_host = true;
        }
    }
    assert!(heard_about_the_host, "one was never told about the host");
}

#[test]
fn a_second_listener_does_not_displace_the_first() {
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let first = Peer::new("first", Role::Guest);
    let second = Peer::new("second", Role::Guest);

    host.hello(&server, room);
    first.hello(&server, room);
    first.expect("the host", peer);
    second.hello(&server, room);
    second.expect("the host", peer);

    // The first listener is still known: its keepalive is answered with an
    // introduction rather than with "say hello again".
    first.send(
        &server,
        &ToServer::Keepalive {
            room,
            role: Role::Guest,
            peer: first.id,
        },
    );
    first.expect("another introduction", peer);
}

#[test]
fn a_relayed_packet_goes_to_the_listener_it_names() {
    // With one listener, "the other one" was an answer. With three it is not,
    // and getting this wrong would play one person's room to somebody else.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let one = Peer::new("one", Role::Guest);
    let two = Peer::new("two", Role::Guest);

    host.hello(&server, room);
    one.hello(&server, room);
    two.hello(&server, room);
    one.expect("the host", peer);
    two.expect("the host", peer);

    for guest in [&one, &two] {
        guest.ask_to_relay(&server, room, PeerId::HOST);
        guest.expect("the relay signal", |m| {
            matches!(m, FromServer::Relaying { .. }).then_some(())
        });
    }

    host.relay(&server, room, two.id, b"for two only");
    assert_eq!(two.expect_relayed(room), b"for two only");
    one.expect_no_relay();
}

#[test]
fn listeners_cannot_talk_to_each_other_through_the_server() {
    // A room is a host and its audience. Forwarding between listeners would
    // make this a general-purpose relay for anybody holding a room id.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let one = Peer::new("one", Role::Guest);
    let two = Peer::new("two", Role::Guest);

    host.hello(&server, room);
    one.hello(&server, room);
    two.hello(&server, room);
    one.expect("the host", peer);
    two.expect("the host", peer);
    for guest in [&one, &two] {
        guest.ask_to_relay(&server, room, PeerId::HOST);
    }

    one.relay(&server, room, two.id, b"psst");
    two.expect_no_relay();
}

#[test]
fn one_listener_on_the_relay_does_not_put_the_others_on_it() {
    // Being relayed is a property of a pair. One person behind a router that
    // refuses to be punched must not move everybody else onto this server's
    // bandwidth.
    let server = Server::start();
    let room = a_room();
    let host = Peer::new("host", Role::Host);
    let stuck = Peer::new("stuck", Role::Guest);
    let fine = Peer::new("fine", Role::Guest);

    host.hello(&server, room);
    stuck.hello(&server, room);
    fine.hello(&server, room);
    stuck.expect("the host", peer);
    fine.expect("the host", peer);

    stuck.ask_to_relay(&server, room, PeerId::HOST);
    stuck.expect("the relay signal", |m| {
        matches!(m, FromServer::Relaying { .. }).then_some(())
    });

    // The host is told, and told which listener it applies to.
    let with = host.expect("the relay signal", |m| match m {
        FromServer::Relaying { with } => Some(with),
        _ => None,
    });
    assert_eq!(with, stuck.id);

    // The other listener's traffic is still refused, because nobody asked for
    // it to be carried.
    host.relay(&server, room, fine.id, b"should not be carried");
    fine.expect_no_relay();
}

#[test]
fn a_listener_cannot_claim_the_hosts_name() {
    // The host's name is reserved and carries privileges a listener does not
    // have. Letting one take it would let anybody evict a room's host.
    let server = Server::start();
    let pretender = Peer::new("pretender", Role::Guest);
    pretender.send(
        &server,
        &ToServer::Hello {
            room: a_room(),
            role: Role::Guest,
            peer: PeerId::HOST,
            private: vec![pretender.address()],
        },
    );

    pretender.expect("a refusal", |m| match m {
        FromServer::Refused { reason } => Some(reason),
        _ => None,
    });
}

#[test]
fn a_room_holds_only_as_many_listeners_as_it_is_allowed() {
    // Without a cap, one room is a way to make this server allocate for ever.
    let port = NEXT_PORT.fetch_add(1, Ordering::Relaxed);
    let child = Command::new(env!("CARGO_BIN_EXE_rendezvous"))
        .args(["--port", &port.to_string(), "--max-guests", "2"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("could not start the server");
    let server = Server {
        child,
        addr: format!("127.0.0.1:{port}").parse().unwrap(),
    };
    server.wait_until_listening();

    let room = a_room();
    let host = Peer::new("host", Role::Host);
    host.hello(&server, room);

    let one = Peer::new("one", Role::Guest);
    let two = Peer::new("two", Role::Guest);
    let three = Peer::new("three", Role::Guest);
    one.hello(&server, room);
    two.hello(&server, room);
    three.hello(&server, room);

    let reason = three.expect("a refusal", |m| match m {
        FromServer::Refused { reason } => Some(reason),
        _ => None,
    });
    assert!(reason.contains("full"), "unhelpful refusal: {reason}");
}
