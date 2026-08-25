//! Hosting a room: accept receivers, and send them what the engine is playing.
//!
//! Three threads, each with one job:
//!
//! * **control** accepts TCP connections, checks the code, hands out a session
//!   and keeps a per-receiver conversation going;
//! * **audio** drains the ring buffer the engine fans audio into, packetises
//!   it and sends one datagram to each receiver;
//! * **advert** puts the room on the local broadcast address once a second so
//!   it can be found without anybody typing an address.
//!
//! The rule the whole design turns on: **a receiver can never slow anything
//! down.** Sending is non-blocking, a receiver that is not keeping up simply
//! misses packets, and nothing about one receiver is ever waited on while
//! holding a lock another receiver — or the local speakers — needs.
//!
//! # Receivers from outside the building
//!
//! [`Room::open_remote`] adds a fourth thread and one more receiver, reached
//! not by any address of its own but through a socket a rendezvous server
//! introduced. That path has no TCP to lean on and no second socket to spare,
//! so control and audio both travel down the punched one, tagged — see
//! [`crate::wire`]. Only one such receiver exists at a time: a punched mapping
//! has exactly one peer at the other end of it.
//!
//! Everything downstream of joining is deliberately the same for both. A
//! remote receiver gets the same acceptance, is entered in the same table and
//! is fed by the same audio thread; the only thing that differs is its
//! [`Route`], which is the one place the two paths are told apart.

use std::collections::HashMap;
use std::io::BufReader;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use ringbuf::HeapCons;
use ringbuf::traits::{Consumer, Observer};
use serde::Serialize;

use crate::crypto::{Handshake, RoomKey, Session};
use crate::lan::{self, CONTROL_TIMEOUT, Counter, DISCOVERY_PORT};
use crate::nat::{self, Rendezvous};
use crate::protocol::{
    self, Advert, AudioHeader, Format, MAX_PACKET, ReceiverReport, Request, Response,
};
use crate::rendezvous::{PeerId, PunchToken, Role, RoomId};
use crate::wire::{self, Incoming};

/// What the room is and how it sounds.
#[derive(Clone, Debug)]
pub struct RoomConfig {
    /// Shown to anyone browsing the network.
    pub room: String,
    /// The secret that lets somebody in. Every room has one, and it is the
    /// whole of the authorisation: a peer that does not have it cannot
    /// complete the handshake, so it never reaches the point of asking.
    pub key: RoomKey,
    /// 0 asks for the default, moving up if it is taken.
    pub control_port: u16,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames_per_packet: usize,
    /// Announce the room on the local broadcast address. Off makes a room
    /// that can only be joined by somebody who was told the address, and
    /// keeps test runs from putting traffic on a real network.
    pub advertise: bool,
}

/// One receiver, as the host sees it.
#[derive(Clone, Debug)]
pub struct ReceiverStatus {
    pub id: u64,
    pub name: String,
    pub address: String,
    /// Seconds since it joined.
    pub connected_secs: u64,
    /// Seconds since it last said anything. Rising means trouble.
    pub silent_secs: u64,
    pub report: ReceiverReport,
}

#[derive(Clone, Debug)]
pub struct RoomStatus {
    pub room: String,
    pub control_port: u16,
    pub sample_rate: u32,
    pub channels: u16,
    pub receivers: Vec<ReceiverStatus>,
    /// Packets sent since the room opened.
    pub packets_sent: u64,
    /// Bytes put on the wire since the room opened.
    pub bytes_sent: u64,
    /// Times the audio thread found nothing to send. Ordinary when nothing is
    /// playing; persistent while audio plays means the engine is not feeding us.
    pub starved: u64,
    /// What the room is costing right now, in bits per second, across every
    /// listener.
    ///
    /// A total rather than a per-listener figure, because what matters is
    /// whether it fits down the upload this machine has. Measured over the last
    /// second by the thread doing the sending, so it stays right while the
    /// window is hidden and nothing is polling.
    pub bits_per_second: u64,
}

/// How one receiver is reached, and what seals what it is sent.
///
/// A receiver on the local network is an address, and sending to it is a call
/// on the room's own UDP socket. A remote one has no address anybody here can
/// use: the only way to it is the mapping its own packets opened, which belongs
/// to the punched socket the rendezvous owns. So sending has to ask the link
/// rather than a socket, and this is the one place the difference is spelled
/// out — everything else in the room deals in receivers.
///
/// The session travels with the route because it cannot travel anywhere else.
/// A punched link owns the session its handshake produced, and a session is not
/// copyable — there is exactly one of it, inside the link. Carrying the cipher
/// here keeps that fact from leaking into every caller that only wanted to send
/// a packet.
#[derive(Clone)]
enum Route {
    /// A receiver on the local network, at the address it asked audio for.
    Direct(SocketAddr, Arc<Session>),
    /// A receiver on the far side of a rendezvous, reached down the punched
    /// socket that control also uses.
    Punched(Arc<wire::Link>),
}

impl Route {
    /// Encrypts this receiver's audio. Every receiver has its own session, so
    /// one of them learning anything tells it nothing about another's stream.
    fn cipher(&self) -> &Session {
        match self {
            Route::Direct(_, cipher) => cipher,
            Route::Punched(link) => link.session(),
        }
    }

    /// Put one packet on the wire, and say how many bytes went, so the room's
    /// counters mean the same thing whichever path a receiver is on.
    ///
    /// Neither arm waits for the far end. The local socket is non-blocking, and
    /// the punched one cannot be — the rendezvous reader owns it and lives on a
    /// read timeout — but a UDP send never waits for a peer to be ready, only
    /// for room in the kernel's own buffer. A receiver that has stopped
    /// draining loses packets; it does not hold the audio thread up.
    fn send(&self, socket: &UdpSocket, packet: &[u8]) -> std::io::Result<usize> {
        match self {
            Route::Direct(address, _) => socket.send_to(packet, address),
            Route::Punched(link) => link
                .send_audio(packet)
                .map(|()| packet.len())
                .map_err(std::io::Error::other),
        }
    }

    /// How this receiver is shown to whoever is looking at the room.
    fn address(&self) -> String {
        match self {
            Route::Direct(address, _) => address.ip().to_string(),
            Route::Punched(link) => {
                let rendezvous = link.rendezvous();
                if rendezvous.relaying_to(link.peer()) {
                    // There is an address, but it is the relay server's.
                    // Printing it would put the receiver somewhere it is not.
                    return "relayed".into();
                }
                match rendezvous.direct_address(link.peer()) {
                    Some(address) => address.to_string(),
                    // Admitted, but the path has not settled yet. This is a
                    // second or two at the very start, not a resting state.
                    None => "remote".into(),
                }
            }
        }
    }
}

