//! Network Rooms: share this PC's sound with others on the network (or over
//! the internet through Tailscale), join a room someone else is hosting, and a
//! soundboard that plays into every open room.
//!
//! Hosting captures what the default output is playing (loopback) once, mixes
//! the soundboard in, and fans the result out to up to five multiout-net
//! Rooms, each with its own name, key, type and controls.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod connector;

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use chill_addon_sdk::{Env, Value, json, param, serve};
use multiout_engine::Playback;
use multiout_net::{Discovery, Listener, Room, RoomConfig, RoomKey, protocol};
use ringbuf::traits::{Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

const RATE: u32 = 48_000;
const CH: u16 = 2;
/// Hard cap on rooms hosted at once.
const MAX_ROOMS: usize = 5;
/// The port a room's control channel uses when nothing else is said.
const DEFAULT_CONTROL_PORT: u16 = multiout_net::lan::DEFAULT_CONTROL_PORT;
/// No console window for helper processes.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Soundboard clips waiting to be mixed into the rooms, as 48 kHz stereo.
type Clips = Arc<Mutex<Vec<(Vec<f32>, usize)>>>;

fn hidden(exe: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut c = std::process::Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

// ---------- Tailscale ----------

/// Tailscale hands out addresses from the CGNAT range 100.64.0.0/10.
fn is_tailscale_ip(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (o[1] & 0xC0) == 64
}

/// First Tailscale-range IPv4 in some text (output of `tailscale ip -4` or
/// `ipconfig`), preferring the block for the adapter named "Tailscale".
fn find_tailscale_ip(text: &str) -> Option<Ipv4Addr> {
    let scan = |t: &str| t.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter_map(|w| w.parse::<Ipv4Addr>().ok()).find(|ip| is_tailscale_ip(*ip));
    // ipconfig: adapter headers start at column 0, details are indented.
    let mut blocks: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if !line.starts_with(' ') && !line.trim().is_empty() { blocks.push((line.to_string(), String::new())); }
        else if let Some(b) = blocks.last_mut() { b.1.push_str(line); b.1.push('\n'); }
    }
    blocks.iter().find(|(h, _)| h.to_lowercase().contains("tailscale")).and_then(|(_, b)| scan(b)).or_else(|| scan(text))
}

fn tailscale_exe() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["ProgramFiles", "ProgramFiles(x86)"].iter()
        .filter_map(|v| std::env::var_os(v)).map(|p| PathBuf::from(p).join("Tailscale")).collect();
    if let Some(path) = std::env::var_os("PATH") { dirs.extend(std::env::split_paths(&path)); }
    dirs.into_iter().map(|d| d.join("tailscale.exe")).find(|p| p.is_file())
}

fn tailscale_ip() -> Option<Ipv4Addr> {
    if let Some(exe) = tailscale_exe() {
        if let Ok(o) = hidden(exe).args(["ip", "-4"]).output() {
            if let Some(ip) = find_tailscale_ip(&String::from_utf8_lossy(&o.stdout)) { return Some(ip) }
        }
    }
    let o = hidden("ipconfig").output().ok()?;
    find_tailscale_ip(&String::from_utf8_lossy(&o.stdout))
}

/// "KEY@host:port" (or "KEY@host", default control port) -> (address, key text).
fn parse_invite(text: &str) -> Result<(String, String), String> {
    let t = text.trim().trim_matches(|c: char| "\"'`<>".contains(c)).trim();
    let (key, host) = t.split_once('@').ok_or("an invite looks like KEY@100.x.y.z:port - this one has no \"@\"")?;
    let (key, host) = (key.trim(), host.trim());
    if key.is_empty() { return Err("the invite has no room key in front of the \"@\"".into()) }
    if host.is_empty() || host.contains(char::is_whitespace) || host.contains('@') { return Err(format!("\"{host}\" is not an address")) }
    RoomKey::parse(key)?;
    let addr = match host.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && !h.contains(':') => {
            p.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| format!("\"{p}\" is not a port"))?;
            host.to_string()
        }
        Some(_) if host.starts_with('[') && host.contains("]:") => host.to_string(),
        Some((h, _)) if h.is_empty() => return Err("the invite has no host before the port".into()),
        _ => format!("{host}:"),
    };
    Ok((addr, key.to_string()))
}

// ---------- capture fan-out ----------

/// One room's share of the capture.
struct Sink {
    id: u64,
    prod: HeapProd<f32>,
    muted: Arc<AtomicBool>,
}

/// Hand one block of captured audio to every room: muted rooms get silence of
/// the same length so their stream keeps time.
fn fan_out(block: &[f32], sinks: &mut [Sink], silence: &mut Vec<f32>) {
    if silence.len() < block.len() { silence.resize(block.len(), 0.0); }
    for s in sinks.iter_mut() {
        let src = if s.muted.load(Ordering::Relaxed) { &silence[..block.len()] } else { block };
        let _ = s.prod.push_slice(src);
    }
}

/// Mix pending clips into `out`, dropping the ones that have finished.
fn mix_clips(out: &mut [f32], clips: &mut Vec<(Vec<f32>, usize)>) {
    for (clip, at) in clips.iter_mut() {
        for (o, s) in out.iter_mut().zip(clip[*at..].iter()) { *o = (*o + s).clamp(-1.0, 1.0); }
        *at = (*at + out.len()).min(clip.len());
    }
    clips.retain(|(clip, at)| *at < clip.len());
}

