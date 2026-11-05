//! Measuring how late each output is, so they can be lined up.
//!
//! Every device adds its own delay — Bluetooth most of all — and mirroring
//! plays them all at once, so a slow one lags behind. This plays a short
//! tone burst through one device and listens for it with a microphone. The
//! microphone's own delay and the playback buffer are the same for every
//! device, so the *differences* between the measured times are exactly the
//! delays to add to the faster devices.

use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use ringbuf::traits::{Consumer, Observer, Producer};

use crate::input::Microphone;
use crate::playback::Playback;

const RATE: u32 = 48_000;

fn burst() -> Vec<f32> {
    // 12 ms of 1.5 kHz with a short fade at each end: loud, short, and in the
    // band every speaker and microphone handles well.
    let n = (RATE as usize * 12) / 1000;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let env = (i.min(n - i) as f32 / 48.0).min(1.0);
            (t * 1500.0 * std::f32::consts::TAU).sin() * 0.85 * env
        })
        .collect()
}

/// Milliseconds from handing a burst to `device` until `mic` hears it,
/// median of `tries`. Only meaningful compared with other devices.
pub fn measure(device: &str, mic: Option<&str>, tries: usize) -> Result<f32> {
    let (_mic, mut input) = Microphone::open(mic, RATE, 1, 3_000)?;
    let (_play, mut out) = Playback::open(device, RATE, 1, 40)?;
    let pull = |input: &mut ringbuf::HeapCons<f32>, buf: &mut Vec<f32>| {
        let n = input.occupied_len();
        let start = buf.len();
        buf.resize(start + n, 0.0);
        let got = input.pop_slice(&mut buf[start..]);
        buf.truncate(start + got);
    };
    let mut scratch: Vec<f32> = Vec::new();
    // Let both streams settle, and keep the playback fed with silence.
    let silence = vec![0f32; 480];
    let settle = Instant::now();
    while settle.elapsed() < Duration::from_millis(500) {
        out.push_slice(&silence);
        pull(&mut input, &mut scratch);
        std::thread::sleep(Duration::from_millis(10));
    }
    if scratch.iter().all(|x| *x == 0.0) {
        bail!("that microphone is sending pure silence — it is muted or unplugged. Unmute it in Windows sound settings (Recording) and try again.");
    }
    scratch.clear();

    let tone = burst();
    let mut results = Vec::new();
    for _ in 0..tries {
        // Noise floor from a quiet moment.
        let mut floor: Vec<f32> = Vec::new();
        let q = Instant::now();
        while q.elapsed() < Duration::from_millis(250) {
            out.push_slice(&silence);
            pull(&mut input, &mut floor);
            std::thread::sleep(Duration::from_millis(10));
        }
        let noise = floor.iter().fold(0f32, |m, s| m.max(s.abs()));
        let threshold = (noise * 4.0).max(0.01);

        // The burst goes in now; everything the mic delivers from here on is
        // compared against this sample count.
        let mut rec: Vec<f32> = Vec::new();
        pull(&mut input, &mut rec);
        rec.clear();
        out.push_slice(&tone);
        let listen = Instant::now();
        let mut found = None;
        while listen.elapsed() < Duration::from_millis(900) {
            out.push_slice(&silence);
            pull(&mut input, &mut rec);
            if let Some(i) = rec.iter().position(|s| s.abs() > threshold) {
                found = Some(i);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Let the room go quiet before the next try.
        let rest = Instant::now();
        while rest.elapsed() < Duration::from_millis(300) {
            out.push_slice(&silence);
            pull(&mut input, &mut scratch);
            scratch.clear();
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(i) = found {
            results.push(i as f32 * 1000.0 / RATE as f32);
        }
    }
    if results.is_empty() {
        bail!("the microphone did not hear {device}. If it is muted in Windows sound settings, unmute it; otherwise move it nearer the speakers and turn them up a little.");
    }
    results.sort_by(|a, b| a.partial_cmp(b).unwrap());
    Ok(results[results.len() / 2])
}

/// The delay to give each device so they all line up with the slowest.
pub fn delays(latencies: &[(String, f32)]) -> Result<Vec<(String, u32)>> {
    let slowest = latencies.iter().map(|(_, l)| *l).fold(f32::MIN, f32::max);
    if latencies.is_empty() {
        return Err(anyhow!("nothing to line up"));
    }
    Ok(latencies.iter().map(|(n, l)| (n.clone(), (slowest - l).round().max(0.0) as u32)).collect())
}

#[cfg(test)]
mod tests {
    use super::delays;
    fn l(v: &[(&str, f32)]) -> Vec<(String, f32)> { v.iter().map(|(n, x)| (n.to_string(), *x)).collect() }

    #[test]
    fn aligns_to_slowest() {
        let d = delays(&l(&[("a", 20.0), ("bt", 180.4), ("c", 100.6)])).unwrap();
        assert_eq!(d, vec![("a".into(), 160), ("bt".into(), 0), ("c".into(), 80)]);
    }
    #[test]
    fn empty_is_error_and_single_is_zero() {
        assert!(delays(&[]).is_err());
        assert_eq!(delays(&l(&[("a", 5.0)])).unwrap()[0].1, 0);
    }
}