/// A receiver the host is sending to.
struct Peer {
    id: u64,
    name: String,
    route: Route,
    session: u64,
    joined: Instant,
    last_seen: Instant,
    report: ReceiverReport,
    /// Set when the host removes it, so its control thread stops.
    evicted: bool,
}

/// How long a removed receiver stays removed.
///
/// Dropping the connection is not enough on its own: the receiver cannot tell
/// that apart from Wi-Fi dropping, and reconnecting is exactly what it should
/// do about Wi-Fi. So the host remembers, and says why when it refuses. Long
/// enough to mean it, short enough that a machine removed by mistake is not
/// locked out of the evening.
const EVICTION_HOLDS: Duration = Duration::from_secs(30);

struct Shared {
    cfg: RoomConfig,
    peers: Mutex<HashMap<u64, Peer>>,
    /// Addresses removed recently, and when.
    evicted: Mutex<HashMap<IpAddr, Instant>>,
    next_id: AtomicU64,
    running: AtomicBool,
    packets: AtomicU64,
    bytes: AtomicU64,
    starved: AtomicU64,
    /// The last full second's worth of sending, in bits per second.
    bitrate: AtomicU64,
    control_port: AtomicU32,
}

impl Shared {
    /// A session identifier a receiver quotes on every audio packet.
    ///
    /// Not a secret — anyone who can watch the wire sees it — but it stops a
    /// stale or confused sender injecting audio into a receiver that has since
    /// rejoined, which is the failure this actually guards against.
    fn mint_session(&self) -> u64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let n = self.next_id.fetch_add(1, Ordering::Relaxed);
        // Mix so two rooms started in the same nanosecond do not collide.
        now.rotate_left(17) ^ (n.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }
}

/// A room that is open. Dropping it closes the room and stops every thread.
pub struct Room {
    shared: Arc<Shared>,
    /// How a fresh source is handed to the audio thread.
    ///
    /// The engine can stop and start again underneath a room — changing the
    /// buffer size is exactly that — and the tap a room was opened with dies
    /// with the engine that made it. Without a way to swap it the room would
    /// go on sending silence forever, which looks identical to a network
    /// fault and is the one failure nobody would think to check for.
    source: mpsc::Sender<HeapCons<f32>>,
    /// The room's half of a rendezvous. Present from the start but idle until
    /// somebody opens the room to the internet, so the state a status has to
    /// report exists whether or not anything is using it.
    remote: Arc<Remote>,
    threads: Vec<JoinHandle<()>>,
}

impl Room {
    /// Open a room fed by `cons`, which the engine fills with processed audio.
    pub fn open(cfg: RoomConfig, cons: HeapCons<f32>) -> Result<Self> {
        if cfg.channels == 0 || cfg.channels as usize > protocol::MAX_CHANNELS {
            bail!("{} channels is not something this can carry", cfg.channels);
        }
        if cfg.frames_per_packet == 0 || cfg.frames_per_packet > protocol::MAX_FRAMES {
            bail!(
                "{} frames per packet is out of range",
                cfg.frames_per_packet
            );
        }

        let listener = bind_control(cfg.control_port)?;
        let port = listener.local_addr()?.port();

        // Port 0 lets the operating system choose; the receiver is told which
        // one it got when it joins.
        let audio = UdpSocket::bind(("0.0.0.0", 0)).context("opening the audio socket")?;
        audio
            .set_nonblocking(true)
            .context("the audio socket must never block on a slow receiver")?;

        let shared = Arc::new(Shared {
            cfg,
            peers: Mutex::new(HashMap::new()),
            evicted: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            running: AtomicBool::new(true),
            bitrate: AtomicU64::new(0),
            packets: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            starved: AtomicU64::new(0),
            control_port: AtomicU32::new(port as u32),
        });

        let mut threads = Vec::new();
        let (source, swaps) = mpsc::channel();
        threads.push(spawn_control(shared.clone(), listener));
        threads.push(spawn_audio(shared.clone(), audio, cons, swaps));
        if shared.cfg.advertise {
            threads.push(spawn_advert(shared.clone()));
        }

        Ok(Self {
            shared,
            remote: Arc::new(Remote::idle()),
            source,
            threads,
        })
    }

    /// Feed the room from somewhere new, without closing it.
    ///
    /// Used when the engine has been stopped and started again — a new buffer
    /// size, a different source device — which leaves the room holding a tap
    /// nothing will ever fill again. The listeners hear the interruption as a
    /// pause, which is what it was, and carry on when audio returns rather
    /// than having to be told the room is gone and come back to it.
    pub fn replace_source(&self, cons: HeapCons<f32>) -> Result<()> {
        self.source
            .send(cons)
            .map_err(|_| anyhow::anyhow!("the room's audio thread has stopped"))
    }

    pub fn control_port(&self) -> u16 {
        self.shared.control_port.load(Ordering::Relaxed) as u16
    }

