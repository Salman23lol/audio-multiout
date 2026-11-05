//! Network Rooms: share this PC's sound with others on the network, join a
//! room someone else is hosting, and a soundboard that plays into the room.
//!
//! Hosting captures what the default output is playing (loopback) â€” the same
//! audio Audio Chill mirrors â€” mixes the soundboard in, and sends it through
//! a multiout-net Room. Joining plays a room on a chosen output.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use chill_addon_sdk::{Env, Value, json, param, serve};
use multiout_engine::Playback;
use multiout_net::{Discovery, Listener, Room, RoomConfig, RoomKey, protocol};
use ringbuf::traits::{Producer, Split};
use ringbuf::{HeapCons, HeapRb};

const RATE: u32 = 48_000;
const CH: u16 = 2;

/// Soundboard clips waiting to be mixed into the room, as 48 kHz stereo.
type Clips = Arc<Mutex<Vec<(Vec<f32>, usize)>>>;

struct Hosting {
    room: Option<Room>,
    key: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Hosting {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
        if let Some(r) = self.room.take() { r.close(); }
    }
}

struct Joined {
    listener: Option<Listener>,
    _playback: Playback,
    room: String,
}

impl Drop for Joined {
    fn drop(&mut self) {
        if let Some(l) = self.listener.take() { l.leave(); }
    }
}

/// Capture the default output (loopback), mix clips in, feed the room.
fn host(name: &str, key: Option<&str>, clips: Clips) -> Result<Hosting, String> {
    let key = match key.filter(|k| !k.trim().is_empty()) { Some(k) => RoomKey::parse(k)?, None => RoomKey::generate()? };
    let (mut prod, cons) = HeapRb::<f32>::new(RATE as usize * CH as usize).split();
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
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
        let _ = sock.set_read_timeout(Some(std::time::Duration::from_millis(50)));
        let _ = tx.send(Ok(()));
        let clips2 = clips.clone();
        let step = src_rate as f64 / RATE as f64;
        let mut pos = 0f64;
        let mut inb: Vec<f32> = Vec::new();
        let mut out: Vec<f32> = Vec::new();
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
            if let Ok(mut c) = clips2.lock() {
                for (clip, at) in c.iter_mut() {
                    for (o, s) in out.iter_mut().zip(clip[*at..].iter()) { *o = (*o + s).clamp(-1.0, 1.0); }
                    *at = (*at + out.len()).min(clip.len());
                }
                c.retain(|(clip, at)| *at < clip.len());
            }
            let _ = prod.push_slice(&out);
        }
    }).map_err(|e| e.to_string())?;
    match rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => { let _ = thread.join(); return Err(e) }
        Err(_) => return Err("the capture thread stopped".into()),
    }
    let room = Room::open(RoomConfig {
        room: if name.trim().is_empty() { "Audio Chill room".into() } else { name.trim().to_string() },
        key: key.clone(), control_port: 0, sample_rate: RATE, channels: CH,
        frames_per_packet: protocol::FRAMES_PER_PACKET, advertise: true,
    }, cons).map_err(|e| format!("{e:#}"))?;
    Ok(Hosting { room: Some(room), key: key.to_text(), stop, thread: Some(thread) })
}

fn join(address: &str, key: &str, name: &str, device: &str) -> Result<Joined, String> {
    let key = RoomKey::parse(key)?;
    let (probe_prod, _c): (ringbuf::HeapProd<f32>, HeapCons<f32>) = HeapRb::<f32>::new(1024).split();
    let (probe, joined) = multiout_net::receiver::join(address, &key, name, probe_prod).map_err(|e| format!("{e:#}"))?;
    probe.leave();
    let (playback, prod) = Playback::open(device, joined.sample_rate, joined.channels, 120).map_err(|e| format!("{e:#}"))?;
    let (listener, _) = multiout_net::receiver::join(address, &key, name, prod).map_err(|e| format!("{e:#}"))?;
    Ok(Joined { listener: Some(listener), _playback: playback, room: joined.room })
}

/// Decode a 16-bit PCM WAV into 48 kHz stereo floats.
fn load_wav(path: &PathBuf) -> Result<Vec<f32>, String> {
    let b = std::fs::read(path).map_err(|e| e.to_string())?;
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
    let mut hosting: Option<Hosting> = None;
    let mut joined: Option<Joined> = None;
    let discovery = Discovery::start().ok();
    serve(&env, |method, params| match method {
        "state" => {
            let host = hosting.as_ref().and_then(|h| h.room.as_ref().map(|r| (r.status(), h.key.clone())));
            let found = discovery.as_ref().map(|d| d.rooms()).unwrap_or_default();
            let own = host.as_ref().map(|(s, _)| s.control_port);
            Ok(json!({
                "hosting": host.map(|(s, key)| json!({ "room": s.room, "key": key, "port": s.control_port,
                    "listeners": s.receivers.iter().map(|r| r.name.clone()).collect::<Vec<_>>() })),
                "joined": joined.as_ref().map(|j| {
                    let st = j.listener.as_ref().map(|l| l.status());
                    json!({ "room": j.room, "state": st.as_ref().map(|s| format!("{:?}", s.state)).unwrap_or_default(), "buffered_ms": st.map(|s| s.buffered_ms).unwrap_or(0) })
                }),
                "found": found.iter().filter(|f| Some(f.address.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()).unwrap_or(0)) != own)
                    .map(|f| json!({ "room": f.room, "address": f.address, "listeners": f.receivers })).collect::<Vec<_>>(),
                "outputs": multiout_engine::output_devices().map(|l| l.into_iter().map(|e| e.name).collect::<Vec<_>>()).unwrap_or_default(),
            }))
        }
        "host" => {
            joined = None;
            hosting = None;
            let name: String = param(&params, "name").unwrap_or_default();
            let key: Option<String> = param(&params, "key").ok();
            hosting = Some(host(&name, key.as_deref(), clips.clone())?);
            Ok(Value::Null)
        }
        "stop" => { hosting = None; Ok(Value::Null) }
        "join" => {
            hosting = None;
            joined = None;
            let address: String = param(&params, "address")?;
            let key: String = param(&params, "key")?;
            let device: String = param(&params, "device")?;
            let me = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Audio Chill".into());
            joined = Some(join(&address, &key, &me, &device)?);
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
            if hosting.is_none() { return Err("host a room first â€” the soundboard plays into your room".into()) }
            let clip = load_wav(&sounds.join(&file))?;
            clips.lock().unwrap_or_else(|e| e.into_inner()).push((clip, 0));
            Ok(Value::Null)
        }
        "open_folder" => {
            let _ = std::process::Command::new("explorer").arg(&sounds).spawn();
            Ok(Value::Null)
        }
        "summary" => Ok(json!({ "running": true, "text": if hosting.is_some() { "Hosting" } else if joined.is_some() { "Listening" } else { "Idle" } })),
        other => Err(format!("unknown method {other}")),
    });
}
