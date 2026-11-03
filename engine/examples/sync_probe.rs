//! Measure one output's latency by ear: cargo run -p multiout-engine --example sync_probe -- "<output>" "<mic>"
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let out = a.get(1).map(String::as_str).unwrap_or("Speakers (USB Audio Device)");
    let mic = a.get(2).map(String::as_str);
    match multiout_engine::sync::measure(out, mic, 3) {
        Ok(ms) => println!("{out}: {ms:.1} ms"),
        Err(e) => println!("{out}: ERROR {e:#}"),
    }
}