    pub fn status(&self) -> RoomStatus {
        let peers = self.shared.peers.lock().unwrap();
        let now = Instant::now();
        let mut receivers: Vec<ReceiverStatus> = peers
            .values()
            .map(|p| ReceiverStatus {
                id: p.id,
                name: p.name.clone(),
                address: p.route.address(),
                connected_secs: now.duration_since(p.joined).as_secs(),
                silent_secs: now.duration_since(p.last_seen).as_secs(),
                report: p.report,
            })
            .collect();
        receivers.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));

        RoomStatus {
            room: self.shared.cfg.room.clone(),
            control_port: self.control_port(),
            sample_rate: self.shared.cfg.sample_rate,
            channels: self.shared.cfg.channels,
            receivers,
            packets_sent: self.shared.packets.load(Ordering::Relaxed),
            bytes_sent: self.shared.bytes.load(Ordering::Relaxed),
            starved: self.shared.starved.load(Ordering::Relaxed),
            bits_per_second: self.shared.bitrate.load(Ordering::Relaxed),
        }
    }

    /// Remove one receiver, and keep it removed.
    pub fn remove(&self, id: u64) -> bool {
        let mut peers = self.shared.peers.lock().unwrap();
        let Some(peer) = peers.get_mut(&id) else {
            return false;
        };
        peer.evicted = true;
        match &peer.route {
            // A receiver on the local network is held out by address, because
            // that is the one thing about it that survives the connection being
            // dropped: it will come back from the same place.
            Route::Direct(address, _) => {
                self.shared
                    .evicted
                    .lock()
                    .unwrap()
                    .insert(address.ip(), Instant::now());
            }
            // A remote receiver has no address worth holding. The punched
            // mapping dies with the link, and the public one belongs to a
            // router that may stand in front of a whole building. So the
            // rendezvous thread holds that listener out by the name it
            // registered under — which is also what stops it being let straight
            // back in on the join it is about to repeat.
            Route::Punched(link) => self.remote.evict(link.peer()),
        }
        true
    }

    /// Also accept one receiver from outside the local network, introduced by a
    /// rendezvous server.
    ///
    /// Returns once the room has started introducing itself, not once anybody
    /// has arrived: registering can take a moment and being found can take as
    /// long as the other person takes to open their laptop. Watch [`remote`]
    /// for what happens next.
    ///
    /// [`remote`]: Room::remote
    pub fn open_remote(&self, server: SocketAddr) -> Result<(), String> {
        let mut slot = self.remote.rendezvous.lock().unwrap();
        if slot.is_some() {
            return Err("this room is already open to the internet".into());
        }

        // A fresh socket, because the mapping a router opens belongs to the
        // socket that opened it: the address the server learns is only good for
        // this one, and everything the receiver later sends has to come back
        // through the same hole.
        let socket = UdpSocket::bind(("0.0.0.0", 0))
            .map_err(|e| format!("opening a socket for the rendezvous: {e}"))?;
        let private = nat::private_addresses(&socket, server);
        let socket = Arc::new(socket);

        let (sink, inbox) = wire::inbox();
        let key = &self.shared.cfg.key;
        let rendezvous = Rendezvous::start(
            Arc::clone(&socket),
            nat::Membership {
                server,
                room: RoomId::of(key),
                role: Role::Host,
                // A host answers to a fixed name, because a listener has to be
                // able to address it before it has been told anything about it.
                me: PeerId::HOST,
                token: PunchToken::of(key),
                private,
            },
            sink,
        )
        .map_err(|e| format!("registering with {server}: {e}"))?;
        let rendezvous = Arc::new(rendezvous);

        self.remote.stop.store(false, Ordering::SeqCst);
        *self.remote.state.lock().unwrap() = "registering".into();
        *self.remote.peer.lock().unwrap() = None;
        self.remote.evicted.lock().unwrap().clear();

        let thread = std::thread::Builder::new()
            .name("room-remote".into())
            .spawn({
                let shared = Arc::clone(&self.shared);
                let remote = Arc::clone(&self.remote);
                let rendezvous = Arc::clone(&rendezvous);
                move || drive_remote(shared, remote, rendezvous, inbox)
            })
            .map_err(|e| format!("starting the rendezvous thread: {e}"))?;

        *self.remote.thread.lock().unwrap() = Some(thread);
        *slot = Some(rendezvous);
        Ok(())
    }

    /// Stop accepting from outside, and drop whoever came in that way.
    ///
    /// Idempotent, and safe to call on a room that was never opened to the
    /// internet. Closing can take as long as a punching burst, because a burst
    /// only makes sense run to its end: both sides have to be probing at once,
    /// so there is nothing useful to interrupt it for.
    pub fn close_remote(&self) {
        self.remote.stop.store(true, Ordering::SeqCst);
        let registration = self.remote.rendezvous.lock().unwrap().take();
        let thread = self.remote.thread.lock().unwrap().take();

        // The remote receiver's route holds the link, and the link holds the
        // registration. It has to go first, or there is nothing to be the last
        // owner of what we are about to shut down.
        self.shared
            .peers
            .lock()
            .unwrap()
            .retain(|_, p| !matches!(p.route, Route::Punched(_)));

        if let Some(thread) = thread {
            let _ = thread.join();
        }
        if let Some(registration) = registration {
            // Say goodbye rather than simply going quiet, so the server can
            // forget the room now instead of at the end of a timeout — and so
            // the other side is told, rather than left punching at nothing.
            // Nothing should still be holding this, but if something is,
            // dropping our own share leaves `Drop` to do the same later.
            if let Some(mut registration) = Arc::into_inner(registration) {
                registration.stop();
            }
        }

        *self.remote.state.lock().unwrap() = "off".into();
        *self.remote.peer.lock().unwrap() = None;
    }

    /// What the room's remote half is doing, if anything.
    pub fn remote(&self) -> RemoteStatus {
        let registration = self.remote.rendezvous.lock().unwrap().clone();
        let Some(registration) = registration else {
            return RemoteStatus {
                enabled: false,
                state: "off".into(),
                public: None,
                relaying: false,
                peer: None,
            };
        };
        RemoteStatus {
            enabled: true,
            state: self.remote.state.lock().unwrap().clone(),
            public: registration.public_address(),
            relaying: registration.relaying(),
            peer: self.remote.peer.lock().unwrap().clone(),
        }
    }

    pub fn close(self) {
        drop(self);
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        // Before the flag, because the rendezvous thread has a goodbye to send
        // and a registration to hand back, and neither happens once its socket
        // has been taken out from under it.
        self.close_remote();
        self.shared.running.store(false, Ordering::Relaxed);

        // Wake the accept loop by connecting to it, and keep doing so until it
        // is actually awake.
        //
        // It sits in a blocking `accept`, so the flag above means nothing to it
        // until something arrives. This used to be one best-effort connection
        // whose result was thrown away — and when that connection did not land,
        // which under load it sometimes does not, the thread waited for a
        // receiver that would never come while this waited for the thread.
        // Neither ever gave up. Closing a room must not depend on a network
        // operation succeeding *once*.
        let port = self.shared.control_port.load(Ordering::Relaxed) as u16;
        let door = SocketAddr::from(([127, 0, 0, 1], port));
        let deadline = Instant::now() + SHUTDOWN_PATIENCE;
        while Instant::now() < deadline && self.threads.iter().any(|t| !t.is_finished()) {
            let _ = TcpStream::connect_timeout(&door, Duration::from_millis(100));
            std::thread::sleep(Duration::from_millis(20));
        }

        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// How long a closing room will go on knocking on its own door before it gives
/// up and simply waits.
///
/// Long enough to cover a machine under load, short enough that nobody watches
/// a window refuse to shut. Reaching the end of it is not fatal — the join
/// below still happens — it only means the wait may be longer.
const SHUTDOWN_PATIENCE: Duration = Duration::from_secs(3);

/// Take the asked-for port, or the next free one above it.
///
/// A host that cannot open its usual port should still be able to hold a room;
/// the port it actually got is what gets advertised.
fn bind_control(preferred: u16) -> Result<TcpListener> {
    let first = if preferred == 0 {
        lan::DEFAULT_CONTROL_PORT
    } else {
        preferred
    };
    let mut last = None;
    for port in first..first.saturating_add(20) {
        match TcpListener::bind(("0.0.0.0", port)) {
            Ok(l) => return Ok(l),
            Err(e) => last = Some(e),
        }
    }
    match last {
        Some(e) => Err(e).context("no free control port"),
        None => bail!("no free control port"),
    }
}

/* -------------------------------------------------------------- control -- */

fn spawn_control(shared: Arc<Shared>, listener: TcpListener) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if !shared.running.load(Ordering::Relaxed) {
                break;
            }
            let Ok(stream) = stream else { continue };
            let Ok(peer) = stream.peer_addr() else {
                continue;
            };

            // A listening socket takes whatever reaches it. This is where a
            // connection from off the local network stops.
            if !lan::is_lan(peer.ip()) {
                continue;
            }

            let shared = shared.clone();
            std::thread::spawn(move || serve_peer(shared, stream, peer.ip()));
        }
    })
}

