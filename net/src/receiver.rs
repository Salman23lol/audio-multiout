//! Joining a room: take audio off the network and hand it to a speaker.
//!
//! The receiver owns two threads. One holds the control conversation open and
//! reports how playback is going; the other reads datagrams, feeds them
//! through the jitter buffer and pushes frames into the ring buffer the local
//! output drains.
//!
//! Reconnection is the reason this is a supervisor rather than a function.
//! Wi-Fi drops, a host restarts, a laptop sleeps — none of those should mean
//! somebody has to go and click Join again. The control thread reconnects with
//! a backoff, and because a rejoin issues a fresh session the audio thread
//! swaps its jitter buffer rather than trying to reconcile two streams.
//!
//! A room across the internet is the same receiver on a different carriage.
//! NAT traversal yields one punched UDP socket that carries handshake,
//! control and audio together, told apart by [`wire`]'s tag byte, and the
//! rendezvous reader owns that socket — so instead of two threads over two
//! sockets there is one worker draining one inbox. Everything downstream of
//! the packet — jitter buffer, ring buffer, reports, reconnection — is the
//! same machinery either way.

use std::io::BufReader;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ringbuf::HeapProd;
use ringbuf::traits::{Observer, Producer};

use crate::crypto::{Handshake, RoomKey, Session};
use crate::jitter::JitterBuffer;
use crate::lan::{self, CONTROL_TIMEOUT, Counter};
use crate::nat;
use crate::protocol::{self, MAX_PACKET, ReceiverReport, Request, Response};
use crate::rendezvous::{PeerId, PunchToken, Role, RoomId};
use crate::wire;

/// The format a room turned out to be in, learned when joining.
#[derive(Clone, Debug)]
pub struct Joined {
    pub room: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames_per_packet: usize,
    pub session: u64,
}

/// How much audio to hold before playing, and the ceiling on that.
///
/// Sixty milliseconds is the compromise: enough to ride out ordinary Wi-Fi
/// jitter, little enough that the room does not feel detached from the host.
pub const TARGET_BUFFER_MS: u32 = 60;
/// A ceiling six times the cushion only postpones the discard: whatever is
/// filling the buffer keeps filling it, and the arrival that crosses the line
/// still costs the oldest packet — after a third of a second of latency has
/// been added, which is bad enough on its own in a room meant to feel live.
/// Keeping the discard from happening at all is the drift correction's job,
/// fed by [`Listener::buffered_frames`]; the cap is only the backstop, so it
/// sits where the delay is still tolerable.
pub const MAX_BUFFER_MS: u32 = 250;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Playing,
    /// Lost the host and trying again; carries the reason.
    Reconnecting(String),
    /// Given up, or turned away. Carries why.
    Stopped(String),
}

#[derive(Clone, Debug)]
pub struct ReceiverStatus {
    pub state: Connection,
    pub room: String,
    pub host: String,
    pub buffered_ms: u32,
    pub lost: u64,
    pub late: u64,
    pub duplicates: u64,
    pub starved: u64,
    pub resyncs: u64,
    pub packets: u64,
    pub bytes: u64,
    /// How many times the connection has been re-established.
    pub reconnects: u64,
    /// How the audio is getting here: `"lan"` for a room on the local
    /// network; `"punching"`, `"connected"`, `"relayed"` or `"reconnecting"`
    /// as a remote join makes its way through NAT traversal. A string rather
    /// than an enum because it exists to be shown, not matched on.
    pub transport: String,
}

struct Shared {
    running: AtomicBool,
    /// Decrypts this room's audio on the LAN path, where the audio and
    /// control threads are separate and must share it. Replaced on every
    /// rejoin, because a fresh connection means a fresh handshake and fresh
    /// keys. `None` on the remote path, whose single worker owns its session
    /// outright and never needs to hand it across a thread.
    cipher: Mutex<Option<Arc<Session>>>,
    /// The session the audio thread will accept. Replaced on every rejoin.
    buffer: Mutex<Option<JitterBuffer>>,
    /// The room's rate, kept here so the buffer's depth can be reported in
    /// frames without waiting on whichever buffer is current.
    sample_rate: u32,
    state: Mutex<Connection>,
    room: Mutex<String>,
    host: String,
    /// What the status line should call the path in use; see
    /// [`ReceiverStatus::transport`].
    transport: Mutex<String>,
    packets: AtomicU64,
    bytes: AtomicU64,
    reconnects: AtomicU64,
    underruns: AtomicU64,
    audio_port: AtomicU32,
}

