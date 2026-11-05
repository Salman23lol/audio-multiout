//! Mic Tools: microphone â†’ voice chain â†’ virtual cable.
//!
//! Windows does not let a program add a microphone, so the processed voice is
//! played into a virtual cable's *input*; other apps pick that cable's
//! *output* ("CABLE Output") as their microphone.
//!
//! The chain, in order, at 48 kHz mono in 10 ms frames:
//! low cut â†’ noise removal (RNNoise, with a strength mix) â†’ tone (warmth,
//! presence) â†’ compressor â†’ boost â†’ gate â†’ limiter. Optionally the result is
//! also played on a second output so you can hear yourself.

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
    mic: Option<String>,
    output: Option<String>,
    denoise: bool,
    /// 0..1: how much of the denoised signal replaces the original.
    denoise_mix: f32,
    /// High-pass corner in Hz; 0 = off.
    hp_hz: f32,
    /// Low shelf at 180 Hz, dB.
    warmth_db: f32,
    /// Peak at 4 kHz, dB.
    presence_db: f32,
    /// Compressor amount 0..10; 0 = off.
    comp: f32,
    gain_db: f32,
    /// Below this level (dBFS) the voice is silenced. -100 = off.
    gate_db: f32,
    limiter: bool,
    /// Hear yourself on another output.
    monitor: bool,
    monitor_output: Option<String>,
    monitor_db: f32,
    preset: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false, mic: None, output: None,
            denoise: true, denoise_mix: 1.0, hp_hz: 80.0, warmth_db: 0.0, presence_db: 0.0,
            comp: 0.0, gain_db: 0.0, gate_db: -100.0, limiter: true,
            monitor: false, monitor_output: None, monitor_db: -6.0, preset: None,
        }
    }
}

/* ------------------------------------------------------------- filters --- */

#[derive(Clone, Copy, Default)]
struct Biquad { b0: f32, b1: f32, b2: f32, a1: f32, a2: f32, z1: f32, z2: f32 }

