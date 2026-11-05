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

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use multiout_net::rendezvous::{self, DEFAULT_PORT, FromServer, Role, RoomId, ToServer};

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

struct Room {
    host: Option<Peer>,
    guest: Option<Peer>,
    /// Set once either side gives up on punching. Sticky: if one of them
    /// cannot be reached directly, neither can the other.
    relaying: bool,
    /// Bytes forwarded, for the rate limit and for the log.
    relayed_bytes: u64,
    opened: Instant,
    /// True for a room this server minted for one pair. A pair room never
    /// mints another — that way lies rooms begetting rooms for ever.
    is_pair: bool,
    /// Whether the guest here said it can migrate to a pair room. Recorded at
    /// its hello, because keepalives do not repeat it.
    guest_pairs: bool,
    /// The pair room minted for the couple currently here, until the guest
    /// leaves for it. Repeated in every introduction so a lost datagram costs
    /// a retry, not the feature.
    pair: Option<RoomId>,
}

impl Room {
    fn new() -> Self {
        Self {
            host: None,
            guest: None,
            relaying: false,
            relayed_bytes: 0,
            opened: Instant::now(),
            is_pair: false,
            guest_pairs: false,
            pair: None,
        }
    }

    fn pair_room() -> Self {
        Self {
            is_pair: true,
            ..Self::new()
        }
    }

    fn slot(&mut self, role: Role) -> &mut Option<Peer> {
        match role {
            Role::Host => &mut self.host,
            Role::Guest => &mut self.guest,
        }
    }

    fn peer(&self, role: Role) -> Option<&Peer> {
        match role {
            Role::Host => self.host.as_ref(),
            Role::Guest => self.guest.as_ref(),
        }
    }