/// A room being listened to. Dropping it leaves the room.
pub struct Listener {
    shared: Arc<Shared>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

/// Join a room and start playing it into `prod`.
///
/// `prod` is the producer half of the ring buffer the local output drains, so
/// network audio reaches a speaker through exactly the same path as audio
/// mirrored from a local device.
pub fn join(
    host: &str,
    key: &RoomKey,
    name: &str,
    prod: HeapProd<f32>,
) -> Result<(Listener, Joined)> {
    let addr = resolve(host)?;
    if !lan::is_lan(addr.ip()) {
        bail!("{} is not on a local network", addr.ip());
    }

    // Bound to whatever port the system gives us; the host is told which.
    let socket = UdpSocket::bind(("0.0.0.0", 0)).context("opening the audio socket")?;
    let audio_port = socket.local_addr()?.port();
    socket
        .set_read_timeout(Some(Duration::from_millis(250)))
        .context("the audio socket must not block for ever")?;

    // Join once up front, so a wrong key or an absent host is reported
    // immediately rather than disappearing into a retry loop.
    let (link, cipher, joined) =
        handshake(addr, key, name, audio_port).map_err(|e| anyhow::anyhow!("{e}"))?;

    let shared = Arc::new(Shared {
        running: AtomicBool::new(true),
        cipher: Mutex::new(Some(Arc::new(cipher))),
        buffer: Mutex::new(Some(new_buffer(&joined))),
        sample_rate: joined.sample_rate,
        state: Mutex::new(Connection::Playing),
        room: Mutex::new(joined.room.clone()),
        host: addr.to_string(),
        transport: Mutex::new("lan".into()),
        packets: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        reconnects: AtomicU64::new(0),
        underruns: AtomicU64::new(0),
        audio_port: AtomicU32::new(audio_port as u32),
    });

    let threads = vec![
        spawn_audio(shared.clone(), socket, prod, joined.channels as usize),
        spawn_control(
            shared.clone(),
            addr,
            key.clone(),
            name.to_string(),
            link,
            joined.clone(),
        ),
    ];

    Ok((Listener { shared, threads }, joined))
}

/// Join a room across the internet, introduced by a rendezvous server.
///
/// The shape is [`join`]'s exactly — same handout, same obligations — so a
/// caller can treat the two as one operation with two carriages. What differs
/// is underneath: one punched UDP socket carries handshake, control and audio
/// together, control messages become losable and are repeated instead of
/// trusted, and when no direct path can be punched the server carries the
/// sealed packets.
///
/// `patience` bounds one whole attempt at getting connected — meeting the
/// host at the server, punching, the handshake, the join — not the life of
/// the room. Calling this twice in a row is expected: the host sees the
/// second join as a repeated Join from the same peer and answers again,
/// which is what lets a caller join once to learn the format and again to
/// play.
pub fn join_remote(
    server: SocketAddr,
    key: &RoomKey,
    name: &str,
    prod: HeapProd<f32>,
    patience: Duration,
) -> std::result::Result<(Listener, Joined), String> {
    // Connect once up front, like the LAN path: a wrong key, an absent host
    // or a dead server is reported to the caller, not to a retry loop.
    let first = connect_remote(server, key, name, patience).map_err(|e| e.to_string())?;
    let joined = first.joined.clone();

    let shared = Arc::new(Shared {
        running: AtomicBool::new(true),
        // The remote worker owns its session; nothing else here decrypts.
        cipher: Mutex::new(None),
        buffer: Mutex::new(Some(new_buffer(&joined))),
        sample_rate: joined.sample_rate,
        state: Mutex::new(Connection::Playing),
        room: Mutex::new(joined.room.clone()),
        host: server.to_string(),
        transport: Mutex::new(transport_label(&first.link).into()),
        packets: AtomicU64::new(0),
        bytes: AtomicU64::new(0),
        reconnects: AtomicU64::new(0),
        underruns: AtomicU64::new(0),
        // Meaningless on this path: audio comes back down the same socket.
        audio_port: AtomicU32::new(0),
    });

    let threads = vec![spawn_remote(
        shared.clone(),
        server,
        key.clone(),
        name.to_string(),
        patience,
        first,
        prod,
    )];

    Ok((Listener { shared, threads }, joined))
}

impl Listener {
    pub fn status(&self) -> ReceiverStatus {
        let (buffered_ms, stats) = match &*self.shared.buffer.lock().unwrap() {
            Some(b) => (b.buffered_ms(), b.stats()),
            None => (0, crate::jitter::Stats::default()),
        };
        ReceiverStatus {
            state: self.shared.state.lock().unwrap().clone(),
            room: self.shared.room.lock().unwrap().clone(),
            host: self.shared.host.clone(),
            buffered_ms,
            lost: stats.lost,
            late: stats.late,
            duplicates: stats.duplicates,
            starved: stats.starved,
            resyncs: stats.resyncs,
            packets: self.shared.packets.load(Ordering::Relaxed),
            bytes: self.shared.bytes.load(Ordering::Relaxed),
            reconnects: self.shared.reconnects.load(Ordering::Relaxed),
            transport: self.shared.transport.lock().unwrap().clone(),
        }
    }

