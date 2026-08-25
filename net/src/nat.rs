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

use std::collections::{HashMap, HashSet};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::rendezvous::{
    self, FromServer, MAX_RELAY_PAYLOAD, PUNCH_LEN, PeerId, Probe, PunchToken, Role, RoomId,
    ToServer,
};

/// How often to tell the server we are still here.
///
/// Short enough to keep the meanest router mapping alive; the traffic is a
/// hundred-odd bytes, so there is nothing to be gained by pushing it.
pub const KEEPALIVE: Duration = Duration::from_secs(5);

/// How often to say hello again while the server has said nothing at all.
///
/// The keepalive interval is the wrong one to introduce yourself on. A hello
/// that is lost — and the first packet through a mapping that has only just
/// been created is the likeliest one to be — would otherwise cost five seconds
/// of a join that should feel instant, and two of them ten. Once the server has
/// answered anything, this stops and the keepalive cadence takes over.
pub const HELLO_AGAIN: Duration = Duration::from_millis(400);

/// How long the reader waits before looking up to do its housekeeping.
const POLL: Duration = Duration::from_millis(250);

/// How often a probe goes out while punching.
///
/// Frequent, and only for a few seconds: this is a burst, not a background
/// activity. Both sides have to be probing at roughly the same moment for a
/// mapping to open, so being early and giving up early is worse than being
/// eager.
const PROBE_EVERY: Duration = Duration::from_millis(150);

/// Who to tell the server we are.
///
/// Carried together because every message to it repeats the lot, and because a
/// call with six loose parameters of similar shape is a call nobody can read —
/// two `PeerId`-adjacent values and three addresses is exactly the argument
/// list that gets silently transposed.
#[derive(Clone, Debug)]
pub struct Membership {
    /// Where the rendezvous server is.
    pub server: SocketAddr,
    pub room: RoomId,
    pub role: Role,
    /// Our own name in the room. A host uses [`PeerId::HOST`].
    pub me: PeerId,
    pub token: PunchToken,
    /// Addresses this socket can be reached at from its own network.
    pub private: Vec<SocketAddr>,
}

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
    /// Which peer this is. A room may hold several listeners, so the role no
    /// longer names anybody on its own.
    pub id: PeerId,
    pub public: SocketAddr,
    pub private: Vec<SocketAddr>,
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
    /// The peers this room is relaying to, because no direct path opened.
    ///
    /// Per peer rather than per room: one listener behind a router that refuses
    /// to be punched must not push everybody else onto the server's bandwidth.
    relaying: Mutex<HashSet<PeerId>>,
    /// The address each peer was confirmed at, once one has been.
    direct: Mutex<HashMap<PeerId, SocketAddr>>,
    /// Everybody the server has introduced, by name.
    ///
    /// A host hears about each listener as it arrives, so this grows; a
    /// listener only ever learns about the host.
    peers: Mutex<HashMap<PeerId, Peer>>,
    /// Which peer an address belongs to, so a datagram that arrives directly
    /// can be attributed without asking the server.
    named: Mutex<HashMap<SocketAddr, PeerId>>,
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

    /// Note that an address belongs to a peer, without choosing to send there.
    ///
    /// Kept separate from confirming a path because the two answer different
    /// questions. This one is about reading: a datagram carries no name, so an
    /// address is the only way to tell whose audio just arrived. A peer whose
    /// router renumbered its mapping starts arriving from somewhere new, and
    /// its audio should not go unheard while that is sorted out.
    fn recognise(&self, peer: PeerId, at: SocketAddr) {
        self.named.lock().unwrap().insert(at, peer);
    }

    /// Record that a peer answered at an address, and stop relaying to it.
    fn confirm(&self, peer: PeerId, at: SocketAddr) {
        self.direct.lock().unwrap().insert(peer, at);
        self.recognise(peer, at);
        self.relaying.lock().unwrap().remove(&peer);
    }
}