/// One receiver's conversation, from hello to goodbye.
fn serve_peer(shared: Arc<Shared>, stream: TcpStream, ip: IpAddr) {
    let _ = stream.set_read_timeout(Some(CONTROL_TIMEOUT));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);

    // Before anything is said, prove both sides know the room key.
    //
    // Nothing is sent in the clear and nothing is answered: a peer without the
    // key gets a dropped connection and learns only that something was
    // listening. There is no error message to mine and no code to guess at.
    let Ok(cipher) = greet(&shared, &mut writer, &mut reader) else {
        return;
    };
    let cipher = Arc::new(cipher);
    let mut sending = Counter::default();
    let mut receiving = Counter::default();

    let first: Option<Request> = lan::read_sealed(&mut reader, &cipher, &mut receiving)
        .ok()
        .flatten();
    let Some(Request::Join {
        name,
        audio_port,
        protocol: version,
    }) = first
    else {
        let _ = lan::send_sealed(
            &mut writer,
            &cipher,
            &mut sending,
            &Response::Refused {
                reason: "expected a join".into(),
            },
        );
        return;
    };

    if version != protocol::VERSION {
        let _ = lan::send_sealed(
            &mut writer,
            &cipher,
            &mut sending,
            &Response::Refused {
                reason: format!(
                    "that copy speaks protocol {version}, this one speaks {}",
                    protocol::VERSION
                ),
            },
        );
        return;
    }

    {
        // Somebody the host removed. Refusing by address is what makes Remove
        // mean something: the receiver would otherwise treat the closed
        // connection as a network problem and come straight back.
        let mut evicted = shared.evicted.lock().unwrap();
        evicted.retain(|_, at| at.elapsed() < EVICTION_HOLDS);
        if evicted.contains_key(&ip) {
            let _ = lan::send_sealed(
                &mut writer,
                &cipher,
                &mut sending,
                &Response::Refused {
                    reason: "removed by the host".into(),
                },
            );
            return;
        }
    }

    let session = shared.mint_session();
    let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let audio_addr = SocketAddr::new(ip, audio_port);
    let display = if name.trim().is_empty() {
        ip.to_string()
    } else {
        name.trim().chars().take(48).collect()
    };

    {
        let mut peers = shared.peers.lock().unwrap();
        peers.insert(
            id,
            Peer {
                id,
                name: display,
                route: Route::Direct(audio_addr, cipher.clone()),
                session,
                joined: Instant::now(),
                last_seen: Instant::now(),
                report: ReceiverReport::default(),
                evicted: false,
            },
        );
    }

    let accepted = lan::send_sealed(
        &mut writer,
        &cipher,
        &mut sending,
        &accepting(&shared, session),
    );
    if accepted.is_err() {
        shared.peers.lock().unwrap().remove(&id);
        return;
    }

    // Reports until it leaves, the host closes, or it goes quiet.
    loop {
        if !shared.running.load(Ordering::Relaxed) {
            let _ = lan::send_sealed(
                &mut writer,
                &cipher,
                &mut sending,
                &Response::Closed {
                    reason: "the host closed the room".into(),
                    // Not permanent: this room may well be back, and its key
                    // outlives it on purpose. A listener that gave up here
                    // would have to be told to join again by hand after every
                    // restart.
                    permanent: false,
                },
            );
            break;
        }
        if shared
            .peers
            .lock()
            .unwrap()
            .get(&id)
            .is_none_or(|p| p.evicted)
        {
            let _ = lan::send_sealed(
                &mut writer,
                &cipher,
                &mut sending,
                &Response::Closed {
                    reason: "removed by the host".into(),
                    permanent: true,
                },
            );
            break;
        }

        match lan::read_sealed::<Request, _>(&mut reader, &cipher, &mut receiving) {
            Ok(Some(Request::Report(report))) => {
                if let Some(p) = shared.peers.lock().unwrap().get_mut(&id) {
                    p.report = report;
                    p.last_seen = Instant::now();
                }
                if lan::send_sealed(&mut writer, &cipher, &mut sending, &Response::Ack).is_err() {
                    break;
                }
            }
            Ok(Some(Request::Leave)) | Ok(None) => break,
            Ok(Some(_)) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // A read timeout. Nothing was said, which for a receiver that
                // reports every second means it has gone.
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => break,
            Err(_) => break,
        }
    }

    shared.peers.lock().unwrap().remove(&id);
}

/// Complete the Noise handshake as the answering side.
///
/// The receiver speaks first, because it is the one making contact.
fn greet(
    shared: &Arc<Shared>,
    writer: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
) -> Result<Session, ()> {
    let mut handshake = Handshake::responder(&shared.cfg.key).map_err(|_| ())?;
    let first = lan::read_frame(reader).map_err(|_| ())?.ok_or(())?;
    handshake.read(&first).map_err(|_| ())?;
    let answer = handshake.write().map_err(|_| ())?;
    lan::write_frame(writer, &answer).map_err(|_| ())?;
    handshake.into_session().map_err(|_| ())
}