    /// Audio waiting in the jitter buffer, in frames of the room's audio.
    ///
    /// The output's drift correction steers on how much audio is queued for
    /// it, and this queue is queued for it every bit as much as the ring
    /// buffer it drains — left unreported, the surplus that clock drift builds
    /// up settles here, out of sight, until the cap has to discard it.
    /// Frames because that is the unit the correction works in; whole
    /// milliseconds are all the buffer can move in anyway, a packet being
    /// several of them, so the conversion loses nothing that could be steered
    /// on.
    pub fn buffered_frames(&self) -> usize {
        let ms = match &*self.shared.buffer.lock().unwrap() {
            Some(b) => b.buffered_ms(),
            None => 0,
        };
        (ms as u64 * self.shared.sample_rate as u64 / 1000) as usize
    }

    /// Tell the receiver how the local output is doing, so the host can see it.
    pub fn note_underruns(&self, underruns: u64) {
        self.shared.underruns.store(underruns, Ordering::Relaxed);
    }

    pub fn leave(self) {
        drop(self);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn new_buffer(joined: &Joined) -> JitterBuffer {
    JitterBuffer::new(
        joined.session,
        joined.sample_rate,
        joined.channels as usize,
        joined.frames_per_packet,
        TARGET_BUFFER_MS,
        MAX_BUFFER_MS,
    )
}

fn resolve(host: &str) -> Result<SocketAddr> {
    let with_port = if host.contains(':') {
        host.to_string()
    } else {
        format!("{host}:{}", lan::DEFAULT_CONTROL_PORT)
    };
    with_port
        .to_socket_addrs()
        .with_context(|| format!("{host} is not an address this understands"))?
        .next()
        .with_context(|| format!("{host} did not resolve to anything"))
}

/// Why a join did not happen.
///
/// The distinction matters on reconnect: a host that is not answering will
/// answer later, so keep trying. A host that says no has decided, and trying
/// again just means being told no once a second for ever.
pub enum JoinFailure {
    /// The host is unreachable, or the network is not working.
    Unreachable(anyhow::Error),
    /// The host answered and turned us away.
    Refused(String),
    /// The host took the connection and then said nothing at all.
    ///
    /// Deliberately its own thing, because it means two different situations
    /// that want opposite answers. A host given the wrong key drops the
    /// connection without a word — saying anything would confirm to a guesser
    /// that they had found a room — and there is no point asking again. A host
    /// that is shutting down does exactly the same thing, and asking again is
    /// the only sensible response.
    ///
    /// What separates them is whether the key has ever worked. Before it has,
    /// this is a wrong key; afterwards it cannot be, because a key does not go
    /// stale, so it is a host that went away mid-sentence.
    Vanished,
}

impl std::fmt::Display for JoinFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(e) => write!(f, "{e:#}"),
            Self::Refused(reason) => write!(f, "{reason}"),
            Self::Vanished => write!(f, "{WRONG_KEY}"),
        }
    }
}

/// One live control connection: the socket, and the two counters numbering
/// the messages in each direction.
struct Link {
    stream: TcpStream,
    sending: Counter,
    receiving: Counter,
}

/// What a successful join yields.
type Joining = (Link, Session, Joined);

/// What a receiver says while it is trying to get back to a room that is not
/// answering, when the room did not manage to say anything itself.
const LOST_THE_HOST: &str = "lost the host";

/// What a host that will not talk to us looks like on a first attempt.
///
/// It is a guess, and phrased as one, because the host is not going to say.
const WRONG_KEY: &str = "wrong room key, or that is not a room";

