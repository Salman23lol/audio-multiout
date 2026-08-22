//! Diagnostic: install the hook exactly as the app does, then report what it
//! sees. Run it, inject keys from another process, and watch the counters.

use std::time::Duration;

use multiout_keys::{Action, KeyConfig, KeyEngine, Profile, Remap, Key};

fn main() {
    let cfg = KeyConfig {
        double_tap_ms: 250,
        enabled: true,
        profiles: vec![Profile {
            remaps: vec![Remap {
                on_double: None,
                enabled: true,
                from: Key::parse("F13").unwrap(),
                to: Action::key(Key::parse("F14").unwrap()),
            }],
            ..Profile::new("Probe")
        }],
    };

    let engine = KeyEngine::start(cfg).expect("hook should install");
    println!("hook installed; watching for 12s");

    for i in 0..12 {
        std::thread::sleep(Duration::from_secs(1));
        let s = engine.stats();
        println!(
            "t={i}s  seen={}  remapped={}  rehooks={}  foreground={:?}",
            s.seen.load(std::sync::atomic::Ordering::Relaxed),
            s.remapped.load(std::sync::atomic::Ordering::Relaxed),
            s.rehooks.load(std::sync::atomic::Ordering::Relaxed),
            s.foreground.lock().unwrap().clone()
        );
    }
}
