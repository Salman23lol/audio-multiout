//! A rendezvous server for Audio MultiOut rooms.
//!
//! Two computers behind ordinary routers cannot address each other. This sits
//! at a fixed, reachable address and introduces them: each says which room it
//! belongs to, and is told where the other appears to be. Then they talk
//! directly. When their routers will not allow that, this carries the packets
//! instead.
//!
//! # What it knows
//!
//! Nothing worth stealing. A room is identified by a hash of its key, so the
//! secret never arrives here and cannot be worked out from what does. Audio is
//! sealed end to end before it is handed over, so a relayed packet is opaque —
//! an operator sees two addresses exchanging encrypted bytes at a steady rate,
//! and that is the whole of it.
//!
//! That is deliberate. A server somebody else has to run should be a server
//! nobody has to trust.
//!
//! # Running it
//!
//! ```text
//! rendezvous [--port 45780] [--max-rooms 500] [--relay-limit-kbps 2000]
//! ```
//!
//! One UDP port, no state on disk, no dependencies at runtime. It forgets a
//! room a minute after both sides stop talking.

use std::collections::{HashMap, HashSet};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use multiout_net::rendezvous::{self, DEFAULT_PORT, FromServer, PeerId, Role, RoomId, ToServer};

/// A peer is forgotten this long after it last said anything.
///
/// Peers send a keepalive every few seconds — partly to be counted as present,
/// mostly because it is what holds their router's mapping open. Silence for a
/// minute means the machine is gone, not merely quiet.
const FORGET_AFTER: Duration = Duration::from_secs(60);

/// The biggest datagram this will handle: an audio packet plus relay overhead,
/// with room to spare.
const MAX_DATAGRAM: usize = 2048;

struct Peer {
    public: SocketAddr,
    private: Vec<SocketAddr>,
    last_seen: Instant,
}

/// A room holds one host and as many listeners as it is allowed.
///
/// It used to hold exactly two, and a role was identity enough. It is not any
/// more: with several listeners, "the other one" stops being an answer to who a
/// packet is for, so everybody is kept by name.
struct Room {
    host: Option<Peer>,
    guests: HashMap<PeerId, Peer>,
    /// Listeners that could not be punched to, and so are being carried.
    ///
    /// Per listener rather than per room: one of them behind a router that
    /// refuses to be opened must not put everybody else on this server's
    /// bandwidth.
    relaying: HashSet<PeerId>,
    /// Bytes forwarded, for the rate limit and for the log.
    relayed_bytes: u64,
    opened: Instant,
}

impl Room {
    fn new() -> Self {
        Self {
            host: None,
            guests: HashMap::new(),
            relaying: HashSet::new(),
            relayed_bytes: 0,
            opened: Instant::now(),
        }
    }

    fn peer(&self, who: PeerId) -> Option<&Peer> {
        if who.is_host() {
            return self.host.as_ref();
        }
        self.guests.get(&who)
    }

    fn peer_mut(&mut self, who: PeerId) -> Option<&mut Peer> {
        if who.is_host() {
            return self.host.as_mut();
        }
        self.guests.get_mut(&who)
    }

    fn admit(&mut self, who: PeerId, peer: Peer) {
        if who.is_host() {
            self.host = Some(peer);
        } else {
            self.guests.insert(who, peer);
        }
    }

    fn forget(&mut self, who: PeerId) {
        if who.is_host() {
            self.host = None;
        } else {
            self.guests.remove(&who);
            self.relaying.remove(&who);
        }
    }

    /// Whoever is registered here, by name.
    fn everybody(&self) -> Vec<PeerId> {
        let mut all: Vec<PeerId> = self.guests.keys().copied().collect();
        if self.host.is_some() {
            all.push(PeerId::HOST);
        }
        all
    }

    /// Which peer is at an address, if any is.
    fn named(&self, address: SocketAddr) -> Option<PeerId> {
        if self.host.as_ref().is_some_and(|p| p.public == address) {
            return Some(PeerId::HOST);
        }
        self.guests
            .iter()
            .find(|(_, p)| p.public == address)
            .map(|(id, _)| *id)
    }

