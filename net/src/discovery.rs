//! Finding rooms without typing an address.
//!
//! Hosts broadcast a short description of themselves once a second; this
//! listens for those and keeps a list of what has been heard recently. A room
//! that stops advertising disappears from the list a few seconds later, which
//! is what makes a host that was closed or unplugged stop being offered.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::lan::{self, DISCOVERY_PORT};
use crate::protocol::{ADVERT_MAGIC, Advert};

/// A room somebody is hosting nearby.
#[derive(Clone, Debug)]
pub struct Found {
    pub room: String,
    /// Where to connect: address and control port.
    pub address: String,
    pub sample_rate: u32,
    pub channels: u8,
    pub receivers: u32,
    /// Seconds since it was last heard from.
    pub age_secs: u64,
}

/// A room stops being offered once it has been quiet this long — three missed
/// adverts, so one dropped broadcast does not make a room flicker.
const FORGET_AFTER: Duration = Duration::from_secs(4);

struct Shared {
    running: AtomicBool,
    rooms: Mutex<HashMap<String, (Advert, Instant)>>,
}

/// Listens for rooms for as long as it is kept.
pub struct Discovery {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Discovery {
    pub fn start() -> Result<Self> {
        // SO_REUSEADDR so several listeners on one PC (two apps, or the app
        // and a test) can all hear broadcasts instead of the second failing.
        //
        // Windows refuses even a SO_REUSEADDR wildcard bind when an older
        // program holds 0.0.0.0:45777 without it, but still allows binding the
        // port on each specific interface address — which receives that
        // interface's broadcasts. So: wildcard first, per-interface fallback
        // (re-listed every ~10 s so new adapters are picked up).
        let wildcard = bind_shared(Ipv4Addr::UNSPECIFIED).ok();
        let per_iface = wildcard.is_none();
        let mut sockets: Vec<(Ipv4Addr, UdpSocket)> = match wildcard {
            Some(s) => vec![(Ipv4Addr::UNSPECIFIED, s)],
            None => bind_each(&[]),
        };
        if sockets.is_empty() {
            anyhow::bail!("another program is already listening for rooms");
        }

        let shared = Arc::new(Shared {
            running: AtomicBool::new(true),
            rooms: Mutex::new(HashMap::new()),
        });

        let worker = shared.clone();
        let thread = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let mut listed = Instant::now();
            let mut i = 0usize;
            while worker.running.load(Ordering::Relaxed) {
                if per_iface && listed.elapsed() > Duration::from_secs(10) {
                    listed = Instant::now();
                    let have: Vec<Ipv4Addr> = sockets.iter().map(|s| s.0).collect();
                    let current: Vec<Ipv4Addr> = crate::ifaces::list().iter().map(|i| i.ip).collect();
                    sockets.retain(|s| current.contains(&s.0));
                    sockets.extend(bind_each(&have));
                }
                if sockets.is_empty() {
                    std::thread::sleep(Duration::from_millis(400));
                    continue;
                }
                i = (i + 1) % sockets.len();
                let Ok((len, from)) = sockets[i].1.recv_from(&mut buf) else {
                    continue;
                };
                // Broadcast is a shared channel: anything can land here.
                if !lan::is_lan(from.ip()) {
                    continue;
                }
                let Ok(advert) = serde_json::from_slice::<Advert>(&buf[..len]) else {
                    continue;
                };
                if advert.magic != ADVERT_MAGIC {
                    continue;
                }
                let key = format!("{}:{}", from.ip(), advert.control_port);
                worker
                    .rooms
                    .lock()
                    .unwrap()
                    .insert(key, (advert, Instant::now()));
            }
        });

        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Rooms heard from recently, most recently heard first.
    pub fn rooms(&self) -> Vec<Found> {
        let mut rooms = self.shared.rooms.lock().unwrap();
        rooms.retain(|_, (_, at)| at.elapsed() < FORGET_AFTER);

        let mut out: Vec<Found> = rooms
            .iter()
            .map(|(addr, (a, at))| Found {
                room: a.room.clone(),
                address: addr.clone(),
                sample_rate: a.sample_rate,
                channels: a.channels,
                receivers: a.receivers,
                age_secs: at.elapsed().as_secs(),
            })
            .collect();
        out.sort_by(|a, b| a.room.cmp(&b.room).then(a.address.cmp(&b.address)));
        out
    }

    /// Hide a room hosted by this very machine, so a host does not offer to
    /// join itself.
    pub fn rooms_excluding(&self, own_ports: &[u16], own_ips: &[IpAddr]) -> Vec<Found> {
        self.rooms()
            .into_iter()
            .filter(|f| {
                let Some((ip, port)) = f.address.rsplit_once(':') else {
                    return true;
                };
                let port: u16 = port.parse().unwrap_or(0);
                let ip: Option<IpAddr> = ip.parse().ok();
                !(own_ports.contains(&port) && ip.is_some_and(|i| own_ips.contains(&i)))
            })
            .collect()
    }
}

/// Bind the discovery port on `ip`, shareable with other listeners.
fn bind_shared(ip: Ipv4Addr) -> std::io::Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    let _ = s.set_broadcast(true);
    s.bind(&std::net::SocketAddr::from((ip, DISCOVERY_PORT)).into())?;
    let s = UdpSocket::from(s);
    // Short, since a fallback listener takes turns over several sockets.
    s.set_read_timeout(Some(Duration::from_millis(100)))?;
    Ok(s)
}

/// One listener per local interface not already in `skip`.
fn bind_each(skip: &[Ipv4Addr]) -> Vec<(Ipv4Addr, UdpSocket)> {
    crate::ifaces::list()
        .into_iter()
        .filter(|i| !skip.contains(&i.ip))
        .filter_map(|i| bind_shared(i.ip).ok().map(|s| (i.ip, s)))
        .collect()
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