/// The single loopback capture every room shares.
struct Capture {
    sinks: Arc<Mutex<Vec<Sink>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

impl Capture {
    fn start(clips: Clips) -> Result<Self, String> {
        let sinks: Arc<Mutex<Vec<Sink>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, sinks2) = (stop.clone(), sinks.clone());
        let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let thread = std::thread::Builder::new().name("room-capture".into()).spawn(move || {
            // The host is already capturing the output; ask it for a share of
            // that audio rather than fighting it for the device.
            let info = match chill_addon_sdk::ask_host("share_audio") {
                Ok(v) => v,
                Err(e) => { let _ = tx.send(Err(e)); return }
            };
            let port = info.get("port").and_then(Value::as_u64).unwrap_or(0) as u16;
            let mut sock = match std::net::TcpStream::connect(("127.0.0.1", port)) {
                Ok(s) => s,
                Err(e) => { let _ = tx.send(Err(format!("connecting to Audio Chill: {e}"))); return }
            };
            use std::io::Read;
            let mut hdr = [0u8; 6];
            if sock.read_exact(&mut hdr).is_err() { let _ = tx.send(Err("Audio Chill closed the share".into())); return }
            let src_rate = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
            let src_ch = u16::from_le_bytes([hdr[4], hdr[5]]).max(1) as usize;
            let _ = sock.set_read_timeout(Some(Duration::from_millis(50)));
            let _ = tx.send(Ok(()));
            let step = src_rate as f64 / RATE as f64;
            let mut pos = 0f64;
            let mut inb: Vec<f32> = Vec::new();
            let mut out: Vec<f32> = Vec::new();
            let mut silence: Vec<f32> = Vec::new();
            let mut raw = vec![0u8; 16384];
            let mut carry: Vec<u8> = Vec::new();
            while !s2.load(Ordering::Relaxed) {
                match sock.read(&mut raw) {
                    Ok(0) => break,
                    Ok(n) => {
                        carry.extend_from_slice(&raw[..n]);
                        let whole = carry.len() / 4 * 4;
                        for c in carry[..whole].chunks_exact(4) { inb.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]])); }
                        carry.drain(..whole);
                    }
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Err(_) => break,
                }
                let frames = inb.len() / src_ch;
                out.clear();
                while (pos as usize) < frames {
                    let i = pos as usize * src_ch;
                    let l = inb[i];
                    let r = if src_ch > 1 { inb[i + 1] } else { l };
                    out.push(l); out.push(r);
                    pos += step;
                }
                let used = (pos as usize).min(frames);
                inb.drain(..used * src_ch);
                pos -= used as f64;
                if let Ok(mut c) = clips.lock() { mix_clips(&mut out, &mut c); }
                if let Ok(mut s) = sinks2.lock() { fan_out(&out, &mut s, &mut silence); }
            }
        }).map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(())) => Ok(Capture { sinks, stop, thread: Some(thread) }),
            Ok(Err(e)) => { let _ = thread.join(); Err(e) }
            Err(_) => Err("the capture thread stopped".into()),
        }
    }

    /// A new ring buffer fed by this capture, for room `id`.
    fn attach(&self, id: u64, muted: Arc<AtomicBool>) -> HeapCons<f32> {
        let (prod, cons) = HeapRb::<f32>::new(RATE as usize * CH as usize).split();
        let mut s = self.sinks.lock().unwrap_or_else(|e| e.into_inner());
        s.retain(|x| x.id != id);
        s.push(Sink { id, prod, muted });
        cons
    }

    fn detach(&self, id: u64) {
        self.sinks.lock().unwrap_or_else(|e| e.into_inner()).retain(|x| x.id != id);
    }
}

// ---------- hosted rooms ----------

struct Hosted {
    id: u64,
    name: String,
    key_text: String,
    key: RoomKey,
    /// Shared over Tailscale (an invite with this PC's Tailscale address).
    internet: bool,
    muted: Arc<AtomicBool>,
    room: Room,
}

/// What survives a restart of the add-on, so invites keep working.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
struct Saved {
    name: String,
    key: String,
    #[serde(default)]
    internet: bool,
    #[serde(default)]
    muted: bool,
    #[serde(default)]
    port: u16,
}

fn saved_path(data: &std::path::Path) -> PathBuf { data.join("rooms-hosted.json") }

fn load_saved(path: &std::path::Path) -> Vec<Saved> {
    let mut v: Vec<Saved> = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    v.retain(|s| RoomKey::parse(&s.key).is_ok());
    v.truncate(MAX_ROOMS);
    v
}

fn write_saved(path: &std::path::Path, rooms: &[Saved]) -> Result<(), String> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(rooms).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn snapshot(rooms: &[Hosted]) -> Vec<Saved> {
    rooms.iter().map(|h| Saved { name: h.name.clone(), key: h.key_text.clone(), internet: h.internet, muted: h.muted.load(Ordering::Relaxed), port: h.room.control_port() }).collect()
}

/// Ports a room may take, in order (bind_control in multiout-net tries 20).
fn candidate_ports() -> impl Iterator<Item = u16> { DEFAULT_CONTROL_PORT..DEFAULT_CONTROL_PORT + 20 }

fn is_refused(e: &str) -> bool { let l = e.to_lowercase(); l.contains("10061") || l.contains("refused") }