    fn is_empty(&self) -> bool {
        self.host.is_none() && self.guests.is_empty()
    }
}

struct Config {
    port: u16,
    /// A cap on how many rooms exist at once. Without one, anybody who can
    /// send a datagram can make this allocate for ever.
    max_rooms: usize,
    /// Ceiling on what one room may relay, in kilobits per second. A room is
    /// about 1.6 Mbit/s in each direction; the default leaves headroom without
    /// letting a single pair saturate a link.
    relay_limit_kbps: u64,
    /// How many listeners one room may hold. A room with a thousand of them is
    /// somebody using this as a broadcast service, which it is not.
    max_guests: usize,
}

fn main() {
    let cfg = match parse_args() {
        Ok(Some(cfg)) => cfg,
        Ok(None) => return,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };

    let socket = match UdpSocket::bind(("0.0.0.0", cfg.port)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("could not listen on port {}: {e}", cfg.port);
            std::process::exit(1);
        }
    };
    // Wake up regularly even when nothing arrives, so expiry happens on time
    // rather than on the next packet.
    let _ = socket.set_read_timeout(Some(Duration::from_millis(500)));

    println!("rendezvous listening on udp/{}", cfg.port);
    println!("rooms are identified by a hash of their key; no key ever reaches this process");

    let mut rooms: HashMap<RoomId, Room> = HashMap::new();
    let mut buf = [0u8; MAX_DATAGRAM];
    let mut last_sweep = Instant::now();

    loop {
        match socket.recv_from(&mut buf) {
            Ok((len, from)) => handle(&socket, &cfg, &mut rooms, &buf[..len], from),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => continue,
        }

        if last_sweep.elapsed() >= Duration::from_secs(5) {
            last_sweep = Instant::now();
            sweep(&mut rooms);
        }
    }
}

fn handle(
    socket: &UdpSocket,
    cfg: &Config,
    rooms: &mut HashMap<RoomId, Room>,
    datagram: &[u8],
    from: SocketAddr,
) {
    // Forwarding is checked first: it is by far the most common thing to
    // arrive, and it must not pay for a JSON parse that would always fail.
    if let Some((room_id, _, addressee, payload)) = rendezvous::unwrap_relay(datagram) {
        relay(socket, cfg, rooms, room_id, addressee, payload, from);
        return;
    }

    let Ok(message) = rendezvous::decode::<ToServer>(datagram) else {
        return;
    };

    match message {
        ToServer::Hello {
            room,
            role,
            peer,
            private,
        } => {
            // A host must say so with the reserved name, and a listener must
            // not: the two carry different privileges, and letting either claim
            // the other's name would be letting anybody evict a room's host.
            if peer.is_host() != matches!(role, Role::Host) {
                let _ = reply(
                    socket,
                    from,
                    &FromServer::Refused {
                        reason: "that name does not go with that role".into(),
                    },
                );
                return;
            }

            if !rooms.contains_key(&room) && rooms.len() >= cfg.max_rooms {
                let _ = reply(
                    socket,
                    from,
                    &FromServer::Refused {
                        reason: "this server is full".into(),
                    },
                );
                return;
            }

            let entry = rooms.entry(room).or_insert_with(Room::new);
            if entry.peer(peer).is_none() && entry.guests.len() >= cfg.max_guests {
                let _ = reply(
                    socket,
                    from,
                    &FromServer::Refused {
                        reason: "this room is full".into(),
                    },
                );
                return;
            }

            entry.admit(
                peer,
                Peer {
                    public: from,
                    private,
                    last_seen: Instant::now(),
                },
            );

            // Always answer with what we saw. This is the job a STUN server
            // would otherwise be doing, and the packet is already here.
            let _ = reply(socket, from, &FromServer::Seen { public: from });
            introduce(socket, entry, peer);
        }

        ToServer::Keepalive { room, role, peer } => {
            let Some(entry) = rooms.get_mut(&room) else {
                // The server restarted, or the room expired. Saying so gets a
                // fresh Hello rather than a peer waiting for ever.
                let _ = reply(
                    socket,
                    from,
                    &FromServer::Refused {
                        reason: "unknown room; say hello again".into(),
                    },
                );
                return;
            };
            let _ = role;
            if let Some(known) = entry.peer_mut(peer) {
                known.last_seen = Instant::now();
                // A router can move a mapping. Follow it rather than keep
                // handing the other side an address that has stopped working.
                known.public = from;
            }
            introduce(socket, entry, peer);
        }

        ToServer::NeedRelay {
            room,
            role,
            peer,
            with,
        } => {
            let _ = role;
            let Some(entry) = rooms.get_mut(&room) else {
                return;
            };
            // The pair is named by whichever of the two is a listener: a host
            // relays to a listener, never to itself.
            let listener = if peer.is_host() { with } else { peer };
            if listener.is_host() || entry.peer(listener).is_none() {
                return;
            }
            if entry.relaying.insert(listener) {
                println!(
                    "room {} is relaying for {}",
                    room.to_hex(),
                    listener.to_hex()
                );
            }
            if let Some(known) = entry.peer_mut(peer) {
                known.last_seen = Instant::now();
            }
            // Both ends of the pair are told, not just the one that asked:
            // being relayed is a property of the pair, and the other end has no
            // other way to find out.
            tell_pair(socket, entry, listener);
        }

        ToServer::Bye { room, role, peer } => {
            let _ = role;
            if let Some(entry) = rooms.get_mut(&room) {
                entry.forget(peer);
                if entry.is_empty() {
                    rooms.remove(&room);
                }
            }
        }
    }
}