/// A live registration. Dropping it says goodbye and stops the reader.
pub struct Rendezvous {
    socket: Arc<UdpSocket>,
    server: SocketAddr,
    room: RoomId,
    role: Role,
    /// Our own name in the room, sent with everything and written into every
    /// probe so the far side knows whose address it just learned.
    me: PeerId,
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
        who: Membership,
        on_peer: impl FnMut(PeerId, &[u8]) + Send + 'static,
    ) -> std::io::Result<Self> {
        let Membership {
            server,
            room,
            role,
            me,
            token,
            ref private,
        } = who;
        let private = private.clone();
        socket.set_read_timeout(Some(POLL))?;

        let shared = Arc::new(Shared {
            status: Mutex::new(Status::Registering),
            public: Mutex::new(None),
            relaying: Mutex::new(HashSet::new()),
            direct: Mutex::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            named: Mutex::new(HashMap::new()),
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
            peer: me,
            private: private.clone(),
        };
        send(&socket, server, &hello);

        let reader = std::thread::Builder::new()
            .name("rendezvous".into())
            .spawn({
                let socket = Arc::clone(&socket);
                let shared = Arc::clone(&shared);
                let stop = Arc::clone(&stop);
                move || read_loop(socket, who, shared, stop, on_peer)
            })?;

        Ok(Self {
            socket,
            server,
            room,
            role,
            me,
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

    /// Our own name in the room.
    pub fn me(&self) -> PeerId {
        self.me
    }

    /// Everybody the server has introduced us to.
    pub fn peers(&self) -> Vec<Peer> {
        self.shared
            .peers
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    /// Whether traffic to this peer is going through the server.
    pub fn relaying_to(&self, peer: PeerId) -> bool {
        self.shared.relaying.lock().unwrap().contains(&peer)
    }

    /// Whether anything at all is being relayed, for a status line.
    pub fn relaying(&self) -> bool {
        !self.shared.relaying.lock().unwrap().is_empty()
    }

    /// Give up on a direct path to one peer and ask the server to carry it.
    pub fn request_relay(&self, with: PeerId) {
        send(
            &self.socket,
            self.server,
            &ToServer::NeedRelay {
                room: self.room,
                role: self.role,
                peer: self.me,
                with,
            },
        );
    }

    /// Record the address a peer was confirmed at.
    ///
    /// Confirmed means a packet came back from it — an address the server named
    /// is a guess until something answers there.
    pub fn use_direct(&self, peer: PeerId, at: SocketAddr) {
        self.shared.confirm(peer, at);
    }

    pub fn direct_address(&self, peer: PeerId) -> Option<SocketAddr> {
        self.shared.direct.lock().unwrap().get(&peer).copied()
    }

    /// Send to the other side, whichever way is currently working.
    ///
    /// Callers do not choose between direct and relayed, and should not have to:
    /// the path can change under them when a router renumbers a mapping.
    pub fn send_to(&self, to: PeerId, payload: &[u8]) -> std::io::Result<()> {
        if let Some(direct) = self.direct_address(to) {
            self.socket.send_to(payload, direct)?;
            return Ok(());
        }
        if !self.relaying_to(to) {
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
        let len = rendezvous::wrap_relay(&mut out, self.room, self.me, to, payload)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        self.socket.send_to(&out[..len], self.server)?;
        Ok(())
    }

    /// Send to the host. What a listener does, which never has anybody else to
    /// talk to.
    pub fn send_to_peer(&self, payload: &[u8]) -> std::io::Result<()> {
        self.send_to(PeerId::HOST, payload)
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
        rendezvous::write_punch(&mut probe, Probe::Ping, &self.token, self.me);

        let deadline = Instant::now() + patience;
        while Instant::now() < deadline {
            if let Some(found) = self.direct_address(peer.id) {
                return Some(found);
            }
            for address in &candidates {
                let _ = self.probe(*address, &probe);
            }
            std::thread::sleep(PROBE_EVERY);
        }

        // One last look: an answer can arrive during the final wait.
        if let Some(found) = self.direct_address(peer.id) {
            return Some(found);
        }
        self.request_relay(peer.id);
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
                peer: self.me,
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

fn read_loop(
    socket: Arc<UdpSocket>,
    who: Membership,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    mut on_peer: impl FnMut(PeerId, &[u8]),
) {
    let Membership {
        server,
        room,
        role,
        me,
        token,
        private,
    } = who;
    let mut buf = [0u8; rendezvous::RELAY_OVERHEAD + MAX_RELAY_PAYLOAD];
    let mut last_keepalive = Instant::now();

    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buf) {
            Ok((len, from)) => {
                let datagram = &buf[..len];

                // A relayed packet arrives from the server's address but is not
                // for us to read: unwrap it and hand it on like anything else
                // the peer sent.
                if let Some((id, sender, addressee, payload)) = rendezvous::unwrap_relay(datagram) {
                    // Somebody else's room, or somebody else's packet inside
                    // ours. Both are the server making a mistake we should not
                    // compound by playing it.
                    if id == room && addressee == me {
                        on_peer(sender, payload);
                    }
                } else if let Some((probe, said, sender)) = rendezvous::read_punch(datagram) {
                    answer_probe(&socket, &shared, &token, me, from, probe, said, sender);
                } else if from == server
                    && let Ok(message) = rendezvous::decode::<FromServer>(datagram)
                {
                    handle(&shared, message);
                } else if let Some(sender) = shared.named.lock().unwrap().get(&from).copied() {
                    // Direct from somebody we have already punched to. An
                    // address is the only name a direct datagram carries.
                    on_peer(sender, datagram);
                }
            }
            Err(e) if would_block(&e) => {}
            Err(_) => continue,
        }

        // Nothing heard back yet means the introduction itself may not have
        // arrived, and that is worth repeating far sooner than a keepalive.
        let unheard = matches!(&*shared.status.lock().unwrap(), Status::Registering);
        let due = if unheard { HELLO_AGAIN } else { KEEPALIVE };

        if last_keepalive.elapsed() >= due {
            last_keepalive = Instant::now();
            // A refusal means the server has forgotten the room — after a
            // restart, say. Introducing ourselves again is the way back.
            let refused = matches!(&*shared.status.lock().unwrap(), Status::Refused(_));
            let message = if refused || unheard {
                ToServer::Hello {
                    room,
                    role,
                    peer: me,
                    private: private.clone(),
                }
            } else {
                ToServer::Keepalive {
                    room,
                    role,
                    peer: me,
                }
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
#[allow(clippy::too_many_arguments)]
fn answer_probe(
    socket: &UdpSocket,
    shared: &Shared,
    ours: &PunchToken,
    me: PeerId,
    from: SocketAddr,
    probe: Probe,
    said: PunchToken,
    sender: PeerId,
) {
    if said != *ours {
        return;
    }

    // A probe claiming to be from us is either our own, hairpinned, or somebody
    // trying to make us talk to ourselves. Either way it names nobody new.
    if sender == me {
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
        rendezvous::write_punch(&mut pong, Probe::Pong, ours, me);
        let _ = socket.send_to(&pong, from);
    }

    // Either kind proves it: a packet from that address reached us, which is
    // the only thing an address can be trusted for.
    //
    // Always worth knowing whose address this is, even when we already have a
    // path to them — that is what lets their audio still be recognised after a
    // router moves their mapping.
    shared.recognise(sender, from);

    // But the path itself is first-answer-wins, and the candidates are tried in
    // the order that makes the first answer the best one: somebody on the same
    // LAN replies before a round trip through the internet can finish. Taking
    // a later answer would move a settled room onto a slower path for nothing.
    if shared.direct.lock().unwrap().contains_key(&sender) {
        return;
    }
    shared.confirm(sender, from);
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
            peer,
            public,
            private,
        } => {
            let found = Peer {
                role,
                id: peer,
                public,
                private,
            };
            // A repeated introduction is normal — it comes with every keepalive
            // — but the addresses in it can change, so take the newest.
            shared.peers.lock().unwrap().insert(peer, found.clone());
            *shared.status.lock().unwrap() = Status::Found(found);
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
        FromServer::Relaying { with } => {
            // Only if no direct path is already open: a relay instruction can
            // arrive just after punching finally succeeded, and taking it then
            // would move a working room onto somebody else's bandwidth.
            if !shared.direct.lock().unwrap().contains_key(&with) {
                shared.relaying.lock().unwrap().insert(with);
            }
        }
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