/// The acceptance a receiver is sent when it is let in.
///
/// Built in one place because the two ways in must not be able to drift apart:
/// a receiver that arrived over the internet drives exactly the same player as
/// one on the local network, and sizes its buffers from exactly these numbers.
fn accepting(shared: &Shared, session: u64) -> Response {
    Response::Joined {
        session,
        sample_rate: shared.cfg.sample_rate,
        channels: shared.cfg.channels as u8,
        frames_per_packet: shared.cfg.frames_per_packet as u16,
        room: shared.cfg.room.clone(),
    }
}

/* ---------------------------------------------------------------- audio -- */

fn spawn_audio(
    shared: Arc<Shared>,
    socket: UdpSocket,
    mut cons: HeapCons<f32>,
    swaps: mpsc::Receiver<HeapCons<f32>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let channels = shared.cfg.channels as usize;
        let per_packet = shared.cfg.frames_per_packet * channels;
        let mut samples = vec![0.0f32; per_packet];
        let mut packet = vec![0u8; MAX_PACKET];
        let mut seq: u32 = 0;
        let started = Instant::now();

        // Routes are copied out under the lock and used outside it: a send must
        // never happen while holding a lock the control threads want. A route
        // is an address or a shared handle, so copying one out is cheap however
        // many receivers there are.
        let mut targets: Vec<(Route, u64)> = Vec::new();
        // Samples are turned into bytes once, then sealed separately for each
        // receiver — the plaintext is the same for everybody, the ciphertext
        // cannot be.
        let mut plain = vec![0u8; per_packet * 2];

        // How long one packet represents. Also how often silence is sent when
        // the source has gone quiet.
        let interval = Duration::from_micros(
            (shared.cfg.frames_per_packet as u64 * 1_000_000)
                / shared.cfg.sample_rate.max(1) as u64,
        );
        // Wait this long before deciding the source really is idle, rather
        // than just between blocks. Three packets is comfortably longer than
        // any gap a working capture leaves.
        let idle_after = interval * 3;
        let silence = vec![0.0f32; per_packet];
        let mut last_sent = Instant::now();
        // Measured here rather than by whoever asks, because the page stops
        // polling the moment the window is hidden — which is exactly when a
        // room is most likely to be playing to somebody.
        let mut rate_at = Instant::now();
        let mut rate_from = 0u64;
        let mut last_audio = Instant::now();

        // Start from now, not from whatever the tap has been collecting.
        //
        // The engine's tap holds up to half a second, and on a machine that
        // has been mirroring for a while it is full. Sending that as fast as
        // the socket allows would flood a receiver the moment it joined —
        // overflowing its buffer, then leaving it dry while the capture
        // catches up. A room starts at the present.
        cons.clear();

        while shared.running.load(Ordering::Relaxed) {
            // Once a second, turn the running total into a rate.
            //
            // First thing round, because the paths below leave early — nobody
            // listening, nothing captured yet — and a rate updated only where
            // sending happens would freeze at its last value the moment a room
            // went quiet, which is precisely when it should read zero.
            //
            // Divided by however long actually elapsed rather than by the
            // second it was meant to be, so a thread that was not scheduled
            // reports what it really sent instead of an inflated figure.
            let since = rate_at.elapsed();
            if since >= Duration::from_secs(1) {
                let so_far = shared.bytes.load(Ordering::Relaxed);
                let sent = so_far.saturating_sub(rate_from);
                shared.bitrate.store(
                    (sent.saturating_mul(8) as f64 / since.as_secs_f64()) as u64,
                    Ordering::Relaxed,
                );
                rate_at = Instant::now();
                rate_from = so_far;
            }

            // A new tap, because the engine was restarted. Take the newest one
            // offered and start from the present: whatever the old source had
            // left is audio from before the interruption, and playing it now
            // would put every listener behind by however long the gap was.
            let mut swapped = false;
            while let Ok(fresh) = swaps.try_recv() {
                cons = fresh;
                swapped = true;
            }
            if swapped {
                cons.clear();
                last_audio = Instant::now();
            }

            let have_audio = cons.occupied_len() >= per_packet;

            if have_audio {
                let got = cons.pop_slice(&mut samples);
                if got < per_packet {
                    samples[got..].fill(0.0);
                }
                last_audio = Instant::now();
            } else {
                // Nothing captured. Once the source has been quiet for longer
                // than a gap between blocks, send silence at the packet rate
                // instead of sending nothing at all.
                //
                // A room that goes completely dark when the music pauses is
                // indistinguishable from one that has broken, and a receiver
                // whose buffer has drained has to prime again before the first
                // note is heard. Silence costs bandwidth only while somebody
                // is actually listening, which is exactly when keeping the
                // link alive is worth paying for.
                if last_audio.elapsed() < idle_after || last_sent.elapsed() < interval {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                // Fallen far behind — a long pause, or the thread was not
                // scheduled. Start again from now rather than firing off a
                // burst trying to catch up on time that has gone.
                if last_sent.elapsed() > Duration::from_millis(250) {
                    last_sent = Instant::now() - interval;
                }
                // Counted here rather than on every polling pass, so the
                // number means "packets the source did not provide" instead of
                // "times this loop went round".
                shared.starved.fetch_add(1, Ordering::Relaxed);
                samples.copy_from_slice(&silence);
            }

            targets.clear();
            {
                let peers = shared.peers.lock().unwrap();
                if peers.is_empty() {
                    // Nobody listening: keep draining so the buffer does not
                    // back up into the engine, but send nothing.
                    continue;
                }
                targets.extend(peers.values().map(|p| (p.route.clone(), p.session)));
            }

            let stamp_us = started.elapsed().as_micros() as u64;

            // A block of pure zeros is sent as zeros — a header saying "this
            // many frames of nothing" — rather than as nine hundred and sixty
            // bytes of them. That covers the keepalive below, and also the
            // ordinary silences inside music: a pause, a gap between tracks, a
            // muted source. Exactly zero rather than merely quiet, so what the
            // far end reconstructs is what was captured and not an
            // approximation of it.
            let silent = samples.iter().all(|s| *s == 0.0);
            let sample_bytes = if silent {
                0
            } else {
                protocol::samples_to_bytes(&samples, &mut plain)
            };

            for (route, session) in &targets {
                let header = AudioHeader {
                    format: if silent {
                        Format::Silence
                    } else {
                        Format::PcmS16Le
                    },
                    channels: shared.cfg.channels as u8,
                    sample_rate: shared.cfg.sample_rate,
                    session: *session,
                    seq,
                    stamp_us,
                    frames: shared.cfg.frames_per_packet as u16,
                };
                // Sealed per receiver: each has its own session, so what one
                // of them can read tells it nothing about another's stream.
                let Ok(len) = protocol::encode_sealed(
                    &mut packet,
                    &header,
                    &plain[..sample_bytes],
                    route.cipher(),
                ) else {
                    continue;
                };
                // Non-blocking: a receiver whose buffer is full loses this
                // packet rather than holding up everybody else's audio. Which
                // way it goes is the route's business, not this thread's.
                match route.send(&socket, &packet[..len]) {
                    Ok(n) => {
                        shared.packets.fetch_add(1, Ordering::Relaxed);
                        shared.bytes.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    Err(_) => continue,
                }
            }
            // Silence is paced against the schedule, not against the clock at
            // the moment of sending. Windows' default timer resolution rounds
            // a one-millisecond sleep up to about fifteen, so `= now` would
            // quietly emit silence at a third of real time and starve every
            // receiver. Advancing by exactly one packet keeps the average
            // rate right however coarsely the thread is actually woken.
            if have_audio {
                last_sent = Instant::now();
            } else {
                last_sent += interval;
            }
            seq = seq.wrapping_add(1);
        }
    })
}