/// Tell a peer who else is here, and tell them about it.
///
/// A listener only ever needs the host. A host needs every listener, and needs
/// each one the moment it arrives rather than on its next keepalive a few
/// seconds later — a join that waits on a timer is a join that feels broken.
fn introduce(socket: &UdpSocket, room: &Room, asking: PeerId) {
    let Some(me) = room.peer(asking) else {
        return;
    };

    // A listener's whole world is the host; a host's is every listener.
    let others: Vec<PeerId> = if asking.is_host() {
        room.guests.keys().copied().collect()
    } else if room.host.is_some() {
        vec![PeerId::HOST]
    } else {
        Vec::new()
    };

    if others.is_empty() {
        let _ = reply(socket, me.public, &FromServer::Waiting);
        return;
    }

    for other_id in others {
        let Some(other) = room.peer(other_id) else {
            continue;
        };
        let _ = reply(
            socket,
            me.public,
            &FromServer::Peer {
                role: role_of(other_id),
                peer: other_id,
                public: other.public,
                private: other.private.clone(),
            },
        );
        let _ = reply(
            socket,
            other.public,
            &FromServer::Peer {
                role: role_of(asking),
                peer: asking,
                public: me.public,
                private: me.private.clone(),
            },
        );

        // A pair already known to need the server is told so again here, so a
        // peer that restarted does not spend its patience punching at a router
        // that has already refused once.
        let listener = if asking.is_host() { other_id } else { asking };
        if room.relaying.contains(&listener) {
            tell_pair(socket, room, listener);
        }
    }
}

fn role_of(who: PeerId) -> Role {
    if who.is_host() {
        Role::Host
    } else {
        Role::Guest
    }
}

/// Tell both ends of one pair that they are being carried.
fn tell_pair(socket: &UdpSocket, room: &Room, listener: PeerId) {
    if let Some(guest) = room.peer(listener) {
        let _ = reply(
            socket,
            guest.public,
            &FromServer::Relaying { with: PeerId::HOST },
        );
    }
    if let Some(host) = room.host.as_ref() {
        let _ = reply(
            socket,
            host.public,
            &FromServer::Relaying { with: listener },
        );
    }
}

