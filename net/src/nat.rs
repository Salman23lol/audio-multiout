//! The client half of a rendezvous: registering, and staying registered.
//!
//! # One socket, not two
//!
//! A router's mapping belongs to a socket, not to a machine. The address the
//! rendezvous server sees is the address *that socket* is reachable at, and only
//! for as long as the mapping lives. So the socket that talks to the server has
//! to be the same socket that later carries audio — open a second one and you
//! have carefully learned an address that leads nowhere.
//!
//! That is why this takes a socket rather than making one, and why everything
//! arriving on it comes through here: there can only be one reader.
//!
//! # Why the keepalives are so frequent
//!
//! Being counted as present is the smaller half of it. Home routers drop an idle
//! UDP mapping in well under a minute — thirty seconds is common, fifteen is not
//! unheard of. The keepalive is what stops the hole closing while two peers are
//! still arranging to use it.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::rendezvous::{
    self, FromServer, MAX_RELAY_PAYLOAD, PUNCH_LEN, Probe, PunchToken, Role, RoomId, ToServer,
};

/// How often to tell the server we are still here.
///
/// Short enough to keep the meanest router mapping alive; the traffic is a
/// hundred-odd bytes, so there is nothing to be gained by pushing it.
pub const KEEPALIVE: Duration = Duration::from_secs(5);

/// How long the reader waits before looking up to do its housekeeping.
const POLL: Duration = Duration::from_millis(250);

/// How often a probe goes out while punching.
///
/// Frequent, and only for a few seconds: this is a burst, not a background
/// activity. Both sides have to be probing at roughly the same moment for a
/// mapping to open, so being early and giving up early is worse than being
/// eager.
const PROBE_EVERY: Duration = Duration::from_millis(150);

/// Where the conversation with the server has got to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Sent a hello, waiting to hear anything back.
    Registering,
    /// The server has us, but the other side has not arrived.
    Waiting,
    /// The other side is here, at these addresses, best guess first.
    Found(Peer),
    /// Something is wrong that waiting will not fix.
    Refused(String),
}

/// Where the other side might be reached.
///
/// Private addresses are tried too, and not as an afterthought: two machines in
/// the same building often reach the server by different public addresses and
/// can never punch to each other, while the LAN between them worked all along.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peer {
    pub role: Role,
    pub public: SocketAddr,
    pub private: Vec<SocketAddr>,
    /// The private room the server minted for the two of you, when it did.
    /// `None` from an older server, or when the other side is too old to
    /// migrate — either way the meeting simply finishes where it started.
    pub pair: Option<RoomId>,
}

impl Peer {
    /// Every address worth trying, in the order worth trying it.
    ///
    /// Private first: if one of them answers, the traffic never leaves the
    /// building, which is both faster and somebody else's bandwidth saved.
    pub fn candidates(&self) -> Vec<SocketAddr> {
        let mut all = self.private.clone();
        if !all.contains(&self.public) {
            all.push(self.public);
        }
        all
    }
}

struct Shared {
    status: Mutex<Status>,
    /// What the server says our own address looks like from outside. Nothing
    /// else can tell us this.
    public: Mutex<Option<SocketAddr>>,
    /// Set once either side gives up on a direct path.
    relaying: AtomicBool,
    /// The address a direct path was confirmed at, once one has been.
    direct: Mutex<Option<SocketAddr>>,
    /// Every address this socket answers to, both as it sees itself and as
    /// the server sees it. Kept because the punch token is deliberately the
    /// same on both sides — so without this list, a probe that loops back to
    /// its sender passes every check and records the sender as its own peer,
    /// after which every packet goes to exactly the wrong machine.
    ourselves: Mutex<Vec<SocketAddr>>,
}

impl Shared {
    /// True for an address this socket must never treat as the peer.
    ///
    /// The port is compared as well as the address: two machines on one
    /// network can land on the same ephemeral port, and refusing a genuine
    /// peer for sharing a number with us would be its own bug.
    fn is_ourselves(&self, addr: SocketAddr) -> bool {
        self.ourselves.lock().unwrap().contains(&addr)
    }
}

