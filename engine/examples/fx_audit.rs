//! Measures what each effect actually does at maximum, so "it feels like
//! nothing happens" can be checked rather than argued about.

use multiout_engine::dsp::{EqSettings, Processor};

const FS: u32 = 48_000;

fn sine(hz: f32, amp: f32, secs: f32) -> Vec<f32> {
    let n = (FS as f32 * secs) as usize;
    (0..n)
        .map(|i| (std::f32::consts::TAU * hz * i as f32 / FS as f32).sin() * amp)
        .collect()
}

fn rms_db(s: &[f32]) -> f32 {
    let sum: f64 = s.iter().map(|v| (*v as f64) * (*v as f64)).sum();
    20.0 * ((sum / s.len() as f64).sqrt().max(1e-12)).log10() as f32
}

/// Level change the chain applies to a steady tone.
fn at(mut s: EqSettings, hz: f32, amp: f32) -> f32 {
    s.enabled = true;
    let input = sine(hz, amp, 1.0);
    let mut out = input.clone();
    Processor::new(&s, FS, 1).process(&mut out);
    rms_db(&out[8000..]) - rms_db(&input[8000..])
}

/// Ratio of side energy to mid energy, i.e. how wide the image is.
fn side_over_mid(v: &[f32]) -> f64 {
    let (mut mid, mut side) = (0.0f64, 0.0f64);
    for f in v.chunks(2) {
        let m = ((f[0] + f[1]) * 0.5) as f64;
        let s = ((f[0] - f[1]) * 0.5) as f64;
        mid += m * m;
        side += s * s;
    }
    side / mid.max(1e-12)
}

fn main() {
    let base = EqSettings {
        enabled: true,
        ..Default::default()
    };

    println!("effect             measurement");
    println!("-----------------------------------------------------------");

    let mut s = base.clone();
    s.bass_boost = 10.0;
    println!(
        "Bass Boost 10      60 Hz {:+.1} dB    1 kHz {:+.1} dB",
        at(s.clone(), 60.0, 0.2),
        at(s, 1000.0, 0.2)
    );

    let mut s = base.clone();
    s.clarity = 10.0;
    println!(
        "Clarity 10         8 kHz {:+.1} dB    300 Hz {:+.1} dB",
        at(s.clone(), 8000.0, 0.2),
        at(s, 300.0, 0.2)
    );

    let mut s = base.clone();
    s.dynamic_boost = 10.0;
    println!(
        "Dynamic Boost 10   quiet {:+.1} dB    loud {:+.1} dB",
        at(s.clone(), 1000.0, 0.03),
        at(s, 1000.0, 0.6)
    );

    // Stereo with two different tones, so there is a side signal to widen.
    let mut s = base.clone();
    s.surround = 10.0;
    let l = sine(440.0, 0.2, 1.0);
    let r = sine(660.0, 0.2, 1.0);
    let stereo: Vec<f32> = l.iter().zip(&r).flat_map(|(a, b)| [*a, *b]).collect();
    let mut out = stereo.clone();
    Processor::new(&s, FS, 2).process(&mut out);
    println!(
        "Surround 10        side/mid {:.2} -> {:.2}",
        side_over_mid(&stereo),
        side_over_mid(&out)
    );

    // The case that feels broken: material where both channels are identical
    // has no side signal at all, so there is nothing to widen.
    let mono: Vec<f32> = l.iter().flat_map(|a| [*a, *a]).collect();
    let mut mono_out = mono.clone();
    Processor::new(&s, FS, 2).process(&mut mono_out);
    let diff = mono_out
        .chunks(2)
        .map(|f| (f[0] - f[1]).abs())
        .fold(0.0f32, f32::max);
    println!("Surround 10        on centred content: max L-R gap {diff:.6}");

    let mut s = base.clone();
    s.ambience = 10.0;
    let mut audio = sine(1000.0, 0.3, 1.0);
    audio.extend(std::iter::repeat_n(0.0, FS as usize / 2));
    let mut out = audio.clone();
    Processor::new(&s, FS, 1).process(&mut out);
    println!(
        "Ambience 10        during {:+.1} dB    tail {:.1} dBFS",
        rms_db(&out[8000..FS as usize]) - rms_db(&audio[8000..FS as usize]),
        rms_db(&out[FS as usize + 3000..])
    );
}