/* -------------------------------------------------------------- adverts -- */

fn spawn_advert(shared: Arc<Shared>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let Ok(socket) = UdpSocket::bind(("0.0.0.0", 0)) else {
            return;
        };
        if socket.set_broadcast(true).is_err() {
            return;
        }
        let target = SocketAddr::from((lan::BROADCAST, DISCOVERY_PORT));

        while shared.running.load(Ordering::Relaxed) {
            let advert = Advert {
                magic: protocol::ADVERT_MAGIC.into(),
                room: shared.cfg.room.clone(),
                control_port: shared.control_port.load(Ordering::Relaxed) as u16,
                sample_rate: shared.cfg.sample_rate,
                channels: shared.cfg.channels as u8,
                // An advert says a room exists and how to reach it. It never
                // carries what would let anybody in.
                receivers: shared.peers.lock().unwrap().len() as u32,
            };
            if let Ok(bytes) = serde_json::to_vec(&advert) {
                let _ = socket.send_to(&bytes, target);
            }
            // Once a second: often enough to appear promptly in a list, rare
            // enough to be invisible on a network.
            for _ in 0..10 {
                if !shared.running.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    })
}

/* --------------------------------------------------------------- remote -- */

/// How long the rendezvous thread waits on any one thing before looking up.
///
/// Everything it waits on is taken in slices of this, so closing a room never
/// has to wait out somebody who was never going to arrive.
const REMOTE_SLICE: Duration = Duration::from_millis(250);

/// How long to spend opening a direct path before letting the server carry the
/// traffic instead.
///
/// A punching burst is only worth anything while both sides are making it, so
/// this is short and eager rather than patient. It is also the one wait that
/// cannot be cut short — interrupting half a burst would waste the whole of it
/// — and so it bounds how long closing the remote half takes.
const PUNCH_PATIENCE: Duration = Duration::from_secs(3);

/// How long before punching to an unreachable listener is worth another go.
///
/// Long enough that a room does not spend itself on probes, short enough that
/// somebody who joined during a bad minute is not left on the relay all evening.
const PUNCH_AGAIN: Duration = Duration::from_secs(45);

/// What the room's remote half is doing, for anything showing it to a person.
#[derive(Clone, Debug, Serialize)]
pub struct RemoteStatus {
    /// Whether the room is open to the internet at all.
    pub enabled: bool,
    /// One of "off", "registering", "waiting", "punching" or "connected", or
    /// the reason the rendezvous server gave for refusing.
    pub state: String,
    /// This machine's address as the outside world sees it, once the server has
    /// said. Nothing on this side can work it out alone.
    pub public: Option<SocketAddr>,
    /// Set when no direct path could be opened and the server is carrying the
    /// audio.
    pub relaying: bool,
    /// The remote receiver, once there is one.
    pub peer: Option<String>,
}

/// The room's half of a rendezvous: the registration, the thread driving it,
/// and what to tell anybody who asks how it is going.
struct Remote {
    /// The live registration, while there is one. Also the answer to "is this
    /// room open to the internet", which is why opening and closing both take
    /// it first and hold it while they decide.
    rendezvous: Mutex<Option<Arc<Rendezvous>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    state: Mutex<String>,
    peer: Mutex<Option<String>>,
    /// Asks the thread to finish at its next slice.
    stop: AtomicBool,
    /// Listeners the host removed, and when. A remote receiver cannot be
    /// refused by address the way a local one is — the punched mapping dies
    /// with the link and the public one may stand in front of a whole building
    /// — so what is held closed is the name it registered at the rendezvous
    /// under, which is the one thing about it that survives.
    evicted: Mutex<HashMap<PeerId, Instant>>,
}

impl Remote {
    /// A room that has not been opened to the internet, and may never be.
    fn idle() -> Self {
        Self {
            rendezvous: Mutex::new(None),
            thread: Mutex::new(None),
            state: Mutex::new("off".into()),
            peer: Mutex::new(None),
            stop: AtomicBool::new(false),
            evicted: Mutex::new(HashMap::new()),
        }
    }

    /// Whether the rendezvous thread should still be going. Either the room
    /// closing or the remote half closing ends it.
    fn open(&self, shared: &Shared) -> bool {
        !self.stop.load(Ordering::Relaxed) && shared.running.load(Ordering::Relaxed)
    }

    fn say(&self, state: &str) {
        *self.state.lock().unwrap() = state.to_string();
    }

    /// Show what the registration is doing, in the words a status uses.
    ///
    /// Having been introduced to somebody is not the same as being connected to
    /// them, which is why the count matters: between the introduction and the
    /// first join there is punching and a handshake, and a room that said
    /// "connected" through all of it would be lying for several seconds.
    fn follow(&self, rendezvous: &Rendezvous, listening: usize) {
        match rendezvous.status() {
            nat::Status::Registering => self.say("registering"),
            nat::Status::Waiting => self.say("waiting"),
            nat::Status::Found(_) if listening > 0 => self.say("connected"),
            nat::Status::Found(_) => self.say("punching"),
            // The server's own words. They are the only thing that can explain
            // why a room with the right key is getting nowhere.
            nat::Status::Refused(why) => self.say(&why),
        }
    }