/// A live registration. Dropping it says goodbye and stops the reader.
pub struct Rendezvous {
    socket: Arc<UdpSocket>,
    server: SocketAddr,
    room: RoomId,
    role: Role,
    token: PunchToken,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl Rendezvous {
    /// Register with a server and keep the registration alive.
    ///
    /// `on_peer` is handed everything that arrives on the socket which is not
    /// part of this conversation — that is, the audio. It runs on the reader
    /// thread, so it must not block: the same thread owes the server a keepalive
    /// every few seconds, and a mapping that closes cannot be reopened from this
    /// side.
    pub fn start(
        socket: Arc<UdpSocket>,
        server: SocketAddr,
        room: RoomId,
        role: Role,
        token: PunchToken,
        private: Vec<SocketAddr>,
        on_peer: impl FnMut(&[u8]) + Send + 'static,
    ) -> std::io::Result<Self> {
        socket.set_read_timeout(Some(POLL))?;

        let shared = Arc::new(Shared {
            status: Mutex::new(Status::Registering),
            public: Mutex::new(None),
            relaying: AtomicBool::new(false),
            direct: Mutex::new(None),
            // The bound address as well as the private list: on loopback the
            // socket sees its own probes arrive from exactly where it bound.
            ourselves: Mutex::new(
                socket
                    .local_addr()
                    .into_iter()
                    .chain(private.iter().copied())
                    .collect(),
            ),
        });
        let stop = Arc::new(AtomicBool::new(false));

        let hello = ToServer::Hello {
            room,
            role,
            private: private.clone(),
            // Only a guest is ever sent to a pair room; a host advertising the
            // ability would mean nothing.
            pairing: role == Role::Guest,
        };
        send(&socket, server, &hello);

        let reader = std::thread::Builder::new()
            .name("rendezvous".into())
            .spawn({
                let socket = Arc::clone(&socket);
                let shared = Arc::clone(&shared);
                let stop = Arc::clone(&stop);
                move || {
                    read_loop(
                        socket, server, room, role, token, private, shared, stop, on_peer,
                    )
                }
            })?;

        Ok(Self {
            socket,
            server,
            room,
            role,
            token,
            shared,
            stop,
            reader: Some(reader),
        })
    }

    pub fn status(&self) -> Status {
        self.shared.status.lock().unwrap().clone()
    }

    /// Our own address as the outside world sees it, once the server has said.
    pub fn public_address(&self) -> Option<SocketAddr> {
        *self.shared.public.lock().unwrap()
    }

    /// Block until the other side turns up, or give up.
    ///
    /// Returns `None` on a timeout and `Err` on a refusal, because those want
    /// different answers: one is worth waiting longer for, the other is not.
    pub fn wait_for_peer(&self, patience: Duration) -> Result<Option<Peer>, String> {
        let deadline = Instant::now() + patience;
        loop {
            match self.status() {
                Status::Found(peer) => return Ok(Some(peer)),
                Status::Refused(why) => return Err(why),
                _ if Instant::now() >= deadline => return Ok(None),
                _ => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    pub fn relaying(&self) -> bool {
        self.shared.relaying.load(Ordering::Relaxed)
    }

    /// Give up on a direct path and ask the server to carry the traffic.
    pub fn request_relay(&self) {
        send(
            &self.socket,
            self.server,
            &ToServer::NeedRelay {
                room: self.room,
                role: self.role,
            },
        );
    }

    /// Record the address a direct path was confirmed at.
    ///
    /// Confirmed means a packet came back from it — an address the server named
    /// is a guess until something answers there.
    pub fn use_direct(&self, peer: SocketAddr) {
        *self.shared.direct.lock().unwrap() = Some(peer);
        self.shared.relaying.store(false, Ordering::Relaxed);
    }

    pub fn direct_address(&self) -> Option<SocketAddr> {
        *self.shared.direct.lock().unwrap()
    }

    /// Send to the other side, whichever way is currently working.
    ///
    /// Callers do not choose between direct and relayed, and should not have to:
    /// the path can change under them when a router renumbers a mapping.
    pub fn send_to_peer(&self, payload: &[u8]) -> std::io::Result<()> {
        if let Some(direct) = self.direct_address() {
            self.socket.send_to(payload, direct)?;
            return Ok(());
        }
        if !self.relaying() {
            // Nowhere to send yet. Not an error: this happens for the second or
            // two before a path is settled, and the audio for it is stale
            // anyway.
            return Ok(());
        }
        if payload.len() > MAX_RELAY_PAYLOAD {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "too big to relay",
            ));
        }
        // Sized to the payload, not the theoretical maximum: this runs a
        // couple of hundred times a second on the audio path, and the largest
        // permitted packet is sixteen times the size of a real one.
        let mut out = vec![0u8; rendezvous::RELAY_OVERHEAD + payload.len()];
        let len = rendezvous::wrap_relay(&mut out, self.room, payload)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        self.socket.send_to(&out[..len], self.server)?;
        Ok(())
    }

    /// Send straight to an address, ignoring whatever path is settled.
    ///
    /// This is what punching is made of: the probes have to go to candidates
    /// that are not yet in use, and by definition may never be.
    pub fn probe(&self, to: SocketAddr, payload: &[u8]) -> std::io::Result<()> {
        self.socket.send_to(payload, to).map(|_| ())
    }

    /// Try to open a direct path to the other side.
    ///
    /// Both peers send probes to every address the other might be at. Neither
    /// probe gets through on its own — the first one out is dropped by the far
    /// router, which has never heard of us — but sending it opens a mapping on
    /// *our* router, so the probe coming the other way finds a hole waiting.
    /// That is the whole trick, and it is why both sides have to be doing it at
    /// once.
    ///
    /// Returns the address that answered, or `None` after asking the server to
    /// relay instead.
    pub fn punch(&self, peer: &Peer, patience: Duration) -> Option<SocketAddr> {
        // Never probe an address that is our own: on the same machine or
        // behind a hairpinning router the probe comes straight back, and the
        // answering side would have to recognise and refuse it — better that
        // it never goes out at all.
        let mut candidates = peer.candidates();
        candidates.retain(|address| !self.shared.is_ourselves(*address));
        let mut probe = [0u8; PUNCH_LEN];
        rendezvous::write_punch(&mut probe, Probe::Ping, &self.token);

        let deadline = Instant::now() + patience;
        while Instant::now() < deadline {
            if let Some(found) = self.direct_address() {
                return Some(found);
            }
            for address in &candidates {
                let _ = self.probe(*address, &probe);
            }
            std::thread::sleep(PROBE_EVERY);
        }

        // One last look: an answer can arrive during the final wait.
        if let Some(found) = self.direct_address() {
            return Some(found);
        }
        self.request_relay();
        None
    }

    /// Say goodbye and stop reading. Idempotent.
    pub fn stop(&mut self) {
        if self.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        send(
            &self.socket,
            self.server,
            &ToServer::Bye {
                room: self.room,
                role: self.role,
            },
        );
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Drop for Rendezvous {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn read_loop(
    socket: Arc<UdpSocket>,
    server: SocketAddr,
    room: RoomId,
    role: Role,
    token: PunchToken,
    private: Vec<SocketAddr>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    mut on_peer: impl FnMut(&[u8]),
) {
    let mut buf = [0u8; rendezvous::RELAY_OVERHEAD + MAX_RELAY_PAYLOAD];
    let mut last_keepalive = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buf) {
            Ok((len, from)) => {
                let datagram = &buf[..len];

                // A relayed packet arrives from the server's address but is not
                // for us to read: unwrap it and hand it on like anything else
                // the peer sent.
                if let Some((id, payload)) = rendezvous::unwrap_relay(datagram) {
                    if id == room {
                        on_peer(payload);
                    }
                } else if let Some((probe, said)) = rendezvous::read_punch(datagram) {
                    answer_probe(&socket, &shared, &token, from, probe, said);
                } else if from == server
                    && let Ok(message) = rendezvous::decode::<FromServer>(datagram)
                {
                    handle(&shared, message);
                } else {
                    // Anything else on this socket is the other side, direct.
                    on_peer(datagram);
                }
            }
            Err(e) if would_block(&e) => {}
            Err(_) => continue,
        }

        if last_keepalive.elapsed() >= KEEPALIVE {
            last_keepalive = Instant::now();
            // A refusal means the server has forgotten the room — after a
            // restart, say. Introducing ourselves again is the way back.
            let refused = matches!(&*shared.status.lock().unwrap(), Status::Refused(_));
            let message = if refused {
                ToServer::Hello {
                    room,
                    role,
                    private: private.clone(),
                    pairing: role == Role::Guest,
                }
            } else {
                ToServer::Keepalive { room, role }
            };
            send(&socket, server, &message);
        }
    }
}

/// A probe arrived. If it is genuine, the path it came over works.
///
/// Genuine means it carries the token, which means the sender knows the room
/// key. Without that check, anybody who guessed an address could point a room's
/// audio at themselves.
fn answer_probe(
    socket: &UdpSocket,
    shared: &Shared,
    ours: &PunchToken,
    from: SocketAddr,
    probe: Probe,
    said: PunchToken,
) {
    if said != *ours {
        return;
    }

    // Our own probe, come back round. The token cannot tell the difference —
    // both ends derive the same one from the key on purpose — so the address
    // has to. Answering it would be harmless; *recording* it would latch this
    // socket as its own peer and send the room's audio nowhere.
    if shared.is_ourselves(from) {
        return;
    }

    if probe == Probe::Ping {
        // Answer before recording anything: the other side is waiting on this
        // to learn that its own path works.
        let mut pong = [0u8; PUNCH_LEN];
        rendezvous::write_punch(&mut pong, Probe::Pong, ours);
        let _ = socket.send_to(&pong, from);
    }

    // Either kind proves it: a packet from that address reached us, which is
    // the only thing an address can be trusted for.
    let mut direct = shared.direct.lock().unwrap();
    if direct.is_none() {
        // First answer wins, and the candidates are tried in the order that
        // makes the first answer the best one — a peer on the same LAN replies
        // before a round trip through the internet can finish.
        *direct = Some(from);
        shared.relaying.store(false, Ordering::Relaxed);
    }
}

fn handle(shared: &Shared, message: FromServer) {
    match message {
        FromServer::Seen { public } => {
            *shared.public.lock().unwrap() = Some(public);
            // The router's idea of us is also us: hairpin NAT can bounce our
            // own probe back from the public address.
            let mut ourselves = shared.ourselves.lock().unwrap();
            if !ourselves.contains(&public) {
                ourselves.push(public);
            }
        }
        FromServer::Peer {
            role,
            public,
            private,
            pair,
        } => {
            let found = Status::Found(Peer {
                role,
                public,
                private,
                pair,
            });
            let mut status = shared.status.lock().unwrap();
            // A repeated introduction is normal — it comes with every keepalive
            // — but the addresses in it can change, so take the newest.
            *status = found;
        }
        FromServer::Waiting => {
            let mut status = shared.status.lock().unwrap();
            // Do not walk backwards. `Waiting` and an introduction can cross on
            // the wire, and forgetting a peer we have already been told about
            // would restart the whole dance.
            if matches!(*status, Status::Registering) {
                *status = Status::Waiting;
            }
        }
        FromServer::Relaying => shared.relaying.store(true, Ordering::Relaxed),
        FromServer::Refused { reason } => {
            *shared.status.lock().unwrap() = Status::Refused(reason);
        }
    }
}

fn send(socket: &UdpSocket, to: SocketAddr, message: &ToServer) {
    if let Ok(body) = rendezvous::encode(message) {
        let _ = socket.send_to(&body, to);
    }
}

fn would_block(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// The addresses this socket can be reached at from its own network.
///
/// A socket bound to `0.0.0.0` does not know which interface it will go out of;
/// asking the routing table which one leads to the server settles it. That is
/// the address a peer in the same building should try first, so it is worth the
/// extra socket.
pub fn private_addresses(bound: &UdpSocket, toward: SocketAddr) -> Vec<SocketAddr> {
    let Ok(local) = bound.local_addr() else {
        return Vec::new();
    };
    let mut found = Vec::new();

    if !local.ip().is_unspecified() {
        found.push(local);
    } else if let Ok(probe) = UdpSocket::bind(("0.0.0.0", 0))
        && probe.connect(toward).is_ok()
        && let Ok(outbound) = probe.local_addr()
    {
        found.push(SocketAddr::new(outbound.ip(), local.port()));
    }

    found
}

#[cfg(test)]
#[path = "nat_tests.rs"]
mod tests;