impl Biquad {
    fn pass() -> Self { Self { b0: 1.0, ..Default::default() } }
    fn norm(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        Self { b0: (b0 / a0) as f32, b1: (b1 / a0) as f32, b2: (b2 / a0) as f32, a1: (a1 / a0) as f32, a2: (a2 / a0) as f32, z1: 0.0, z2: 0.0 }
    }
    // RBJ audio-EQ cookbook.
    fn highpass(f: f32) -> Self {
        let w = 2.0 * std::f64::consts::PI * f as f64 / RATE as f64;
        let (s, c) = w.sin_cos();
        let a = s / (2.0 * std::f64::consts::FRAC_1_SQRT_2);
        Self::norm((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + a, -2.0 * c, 1.0 - a)
    }
    fn lowshelf(f: f32, db: f32) -> Self {
        let a = 10f64.powf(db as f64 / 40.0);
        let w = 2.0 * std::f64::consts::PI * f as f64 / RATE as f64;
        let (s, c) = w.sin_cos();
        let al = s / 2.0 * std::f64::consts::SQRT_2;
        let sa = 2.0 * a.sqrt() * al;
        Self::norm(a * ((a + 1.0) - (a - 1.0) * c + sa), 2.0 * a * ((a - 1.0) - (a + 1.0) * c), a * ((a + 1.0) - (a - 1.0) * c - sa),
            (a + 1.0) + (a - 1.0) * c + sa, -2.0 * ((a - 1.0) + (a + 1.0) * c), (a + 1.0) + (a - 1.0) * c - sa)
    }
    fn peak(f: f32, q: f32, db: f32) -> Self {
        let a = 10f64.powf(db as f64 / 40.0);
        let w = 2.0 * std::f64::consts::PI * f as f64 / RATE as f64;
        let (s, c) = w.sin_cos();
        let al = s / (2.0 * q as f64);
        Self::norm(1.0 + al * a, -2.0 * c, 1.0 - al * a, 1.0 + al / a, -2.0 * c, 1.0 - al / a)
    }
    #[inline]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/* ---------------------------------------------------------- live state --- */

#[derive(Default)]
struct Rec { want: usize, buf: Vec<f32>, done: Option<Vec<f32>> }

#[derive(Default)]
struct Live {
    cfg: Mutex<Config>,
    ver: AtomicU32,
    level_in: AtomicU32,
    level_out: AtomicU32,
    /// dB the chain took off (noise removal + gate), smoothed.
    removed: AtomicU32,
    /// dB of compressor gain reduction right now.
    squash: AtomicU32,
    gate_open: AtomicBool,
    stop: AtomicBool,
    rec: Mutex<Rec>,
}

fn lin(db: f32) -> f32 { 10f32.powf(db / 20.0) }
fn db(x: f32) -> f32 { if x <= 1e-6 { -120.0 } else { 20.0 * x.log10() } }

struct Running { live: Arc<Live>, thread: Option<JoinHandle<()>> }

impl Drop for Running {
    fn drop(&mut self) {
        self.live.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

struct Chain { hp: Biquad, warm: Biquad, pres: Biquad }

fn chain(c: &Config) -> Chain {
    Chain {
        hp: if c.hp_hz >= 20.0 { Biquad::highpass(c.hp_hz) } else { Biquad::pass() },
        warm: if c.warmth_db.abs() > 0.05 { Biquad::lowshelf(180.0, c.warmth_db) } else { Biquad::pass() },
        pres: if c.presence_db.abs() > 0.05 { Biquad::peak(4000.0, 0.9, c.presence_db) } else { Biquad::pass() },
    }
}

fn start(c: &Config, live: Arc<Live>) -> Result<Running, String> {
    let output = c.output.clone().ok_or("pick where the clean microphone should go (a virtual cable)")?;
    let mic = c.mic.clone();
    let monitor = if c.monitor { c.monitor_output.clone().or_else(|| default_output()) } else { None };
    let l = live.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let thread = std::thread::Builder::new().name("mic-tools".into()).spawn(move || {
        let opened = Microphone::open(mic.as_deref(), RATE, 1, 200).map_err(|e| format!("microphone: {e:#}"))
            .and_then(|m| Playback::open(&output, RATE, 1, 60).map(|p| (m, p)).map_err(|e| format!("output: {e:#}")));
        let ((_mic, mut input), (_play, mut out)) = match opened {
            Ok(v) => v,
            Err(e) => { let _ = ready_tx.send(Err(e)); return; }
        };
        let mut mon = monitor.and_then(|n| Playback::open(&n, RATE, 1, 60).ok());
        let _ = ready_tx.send(Ok(()));
        let mut den = nnnoiseless::DenoiseState::new();
        let (mut fin, mut fden, mut f) = ([0f32; FRAME], [0f32; FRAME], [0f32; FRAME]);
        let mut ver = u32::MAX;
        let mut cfg = Config::default();
        let mut ch = chain(&cfg);
        let (mut gate_env, mut open_g, mut comp_env, mut lim_env) = (0f32, 0f32, 0f32, 0f32);
        let (mut removed_s, mut squash_s) = (0f32, 0f32);
        let att = 1.0 - (-1.0 / (0.005 * RATE as f32)).exp();
        let rel = 1.0 - (-1.0 / (0.12 * RATE as f32)).exp();
        while !l.stop.load(Ordering::Relaxed) {
            let v = l.ver.load(Ordering::Relaxed);
            if v != ver { ver = v; cfg = l.cfg.lock().unwrap_or_else(|e| e.into_inner()).clone(); ch = chain(&cfg); }
            if input.occupied_len() < FRAME { std::thread::sleep(std::time::Duration::from_millis(3)); continue; }
            input.pop_slice(&mut fin);
            let peak_in = fin.iter().fold(0f32, |m, s| m.max(s.abs()));
            for (o, x) in f.iter_mut().zip(fin.iter()) { *o = ch.hp.run(*x); }
            let pre = f.iter().map(|x| x * x).sum::<f32>();
            if cfg.denoise {
                for s in f.iter_mut() { *s *= 32768.0; }
                den.process_frame(&mut fden, &f);
                let mix = cfg.denoise_mix.clamp(0.0, 1.0);
                for (o, d) in f.iter_mut().zip(fden.iter()) { *o = (*d * mix + *o * (1.0 - mix)) / 32768.0; }
            }
            for s in f.iter_mut() { *s = ch.pres.run(ch.warm.run(*s)); }
            let post = f.iter().map(|x| x * x).sum::<f32>();
            // Compressor: feed-forward, soft knee-less, with make-up.
            let mut red_max = 0f32;
            if cfg.comp > 0.05 {
                let thr = -12.0 - cfg.comp * 2.4;
                let ratio = 1.0 + cfg.comp * 0.6;
                let makeup = -thr * (1.0 - 1.0 / ratio) * 0.6;
                for s in f.iter_mut() {
                    let a = s.abs();
                    comp_env += (a - comp_env) * if a > comp_env { att } else { rel };
                    let over = db(comp_env) - thr;
                    let red = if over > 0.0 { over * (1.0 - 1.0 / ratio) } else { 0.0 };
                    red_max = red_max.max(red);
                    *s *= lin(makeup - red);
                }
            }
            let gain = lin(cfg.gain_db.clamp(-12.0, 24.0));
            let gate = if cfg.gate_db <= -99.0 { 0.0 } else { lin(cfg.gate_db) };
            let peak = f.iter().fold(0f32, |m, s| m.max(s.abs())) * gain;
            gate_env = if peak > gate_env { peak } else { gate_env * 0.9 };
            let target = if gate <= 0.0 || gate_env >= gate { 1.0 } else { 0.0 };
            for s in f.iter_mut() {
                open_g += (target - open_g) * 0.02;
                let mut y = *s * gain * open_g;
                if cfg.limiter {
                    let a = y.abs();
                    lim_env = if a > lim_env { a } else { lim_env + (a - lim_env) * rel };
                    if lim_env > 0.89 { y *= 0.89 / lim_env; }
                }
                *s = y.clamp(-1.0, 1.0);
            }
            let peak_out = f.iter().fold(0f32, |m, s| m.max(s.abs()));
            let rem = if pre > 1e-9 { (db((pre / post.max(1e-12)).sqrt())).clamp(0.0, 40.0) } else { 0.0 };
            removed_s += (rem - removed_s) * 0.15;
            squash_s += (red_max - squash_s) * 0.3;
            l.level_in.store(peak_in.to_bits(), Ordering::Relaxed);
            l.level_out.store(peak_out.to_bits(), Ordering::Relaxed);
            l.removed.store(removed_s.to_bits(), Ordering::Relaxed);
            l.squash.store(squash_s.to_bits(), Ordering::Relaxed);
            l.gate_open.store(open_g > 0.5, Ordering::Relaxed);
            {
                let mut r = l.rec.lock().unwrap_or_else(|e| e.into_inner());
                if r.want > 0 {
                    r.buf.extend_from_slice(&f);
                    if r.buf.len() >= r.want { let b = std::mem::take(&mut r.buf); r.done = Some(b); r.want = 0; }
                }
            }
            out.push_slice(&f);
            if let Some((_, p)) = mon.as_mut() {
                let g = lin(cfg.monitor_db.clamp(-40.0, 6.0));
                let m: Vec<f32> = f.iter().map(|s| s * g).collect();
                p.push_slice(&m);
            }
        }
    }).map_err(|e| e.to_string())?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Running { live, thread: Some(thread) }),
        Ok(Err(e)) => { let _ = thread.join(); Err(e) }
        Err(_) => Err("the microphone thread stopped".into()),
    }
}

fn default_output() -> Option<String> {
    output_devices().ok()?.into_iter().find(|e| e.is_default).map(|e| e.name)
}

/// Play a recording on the default speakers, in the background.
fn play_back(samples: Vec<f32>) -> Result<(), String> {
    let dev = default_output().ok_or("no speakers to play on")?;
    std::thread::spawn(move || {
        if let Ok((_p, mut prod)) = Playback::open(&dev, RATE, 1, 120) {
            for chunk in samples.chunks(4800) {
                while prod.vacant_len() < chunk.len() { std::thread::sleep(std::time::Duration::from_millis(10)); }
                prod.push_slice(chunk);
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    });
    Ok(())
}

fn path(env: &Env) -> PathBuf { env.data_dir.join("mictools.json") }

fn main() {
    let env = Env::from_args();
    let p = path(&env);
    let mut cfg: Config = std::fs::read_to_string(&p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if cfg.output.is_none() {
        cfg.output = output_devices().ok().and_then(|l| l.into_iter().map(|e| e.name).find(|n| n.to_lowercase().contains("cable input")));
    }
    let live = Arc::new(Live::default());
    *live.cfg.lock().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
    let running: Mutex<Option<Running>> = Mutex::new(None);
    let error: Mutex<Option<String>> = Mutex::new(None);
    let restart = |c: &Config| {
        *running.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        live.stop.store(false, Ordering::SeqCst);
        if c.enabled {
            match start(c, live.clone()) {
                Ok(r) => *running.lock().unwrap_or_else(|e| e.into_inner()) = Some(r),
                Err(e) => { log(&format!("start failed: {e}")); *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e); }
            }
        }
    };
    restart(&cfg);
    serve(&env, |method, params| match method {
        "config" => Ok(serde_json::to_value(&cfg).unwrap()),
        "save" => {
            let next: Config = param(&params, "config")?;
            let reopen = next.enabled != cfg.enabled || next.mic != cfg.mic || next.output != cfg.output
                || next.monitor != cfg.monitor || next.monitor_output != cfg.monitor_output;
            cfg = next;
            let _ = std::fs::write(&p, serde_json::to_string_pretty(&cfg).unwrap_or_default());
            *live.cfg.lock().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
            live.ver.fetch_add(1, Ordering::Relaxed);
            if reopen { restart(&cfg); }
            Ok(Value::Null)
        }
        "status" => {
            let lv = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
            let on = running.lock().unwrap_or_else(|e| e.into_inner()).is_some();
            Ok(json!({
                "running": on, "error": *error.lock().unwrap_or_else(|e| e.into_inner()),
                "in": if on { lv(&live.level_in) } else { 0.0 }, "out": if on { lv(&live.level_out) } else { 0.0 },
                "removed_db": if on { lv(&live.removed) } else { 0.0 }, "squash_db": if on { lv(&live.squash) } else { 0.0 },
                "gate_open": on && live.gate_open.load(Ordering::Relaxed),
            }))
        }
        "devices" => {
            let mics: Vec<String> = input_devices().map(|l| l.into_iter().map(|d| d.name).collect()).unwrap_or_default();
            let outs: Vec<String> = output_devices().map(|l| l.into_iter().map(|e| e.name).collect()).unwrap_or_default();
            Ok(json!({ "mics": mics, "outputs": outs }))
        }
        "test_record" => {
            if running.lock().unwrap_or_else(|e| e.into_inner()).is_none() { return Err("switch Mic Tools on first".into()) }
            let secs: f32 = param(&params, "seconds").unwrap_or(5.0);
            let mut r = live.rec.lock().unwrap_or_else(|e| e.into_inner());
            r.buf.clear(); r.done = None; r.want = (secs.clamp(1.0, 15.0) * RATE as f32) as usize;
            Ok(Value::Null)
        }
        "test_status" => {
            let r = live.rec.lock().unwrap_or_else(|e| e.into_inner());
            Ok(json!({ "recording": r.want > 0, "progress": if r.want > 0 { r.buf.len() as f32 / r.want as f32 } else { 0.0 }, "ready": r.done.is_some() }))
        }
        "test_play" => {
            let s = live.rec.lock().unwrap_or_else(|e| e.into_inner()).done.clone().ok_or("record something first")?;
            play_back(s).map(|_| Value::Null)
        }
        "health" => health::report().map(|r| serde_json::to_value(r).unwrap()),
        "set_endpoint" => health::set_endpoint(&param::<String>(&params, "id")?, param(&params, "muted").ok(), param(&params, "volume").ok()).map(|_| Value::Null),
        "set_hardware" => health::set_hardware(&param::<String>(&params, "id")?, param(&params, "index")?, param(&params, "muted").ok(), param(&params, "db").ok()).map(|_| Value::Null),
        "allow_privacy" => health::allow_privacy().map(|_| Value::Null),
        "set_default" => health::set_default(&param::<String>(&params, "id")?, param(&params, "comm_only").unwrap_or(false)).map(|_| Value::Null),
        "open" => health::open(&param::<String>(&params, "what")?).map(|_| Value::Null),
        "summary" => Ok(json!({ "running": running.lock().unwrap_or_else(|e| e.into_inner()).is_some(), "text": if running.lock().unwrap_or_else(|e| e.into_inner()).is_some() { "Cleaning your mic" } else { "Off" } })),
        other => Err(format!("unknown method {other}")),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_when_empty() {
        let c: Config = serde_json::from_str("{}").unwrap();
        assert!(!c.enabled && c.denoise && c.limiter && !c.monitor);
        assert_eq!(c.hp_hz, 80.0);
        assert_eq!(c.gate_db, -100.0);
        assert_eq!(c.monitor_db, -6.0);
        assert_eq!(c.denoise_mix, 1.0);
    }

    #[test]
    fn config_partial_and_round_trip() {
        let c: Config = serde_json::from_str(r#"{"enabled":true,"mic":"m1","gain_db":3.5,"unknown":1}"#).unwrap();
        assert!(c.enabled);
        assert_eq!(c.mic.as_deref(), Some("m1"));
        assert_eq!(c.gain_db, 3.5);
        assert_eq!(c.hp_hz, 80.0);
        let back: Config = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.mic, c.mic);
        assert_eq!(back.gain_db, 3.5);
    }

    #[test]
    fn db_lin_math() {
        assert!((lin(0.0) - 1.0).abs() < 1e-6);
        assert!((lin(20.0) - 10.0).abs() < 1e-4);
        assert!((lin(-6.0206) - 0.5).abs() < 1e-3);
        assert_eq!(db(0.0), -120.0);
        assert!((db(1.0)).abs() < 1e-6);
        assert!((db(lin(-12.0)) + 12.0).abs() < 1e-3);
    }

    fn gain_at(mut f: Biquad, hz: f32) -> f32 {
        let n = 48_000;
        let mut peak = 0f32;
        for i in 0..n {
            let x = (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin();
            let y = f.run(x);
            if i > n / 2 { peak = peak.max(y.abs()); }
        }
        peak
    }

    #[test]
    fn pass_filter_is_identity() {
        let mut f = Biquad::pass();
        assert_eq!(f.run(0.3), 0.3);
    }

    #[test]
    fn highpass_cuts_lows_keeps_highs() {
        assert!(gain_at(Biquad::highpass(200.0), 20.0) < 0.05);
        assert!((gain_at(Biquad::highpass(200.0), 5000.0) - 1.0).abs() < 0.05);
    }

    #[test]
    fn shelf_and_peak_apply_requested_gain() {
        let g = gain_at(Biquad::lowshelf(180.0, 6.0), 40.0);
        assert!((db(g) - 6.0).abs() < 0.5, "{}", db(g));
        let g = gain_at(Biquad::peak(4000.0, 0.9, -6.0), 4000.0);
        assert!((db(g) + 6.0).abs() < 0.3, "{}", db(g));
        let g = gain_at(Biquad::peak(4000.0, 0.9, 6.0), 100.0);
        assert!(db(g).abs() < 0.5);
    }

    #[test]
    fn chain_skips_inactive_stages() {
        let c = chain(&Config { hp_hz: 0.0, warmth_db: 0.0, presence_db: 0.02, ..Config::default() });
        for f in [c.hp, c.warm, c.pres] {
            assert_eq!((f.b0, f.b1, f.b2, f.a1, f.a2), (1.0, 0.0, 0.0, 0.0, 0.0));
        }
        let c = chain(&Config { hp_hz: 100.0, warmth_db: 3.0, presence_db: -3.0, ..Config::default() });
        assert_ne!(c.hp.b1, 0.0);
        assert_ne!(c.warm.a1, 0.0);
        assert_ne!(c.pres.a1, 0.0);
    }
}