    /// Hold the remote slot closed for a while after the host removes whoever
    /// is in it.
    ///
    /// Without this the removal would undo itself: the receiver is already
    /// repeating its join, and the next repetition would arrive to find nothing
    /// standing in its way.
    fn evict(&self, who: PeerId) {
        self.evicted.lock().unwrap().insert(who, Instant::now());
    }

    /// Whether a join should be refused because the host has just removed the
    /// listener making it.
    fn is_evicted(&self, who: PeerId) -> bool {
        let mut evicted = self.evicted.lock().unwrap();
        // Holds that have run out are dropped on the way past, so this never
        // grows with the listeners a long-lived room has removed.
        evicted.retain(|_, at| at.elapsed() < EVICTION_HOLDS);
        evicted.contains_key(&who)
    }
}

/// Drive the room's side of a rendezvous for as long as the remote half is
/// open.
///
/// **One thread, several listeners.** Everything arrives on one socket and
/// therefore in one queue, so this reads that queue and hands each message to
/// the conversation it belongs to. Nothing here waits on any particular
/// listener: a room with three of them cannot afford to be held up by whichever
/// one has gone quiet, and a queue has exactly one reader, so a thread each was
/// never an option anyway.
///
/// Punching is the exception, and gets a thread of its own per listener. It
/// takes seconds and is nothing but outbound probes — the answers are recorded
/// by the reader that owns the socket, not by whoever is probing — so there is
/// nothing to wait for and nothing to share.
fn drive_remote(
    shared: Arc<Shared>,
    remote: Arc<Remote>,
    rendezvous: Arc<Rendezvous>,
    inbox: wire::Inbox,
) {
    let mut talking: HashMap<PeerId, Talking> = HashMap::new();
    let mut probed: HashMap<PeerId, Instant> = HashMap::new();
    let mut last_look = Instant::now();
    open_to_everybody(&rendezvous, &mut probed);

    while remote.open(&shared) {
        // Every time round, because this is what the page shows and the things
        // that change it — a handshake, a join, a goodbye — arrive whenever
        // they arrive. On a timer instead, a room that had just admitted
        // somebody would go on claiming to be registering until the timer came
        // round, which on a quiet queue can be the better part of a second.
        remote.follow(&rendezvous, talking.len());

        // The sweeps stay on the timer: they walk every peer and take the
        // room's lock, and nothing about them is urgent.
        if last_look.elapsed() >= REMOTE_SLICE {
            last_look = Instant::now();
            open_to_everybody(&rendezvous, &mut probed);
            drop_the_departed(&shared, &remote, &mut talking);
        }

        match inbox.recv(REMOTE_SLICE) {
            // Nothing said. Round again, so the checks above still happen.
            None => continue,
            // A handshake is either somebody new or somebody who restarted with
            // fresh keys. Both mean the same thing: nothing sealed under the old
            // session can be read any more, so the conversation begins again.
            Some((who, Incoming::Handshake(first))) => {
                if let Some(mut earlier) = talking.remove(&who) {
                    forget(&shared, &remote, &mut earlier.admitted);
                }
                if let Some(session) = answer_handshake(&rendezvous, &shared.cfg.key, who, &first) {
                    talking.insert(
                        who,
                        Talking {
                            link: Arc::new(wire::Link::new(Arc::clone(&rendezvous), who, session)),
                            admitted: None,
                            last_heard: Instant::now(),
                        },
                    );
                }
            }
            // A host has no use for audio and a listener sends none, so this is
            // somebody else's packet or one left over from a session that has
            // already ended.
            Some((_, Incoming::Audio(_))) => continue,
            Some((who, Incoming::Control { counter, body })) => {
                // Sealed under a session this room does not have. It gets no
                // answer: replying is a way of telling somebody guessing that
                // they have found a room.
                let Some(conversation) = talking.get_mut(&who) else {
                    continue;
                };
                conversation.last_heard = Instant::now();
                if !hear(&shared, &remote, conversation, counter, &body)
                    && let Some(mut leaving) = talking.remove(&who)
                {
                    forget(&shared, &remote, &mut leaving.admitted);
                }
            }
        }
    }

    // The room is closing. Take every listener back out, so the audio thread
    // stops sending to links that are about to be dropped.
    for (_, mut conversation) in talking {
        forget(&shared, &remote, &mut conversation.admitted);
    }
}

/// One remote listener's conversation.
struct Talking {
    link: Arc<wire::Link>,
    /// The receiver id it was admitted under, once it has joined. A listener
    /// that has shaken hands but not yet asked to join has none, and so has one
    /// the host has just removed — which is not the same as having nothing more
    /// to say to it.
    admitted: Option<u64>,
    /// When it last said anything, so a conversation nobody is having cannot
    /// sit in the map for the life of the room.
    last_heard: Instant,
}

/// Start punching to anybody the server has introduced and we have no path to.
///
/// Tried again rather than done once. A listener that could not be punched to
/// keeps working — the server carries it — but a listener that arrived while
/// the network was briefly unhappy would otherwise stay on the relay for the
/// life of the room, paying somebody else's bandwidth for a path that would
/// open on the second attempt.
fn open_to_everybody(rendezvous: &Arc<Rendezvous>, probed: &mut HashMap<PeerId, Instant>) {
    for peer in rendezvous.peers() {
        // Already reachable, or already settled on the server carrying it.
        if rendezvous.direct_address(peer.id).is_some() || rendezvous.relaying_to(peer.id) {
            continue;
        }
        let due = probed
            .get(&peer.id)
            .is_none_or(|last| last.elapsed() > PUNCH_AGAIN);
        if !due {
            continue;
        }
        probed.insert(peer.id, Instant::now());

        let rendezvous = Arc::clone(rendezvous);
        // Detached: a burst of probes with a deadline of its own, and nothing
        // here has anything to do with the result.
        let _ = std::thread::Builder::new()
            .name("room-punch".into())
            .spawn(move || {
                rendezvous.punch(&peer, PUNCH_PATIENCE);
            });
    }
}