/// Prove we know the room key, then say hello.
///
/// The key is checked first and by construction: a wrong one fails the Noise
/// handshake, and nothing after it can be read or written. There is no moment
/// at which a name, a port or a protocol version crosses the wire unencrypted.
fn handshake(
    addr: SocketAddr,
    key: &RoomKey,
    name: &str,
    audio_port: u16,
) -> std::result::Result<Joining, JoinFailure> {
    let unreachable = JoinFailure::Unreachable;
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
        .with_context(|| format!("no room answered at {addr}"))
        .map_err(unreachable)?;
    stream
        .set_read_timeout(Some(CONTROL_TIMEOUT))
        .map_err(|e| unreachable(e.into()))?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| unreachable(e.into()))?;
    let mut writer = stream.try_clone().map_err(|e| unreachable(e.into()))?;
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| unreachable(e.into()))?);

    // We speak first, being the side making contact.
    let mut shake = Handshake::initiator(key).map_err(|e| unreachable(anyhow::anyhow!(e)))?;
    let opening = shake.write().map_err(|e| unreachable(anyhow::anyhow!(e)))?;
    lan::write_frame(&mut writer, &opening).map_err(|e| unreachable(e.into()))?;

    let answer = lan::read_frame(&mut reader)
        .map_err(|e| unreachable(e.into()))?
        // A host that drops the connection without answering is what a wrong key
        // looks like from here — there is nothing it could send back that would
        // not tell an attacker something — and also what a host shutting down
        // looks like. The caller decides which, because only the caller knows
        // whether this key has worked before.
        .ok_or(JoinFailure::Vanished)?;
    shake.read(&answer).map_err(JoinFailure::Refused)?;
    let cipher = shake
        .into_session()
        .map_err(|e| unreachable(anyhow::anyhow!(e)))?;

    let mut sending = Counter::default();
    let mut receiving = Counter::default();

    lan::send_sealed(
        &mut writer,
        &cipher,
        &mut sending,
        &Request::Join {
            name: name.to_string(),
            audio_port,
            protocol: protocol::VERSION,
        },
    )
    .map_err(|e| unreachable(e.into()))?;

    match lan::read_sealed::<Response, _>(&mut reader, &cipher, &mut receiving)
        .map_err(|e| unreachable(e.into()))?
    {
        Some(Response::Joined {
            session,
            sample_rate,
            channels,
            frames_per_packet,
            room,
        }) => Ok((
            Link {
                stream,
                sending,
                receiving,
            },
            cipher,
            Joined {
                room,
                sample_rate,
                channels: channels as u16,
                frames_per_packet: frames_per_packet as usize,
                session,
            },
        )),
        Some(Response::Refused { reason }) => Err(JoinFailure::Refused(reason)),
        Some(other) => Err(JoinFailure::Unreachable(anyhow::anyhow!(
            "the host answered with {other:?} instead of a welcome"
        ))),
        None => Err(JoinFailure::Unreachable(anyhow::anyhow!(
            "the host closed the connection without answering"
        ))),
    }
}

/* ---------------------------------------------------------------- audio -- */

fn spawn_audio(
    shared: Arc<Shared>,
    socket: UdpSocket,
    mut prod: HeapProd<f32>,
    channels: usize,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut datagram = vec![0u8; MAX_PACKET];
        let mut samples: Vec<f32> = Vec::new();
        let mut scratch: Vec<u8> = Vec::new();
        let mut silence: Vec<f32> = Vec::new();

        while shared.running.load(Ordering::Relaxed) {
            match socket.recv_from(&mut datagram) {
                Ok((len, from)) => {
                    // Audio from off the local network is not ours, whatever
                    // it claims.
                    if !lan::is_lan(from.ip()) {
                        continue;
                    }
                    let Some(cipher) = shared.cipher.lock().unwrap().clone() else {
                        // Only a remote room leaves this empty, and a remote
                        // room never starts this thread.
                        continue;
                    };
                    feed(
                        &shared,
                        &cipher,
                        &datagram[..len],
                        &mut scratch,
                        &mut samples,
                    );
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    // Nothing arrived this quarter-second. Fall through and
                    // drain whatever is buffered, so a pause plays out rather
                    // than stopping dead.
                }
                Err(_) => continue,
            }

            drain(&shared, &mut prod, &mut silence, channels);
        }
    })
}

/// Decrypt one packet and let the jitter buffer place it.
///
/// Shared between the two carriages, because by the time a packet reaches
/// here it is the same packet wherever it came from. Returns whether it was
/// genuine — which, on a punched socket, is the only proof of life audio can
/// offer.
fn feed(
    shared: &Shared,
    cipher: &Session,
    buf: &[u8],
    scratch: &mut Vec<u8>,
    samples: &mut Vec<f32>,
) -> bool {
    let Ok(header) = protocol::decode_header(buf) else {
        // A malformed packet is dropped, silently and cheaply: logging every
        // one would be its own denial of service.
        return false;
    };
    // Decrypt before anything else looks at it. A packet from somebody
    // without the room key fails here, which is why audio from a stranger can
    // never reach a speaker even if it guesses the port and the session.
    if protocol::decode_sealed(buf, &header, cipher, scratch, samples).is_err() {
        return false;
    }
    shared.packets.fetch_add(1, Ordering::Relaxed);
    shared.bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);

    if let Some(buffer) = shared.buffer.lock().unwrap().as_mut() {
        buffer.push(header.session, header.seq, samples);
    }
    true
}

