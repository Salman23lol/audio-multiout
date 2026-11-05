//! Peak level from each microphone for 2 s: cargo run -p multiout-engine --example mic_probe
use ringbuf::traits::{Consumer, Observer};
fn main() {
    for d in multiout_engine::input::input_devices().unwrap_or_default() {
        match multiout_engine::input::Microphone::open(Some(&d.name), 48_000, 1, 2_000) {
            Ok((_m, mut c)) => {
                std::thread::sleep(std::time::Duration::from_millis(2000));
                let mut buf = vec![0f32; c.occupied_len()];
                let n = c.pop_slice(&mut buf);
                let peak = buf[..n].iter().fold(0f32, |a, s| a.max(s.abs()));
                println!("{:<45} samples={:>6} peak={:.5}", d.name, n, peak);
            }
            Err(e) => println!("{:<45} ERROR {e:#}", d.name),
        }
    }
}
