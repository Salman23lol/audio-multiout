//! Mic Tools: microphone → noise suppression → gain → gate → virtual cable.
//!
//! Windows does not let a program add a microphone, so the cleaned voice is
//! played into a virtual cable's *input*; other apps then pick that cable's
//! *output* ("CABLE Output") as their microphone. Noise removal is RNNoise
//! (nnnoiseless), which works on 48 kHz mono in 480-sample frames.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod health;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use chill_addon_sdk::{Env, Value, json, log, param, serve};
use multiout_engine::input::{Microphone, input_devices};
use multiout_engine::{Playback, output_devices};
use ringbuf::traits::{Consumer, Observer, Producer};
use serde::{Deserialize, Serialize};

const RATE: u32 = 48_000;
const FRAME: usize = nnnoiseless::DenoiseState::FRAME_SIZE;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    enabled: bool,
    /// Microphone to clean. None = Windows' default.
    mic: Option<String>,
    /// Where the clean voice goes, normally a cable's input.
    output: Option<String>,
    denoise: bool,
    /// Output gain in dB, -12..+24.
    gain_db: f32,
    /// Below this level (dBFS) the voice is silenced. -100 = off.
    gate_db: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self { enabled: false, mic: None, output: None, denoise: true, gain_db: 0.0, gate_db: -100.0 }
    }
}

/// Live values shared with the processing thread.
#[derive(Default)]
struct Live {
    denoise: AtomicBool,
    gain: AtomicU32,
    gate: AtomicU32,
    level_in: AtomicU32,
    level_out: AtomicU32,
    stop: AtomicBool,
}

struct Running {
    live: Arc<Live>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.live.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn apply_live(live: &Live, c: &Config) {
    live.denoise.store(c.denoise, Ordering::Relaxed);
    live.gain.store(db_to_lin(c.gain_db.clamp(-12.0, 24.0)).to_bits(), Ordering::Relaxed);
    live.gate.store(if c.gate_db <= -99.0 { 0f32.to_bits() } else { db_to_lin(c.gate_db).to_bits() }, Ordering::Relaxed);
}

fn start(c: &Config) -> Result<Running, String> {
    let output = c.output.clone().ok_or("pick where the clean microphone should go (a virtual cable)")?;
    let live = Arc::new(Live::default());
    apply_live(&live, c);
    let mic = c.mic.clone();
    let l = live.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let thread = std::thread::Builder::new().name("mic-tools".into()).spawn(move || {
        // Both streams are created and dropped on this thread.
        let opened = Microphone::open(mic.as_deref(), RATE, 1, 200).map_err(|e| format!("microphone: {e:#}"))
            .and_then(|m| Playback::open(&output, RATE, 1, 60).map(|p| (m, p)).map_err(|e| format!("output: {e:#}")));
        let ((_mic, mut input), (_play, mut out)) = match opened {
            Ok(((m, i), (p, o))) => ((m, i), (p, o)),
            Err(e) => { let _ = ready_tx.send(Err(e)); return; }
        };
        let _ = ready_tx.send(Ok(()));
        let mut den = nnnoiseless::DenoiseState::new();
        let mut frame_in = [0f32; FRAME];
        let mut frame_out = [0f32; FRAME];
        let mut gate_env = 0f32;
        let mut open_gain = 0f32;
        while !l.stop.load(Ordering::Relaxed) {
            if input.occupied_len() < FRAME {
                std::thread::sleep(std::time::Duration::from_millis(3));
                continue;
            }
            input.pop_slice(&mut frame_in);
            let peak_in = frame_in.iter().fold(0f32, |m, s| m.max(s.abs()));
            if l.denoise.load(Ordering::Relaxed) {
                // RNNoise expects 16-bit-scaled floats.
                for s in frame_in.iter_mut() { *s *= 32768.0; }
                den.process_frame(&mut frame_out, &frame_in);
                for s in frame_out.iter_mut() { *s /= 32768.0; }
            } else {
                frame_out.copy_from_slice(&frame_in);
            }
            let gain = f32::from_bits(l.gain.load(Ordering::Relaxed));
            let gate = f32::from_bits(l.gate.load(Ordering::Relaxed));
            let peak = frame_out.iter().fold(0f32, |m, s| m.max(s.abs())) * gain;
            // A gate with a short attack and a gentler release, so words are
            // not chopped at the ends.
            gate_env = if peak > gate_env { peak } else { gate_env * 0.92 };
            let target = if gate <= 0.0 || gate_env >= gate { 1.0 } else { 0.0 };
            for s in frame_out.iter_mut() {
                open_gain += (target - open_gain) * 0.02;
                *s = (*s * gain * open_gain).clamp(-1.0, 1.0);
            }
            let peak_out = frame_out.iter().fold(0f32, |m, s| m.max(s.abs()));
            l.level_in.store(peak_in.to_bits(), Ordering::Relaxed);
            l.level_out.store(peak_out.to_bits(), Ordering::Relaxed);
            out.push_slice(&frame_out);
        }
    }).map_err(|e| e.to_string())?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Running { live, thread: Some(thread) }),
        Ok(Err(e)) => { let _ = thread.join(); Err(e) }
        Err(_) => Err("the microphone thread stopped".into()),
    }
}