/// Move everything ready into the output's ring buffer. Gaps become silence,
/// which is what a hole in a stream should sound like.
fn drain(shared: &Shared, prod: &mut HeapProd<f32>, silence: &mut Vec<f32>, channels: usize) {
    let mut buffer = shared.buffer.lock().unwrap();
    let Some(buffer) = buffer.as_mut() else {
        return;
    };
    while prod.vacant_len() >= buffer.gap_frames() * channels {
        match buffer.pop() {
            Some(frames) => {
                prod.push_slice(&frames);
            }
            None if buffer.ready() => {
                // A packet that never came. One packet of silence keeps the
                // output's clock honest.
                let want = buffer.gap_frames() * channels;
                if silence.len() != want {
                    *silence = vec![0.0; want];
                }
                prod.push_slice(silence);
            }
            None => break, // priming, or nothing left to give
        }
    }
}

/* -------------------------------------------------------------- control -- */

fn spawn_control(
    shared: Arc<Shared>,
    addr: SocketAddr,
    key: RoomKey,
    name: String,
    first: Link,
    first_joined: Joined,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut live = Some(first);
        let mut joined = first_joined;
        // Backoff, so a host that is off does not get hammered.
        let mut wait = Duration::from_millis(500);

        while shared.running.load(Ordering::Relaxed) {
            let Some(link) = live.take() else {
                // Reconnect.
                *shared.state.lock().unwrap() = Connection::Reconnecting("lost the host".into());
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_secs(8));
                if !shared.running.load(Ordering::Relaxed) {
                    break;
                }
                let port = shared.audio_port.load(Ordering::Relaxed) as u16;
                match handshake(addr, &key, &name, port) {
                    Err(JoinFailure::Refused(reason)) => {
                        // The host said no. Asking again every second would be
                        // rude and pointless.
                        *shared.state.lock().unwrap() = Connection::Stopped(reason);
                        return;
                    }
                    // Silence, from a host whose key we have already used. That
                    // is a host on its way down, not a key that has gone wrong,
                    // and giving up on it here is how a receiver used to stay
                    // stopped for ever because its host restarted at an awkward
                    // moment.
                    Err(JoinFailure::Vanished) => {
                        *shared.state.lock().unwrap() =
                            Connection::Reconnecting("the host went quiet".into());
                    }
                    Ok((relinked, cipher, j)) => {
                        // A fresh connection means a fresh handshake and fresh
                        // keys, so the cipher is replaced along with the
                        // buffer — audio sealed under the old session must not
                        // be readable under the new one, and is not.
                        *shared.cipher.lock().unwrap() = Some(Arc::new(cipher));
                        *shared.buffer.lock().unwrap() = Some(new_buffer(&j));
                        *shared.room.lock().unwrap() = j.room.clone();
                        *shared.state.lock().unwrap() = Connection::Playing;
                        shared.reconnects.fetch_add(1, Ordering::Relaxed);
                        wait = Duration::from_millis(500);
                        joined = j;
                        live = Some(relinked);
                    }
                    Err(e) => {
                        *shared.state.lock().unwrap() = Connection::Reconnecting(format!("{e}"));
                    }
                }
                continue;
            };

            // Report once a second until something goes wrong.
            match hold(&shared, link, &joined) {
                HoldEnd::Closed(reason) => {
                    *shared.state.lock().unwrap() = Connection::Stopped(reason);
                    return;
                }
                // Say why while trying again: "the host closed the room" and
                // "lost the host" look the same on screen otherwise, and one
                // of them is somebody pressing a button.
                HoldEnd::Dropped(why) => {
                    *shared.state.lock().unwrap() = Connection::Reconnecting(why);
                    live = None;
                }
            }
        }
        *shared.state.lock().unwrap() = Connection::Stopped("left the room".into());
    })
}

enum HoldEnd {
    /// This receiver was turned away for good. Do not reconnect: it would only
    /// be turned away again, and the host holds it out for a while precisely so
    /// that it is.
    Closed(String),
    /// The room is not there. Try again, and say why while trying.
    ///
    /// A room that closed and a connection that failed are the same thing here,
    /// deliberately. A host on its way down cannot guarantee that its goodbye
    /// arrives — it is one packet, sent while everything is being torn down —
    /// so treating it differently from silence would make the outcome depend on
    /// whether that packet landed. It did land sometimes and not others, and
    /// the same restart would either reconnect or stop for ever accordingly.
    ///
    /// Removal can afford to be terminal because it does not rely on the
    /// message: the host refuses the rejoin as well, so a lost goodbye still
    /// ends the same way.
    Dropped(String),
}

