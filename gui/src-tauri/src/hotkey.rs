//! The global show/hide shortcut, through `RegisterHotKey`.
//!
//! Not through the app's own keyboard hook, although one is right there: the
//! hook dies whenever somebody flips "Disable keyboard mapping" in the tray,
//! and the way back to a hidden window must not be a casualty of turning the
//! remapper off. `RegisterHotKey` is also the polite way to hold a system-wide
//! combination — Windows arbitrates it, and a combination another program
//! already holds is refused with an error this app can show, rather than two
//! programs both acting on one keystroke.
//!
//! A hotkey is delivered as a message to the thread that registered it, so a
//! worker thread owns the registration and pumps messages for its whole life —
//! the same shape as the keyboard hook's thread, for the same reason.

use std::sync::Mutex;
use std::sync::mpsc;

use tauri::Manager;

/// The combination applied when nothing has been chosen yet.
pub const DEFAULT_COMBO: &str = "Ctrl+Alt+M";

/// Identifies our one registration to Windows; any fixed value works.
const HOTKEY_ID: i32 = 1;

/// Owns the worker thread holding the registration.
///
/// One live registration at a time: applying a new combination stops the old
/// thread first, so there is never a moment with two hotkeys both meaning
/// "toggle the window".
#[derive(Default)]
pub struct Hotkeys {
    worker: Mutex<Option<Worker>>,
}

struct Worker {
    thread_id: u32,
    handle: std::thread::JoinHandle<()>,
}

/// A combination string taken apart: modifier flags and the main key.
///
/// The format is what the settings file stores and the page displays —
/// `"Ctrl+Alt+M"` — with the key names the keyboard page already uses.
fn parse(combo: &str) -> Result<(u32, u32), String> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    };

    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut key: Option<u32> = None;

    for part in combo.split('+') {
        let part = part.trim();
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            "" => return Err("that shortcut has an empty part".into()),
            _ => {
                if key.is_some() {
                    return Err("a shortcut can only have one main key".into());
                }
                let k = multiout_keys::Key::parse(part)
                    .ok_or_else(|| format!("no key called \"{part}\""))?;
                key = Some(u32::from(k.code()));
            }
        }
    }

    let key = key.ok_or("a shortcut needs a main key, not only modifiers")?;
    if mods.0 == 0 {
        // A bare F13 on a macro pad would be legitimate; a bare M is a
        // keyboard that can no longer type the letter M, system-wide. Requiring
        // a modifier costs the macro pad little and saves everyone else.
        return Err("a shortcut needs at least one of Ctrl, Alt, Shift or Win".into());
    }
    // Fire once per press, not repeatedly while held.
    Ok(((mods | MOD_NOREPEAT).0, key))
}

/// Put a combination in force, replacing whatever was registered before.
///
/// An empty string means none, which is a setting rather than an error: it is
/// how the shortcut is turned off. Errors are Windows refusing the
/// registration — almost always because another program holds it.
pub fn apply(app: &tauri::AppHandle, combo: &str) -> Result<(), String> {
    let state = app.state::<Hotkeys>();

    // Stop the old registration first. Windows frees a hotkey when the thread
    // that registered it ends, so ending the thread is the unregister.
    if let Some(w) = state.worker.lock().unwrap().take() {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        unsafe {
            let _ = PostThreadMessageW(w.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        let _ = w.handle.join();
    }

    let combo = combo.trim();
    if combo.is_empty() {
        return Ok(());
    }
    let (mods, key) = parse(combo)?;

    // The registration happens on the worker, because the hotkey is delivered
    // to whichever thread registered it. The result comes back over a channel
    // so a refused combination is an error here, where it can be shown, rather
    // than a log line nobody reads.
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
    let handle = {
        let app = app.clone();
        std::thread::Builder::new()
            .name("multiout-hotkey".into())
            .spawn(move || hotkey_thread(&app, mods, key, &ready_tx))
            .map_err(|e| format!("could not start the shortcut thread: {e}"))?
    };

    match ready_rx.recv() {
        Ok(Ok(thread_id)) => {
            *state.worker.lock().unwrap() = Some(Worker { thread_id, handle });
            Ok(())
        }
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => {
            let _ = handle.join();
            Err("the shortcut thread stopped before it started".into())
        }
    }
}

fn hotkey_thread(
    app: &tauri::AppHandle,
    mods: u32,
    key: u32,
    ready: &mpsc::Sender<Result<u32, String>>,
) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

    let thread_id = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };

    let registered = unsafe { RegisterHotKey(None, HOTKEY_ID, HOT_KEY_MODIFIERS(mods), key) };
    if let Err(e) = registered {
        // 0x581 is ERROR_HOTKEY_ALREADY_REGISTERED, the refusal worth words
        // of its own: the combination is fine, somebody else got there first.
        let msg = if e.code().0 as u32 & 0xFFFF == 0x581 {
            "another program is already using that shortcut".to_string()
        } else {
            format!("Windows refused the shortcut: {e}")
        };
        let _ = ready.send(Err(msg));
        return;
    }
    if ready.send(Ok(thread_id)).is_err() {
        unsafe {
            let _ = UnregisterHotKey(None, HOTKEY_ID);
        }
        return;
    }

    let mut msg = MSG::default();
    // GetMessage answers 0 for WM_QUIT, which is how `apply` ends this thread.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_HOTKEY {
            crate::toggle_window(app);
        }
    }
    unsafe {
        let _ = UnregisterHotKey(None, HOTKEY_ID);
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn the_default_combination_parses_to_what_windows_expects() {
        let (mods, key) = parse("Ctrl+Alt+M").expect("the default must parse");
        assert_eq!(key, u32::from(b'M'));
        // Alt (1) + Control (2) + the no-repeat flag (0x4000).
        assert_eq!(mods, 0x4003);
    }

    #[test]
    fn spacing_and_case_are_forgiven() {
        assert!(parse(" ctrl + shift + F9 ").is_ok());
    }

    #[test]
    fn a_bare_letter_is_refused() {
        // Registering it would make that letter untypeable, system-wide.
        assert!(parse("M").is_err());
    }

    #[test]
    fn modifiers_alone_are_refused() {
        assert!(parse("Ctrl+Alt").is_err());
    }

    #[test]
    fn a_key_that_does_not_exist_is_named_in_the_refusal() {
        let err = parse("Ctrl+Fish").unwrap_err();
        assert!(err.contains("Fish"), "{err}");
    }

    #[test]
    fn two_main_keys_are_refused() {
        assert!(parse("Ctrl+A+B").is_err());
    }
}