/// Turn a join error into something a person can act on.
fn friendly_join_error(e: &str) -> String {
    let l = e.to_lowercase();
    if is_refused(e) { "That room isn't open right now. Ask the host to open it in Audio Chill, then try again.".into() }
    else if l.contains("10060") || l.contains("timed out") || l.contains("timeout") || l.contains("10065") || l.contains("unreachable") {
        "Couldn't reach that PC. The host must share their PC with you from their internet-access account page (Share…), and you must accept that link. Also check the host opened the room and allowed friends to connect.".into()
    }
    else if l.contains("wrong room key") || (l.contains("key") && l.contains("match")) { "That key doesn't match the room.".into() }
    else { e.to_string() }
}

fn check_cap(open: usize) -> Result<(), String> {
    if open >= MAX_ROOMS { Err(format!("you can host up to {MAX_ROOMS} rooms at once - close one first")) } else { Ok(()) }
}

fn room_name(name: &str, n: usize) -> String {
    let t = name.trim();
    if !t.is_empty() { t.chars().take(60).collect() } else if n == 0 { "Audio Chill room".into() } else { format!("Audio Chill room {}", n + 1) }
}

fn open_room(cap: &Capture, id: u64, name: &str, key: &RoomKey, port: u16, muted: Arc<AtomicBool>) -> Result<Room, String> {
    let cfg = RoomConfig {
        room: name.to_string(), key: key.clone(), control_port: port, sample_rate: RATE, channels: CH,
        frames_per_packet: protocol::FRAMES_PER_PACKET, advertise: true,
    };
    Room::open(cfg, cap.attach(id, muted)).map_err(|e| { cap.detach(id); format!("{e:#}") })
}

fn room_json(h: &Hosted, ts_ip: Option<Ipv4Addr>) -> Value {
    let s = h.room.status();
    let invite = match (h.internet, ts_ip) {
        (true, Some(ip)) => Some(format!("{}@{}:{}", h.key_text, ip, s.control_port)),
        _ => None,
    };
    let reach = if h.internet { ts_ip.map(|ip| format!("{ip}:{}", s.control_port)) } else { None };
    json!({
        "id": h.id, "room": h.name, "key": h.key_text, "port": s.control_port,
        "type": if h.internet { "internet" } else { "lan" },
        "invite": invite, "reachable": reach,
        "muted": h.muted.load(Ordering::Relaxed),
        "listeners": s.receivers.iter().map(|x| json!({ "id": x.id, "name": x.name, "address": x.address, "secs": x.connected_secs })).collect::<Vec<_>>(),
    })
}

// ---------- recent hosts (unicast fallback when broadcast is dropped) ----------

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
struct Recent { room: String, address: String }

const MAX_RECENT: usize = 8;

fn recent_path(data: &std::path::Path) -> PathBuf { data.join("rooms-recent.json") }

fn load_recent(path: &std::path::Path) -> Vec<Recent> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Put `r` first, dropping older entries for the same address.
fn remember(list: &mut Vec<Recent>, r: Recent) {
    list.retain(|x| x.address != r.address);
    list.insert(0, r);
    list.truncate(MAX_RECENT);
}

// ---------- firewall / network checks (slow: run off the request thread) ----------

