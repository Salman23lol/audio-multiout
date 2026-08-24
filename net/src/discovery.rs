//! Finding rooms without typing an address.
//!
//! Hosts broadcast a short description of themselves once a second; this
//! listens for those and keeps a list of what has been heard recently. A room
//! that stops advertising disappears from the list a few seconds later, which
//! is what makes a host that was closed or unplugged stop being offered.

use std::collections::HashMap;
use std::net::{IpAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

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
    pub locked: bool,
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
        let socket = UdpSocket::bind(("0.0.0.0", DISCOVERY_PORT))
            .context("another program is already listening for rooms")?;
        socket
            .set_read_timeout(Some(Duration::from_millis(400)))
            .context("setting a discovery timeout")?;

        let shared = Arc::new(Shared {
            running: AtomicBool::new(true),
            rooms: Mutex::new(HashMap::new()),
        });

        let worker = shared.clone();
        let thread = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while worker.running.load(Ordering::Relaxed) {
                let Ok((len, from)) = socket.recv_from(&mut buf) else {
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
                locked: a.locked,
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

impl Drop for Discovery {
    fn drop(&mut self) {
        self.shared.running.store(false, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