/// Carry one packet from one peer in a room to another.
fn relay(
    socket: &UdpSocket,
    cfg: &Config,
    rooms: &mut HashMap<RoomId, Room>,
    id: RoomId,
    addressee: PeerId,
    payload: &[u8],
    from: SocketAddr,
) {
    let Some(room) = rooms.get_mut(&id) else {
        return;
    };

    // Only peers already registered in this room may use it as a relay, and
    // the sender is taken from the address the packet actually came from
    // rather than from what it claims. Without the first, anybody who learned
    // a room id could push their bandwidth through here; without the second,
    // any peer could put words in another's mouth.
    let Some(sender) = room.named(from) else {
        return;
    };
    if sender == addressee {
        return;
    }

    // A listener may only ever be carried to the host, and a host only to a
    // listener it is actually relaying for. Two listeners in one room have no
    // business talking through this at all.
    let listener = if sender.is_host() { addressee } else { sender };
    if listener.is_host() || !room.relaying.contains(&listener) {
        return;
    }
    if !sender.is_host() && !addressee.is_host() {
        return;
    }

    let allowance = cfg.relay_limit_kbps * 1000 / 8 * room.opened.elapsed().as_secs().max(1);
    if room.relayed_bytes > allowance {
        // Over its share. Dropping is the right answer: this is audio, and
        // late audio is worse than none.
        return;
    }

    if let Some(peer) = room.peer_mut(sender) {
        peer.last_seen = Instant::now();
    }
    let Some(other) = room.peer(addressee) else {
        return;
    };
    let there = other.public;

    let mut out = [0u8; MAX_DATAGRAM];
    // The sender is written from what was observed, not from what was sent, so
    // the far end can trust the name it reads.
    let Ok(len) = rendezvous::wrap_relay(&mut out, id, sender, addressee, payload) else {
        return;
    };
    if socket.send_to(&out[..len], there).is_ok() {
        room.relayed_bytes += len as u64;
    }
}

fn reply(socket: &UdpSocket, to: SocketAddr, message: &FromServer) -> std::io::Result<()> {
    let body = rendezvous::encode(message)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    socket.send_to(&body, to).map(|_| ())
}

/// Forget peers that have stopped talking, and rooms that have emptied.
fn sweep(rooms: &mut HashMap<RoomId, Room>) {
    rooms.retain(|id, room| {
        for who in room.everybody() {
            let gone = room
                .peer(who)
                .is_some_and(|p| p.last_seen.elapsed() > FORGET_AFTER);
            if gone {
                room.forget(who);
            }
        }
        if room.is_empty() {
            println!("room {} closed", id.to_hex());
            return false;
        }
        true
    });
}

fn parse_args() -> Result<Option<Config>, String> {
    let mut cfg = Config {
        port: DEFAULT_PORT,
        max_rooms: 500,
        relay_limit_kbps: 2_000,
        max_guests: 16,
    };
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| format!("{arg} needs a value"))
                .and_then(|v| {
                    v.parse::<u64>()
                        .map_err(|_| format!("{arg} needs a number"))
                })
        };
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--port" | "-p" => cfg.port = value()? as u16,
            "--max-rooms" => cfg.max_rooms = value()? as usize,
            "--relay-limit-kbps" => cfg.relay_limit_kbps = value()?,
            "--max-guests" => cfg.max_guests = value()? as usize,
            other => return Err(format!("unknown option {other}\n\n{USAGE}")),
        }
    }
    Ok(Some(cfg))
}

const USAGE: &str = "\
rendezvous — introduces two Audio MultiOut machines that cannot address each other

  --port, -p <n>            UDP port to listen on (default 45780)
  --max-rooms <n>           rooms allowed at once (default 500)
  --relay-limit-kbps <n>    per-room relay ceiling (default 2000)
  --max-guests <n>          listeners allowed in one room (default 16)
  --help, -h

It holds no state on disk and never learns a room key: rooms are identified by
a hash of the key, and any traffic it relays is already encrypted end to end.";
