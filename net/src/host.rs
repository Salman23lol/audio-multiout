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

use std::collections::HashMap;
use std::io::BufReader;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use ringbuf::HeapCons;
use ringbuf::traits::{Consumer, Observer};

use crate::lan::{self, CONTROL_TIMEOUT, DISCOVERY_PORT};
use crate::protocol::{
    self, Advert, AudioHeader, Format, MAX_PACKET, ReceiverReport, Request, Response,
};

/// What the room is and how it sounds.
#[derive(Clone, Debug)]
pub struct RoomConfig {
    /// Shown to anyone browsing the network.
    pub room: String,
    /// Required to join. Empty means an open room.
    pub code: String,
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
    pub locked: bool,
    pub receivers: Vec<ReceiverStatus>,
    /// Packets sent since the room opened.
    pub packets_sent: u64,
    /// Bytes put on the wire since the room opened.
    pub bytes_sent: u64,
    /// Times the audio thread found nothing to send. Ordinary when nothing is
    /// playing; persistent while audio plays means the engine is not feeding us.
    pub starved: u64,
}

/// A receiver the host is sending to.
struct Peer {
    id: u64,
    name: String,
    audio: SocketAddr,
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
    threads: Vec<std::thread::JoinHandle<()>>,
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
            packets: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            starved: AtomicU64::new(0),
            control_port: AtomicU32::new(port as u32),
        });

        let mut threads = Vec::new();
        threads.push(spawn_control(shared.clone(), listener));
        threads.push(spawn_audio(shared.clone(), audio, cons));
        if shared.cfg.advertise {
            threads.push(spawn_advert(shared.clone()));
        }

        Ok(Self { shared, threads })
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
                address: p.audio.ip().to_string(),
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
            locked: !self.shared.cfg.code.trim().is_empty(),
            receivers,
            packets_sent: self.shared.packets.load(Ordering::Relaxed),
            bytes_sent: self.shared.bytes.load(Ordering::Relaxed),
            starved: self.shared.starved.load(Ordering::Relaxed),
        }
    }

    /// Remove one receiver, and keep it removed.
    pub fn remove(&self, id: u64) -> bool {
        let mut peers = self.shared.peers.lock().unwrap();
        match peers.get_mut(&id) {
            Some(p) => {
                p.evicted = true;
                self.shared
                    .evicted
                    .lock()
                    .unwrap()
                    .insert(p.audio.ip(), Instant::now());
                true
            }
            None => false,
        }
    }

    pub fn close(self) {
        drop(self);
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Relaxed);
        // Unblock the accept loop by connecting to it once.
        let port = self.shared.control_port.load(Ordering::Relaxed) as u16;
        let _ = TcpStream::connect(("127.0.0.1", port));
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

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
    let mut writer = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);

    // First message must be a join.
    let first: Option<Request> = lan::read_json(&mut reader).ok().flatten();
    let Some(Request::Join {
        code,
        name,
        audio_port,
        protocol: version,
    }) = first
    else {
        let _ = lan::send_json(
            &mut writer,
            &Response::Refused {
                reason: "expected a join".into(),
            },
        );
        return;
    };

    if version != protocol::VERSION {
        let _ = lan::send_json(
            &mut writer,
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
            let _ = lan::send_json(
                &mut writer,
                &Response::Refused {
                    reason: "removed by the host".into(),
                },
            );
            return;
        }
    }

    if !lan::code_matches(&shared.cfg.code, &code) {
        // Deliberately vague: a wrong code should not say how wrong.
        let _ = lan::send_json(
            &mut writer,
            &Response::Refused {
                reason: "wrong room code".into(),
            },
        );
        return;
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
                audio: audio_addr,
                session,
                joined: Instant::now(),
                last_seen: Instant::now(),
                report: ReceiverReport::default(),
                evicted: false,
            },
        );
    }

    let accepted = lan::send_json(
        &mut writer,
        &Response::Joined {
            session,
            sample_rate: shared.cfg.sample_rate,
            channels: shared.cfg.channels as u8,
            frames_per_packet: shared.cfg.frames_per_packet as u16,
            room: shared.cfg.room.clone(),
        },
    );
    if accepted.is_err() {
        shared.peers.lock().unwrap().remove(&id);
        return;
    }

    // Reports until it leaves, the host closes, or it goes quiet.
    loop {
        if !shared.running.load(Ordering::Relaxed) {
            let _ = lan::send_json(
                &mut writer,
                &Response::Closed {
                    reason: "the host closed the room".into(),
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
            let _ = lan::send_json(
                &mut writer,
                &Response::Closed {
                    reason: "removed by the host".into(),
                },
            );
            break;
        }

        match lan::read_json::<Request, _>(&mut reader) {
            Ok(Some(Request::Report(report))) => {
                if let Some(p) = shared.peers.lock().unwrap().get_mut(&id) {
                    p.report = report;
                    p.last_seen = Instant::now();
                }
                if lan::send_json(&mut writer, &Response::Ack).is_err() {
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

/* ---------------------------------------------------------------- audio -- */

fn spawn_audio(
    shared: Arc<Shared>,
    socket: UdpSocket,
    mut cons: HeapCons<f32>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let channels = shared.cfg.channels as usize;
        let per_packet = shared.cfg.frames_per_packet * channels;
        let mut samples = vec![0.0f32; per_packet];
        let mut packet = vec![0u8; MAX_PACKET];
        let mut seq: u32 = 0;
        let started = Instant::now();

        // Addresses are copied out under the lock and sent to outside it: a
        // send must never happen while holding a lock the control threads want.
        let mut targets: Vec<(SocketAddr, u64)> = Vec::new();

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
                targets.extend(peers.values().map(|p| (p.audio, p.session)));
            }

            let stamp_us = started.elapsed().as_micros() as u64;
            for (addr, session) in &targets {
                let header = AudioHeader {
                    format: Format::PcmS16Le,
                    channels: shared.cfg.channels as u8,
                    sample_rate: shared.cfg.sample_rate,
                    session: *session,
                    seq,
                    stamp_us,
                    frames: shared.cfg.frames_per_packet as u16,
                };
                let len = protocol::encode(&mut packet, &header, &samples);
                // Non-blocking: a receiver whose buffer is full loses this
                // packet rather than holding up everybody else's audio.
                match socket.send_to(&packet[..len], addr) {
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
                receivers: shared.peers.lock().unwrap().len() as u32,
                // The code itself is never broadcast; only whether one is needed.
                locked: !shared.cfg.code.trim().is_empty(),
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