fn hold(shared: &Arc<Shared>, link: Link, joined: &Joined) -> HoldEnd {
    let Link {
        stream,
        mut sending,
        mut receiving,
    } = link;
    let Some(cipher) = shared.cipher.lock().unwrap().clone() else {
        // Only a remote room leaves this empty, and a remote room never
        // calls this.
        return HoldEnd::Dropped(LOST_THE_HOST.into());
    };
    let Ok(mut writer) = stream.try_clone() else {
        return HoldEnd::Dropped(LOST_THE_HOST.into());
    };
    let Ok(cloned) = stream.try_clone() else {
        return HoldEnd::Dropped(LOST_THE_HOST.into());
    };
    let mut reader = BufReader::new(cloned);
    let mut last = Instant::now();

    loop {
        if !shared.running.load(Ordering::Relaxed) {
            let _ = lan::send_sealed(&mut writer, &cipher, &mut sending, &Request::Leave);
            return HoldEnd::Closed("left the room".into());
        }

        if last.elapsed() >= Duration::from_secs(1) {
            last = Instant::now();
            let (buffered_ms, stats) = match &*shared.buffer.lock().unwrap() {
                Some(b) => (b.buffered_ms(), b.stats()),
                None => (0, crate::jitter::Stats::default()),
            };
            let report = ReceiverReport {
                buffered_ms,
                lost: stats.lost,
                late: stats.late,
                underruns: shared.underruns.load(Ordering::Relaxed),
            };
            if lan::send_sealed(&mut writer, &cipher, &mut sending, &Request::Report(report))
                .is_err()
            {
                return HoldEnd::Dropped(LOST_THE_HOST.into());
            }
            match lan::read_sealed::<Response, _>(&mut reader, &cipher, &mut receiving) {
                Ok(Some(Response::Ack)) => {
                    *shared.state.lock().unwrap() = Connection::Playing;
                }
                Ok(Some(Response::Closed { reason, permanent })) => {
                    return if permanent {
                        HoldEnd::Closed(reason)
                    } else {
                        HoldEnd::Dropped(reason)
                    };
                }
                Ok(Some(_)) => {}
                Ok(None) => return HoldEnd::Dropped(LOST_THE_HOST.into()),
                Err(_) => return HoldEnd::Dropped(LOST_THE_HOST.into()),
            }
        }
        std::thread::sleep(Duration::from_millis(50));
        // Keeps the format in scope for future negotiation without warning.
        let _ = joined.sample_rate;
    }
}

/* --------------------------------------------------------------- remote -- */

/// How long one punching burst is given before settling for the relay.
///
/// Short on purpose: the probes only work while both sides are sending them,
/// and a receiver that keeps insisting on a direct path is a receiver that
/// never starts playing. The relay is a working room, not a failure.
const PUNCH_FOR: Duration = Duration::from_secs(4);

/// How often the remote worker looks up from the inbox to drain the jitter
/// buffer, send a report and notice it has been told to stop.
const REMOTE_POLL: Duration = Duration::from_millis(100);

/// Silence on both channels for this long means the connection is gone.
///
/// Generous next to the one-second report cadence, because a single lost
/// `Ack` must not tear down a working room — and audio counts as life too,
/// so a host that is streaming happily is never mistaken for a dead one.
const REMOTE_QUIET: Duration = Duration::from_secs(5);

/// Everything one live remote connection is made of.
///
/// The rendezvous is not named here because the [`wire::Link`] already holds
/// it: dropping the link is what says goodbye to the server and collects its
/// reader thread.
struct Remote {
    inbox: wire::Inbox,
    link: wire::Link,
    joined: Joined,
}

/// What the status line should call the path a connection settled on.
fn transport_label(link: &wire::Link) -> &'static str {
    if link.rendezvous().relaying() {
        "relayed"
    } else {
        "connected"
    }
}

