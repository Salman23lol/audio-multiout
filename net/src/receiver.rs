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
use crate::protocol::{self, MAX_PACKET, ReceiverReport, Request, Response};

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
/// The cap is what keeps a struggling receiver from drifting further and
/// further behind.
pub const TARGET_BUFFER_MS: u32 = 60;
pub const MAX_BUFFER_MS: u32 = 400;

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
}

struct Shared {
    running: AtomicBool,
    /// Decrypts this room's audio. Replaced on every rejoin, because a fresh
    /// connection means a fresh handshake and fresh keys.
    cipher: Mutex<Arc<Session>>,
    /// The session the audio thread will accept. Replaced on every rejoin.
    buffer: Mutex<Option<JitterBuffer>>,
    state: Mutex<Connection>,
    room: Mutex<String>,
    host: String,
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
        cipher: Mutex::new(Arc::new(cipher)),
        buffer: Mutex::new(Some(new_buffer(&joined))),
        state: Mutex::new(Connection::Playing),
        room: Mutex::new(joined.room.clone()),
        host: addr.to_string(),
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
        }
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
}

impl std::fmt::Display for JoinFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(e) => write!(f, "{e:#}"),
            Self::Refused(reason) => write!(f, "{reason}"),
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
        .ok_or_else(|| {
            // A host that drops the connection without answering is what a
            // wrong key looks like from here: there is nothing to send back
            // that would not tell an attacker something.
            JoinFailure::Refused("wrong room key, or that is not a room".into())
        })?;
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
                    let buf = &datagram[..len];
                    let Ok(header) = protocol::decode_header(buf) else {
                        // A malformed packet is dropped, silently and cheaply:
                        // logging every one would be its own denial of service.
                        continue;
                    };
                    // Decrypt before anything else looks at it. A packet from
                    // somebody without the room key fails here, which is why
                    // audio from a stranger can never reach a speaker even if
                    // it guesses the port and the session.
                    let cipher = shared.cipher.lock().unwrap().clone();
                    if protocol::decode_sealed(buf, &header, &cipher, &mut scratch, &mut samples)
                        .is_err()
                    {
                        continue;
                    }
                    shared.packets.fetch_add(1, Ordering::Relaxed);
                    shared.bytes.fetch_add(len as u64, Ordering::Relaxed);

                    if let Some(buffer) = shared.buffer.lock().unwrap().as_mut() {
                        buffer.push(header.session, header.seq, &samples);
                    }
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

            // Move everything ready into the output's ring buffer. Gaps become
            // silence, which is what a hole in a stream should sound like.
            let mut buffer = shared.buffer.lock().unwrap();
            let Some(buffer) = buffer.as_mut() else {
                continue;
            };
            while prod.vacant_len() >= buffer.gap_frames() * channels {
                match buffer.pop() {
                    Some(frames) => {
                        prod.push_slice(&frames);
                    }
                    None if buffer.ready() => {
                        // A packet that never came. One packet of silence
                        // keeps the output's clock honest.
                        let want = buffer.gap_frames() * channels;
                        if silence.len() != want {
                            silence = vec![0.0; want];
                        }
                        prod.push_slice(&silence);
                    }
                    None => break, // priming, or nothing left to give
                }
            }
        }
    })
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
                    Ok((relinked, cipher, j)) => {
                        // A fresh connection means a fresh handshake and fresh
                        // keys, so the cipher is replaced along with the
                        // buffer — audio sealed under the old session must not
                        // be readable under the new one, and is not.
                        *shared.cipher.lock().unwrap() = Arc::new(cipher);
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
                HoldEnd::Dropped => {
                    live = None;
                }
            }
        }
        *shared.state.lock().unwrap() = Connection::Stopped("left the room".into());
    })
}

enum HoldEnd {
    /// The host said the room is over. Do not reconnect.
    Closed(String),
    /// The connection failed. Try again.
    Dropped,
}

fn hold(shared: &Arc<Shared>, link: Link, joined: &Joined) -> HoldEnd {
    let Link {
        stream,
        mut sending,
        mut receiving,
    } = link;
    let cipher = shared.cipher.lock().unwrap().clone();
    let Ok(mut writer) = stream.try_clone() else {
        return HoldEnd::Dropped;
    };
    let Ok(cloned) = stream.try_clone() else {
        return HoldEnd::Dropped;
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
                return HoldEnd::Dropped;
            }
            match lan::read_sealed::<Response, _>(&mut reader, &cipher, &mut receiving) {
                Ok(Some(Response::Ack)) => {
                    *shared.state.lock().unwrap() = Connection::Playing;
                }
                Ok(Some(Response::Closed { reason })) => return HoldEnd::Closed(reason),
                Ok(Some(_)) => {}
                Ok(None) => return HoldEnd::Dropped,
                Err(_) => return HoldEnd::Dropped,
            }
        }
        std::thread::sleep(Duration::from_millis(50));
        // Keeps the format in scope for future negotiation without warning.
        let _ = joined.sample_rate;
    }
}
