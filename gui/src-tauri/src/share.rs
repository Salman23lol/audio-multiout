//! Sharing the captured audio with an add-on.
//!
//! Windows lets only one program capture a given output at a time on many
//! drivers, and Audio Chill is already capturing it. An add-on that needs the
//! sound (Network Rooms) asks for a share instead: the host takes a tap from
//! its engine — the same processed audio every speaker gets — and streams it
//! over a localhost-only TCP socket as raw 48 kHz-or-native f32 frames, with a
//! small header saying the rate and channel count.

use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ringbuf::traits::{Consumer, Observer};
use serde::Serialize;
use tauri::Manager;

use crate::AppState;

/// Stop flags for open shares, so quitting can end them.
#[derive(Default)]
pub struct Shares {
    stop: Mutex<Vec<Arc<AtomicBool>>>,
}

impl Shares {
    pub fn close_all(&self) {
        for s in self.stop.lock().unwrap().drain(..) {
            s.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Serialize)]
pub struct ShareInfo {
    pub port: u16,
    pub sample_rate: u32,
    pub channels: u16,
}

/// Open a one-connection share of the engine's audio. The add-on connects to
/// the returned port; the share ends when it disconnects.
pub fn open(app: &tauri::AppHandle) -> Result<ShareInfo, String> {
    let state = app.state::<AppState>();
    let mut tap = {
        let slot = state.engine.lock().unwrap();
        let engine = slot.as_ref().ok_or("start audio in Audio Chill first — a room shares what it is playing")?;
        engine.add_tap(500).map_err(|e| format!("{e:#}"))?
    };
    let mut audio = tap.take_audio().ok_or("no audio from the engine")?;
    let (rate, ch) = (tap.sample_rate, tap.channels);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let stop = Arc::new(AtomicBool::new(false));
    app.state::<Shares>().stop.lock().unwrap().push(stop.clone());
    std::thread::Builder::new().name("audio-share".into()).spawn(move || {
        let _tap = tap; // keeps the engine feeding us
        listener.set_nonblocking(false).ok();
        let Ok((mut sock, _)) = listener.accept() else { return };
        let _ = sock.set_nodelay(true);
        let mut header = Vec::new();
        header.extend_from_slice(&rate.to_le_bytes());
        header.extend_from_slice(&ch.to_le_bytes());
        if sock.write_all(&header).is_err() { return }
        let mut buf = vec![0f32; 4096];
        let mut bytes: Vec<u8> = Vec::with_capacity(4096 * 4);
        while !stop.load(Ordering::Relaxed) {
            if audio.occupied_len() == 0 {
                std::thread::sleep(std::time::Duration::from_millis(4));
                continue;
            }
            let n = audio.pop_slice(&mut buf);
            bytes.clear();
            for s in &buf[..n] { bytes.extend_from_slice(&s.to_le_bytes()); }
            if sock.write_all(&bytes).is_err() { break }
        }
    }).map_err(|e| e.to_string())?;
    Ok(ShareInfo { port, sample_rate: rate, channels: ch })
}