/// Register, punch, shake hands and ask to join, all within `patience`.
///
/// The failure split is the same one [`handshake`] makes, and for the same
/// reason: a host that cannot be reached is worth another try, a host that
/// said no has decided.
fn connect_remote(
    server: SocketAddr,
    key: &RoomKey,
    name: &str,
    patience: Duration,
) -> std::result::Result<Remote, JoinFailure> {
    let unreachable = JoinFailure::Unreachable;
    let deadline = Instant::now() + patience;

    let socket = Arc::new(
        UdpSocket::bind(("0.0.0.0", 0))
            .context("opening the punched socket")
            .map_err(unreachable)?,
    );
    let private = nat::private_addresses(&socket, server);
    let (sink, inbox) = wire::inbox();
    let rendezvous = Arc::new(
        nat::Rendezvous::start(
            Arc::clone(&socket),
            nat::Membership {
                server,
                room: RoomId::of(key),
                role: Role::Guest,
                me: PeerId::generate().map_err(|e| unreachable(anyhow::anyhow!(e)))?,
                token: PunchToken::of(key),
                private,
            },
            sink,
        )
        .map_err(|e| unreachable(e.into()))?,
    );

    let peer = match rendezvous.wait_for_peer(patience) {
        Ok(Some(peer)) => peer,
        Ok(None) => {
            return Err(unreachable(anyhow::anyhow!(
                "no host has arrived at {server} for this room"
            )));
        }
        // A refusal from the server — a restarted one has forgotten the room,
        // say — is retryable here even though the server thinks otherwise:
        // the keepalive re-introduces us, and the host does the same.
        Err(why) => return Err(unreachable(anyhow::anyhow!(why))),
    };

    // Try for a direct path, but do not insist on one: `punch` asks the
    // server to relay before it gives up, and from then on `send_to_peer`
    // uses whichever path is on offer without the caller choosing.
    let burst = PUNCH_FOR.min(deadline.saturating_duration_since(Instant::now()));
    let _ = rendezvous.punch(&peer, burst);

    let left = deadline.saturating_duration_since(Instant::now());
    // A listener has exactly one peer, and it is the host.
    let session = wire::handshake_initiator(&rendezvous, &inbox, PeerId::HOST, key, left)
        .map_err(|e| unreachable(anyhow::anyhow!(e)))?;
    let link = wire::Link::new(rendezvous, PeerId::HOST, session);

    // Ask to join, and keep asking: the request is a datagram now, and
    // whoever awaits an answer repeats the question. The host recognises a
    // repeat from a peer it already admitted and answers again, which is
    // what makes the repetition — and a caller's second join — harmless.
    let join = Request::Join {
        name: name.to_string(),
        // Meaningless on this path — audio comes back down the same socket —
        // but the message travels to hosts that still have the field.
        audio_port: 0,
        protocol: protocol::VERSION,
    };
    loop {
        if Instant::now() >= deadline {
            return Err(unreachable(anyhow::anyhow!(
                "the host never answered the join"
            )));
        }
        link.send_control(&join)
            .map_err(|e| unreachable(anyhow::anyhow!(e)))?;

        let ask = Instant::now() + wire::RETRY_EVERY;
        loop {
            let left = ask.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            // Audio can already be arriving if an earlier acceptance was
            // lost on the way; it is not worth keeping under a session
            // number we have not been told yet, and the jitter buffer will
            // treat the little that is skipped as ordinary loss.
            let Some(wire::Incoming::Control { counter, body }) =
                inbox.recv_from(PeerId::HOST, left)
            else {
                continue;
            };
            let Ok(response) = link.open_control::<Response>(counter, &body) else {
                continue;
            };
            match response {
                Response::Joined {
                    session,
                    sample_rate,
                    channels,
                    frames_per_packet,
                    room,
                } => {
                    return Ok(Remote {
                        inbox,
                        link,
                        joined: Joined {
                            room,
                            sample_rate,
                            channels: channels as u16,
                            frames_per_packet: frames_per_packet as usize,
                            session,
                        },
                    });
                }
                Response::Refused { reason } => return Err(JoinFailure::Refused(reason)),
                _ => {}
            }
        }
    }
}