fn path(env: &Env) -> PathBuf {
    env.data_dir.join("mictools.json")
}

fn main() {
    let env = Env::from_args();
    let p = path(&env);
    let mut cfg: Config = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    // A sensible first output: the first virtual cable's input.
    if cfg.output.is_none() {
        cfg.output = output_devices().ok().and_then(|l| l.into_iter().map(|e| e.name).find(|n| n.to_lowercase().contains("cable input")));
    }
    let running: Mutex<Option<Running>> = Mutex::new(None);
    let error: Mutex<Option<String>> = Mutex::new(None);
    let restart = |c: &Config| {
        *running.lock().unwrap() = None;
        *error.lock().unwrap() = None;
        if c.enabled {
            match start(c) {
                Ok(r) => *running.lock().unwrap() = Some(r),
                Err(e) => { log(&format!("start failed: {e}")); *error.lock().unwrap() = Some(e); }
            }
        }
    };
    restart(&cfg);
    serve(&env, |method, params| match method {
        "config" => Ok(serde_json::to_value(&cfg).unwrap()),
        "save" => {
            let next: Config = param(&params, "config")?;
            let reopen = next.enabled != cfg.enabled || next.mic != cfg.mic || next.output != cfg.output;
            cfg = next;
            let _ = std::fs::write(&p, serde_json::to_string_pretty(&cfg).unwrap());
            if reopen {
                restart(&cfg);
            } else if let Some(r) = running.lock().unwrap().as_ref() {
                apply_live(&r.live, &cfg);
            }
            Ok(Value::Null)
        }
        "status" => {
            let r = running.lock().unwrap();
            let lv = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
            Ok(match r.as_ref() {
                Some(r) => json!({ "running": true, "in": lv(&r.live.level_in), "out": lv(&r.live.level_out), "error": null }),
                None => json!({ "running": false, "in": 0, "out": 0, "error": *error.lock().unwrap() }),
            })
        }
        "devices" => {
            let mics: Vec<String> = input_devices().map(|l| l.into_iter().map(|d| d.name).collect()).unwrap_or_default();
            let outs: Vec<String> = output_devices().map(|l| l.into_iter().map(|e| e.name).collect()).unwrap_or_default();
            Ok(json!({ "mics": mics, "outputs": outs }))
        }
        "health" => health::report().map(|r| serde_json::to_value(r).unwrap()),
        "set_endpoint" => health::set_endpoint(&param::<String>(&params, "id")?, param(&params, "muted").ok(), param(&params, "volume").ok()).map(|_| Value::Null),
        "set_hardware" => health::set_hardware(&param::<String>(&params, "id")?, param(&params, "index")?, param(&params, "muted").ok(), param(&params, "db").ok()).map(|_| Value::Null),
        "allow_privacy" => health::allow_privacy().map(|_| Value::Null),
        "set_default" => health::set_default(&param::<String>(&params, "id")?, param(&params, "comm_only").unwrap_or(false)).map(|_| Value::Null),
        "open" => health::open(&param::<String>(&params, "what")?).map(|_| Value::Null),
        "summary" => Ok(json!({ "running": running.lock().unwrap().is_some(), "text": if running.lock().unwrap().is_some() { "Cleaning your mic" } else { "Off" } })),
        other => Err(format!("unknown method {other}")),
    });
}