#[derive(Clone, Default)]
struct NetCheck { firewall: &'static str, blocks: Vec<String>, public: bool, fixing: bool, error: Option<String> }

fn spawn_net_check(check: Arc<Mutex<NetCheck>>, hosting: Arc<AtomicBool>, poke: Arc<AtomicBool>) {
    let _ = std::thread::Builder::new().name("net-check".into()).spawn(move || {
        let mut last: Option<std::time::Instant> = None;
        loop {
            let due = last.is_none_or(|t| t.elapsed() > Duration::from_secs(20));
            if hosting.load(Ordering::Relaxed) && (due || poke.swap(false, Ordering::Relaxed)) {
                let (fw, blocks) = connector::firewall_state();
                let public = connector::network_public();
                if let Ok(mut c) = check.lock() { c.firewall = fw; c.blocks = blocks; c.public = public; }
                last = Some(std::time::Instant::now());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

// ---------- joining ----------

struct Joined {
    listener: Option<Listener>,
    _playback: Playback,
    room: String,
    /// Where it was reached, host:port.
    address: String,
}

impl Drop for Joined {
    fn drop(&mut self) {
        if let Some(l) = self.listener.take() { l.leave(); }
    }
}

fn join(address: &str, key: &str, name: &str, device: &str) -> Result<Joined, String> {
    join_inner(address, key, name, device).map_err(|e| friendly_join_error(&e))
}

/// A bare "KEY@host" invite: try every port a room may have taken.
fn join_any_port(host: &str, key: &str, name: &str, device: &str) -> Result<Joined, String> {
    let mut first_err: Option<String> = None;
    for p in candidate_ports() {
        match join_inner(&format!("{host}:{p}"), key, name, device) {
            Ok(j) => return Ok(j),
            Err(e) if is_refused(&e) => { first_err.get_or_insert(e); }
            Err(e) => return Err(friendly_join_error(&e)),
        }
    }
    Err(friendly_join_error(&first_err.unwrap_or_default()))
}

fn join_inner(address: &str, key: &str, name: &str, device: &str) -> Result<Joined, String> {
    let key = RoomKey::parse(key)?;
    let (probe_prod, _c): (HeapProd<f32>, HeapCons<f32>) = HeapRb::<f32>::new(1024).split();
    let (probe, joined) = multiout_net::receiver::join(address, &key, name, probe_prod).map_err(|e| format!("{e:#}"))?;
    probe.leave();
    let (playback, prod) = Playback::open(device, joined.sample_rate, joined.channels, 120).map_err(|e| format!("{e:#}"))?;
    let (listener, _) = multiout_net::receiver::join(address, &key, name, prod).map_err(|e| format!("{e:#}"))?;
    Ok(Joined { listener: Some(listener), _playback: playback, room: joined.room, address: address.to_string() })
}

/// Decode a 16-bit PCM WAV into 48 kHz stereo floats.
fn load_wav(path: &PathBuf) -> Result<Vec<f32>, String> {
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
    decode_wav(&b)
}

fn decode_wav(b: &[u8]) -> Result<Vec<f32>, String> {
    if b.len() < 44 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" { return Err("only .wav files can go on the soundboard".into()) }
    let (mut ch, mut rate, mut bits, mut data) = (2u16, 48_000u32, 16u16, None);
    let mut i = 12;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes([b[i + 4], b[i + 5], b[i + 6], b[i + 7]]) as usize;
        let body = &b[i + 8..(i + 8 + len).min(b.len())];
        if id == b"fmt " && body.len() >= 16 {
            ch = u16::from_le_bytes([body[2], body[3]]);
            rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            bits = u16::from_le_bytes([body[14], body[15]]);
        } else if id == b"data" { data = Some(body); }
        i += 8 + len + (len & 1);
    }
    let data = data.ok_or("the WAV has no audio")?;
    if bits != 16 { return Err("use a 16-bit WAV".into()) }
    if rate == 0 { return Err("the WAV has no sample rate".into()) }
    let s: Vec<f32> = data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
    let ch = ch.max(1) as usize;
    let frames = s.len() / ch;
    let step = rate as f64 / RATE as f64;
    let mut out = Vec::new();
    let mut p = 0f64;
    while (p as usize) < frames {
        let i = p as usize * ch;
        let l = s[i] * 0.8;
        let r = if ch > 1 { s[i + 1] * 0.8 } else { l };
        out.push(l); out.push(r);
        p += step;
    }
    Ok(out)
}

fn main() {
    let env = Env::from_args();
    let sounds = env.data_dir.join("soundboard");
    let _ = std::fs::create_dir_all(&sounds);
    let clips: Clips = Arc::default();
    let mut capture: Option<Capture> = None;
    let mut rooms: Vec<Hosted> = Vec::new();
    let mut next_id: u64 = 1;
    let mut joined: Option<Joined> = None;
    // Tailscale address, refreshed on demand and every ~15 s while polled.
    let mut ts_ip: Option<Ipv4Addr> = tailscale_ip();
    let mut ts_checked = std::time::Instant::now();
    // Retried every few seconds if the port could not be opened.
    let mut discovery = Discovery::start().ok();
    let mut discovery_tried = std::time::Instant::now();
    let recent_file = recent_path(&env.data_dir);
    let mut recent: Vec<Recent> = load_recent(&recent_file);
    let net_check: Arc<Mutex<NetCheck>> = Arc::new(Mutex::new(NetCheck { firewall: "ok", ..Default::default() }));
    let hosting = Arc::new(AtomicBool::new(false));
    let poke = Arc::new(AtomicBool::new(true));
    spawn_net_check(net_check.clone(), hosting.clone(), poke.clone());
    let conn = connector::Connector::default();
    let saved_file = saved_path(&env.data_dir);
    let mut pending: Vec<Saved> = load_saved(&saved_file);
    // Rooms that could not be reopened after a restart, shown as closed.
    let mut closed: Vec<(u64, Saved, String)> = Vec::new();
    let me = || std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Audio Chill".into());
    serve(&env, |method, params| {
        let id: u64 = param(&params, "id").unwrap_or(0);
        // Reopen saved rooms on the first request: the capture asks the host
        // for audio, which is only answered once serve() reads stdin.
        if !pending.is_empty() {
            for sv in std::mem::take(&mut pending) {
                let rid = next_id; next_id += 1;
                let r = (|| -> Result<Hosted, String> {
                    let key = RoomKey::parse(&sv.key)?;
                    if capture.is_none() { capture = Some(Capture::start(clips.clone())?); }
                    let cap = capture.as_ref().ok_or("no capture")?;
                    let muted = Arc::new(AtomicBool::new(sv.muted));
                    let room = open_room(cap, rid, &sv.name, &key, sv.port, muted.clone())?;
                    Ok(Hosted { id: rid, name: sv.name.clone(), key_text: sv.key.to_uppercase(), key, internet: sv.internet, muted, room })
                })();
                match r {
                    Ok(h) => { chill_addon_sdk::log(&format!("reopened room {} on port {}", h.name, h.room.control_port())); rooms.push(h); }
                    Err(e) => { chill_addon_sdk::log(&format!("could not reopen room {}: {e}", sv.name)); closed.push((rid, sv, e)); }
                }
            }
            if rooms.is_empty() { capture = None; }
        }
        if discovery.is_none() && discovery_tried.elapsed() > Duration::from_secs(3) {
            discovery = Discovery::start().ok();
            discovery_tried = std::time::Instant::now();
        }
        let before = snapshot(&rooms);
        let out = (|| -> Result<Value, String> { match method {
        "state" => {
            if rooms.iter().any(|h| h.internet) && ts_checked.elapsed() > Duration::from_secs(15) {
                ts_ip = tailscale_ip(); ts_checked = std::time::Instant::now();
            }
            let found = discovery.as_ref().map(|d| d.rooms()).unwrap_or_default();
            let own: Vec<u16> = rooms.iter().map(|h| h.room.control_port()).collect();
            let nc = net_check.lock().map(|c| c.clone()).unwrap_or_default();
            let found_addrs: Vec<&str> = found.iter().map(|f| f.address.as_str()).collect();
            Ok(json!({
                "rooms": rooms.iter().map(|h| room_json(h, ts_ip)).collect::<Vec<_>>(),
                "max_rooms": MAX_ROOMS,
                "joined": joined.as_ref().map(|j| {
                    let st = j.listener.as_ref().map(|l| l.status());
                    json!({ "room": j.room, "state": st.as_ref().map(|s| format!("{:?}", s.state)).unwrap_or_default(), "buffered_ms": st.map(|s| s.buffered_ms).unwrap_or(0) })
                }),
                "found": found.iter().filter(|f| !own.contains(&f.address.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(0)))
                    .map(|f| json!({ "room": f.room, "address": f.address, "listeners": f.receivers })).collect::<Vec<_>>(),
                "recent": recent.iter().filter(|r| !found_addrs.contains(&r.address.as_str())).map(|r| json!({ "room": r.room, "address": r.address })).collect::<Vec<_>>(),
                "discovery": discovery.is_some(),
                "firewall": if rooms.is_empty() { "ok" } else { nc.firewall },
                "network_public": !rooms.is_empty() && nc.public,
                "firewall_fixing": nc.fixing,
                "firewall_error": nc.error,
                "outputs": multiout_engine::output_devices().map(|l| l.into_iter().map(|e| e.name).collect::<Vec<_>>()).unwrap_or_default(),
            }))
        }
        "tailscale" => {
            ts_ip = tailscale_ip(); ts_checked = std::time::Instant::now();
            Ok(json!({ "installed": tailscale_exe().is_some(), "running": ts_ip.is_some(), "ip": ts_ip.map(|i| i.to_string()) }))
        }
        "download_tailscale" => {
            hidden("rundll32").args(["url.dll,FileProtocolHandler", "https://tailscale.com/download/windows"]).spawn().map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "connector_status" => {
            let (v, ip) = conn.status();
            ts_ip = ip.or_else(|| if v["running"].as_bool() == Some(true) { tailscale_ip() } else { None });
            ts_checked = std::time::Instant::now();
            Ok(v)
        }
        "fix_firewall" => {
            let blocks = {
                let mut c = net_check.lock().map_err(|_| "busy")?;
                if c.fixing { return Ok(Value::Null) }
                c.fixing = true; c.error = None;
                c.blocks.clone()
            };
            let (nc, dir, poke) = (net_check.clone(), env.data_dir.join("connector"), poke.clone());
            std::thread::spawn(move || {
                let r = connector::fix_firewall(&dir, &blocks);
                if let Ok(mut c) = nc.lock() { c.fixing = false; c.error = r.err(); }
                poke.store(true, Ordering::Relaxed);
            });
            Ok(Value::Null)
        }
        "open_network_settings" => {
            hidden("rundll32").args(["url.dll,FileProtocolHandler", "ms-settings:network-status"]).spawn().map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "forget_recent" => {
            let address: String = param(&params, "address")?;
            recent.retain(|r| r.address != address);
            let _ = std::fs::write(&recent_file, serde_json::to_vec_pretty(&recent).unwrap_or_default());
            Ok(Value::Null)
        }
        "connector_setup" => { conn.setup(env.data_dir.join("connector"))?; Ok(Value::Null) }
        "connector_open_login" => {
            let url = conn.auth_url().or_else(|| connector::backend().and_then(|b| b.auth_url)).ok_or("no sign-in page is waiting - click Set up internet rooms")?;
            connector::open_url(&url);
            Ok(Value::Null)
        }
        "open_url" => {
            let url: String = param(&params, "url")?;
            if !url.starts_with("https://login.tailscale.com/") { return Err("that link is not allowed".into()) }
            connector::open_url(&url);
            Ok(Value::Null)
        }
        "host" => {
            check_cap(rooms.len())?;
            let name: String = param(&params, "name").unwrap_or_default();
            let key: Option<String> = param(&params, "key").ok();
            let internet = param::<String>(&params, "type").map(|t| t == "internet").unwrap_or(false);
            if internet {
                ts_ip = tailscale_ip(); ts_checked = std::time::Instant::now();
                if ts_ip.is_none() { return Err("internet access is not set up on this PC yet - use Set up internet rooms first".into()) }
            }
            joined = None;
            let (key_text, key) = match key.filter(|k| !k.trim().is_empty()) {
                Some(k) => (k.trim().to_uppercase(), RoomKey::parse(&k)?),
                None => RoomKey::generate_code()?,
            };
            if capture.is_none() { capture = Some(Capture::start(clips.clone())?); }
            let cap = capture.as_ref().ok_or("no capture")?;
            let name = room_name(&name, rooms.len());
            let muted = Arc::new(AtomicBool::new(false));
            let rid = next_id; next_id += 1;
            let room = match open_room(cap, rid, &name, &key, 0, muted.clone()) {
                Ok(r) => r,
                Err(e) => { if rooms.is_empty() { capture = None; } return Err(e) }
            };
            rooms.push(Hosted { id: rid, name, key_text, key, internet, muted, room });
            Ok(json!({ "id": rid }))
        }
        "stop" | "close" => {
            // "stop" without an id is the old single-room call: close everything.
            if method == "stop" && id == 0 { rooms.clear(); } else { rooms.retain(|h| h.id != id); }
            if let Some(c) = &capture { if id != 0 { c.detach(id); } }
            if rooms.is_empty() { capture = None; }
            Ok(Value::Null)
        }
        "close_all" => { rooms.clear(); capture = None; Ok(Value::Null) }
        "mute" => {
            let on: bool = param(&params, "muted")?;
            let h = rooms.iter().find(|h| h.id == id).ok_or("no such room")?;
            h.muted.store(on, Ordering::Relaxed);
            Ok(Value::Null)
        }
        "kick" => {
            let lid: u64 = param(&params, "listener")?;
            let h = rooms.iter().find(|h| h.id == id).ok_or("no such room")?;
            if h.room.remove(lid) { Ok(Value::Null) } else { Err("that listener has already left".into()) }
        }
        "set_type" => {
            let internet = param::<String>(&params, "type")? == "internet";
            if internet {
                ts_ip = tailscale_ip(); ts_checked = std::time::Instant::now();
                if ts_ip.is_none() { return Err("internet access is not set up on this PC yet - use Set up internet rooms first".into()) }
            }
            // Rooms listen on every interface, so this only changes what is shared.
            rooms.iter_mut().find(|h| h.id == id).ok_or("no such room")?.internet = internet;
            Ok(Value::Null)
        }
        "rename" => {
            let name: String = param(&params, "name")?;
            if name.trim().is_empty() { return Err("give the room a name".into()) }
            let i = rooms.iter().position(|h| h.id == id).ok_or("no such room")?;
            let cap = capture.as_ref().ok_or("no rooms are open")?;
            // The name travels in adverts and join replies, so the room is
            // reopened under it with the same key, on the same port when it is
            // free; listeners reconnect on their own.
            let Hosted { id: rid, key_text, key, muted, room, internet, name: old_name } = rooms.remove(i);
            let port = room.control_port();
            drop(room);
            let new_name = room_name(&name, i);
            let room = match open_room(cap, rid, &new_name, &key, port, muted.clone()) {
                Ok(r) => r,
                Err(e) => match open_room(cap, rid, &old_name, &key, port, muted.clone()) {
                    Ok(r) => { rooms.insert(i, Hosted { id: rid, name: old_name, key_text, key, internet, muted, room: r }); return Err(e) }
                    Err(_) => { if rooms.is_empty() { capture = None; } return Err(e) }
                },
            };
            rooms.insert(i, Hosted { id: rid, name: new_name, key_text, key, internet, muted, room });
            Ok(Value::Null)
        }
        "join" | "join_invite" => {
            let (address, key) = if method == "join" {
                (param::<String>(&params, "address")?, param::<String>(&params, "key")?)
            } else {
                parse_invite(&param::<String>(&params, "invite")?)?
            };
            let device: String = param(&params, "device")?;
            rooms.clear(); capture = None;
            joined = None;
            let j = match address.strip_suffix(':') {
                Some(host) => join_any_port(host, &key, &me(), &device)?,
                None => join(&address, &key, &me(), &device)?,
            };
            // Remember where it was reached, for networks that drop broadcast.
            remember(&mut recent, Recent { room: j.room.clone(), address: j.address.clone() });
            let _ = std::fs::write(&recent_file, serde_json::to_vec_pretty(&recent).unwrap_or_default());
            joined = Some(j);
            Ok(Value::Null)
        }
        "leave" => { joined = None; Ok(Value::Null) }
        "sounds" => {
            let mut list: Vec<String> = std::fs::read_dir(&sounds).map(|d| d.flatten().filter_map(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.to_lowercase().ends_with(".wav").then_some(n)
            }).collect()).unwrap_or_default();
            list.sort();
            Ok(json!({ "folder": sounds.display().to_string(), "sounds": list }))
        }
        "play" => {
            let file: String = param(&params, "file")?;
            if file.contains(['/', '\\']) { return Err("bad file name".into()) }
            if rooms.is_empty() { return Err("host a room first - the soundboard plays into your rooms".into()) }
            let clip = load_wav(&sounds.join(&file))?;
            clips.lock().unwrap_or_else(|e| e.into_inner()).push((clip, 0));
            Ok(Value::Null)
        }
        "open_folder" => {
            let _ = hidden("explorer").arg(&sounds).spawn();
            Ok(Value::Null)
        }
        "summary" => Ok(json!({ "running": true, "text": match rooms.len() {
            0 => if joined.is_some() { "Listening".to_string() } else { "Idle".to_string() },
            1 => "Hosting".to_string(),
            n => format!("Hosting {n} rooms"),
        } })),
        "reopen" => {
            check_cap(rooms.len())?;
            let i = closed.iter().position(|c| c.0 == id).ok_or("no such room")?;
            let sv = closed[i].1.clone();
            let key = RoomKey::parse(&sv.key)?;
            joined = None;
            if capture.is_none() { capture = Some(Capture::start(clips.clone())?); }
            let cap = capture.as_ref().ok_or("no capture")?;
            let muted = Arc::new(AtomicBool::new(sv.muted));
            let rid = next_id; next_id += 1;
            let room = match open_room(cap, rid, &sv.name, &key, sv.port, muted.clone()) {
                Ok(r) => r,
                Err(e) => { if rooms.is_empty() { capture = None; } closed[i].2 = e.clone(); return Err(e) }
            };
            closed.remove(i);
            rooms.push(Hosted { id: rid, name: sv.name, key_text: sv.key.to_uppercase(), key, internet: sv.internet, muted, room });
            Ok(Value::Null)
        }
        "dismiss" => { closed.retain(|c| c.0 != id); Ok(Value::Null) }
        other => Err(format!("unknown method {other}")),
        } })();
        let after = snapshot(&rooms);
        let was = hosting.swap(!rooms.is_empty(), Ordering::Relaxed);
        if !was && !rooms.is_empty() { poke.store(true, Ordering::Relaxed); }
        if after != before {
            if let Err(e) = write_saved(&saved_file, &after) { chill_addon_sdk::log(&format!("saving rooms: {e}")); }
        }
        let mut out = out;
        if method == "state" {
            if let Ok(v) = out.as_mut() {
                v["closed"] = json!(closed.iter().map(|(cid, sv, e)| json!({ "id": cid, "room": sv.name, "key": sv.key, "type": if sv.internet { "internet" } else { "lan" }, "error": e })).collect::<Vec<_>>());
            }
        }
        out
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(ch: u16, rate: u32, bits: u16, samples: &[i16]) -> Vec<u8> {
        let mut d = Vec::new();
        for s in samples { d.extend_from_slice(&s.to_le_bytes()); }
        let mut b = b"RIFF".to_vec();
        b.extend_from_slice(&(36 + d.len() as u32).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&ch.to_le_bytes());
        b.extend_from_slice(&rate.to_le_bytes());
        b.extend_from_slice(&(rate * ch as u32 * 2).to_le_bytes());
        b.extend_from_slice(&(ch * 2).to_le_bytes());
        b.extend_from_slice(&bits.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&(d.len() as u32).to_le_bytes());
        b.extend_from_slice(&d);
        b
    }

    #[test]
    fn stereo_48k_is_scaled_by_point_eight() {
        let out = decode_wav(&wav(2, 48_000, 16, &[16384, -16384, 0, 32767])).unwrap();
        assert_eq!(out.len(), 4);
        assert!((out[0] - 0.4).abs() < 1e-6);
        assert!((out[1] + 0.4).abs() < 1e-6);
        assert_eq!(out[2], 0.0);
    }

    #[test]
    fn mono_is_duplicated_to_both_channels() {
        let out = decode_wav(&wav(1, 48_000, 16, &[16384, 8192])).unwrap();
        assert_eq!(out.len(), 4);
        assert_eq!(out[0], out[1]);
        assert_eq!(out[2], out[3]);
    }

    #[test]
    fn lower_rate_is_stretched_and_higher_is_decimated() {
        let up = decode_wav(&wav(1, 24_000, 16, &[1000; 10])).unwrap();
        assert_eq!(up.len() / 2, 10 * 2);
        let down = decode_wav(&wav(1, 96_000, 16, &[1000; 10])).unwrap();
        assert_eq!(down.len() / 2, 5);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(decode_wav(b"not a wav at all, definitely not a wav file....").is_err());
        assert!(decode_wav(&wav(2, 48_000, 8, &[0, 0])).unwrap_err().contains("16-bit"));
        let mut b = wav(2, 48_000, 16, &[]);
        b.truncate(44); // header only, empty data chunk
        assert!(decode_wav(&b).unwrap().is_empty());
    }

    #[test]
    fn zero_sample_rate_does_not_hang() {
        assert!(decode_wav(&wav(2, 0, 16, &[1, 2, 3, 4])).is_err());
    }

    #[test]
    fn missing_data_chunk_is_an_error() {
        let mut b = wav(2, 48_000, 16, &[1, 2]);
        b[36..40].copy_from_slice(b"junk");
        assert!(decode_wav(&b).unwrap_err().contains("no audio"));
    }

    #[test]
    fn cap_is_five() {
        for n in 0..MAX_ROOMS { assert!(check_cap(n).is_ok()); }
        assert!(check_cap(5).unwrap_err().contains('5'));
        assert!(check_cap(9).is_err());
    }

    #[test]
    fn fan_out_feeds_every_room_and_mutes_with_silence() {
        use ringbuf::traits::Consumer;
        let mk = |id, m: bool| { let (p, c) = HeapRb::<f32>::new(64).split(); (Sink { id, prod: p, muted: Arc::new(AtomicBool::new(m)) }, c) };
        let (a, mut ca) = mk(1, false);
        let (b, mut cb) = mk(2, true);
        let (c, mut cc) = mk(3, false);
        let mut sinks = vec![a, b, c];
        let mut sil = Vec::new();
        fan_out(&[0.5, -0.5, 0.25, 0.1], &mut sinks, &mut sil);
        let take = |c: &mut HeapCons<f32>| { let mut v = [9.0f32; 8]; let n = c.pop_slice(&mut v); v[..n].to_vec() };
        assert_eq!(take(&mut ca), vec![0.5, -0.5, 0.25, 0.1]);
        assert_eq!(take(&mut cb), vec![0.0; 4]);
        assert_eq!(take(&mut cc), vec![0.5, -0.5, 0.25, 0.1]);
        sinks[1].muted.store(false, Ordering::Relaxed);
        fan_out(&[1.0, 1.0], &mut sinks, &mut sil);
        assert_eq!(take(&mut cb), vec![1.0, 1.0]);
        assert_eq!(sinks.iter().map(|s| s.id).collect::<Vec<_>>(), vec![1, 2, 3]);
    }

    #[test]
    fn clips_mix_and_expire() {
        let mut clips = vec![(vec![0.5; 4], 0usize)];
        let mut out = vec![0.25; 2];
        mix_clips(&mut out, &mut clips);
        assert_eq!(out, vec![0.75, 0.75]);
        assert_eq!(clips.len(), 1);
        let mut out = vec![0.9; 4];
        mix_clips(&mut out, &mut clips);
        assert_eq!(out, vec![1.0, 1.0, 0.9, 0.9]);
        assert!(clips.is_empty());
    }

    #[test]
    fn tailscale_range() {
        assert!(is_tailscale_ip("100.64.0.1".parse().unwrap()));
        assert!(is_tailscale_ip("100.127.255.254".parse().unwrap()));
        assert!(!is_tailscale_ip("100.128.0.1".parse().unwrap()));
        assert!(!is_tailscale_ip("100.63.0.1".parse().unwrap()));
        assert!(!is_tailscale_ip("192.168.1.2".parse().unwrap()));
    }

    #[test]
    fn finds_tailscale_ip_in_tool_output() {
        assert_eq!(find_tailscale_ip("100.101.102.103\r\n"), Some("100.101.102.103".parse().unwrap()));
        let ipconfig = "Ethernet adapter Other:\r\n\r\n   IPv4 Address. . . : 100.70.0.9\r\n\r\nUnknown adapter Tailscale:\r\n\r\n   IPv4 Address. . . . . . . . . . . : 100.88.1.2\r\n   Subnet Mask . . . : 255.255.255.255\r\n";
        assert_eq!(find_tailscale_ip(ipconfig), Some("100.88.1.2".parse().unwrap()));
        assert_eq!(find_tailscale_ip("Wi-Fi:\n   IPv4 Address: 192.168.0.4\n"), None);
    }

    #[test]
    fn invites_parse() {
        assert_eq!(parse_invite("ABC123@100.64.1.2:45779").unwrap(), ("100.64.1.2:45779".into(), "ABC123".into()));
        assert_eq!(parse_invite(" \"abc123@100.64.1.2\" ").unwrap(), ("100.64.1.2:".into(), "abc123".into()));
        assert_eq!(parse_invite("ABCDEF@192.168.1.20").unwrap(), ("192.168.1.20:".into(), "ABCDEF".into()));
        assert_eq!(parse_invite("abcdef @ 192.168.1.20:45779").unwrap(), ("192.168.1.20:45779".into(), "abcdef".into()));
        assert!(parse_invite("ABC123").is_err());
        assert!(parse_invite("@100.64.1.2").is_err());
        assert!(parse_invite("ABC123@").is_err());
        assert!(parse_invite("ABC123@host:0").is_err());
        assert!(parse_invite("ABC123@host:x").is_err());
    }

    #[test]
    fn saved_rooms_round_trip_and_filter() {
        let dir = std::env::temp_dir().join(format!("rooms-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = saved_path(&dir);
        assert!(load_saved(&p).is_empty());
        let rooms = vec![
            Saved { name: "Den".into(), key: "ABC123".into(), internet: true, muted: false, port: 45779 },
            Saved { name: "Kitchen".into(), key: "XYZ789".into(), internet: false, muted: true, port: 45778 },
        ];
        write_saved(&p, &rooms).unwrap();
        assert_eq!(load_saved(&p), rooms);
        write_saved(&p, &rooms[1..]).unwrap();
        assert_eq!(load_saved(&p), rooms[1..].to_vec());
        std::fs::write(&p, r#"[{"name":"Old","key":"ABC123"},{"name":"Bad","key":""}]"#).unwrap();
        let l = load_saved(&p);
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].port, l[0].internet), (0, false));
        std::fs::write(&p, "garbage").unwrap();
        assert!(load_saved(&p).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn join_errors_are_friendly() {
        assert!(friendly_join_error("no room answered at 1.2.3.4:45778: No connection could be made because the target machine actively refused it. (os error 10061)").contains("isn't open"));
        assert!(friendly_join_error("no room answered: connection timed out (os error 10060)").contains("Couldn't reach"));
        assert!(friendly_join_error("wrong room key, or that is not a room").contains("doesn't match"));
        assert_eq!(friendly_join_error("odd"), "odd");
        assert_eq!(candidate_ports().count(), 20);
        assert_eq!(candidate_ports().next(), Some(45778));
        assert_eq!(candidate_ports().last(), Some(45797));
    }

    #[test]
    fn recent_hosts_dedupe_and_cap() {
        let mut l = Vec::new();
        for i in 0..10 { remember(&mut l, Recent { room: format!("r{i}"), address: format!("192.168.1.{i}:45778") }); }
        assert_eq!(l.len(), MAX_RECENT);
        assert_eq!(l[0].room, "r9");
        remember(&mut l, Recent { room: "again".into(), address: "192.168.1.5:45778".into() });
        assert_eq!(l.len(), MAX_RECENT);
        assert_eq!(l[0].room, "again");
        assert_eq!(l.iter().filter(|r| r.address == "192.168.1.5:45778").count(), 1);
    }

    #[test]
    fn default_room_names() {
        assert_eq!(room_name("  Den ", 0), "Den");
        assert_eq!(room_name("", 0), "Audio Chill room");
        assert_eq!(room_name("", 2), "Audio Chill room 3");
    }
}