/// The remote counterpart of [`spawn_audio`] and [`spawn_control`] in one:
/// supervise the connection, reconnecting through the rendezvous with the
/// same backoff the LAN path uses.
fn spawn_remote(
    shared: Arc<Shared>,
    server: SocketAddr,
    key: RoomKey,
    name: String,
    patience: Duration,
    first: Remote,
    mut prod: HeapProd<f32>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // Fixed at the first join, as the LAN path fixes it: `prod` was sized
        // for this format, and a host that changes format mid-room is a host
        // that restarted, which is a rejoin anyway.
        let channels = first.joined.channels as usize;
        let mut live = Some(first);
        // Backoff, so a host that is off does not get hammered.
        let mut wait = Duration::from_millis(500);
        let mut scratch: Vec<u8> = Vec::new();
        let mut samples: Vec<f32> = Vec::new();
        let mut silence: Vec<f32> = Vec::new();

        while shared.running.load(Ordering::Relaxed) {
            let Some(remote) = live.take() else {
                // Reconnect: the same dance as joining, from the top —
                // re-register with the server, punch, shake hands, ask again.
                *shared.state.lock().unwrap() = Connection::Reconnecting("lost the host".into());
                *shared.transport.lock().unwrap() = "reconnecting".into();
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_secs(8));
                if !shared.running.load(Ordering::Relaxed) {
                    break;
                }
                *shared.transport.lock().unwrap() = "punching".into();
                match connect_remote(server, &key, &name, patience) {
                    Err(JoinFailure::Refused(reason)) => {
                        // The host said no. Asking again every second would be
                        // rude and pointless.
                        *shared.state.lock().unwrap() = Connection::Stopped(reason);
                        return;
                    }
                    Ok(remote) => {
                        // A fresh connection means a fresh handshake, fresh
                        // keys and a fresh session number, so the buffer is
                        // replaced rather than reconciled — audio sealed
                        // under the old session must not be readable under
                        // the new one, and is not.
                        *shared.buffer.lock().unwrap() = Some(new_buffer(&remote.joined));
                        *shared.room.lock().unwrap() = remote.joined.room.clone();
                        *shared.state.lock().unwrap() = Connection::Playing;
                        *shared.transport.lock().unwrap() = transport_label(&remote.link).into();
                        shared.reconnects.fetch_add(1, Ordering::Relaxed);
                        wait = Duration::from_millis(500);
                        live = Some(remote);
                    }
                    Err(e) => {
                        *shared.state.lock().unwrap() = Connection::Reconnecting(format!("{e}"));
                    }
                }
                continue;
            };

            match hold_remote(
                &shared,
                remote,
                &mut prod,
                channels,
                &mut scratch,
                &mut samples,
                &mut silence,
            ) {
                HoldEnd::Closed(reason) => {
                    *shared.state.lock().unwrap() = Connection::Stopped(reason);
                    return;
                }
                HoldEnd::Dropped(why) => {
                    *shared.state.lock().unwrap() = Connection::Reconnecting(why);
                    live = None;
                }
            }
        }
        *shared.state.lock().unwrap() = Connection::Stopped("left the room".into());
    })
}

/// Hold one remote connection open until it ends, one way or the other.
///
/// One loop does what the LAN path spreads over two threads, because there is
/// only one stream of arrivals to block on: take whatever the inbox has,
/// drain the jitter buffer, and once a second say how playback is going.
#[allow(clippy::too_many_arguments)]
fn hold_remote(
    shared: &Shared,
    remote: Remote,
    prod: &mut HeapProd<f32>,
    channels: usize,
    scratch: &mut Vec<u8>,
    samples: &mut Vec<f32>,
    silence: &mut Vec<f32>,
) -> HoldEnd {
    let Remote { inbox, link, .. } = remote;
    let mut last_report = Instant::now();
    let mut last_heard = Instant::now();

    loop {
        if !shared.running.load(Ordering::Relaxed) {
            // Best effort, like any datagram: a leave that is lost costs the
            // host a few seconds of noticing on its own.
            let _ = link.send_control(&Request::Leave);
            return HoldEnd::Closed("left the room".into());
        }

        match inbox.recv_from(PeerId::HOST, REMOTE_POLL) {
            Some(wire::Incoming::Audio(packet)) => {
                // Bounded exactly as the LAN socket's read buffer bounds it,
                // so an oversized datagram cannot make `feed` grow anything.
                if packet.len() <= MAX_PACKET
                    && feed(shared, link.session(), &packet, scratch, samples)
                {
                    last_heard = Instant::now();
                }
            }
            Some(wire::Incoming::Control { counter, body }) => {
                if let Ok(response) = link.open_control::<Response>(counter, &body) {
                    last_heard = Instant::now();
                    match response {
                        Response::Ack => {
                            *shared.state.lock().unwrap() = Connection::Playing;
                        }
                        Response::Closed { reason, permanent } => {
                            return if permanent {
                                HoldEnd::Closed(reason)
                            } else {
                                HoldEnd::Dropped(reason)
                            };
                        }
                        // A repeated welcome is the host answering a join it
                        // has already answered — a straggler, or the echo of
                        // a caller's earlier join. Nothing in it is news.
                        _ => {}
                    }
                }
            }
            // A handshake this late is a straggler from before the session
            // settled, and quiet is just an empty tenth of a second.
            Some(wire::Incoming::Handshake(_)) | None => {}
        }

        drain(shared, prod, silence, channels);

        if last_report.elapsed() >= Duration::from_secs(1) {
            last_report = Instant::now();
            let (buffered_ms, stats) = match &*shared.buffer.lock().unwrap() {
                Some(b) => (b.buffered_ms(), b.stats()),
                None => (0, crate::jitter::Stats::default()),
            };
            let report = ReceiverReport {
                buffered_ms,
                lost: stats.lost,
                late: stats.late,
                underruns: shared.underruns.load(Ordering::Relaxed),
            };
            // A lost report is not worth ending a connection over; going
            // quiet is what `REMOTE_QUIET` is watching for.
            let _ = link.send_control(&Request::Report(report));
        }

        if last_heard.elapsed() >= REMOTE_QUIET {
            return HoldEnd::Dropped(LOST_THE_HOST.into());
        }
    }
}