    fn is_empty(&self) -> bool {
        self.host.is_none() && self.guest.is_none()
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
    if let Some((room_id, payload)) = rendezvous::unwrap_relay(datagram) {
        relay(socket, cfg, rooms, room_id, payload, from);
        return;
    }

    let Ok(message) = rendezvous::decode::<ToServer>(datagram) else {
        return;
    };

    match message {
        ToServer::Hello {
            room,
            role,
            private,
            pairing,
        } => {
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
            *entry.slot(role) = Some(Peer {
                public: from,
                private,
                last_seen: Instant::now(),
            });
            if role == Role::Guest {
                entry.guest_pairs = pairing;
                // A fresh guest is a fresh couple. Whatever was minted for
                // the one before is not theirs to be sent to.
                entry.pair = None;
            }

            // Always answer with what we saw. This is the job a STUN server
            // would otherwise be doing, and the packet is already here.
            let _ = reply(socket, from, &FromServer::Seen { public: from });
            pair_up(rooms, &room, cfg);
            if let Some(entry) = rooms.get(&room) {
                introduce(socket, entry, role);
            }
        }

        ToServer::Keepalive { room, role } => {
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
            if let Some(peer) = entry.slot(role).as_mut() {
                peer.last_seen = Instant::now();
                // A router can move a mapping. Follow it rather than keep
                // handing the other side an address that has stopped working.
                peer.public = from;
            }
            pair_up(rooms, &room, cfg);
            if let Some(entry) = rooms.get(&room) {
                introduce(socket, entry, role);
            }
        }

        ToServer::NeedRelay { room, role } => {
            let Some(entry) = rooms.get_mut(&room) else {
                return;
            };
            if !entry.relaying {
                entry.relaying = true;
                println!("room {} fell back to relay", room.to_hex());
            }
            if let Some(peer) = entry.slot(role).as_mut() {
                peer.last_seen = Instant::now();
            }
            // Both sides are told, not just the one that asked: relaying is a
            // property of the pair.
            for who in [Role::Host, Role::Guest] {
                if let Some(peer) = entry.peer(who) {
                    let _ = reply(socket, peer.public, &FromServer::Relaying);
                }
            }
        }

        ToServer::Bye { room, role } => {
            if let Some(entry) = rooms.get_mut(&room) {
                *entry.slot(role) = None;
                if role == Role::Guest {
                    // Gone to its pair room, or gone entirely. Either way the
                    // next guest gets a mint of its own.
                    entry.pair = None;
                    entry.guest_pairs = false;
                }
                if entry.is_empty() && !entry.is_pair {
                    rooms.remove(&room);
                }
            }
        }
    }
}

/// Send a couple that has met in a lobby off to a room of their own.
///
/// Minted once per couple and repeated in every introduction until the guest
/// leaves for it. Only when the guest said it can follow — an older guest is
/// simply served in the lobby, one at a time, as every guest once was — and
/// never inside a pair room, which is what stops rooms minting rooms.
fn pair_up(rooms: &mut HashMap<RoomId, Room>, id: &RoomId, cfg: &Config) {
    let Some(room) = rooms.get_mut(id) else { return };
    if room.is_pair
        || !room.guest_pairs
        || room.pair.is_some()
        || room.host.is_none()
        || room.guest.is_none()
    {
        return;
    }
    if rooms.len() >= cfg.max_rooms {
        return; // full is full; the lobby still works the old way
    }

    static MINTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let minted = RoomId::mint(
        *id,
        nanos,
        MINTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    );

    rooms.insert(minted, Room::pair_room());
    // The borrow was given up to insert; the lobby is still where it was.
    if let Some(room) = rooms.get_mut(id) {
        room.pair = Some(minted);
        println!("room {} paired off into {}", id.to_hex(), minted.to_hex());
    }
}

/// Tell a peer about the other side, if the other side is here.
fn introduce(socket: &UdpSocket, room: &Room, asking: Role) {
    let (Some(me), Some(other)) = (room.peer(asking), room.peer(asking.other())) else {
        if let Some(me) = room.peer(asking) {
            let _ = reply(socket, me.public, &FromServer::Waiting);
        }
        return;
    };

    // Both are told, not only the one that asked: a peer that arrived first
    // learns of the second the moment it turns up, rather than on its next
    // keepalive a few seconds later.
    for (to, about, role) in [
        (me.public, other, asking.other()),
        (other.public, me, asking),
    ] {
        let _ = reply(
            socket,
            to,
            &FromServer::Peer {
                role,
                public: about.public,
                private: about.private.clone(),
                pair: room.pair,
            },
        );
    }

    if room.relaying {
        for peer in [me, other] {
            let _ = reply(socket, peer.public, &FromServer::Relaying);
        }
    }
}

/// Carry one packet to the other side of a room.
fn relay(
    socket: &UdpSocket,
    cfg: &Config,
    rooms: &mut HashMap<RoomId, Room>,
    id: RoomId,
    payload: &[u8],
    from: SocketAddr,
) {
    let Some(room) = rooms.get_mut(&id) else {
        return;
    };

    // Only the two peers already registered in this room may use it as a
    // relay. Without this the server would forward for anybody who learned a
    // room id, which is a bandwidth bill waiting to happen.
    let sender = [Role::Host, Role::Guest]
        .into_iter()
        .find(|r| room.peer(*r).is_some_and(|p| p.public == from));
    let Some(sender) = sender else {
        return;
    };

    let allowance = cfg.relay_limit_kbps * 1000 / 8 * room.opened.elapsed().as_secs().max(1);
    if room.relayed_bytes > allowance {
        // Over its share. Dropping is the right answer: this is audio, and
        // late audio is worse than none.
        return;
    }

    if let Some(peer) = room.slot(sender).as_mut() {
        peer.last_seen = Instant::now();
    }
    let Some(other) = room.peer(sender.other()) else {
        return;
    };

    let mut out = [0u8; MAX_DATAGRAM];
    let Ok(len) = rendezvous::wrap_relay(&mut out, id, payload) else {
        return;
    };
    if socket.send_to(&out[..len], other.public).is_ok() {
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
        for who in [Role::Host, Role::Guest] {
            let gone = room
                .peer(who)
                .is_some_and(|p| p.last_seen.elapsed() > FORGET_AFTER);
            if gone {
                *room.slot(who) = None;
                if who == Role::Guest {
                    room.pair = None;
                    room.guest_pairs = false;
                }
            }
        }
        if room.is_empty() {
            // A pair room is created empty and arrived at moments later;
            // sweeping it before anyone could reach it would undo the mint.
            if room.is_pair && room.opened.elapsed() < FORGET_AFTER {
                return true;
            }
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
  --help, -h

It holds no state on disk and never learns a room key: rooms are identified by
a hash of the key, and any traffic it relays is already encrypted end to end.";
