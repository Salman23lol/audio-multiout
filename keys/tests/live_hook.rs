//! End-to-end tests against the real Windows keyboard hook.
//!
//! These install a genuine system-wide hook and inject real key events, so they
//! are `#[ignore]`d by default: run them deliberately with
//! `cargo test -p multiout-keys -- --ignored`.
//!
//! They deliberately use F13 and F14, which no physical key on a normal
//! keyboard produces and which no application acts on, so nothing types into
//! whatever happens to be focused.

#![cfg(windows)]

use std::thread::sleep;
use std::time::Duration;

use multiout_keys::{Action, KeyConfig, KeyEngine, Profile, Remap};
use multiout_keys::Key;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
};

fn key(name: &str) -> Key {
    Key::parse(name).unwrap()
}

/// Inject a key event as if it came from the hardware. `dwExtraInfo` is 0, so
/// the hook treats it as real input rather than its own injection.
fn inject(vk: u16, up: bool) {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    unsafe {
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

fn is_down(vk: u16) -> bool {
    // The high bit of GetAsyncKeyState means "currently down".
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

fn config(remaps: Vec<Remap>) -> KeyConfig {
    KeyConfig {
        double_tap_ms: 250,
        enabled: true,
        profiles: vec![Profile {
            remaps,
            ..Profile::new("Test")
        }],
    }
}

#[test]
#[ignore = "installs a real system-wide keyboard hook"]
fn a_blocked_key_is_swallowed_before_it_reaches_anything() {
    let engine = KeyEngine::start(config(vec![Remap {
        on_double: None,
        enabled: true,
        from: key("F13"),
        to: Action::Block,
    }]))
    .expect("hook should install");

    sleep(Duration::from_millis(200));
    let before = engine.stats().remapped.load(std::sync::atomic::Ordering::Relaxed);

    inject(key("F13").code(), false);
    inject(key("F13").code(), true);
    sleep(Duration::from_millis(200));

    let after = engine.stats().remapped.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        after >= before + 2,
        "expected the press and release to be swallowed, counter went {before} -> {after}"
    );

    // Blocking must inject nothing at all.
    assert!(!is_down(key("F13").code()), "F13 should not be held down");
}

#[test]
#[ignore = "installs a real system-wide keyboard hook"]
fn a_remapped_key_actually_presses_its_target() {
    let engine = KeyEngine::start(config(vec![Remap {
        on_double: None,
        enabled: true,
        from: key("F13"),
        to: Action::key(key("F14")),
    }]))
    .expect("hook should install");
    sleep(Duration::from_millis(200));

    inject(key("F13").code(), false);
    sleep(Duration::from_millis(150));

    // The whole point: pressing F13 must leave F14 held, not F13.
    let f14_down = is_down(key("F14").code());

    inject(key("F13").code(), true);
    sleep(Duration::from_millis(150));
    let f14_after_release = is_down(key("F14").code());

    // Release F14 by hand if anything went wrong, so the test can never leave
    // a key stuck down on the user's machine.
    if f14_after_release {
        drop(engine);
        inject(key("F14").code(), true);
    }

    assert!(f14_down, "F13 should have pressed F14");
    assert!(!f14_after_release, "releasing F13 should have released F14");
}

#[test]
#[ignore = "installs a real system-wide keyboard hook"]
fn unmapped_keys_are_left_completely_alone() {
    let engine = KeyEngine::start(config(vec![Remap {
        on_double: None,
        enabled: true,
        from: key("F13"),
        to: Action::key(key("F14")),
    }]))
    .expect("hook should install");
    sleep(Duration::from_millis(200));

    let before = engine.stats().remapped.load(std::sync::atomic::Ordering::Relaxed);
    inject(key("F15").code(), false);
    inject(key("F15").code(), true);
    sleep(Duration::from_millis(200));
    let after = engine.stats().remapped.load(std::sync::atomic::Ordering::Relaxed);

    assert_eq!(
        before, after,
        "an unmapped key must pass through without being counted as remapped"
    );
}

#[test]
#[ignore = "installs a real system-wide keyboard hook"]
fn disabling_the_hook_restores_normal_typing() {
    let engine = KeyEngine::start(config(vec![Remap {
        on_double: None,
        enabled: true,
        from: key("F13"),
        to: Action::Block,
    }]))
    .expect("hook should install");
    sleep(Duration::from_millis(200));

    let before = engine.stats().remapped.load(std::sync::atomic::Ordering::Relaxed);
    inject(key("F13").code(), false);
    inject(key("F13").code(), true);
    sleep(Duration::from_millis(200));
    assert!(
        engine.stats().remapped.load(std::sync::atomic::Ordering::Relaxed) > before,
        "sanity: the mapping should be active first"
    );

    // Dropping the engine must unhook, leaving the keyboard untouched.
    engine.stop();
    sleep(Duration::from_millis(200));

    // Nothing to assert against a counter that no longer exists; what matters
    // is that this does not hang, panic, or leave the hook installed. A second
    // engine installing cleanly is good evidence the first one let go.
    let again = KeyEngine::start(config(vec![])).expect("hook should install again");
    sleep(Duration::from_millis(100));
    again.stop();
}