/// Answer one handshake offer, or say nothing at all.
///
/// A wrong key looks exactly like a malformed message from here, and both are
/// met with silence: an answer would tell somebody guessing that they had found
/// a room.
///
/// Every repetition of an offer is answered with a fresh handshake of its own,
/// because the listener repeats its first message until something comes back
/// and cannot be expected to know which answer was lost. Only one of them can
/// ever be completed — the listener's state advances on the first reply it
/// reads — so what a lost answer costs is one ephemeral key, not a replayable
/// one.
fn answer_handshake(
    rendezvous: &Rendezvous,
    key: &RoomKey,
    who: PeerId,
    first: &[u8],
) -> Option<Session> {
    let mut attempt = Handshake::responder(key).ok()?;
    attempt.read(first).ok()?;
    let answer = attempt.write().ok()?;
    rendezvous
        .send_to(who, &wire::encode_handshake(&answer))
        .ok()?;
    attempt.into_session().ok()
}

/// Act on one sealed message from a listener.
///
/// `false` means it has said goodbye and there is nothing further to say to it.
fn hear(
    shared: &Arc<Shared>,
    remote: &Remote,
    conversation: &mut Talking,
    counter: u64,
    body: &[u8],
) -> bool {
    // Anything that will not open was not sealed by this listener, and gets no
    // answer for the same reason a bad handshake gets none.
    let Ok(request) = conversation.link.open_control::<Request>(counter, body) else {
        return true;
    };

    match request {
        // The port a remote listener offers is meaningless here. Its audio goes
        // back down the link, which is the only path to it that exists.
        Request::Join {
            name,
            protocol: version,
            ..
        } => {
            join_remote(
                shared,
                remote,
                &conversation.link,
                &mut conversation.admitted,
                &name,
                version,
            );
            true
        }
        Request::Report(report) => {
            let Some(id) = conversation.admitted else {
                return true;
            };
            if let Some(peer) = shared.peers.lock().unwrap().get_mut(&id) {
                peer.report = report;
                peer.last_seen = Instant::now();
            }
            let _ = conversation.link.send_control(&Response::Ack);
            true
        }
        Request::Leave => false,
    }
}

/// Notice listeners the host removed, and listeners that have gone quiet.
///
/// Both are noticed here rather than on the next message from them, which is
/// exactly the thing that may never come.
fn drop_the_departed(
    shared: &Arc<Shared>,
    remote: &Remote,
    talking: &mut HashMap<PeerId, Talking>,
) {
    let mut gone = Vec::new();

    for (who, conversation) in talking.iter_mut() {
        let Some(id) = conversation.admitted else {
            // Not in the room: either it has not asked yet, or it was removed
            // and is asking again. Either way it goes when it stops talking.
            if conversation.last_heard.elapsed() >= CONTROL_TIMEOUT {
                gone.push(*who);
            }
            continue;
        };

        let (present, removed) = {
            let peers = shared.peers.lock().unwrap();
            match peers.get(&id) {
                Some(peer) => (peer.last_seen.elapsed() < CONTROL_TIMEOUT, peer.evicted),
                None => (false, false),
            }
        };

        if removed {
            // Take its seat away but keep talking to it. It is already
            // repeating its join, and a removal that left nobody to answer
            // would be a removal it could not be told about — it would simply
            // ask into silence until it timed out, and then ask again.
            let _ = conversation.link.send_control(&Response::Closed {
                reason: "removed by the host".into(),
                permanent: true,
            });
            forget(shared, remote, &mut conversation.admitted);
        } else if !present {
            gone.push(*who);
        }
    }

    for who in gone {
        if let Some(mut conversation) = talking.remove(&who) {
            forget(shared, remote, &mut conversation.admitted);
        }
    }
}

/// Let a remote receiver in, or say why not.
///
/// A join from a receiver that is already here is a lost acceptance rather than
/// a second receiver — the wire layer repeats a question until it is answered —
/// so it is answered again with the session it already has. Minting a new one
/// would make every packet already in flight unreadable.
fn join_remote(
    shared: &Arc<Shared>,
    remote: &Remote,
    link: &Arc<wire::Link>,
    admitted: &mut Option<u64>,
    name: &str,
    version: u8,
) {
    if version != protocol::VERSION {
        let _ = link.send_control(&Response::Refused {
            reason: format!(
                "that copy speaks protocol {version}, this one speaks {}",
                protocol::VERSION
            ),
        });
        return;
    }

    if let Some(id) = *admitted {
        let known = shared.peers.lock().unwrap().get(&id).map(|p| p.session);
        if let Some(session) = known {
            let _ = link.send_control(&accepting(shared, session));
            return;
        }
    }

    if remote.is_evicted(link.peer()) {
        let _ = link.send_control(&Response::Refused {
            reason: "removed by the host".into(),
        });
        return;
    }

    let route = Route::Punched(Arc::clone(link));
    let display: String = if name.trim().is_empty() {
        route.address()
    } else {
        name.trim().chars().take(48).collect()
    };
    let session = shared.mint_session();
    let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
    let now = Instant::now();
    shared.peers.lock().unwrap().insert(
        id,
        Peer {
            id,
            name: display,
            route,
            session,
            joined: now,
            last_seen: now,
            report: ReceiverReport::default(),
            evicted: false,
        },
    );

    // The acceptance never left, so nothing at the far end is waiting for the
    // audio that would follow it. Take the receiver back out rather than play
    // to an empty room; it will ask again.
    if link.send_control(&accepting(shared, session)).is_err() {
        shared.peers.lock().unwrap().remove(&id);
        return;
    }

    *admitted = Some(id);
    name_listeners(shared, remote);
}

/// Drop a remote receiver, so the audio thread stops sending to it and the
/// status stops naming it.
fn forget(shared: &Shared, remote: &Remote, admitted: &mut Option<u64>) {
    if let Some(id) = admitted.take() {
        shared.peers.lock().unwrap().remove(&id);
    }
    name_listeners(shared, remote);
}

/// Say who is listening from outside, in the space a status line has.
///
/// One of them is worth naming. Five of them are a number: a status is read at
/// a glance, and the receivers panel below has every name in it anyway.
fn name_listeners(shared: &Shared, remote: &Remote) {
    let names: Vec<String> = shared
        .peers
        .lock()
        .unwrap()
        .values()
        .filter(|peer| matches!(peer.route, Route::Punched(_)))
        .map(|peer| peer.name.clone())
        .collect();

    *remote.peer.lock().unwrap() = match names.len() {
        0 => None,
        1 => names.into_iter().next(),
        several => Some(format!("{several} listening")),
    };
}

#[cfg(test)]
#[path = "host_remote_tests.rs"]
mod remote_tests;
