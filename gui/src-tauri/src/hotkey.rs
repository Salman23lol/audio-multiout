//! Global shortcuts, through `RegisterHotKey`: one that shows or hides the
//! window, and any number that jump straight to a page.
//!
//! Not through the app's own keyboard hook, although one is right there: the
//! hook dies whenever somebody flips "Disable keyboard mapping" in the tray,
//! and the way back to a hidden window must not be a casualty of turning the
//! remapper off. `RegisterHotKey` is also the polite way to hold a system-wide
//! combination — Windows arbitrates it, and a combination another program
//! already holds is refused with an error this app can show, rather than two
//! programs both acting on one keystroke.
//!
//! A hotkey is delivered as a message to the thread that registered it, so one
//! worker thread owns every registration and pumps messages for its whole life
//! — the same shape as the keyboard hook's thread, for the same reason.

use std::sync::Mutex;
use std::sync::mpsc;

use tauri::{Emitter, Manager};

/// The show/hide combination applied when nothing has been chosen yet.
pub const DEFAULT_COMBO: &str = "Alt+W";

/// The default before Alt+W; a settings file still holding it is moved over.
pub const OLD_DEFAULT_COMBO: &str = "Ctrl+Alt+M";

/// The pages a shortcut may open, by the ids the interface routes on.
///
/// A fixed list rather than whatever the settings file says: the id is
/// emitted to the page and stored in the file, and neither place should be
/// able to invent one.
pub const PAGES: &[&str] = &[
    "dashboard",
    "audio",
    "equalizer",
    "apps",
    "rooms",
    "keyboard",
    "cursors",
    "profiles",
    "activity",
    "settings",
];

/// Things a shortcut can do that are not opening a page.
///
/// Volume from the keyboard is the reason this app has global shortcuts at
/// all for half its users: the media keys already talk to the *player*, and
/// nothing talked to the outputs.
pub const ACTIONS: &[&str] = &["volume-up", "volume-down", "mute"];

/// What one registered combination does when pressed.
enum Act {
    ToggleWindow,
    OpenPage(String),
    VolumeUp,
    VolumeDown,
    MuteAll,
}

/// One combination, parsed and ready to register.
struct Binding {
    mods: u32,
    key: u32,
    act: Act,
    /// What the failure report calls it — the page id, or "show/hide".
    label: String,
}

/// Owns the worker thread holding every registration.
///
/// One live thread at a time: applying new settings stops the old thread
/// first, and Windows frees a thread's hotkeys when it ends, so ending the
/// thread is the unregister.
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
        // keyboard that can no longer type the letter M, system-wide.
        // Requiring a modifier costs the macro pad little and saves everyone
        // else.
        return Err("a shortcut needs at least one of Ctrl, Alt, Shift or Win".into());
    }
    // Fire once per press, not repeatedly while held.
    Ok(((mods | MOD_NOREPEAT).0, key))
}

/// Rebuild every registration from the settings.
///
/// Returns what could not be put in force, each with why, while everything
/// else stands: a stale page shortcut some other program now owns must not
/// cost the show/hide shortcut at startup. An empty list means everything the
/// settings ask for is registered.
pub fn apply_settings(
    app: &tauri::AppHandle,
    s: &crate::settings::Settings,
) -> Vec<(String, String)> {
    let mut failures = Vec::new();
    let mut bindings = Vec::new();

    let mut add = |combo: &str, act: Act, label: String| match parse(combo) {
        Ok((mods, key)) => bindings.push(Binding {
            mods,
            key,
            act,
            label,
        }),
        Err(e) => failures.push((label, e)),
    };

    if !s.toggle_hotkey.trim().is_empty() {
        add(&s.toggle_hotkey, Act::ToggleWindow, "show/hide".into());
    }
    for (page, combo) in &s.page_hotkeys {
        if combo.trim().is_empty() {
            continue;
        }
        let act = match page.as_str() {
            "volume-up" => Act::VolumeUp,
            "volume-down" => Act::VolumeDown,
            "mute" => Act::MuteAll,
            p if PAGES.contains(&p) => Act::OpenPage(page.clone()),
            // A settings file from a build that had a target this one does
            // not. Not worth failing over; it simply cannot act here.
            _ => continue,
        };
        add(combo, act, page.clone());
    }

    // Two shortcuts on one combination would race at Windows' arbitration and
    // one of them would lose with a confusing "another program holds it".
    // Catch it here, where it can be said plainly.
    for i in 0..bindings.len() {
        for j in (i + 1)..bindings.len() {
            if bindings[i].mods == bindings[j].mods && bindings[i].key == bindings[j].key {
                failures.push((
                    bindings[j].label.clone(),
                    format!("that shortcut is already used for {}", bindings[i].label),
                ));
            }
        }
    }
    failures
        .iter()
        .for_each(|(l, _)| bindings.retain(|b| &b.label != l));

    failures.extend(swap_worker(app, bindings));
    failures
}

/// Stop the old worker and start one holding `bindings`. Returns the
/// registrations Windows refused.
fn swap_worker(app: &tauri::AppHandle, bindings: Vec<Binding>) -> Vec<(String, String)> {
    let state = app.state::<Hotkeys>();

    if let Some(w) = state.worker.lock().unwrap().take() {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        unsafe {
            let _ = PostThreadMessageW(w.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        let _ = w.handle.join();
    }
    if bindings.is_empty() {
        return Vec::new();
    }

    // Registration happens on the worker, because the hotkey is delivered to
    // whichever thread registered it. What was refused comes back over a
    // channel so it can be shown, rather than becoming a log line nobody
    // reads.
    let (ready_tx, ready_rx) = mpsc::channel::<(u32, Vec<(String, String)>)>();
    let handle = {
        let app = app.clone();
        std::thread::Builder::new()
            .name("multiout-hotkey".into())
            .spawn(move || hotkey_thread(&app, bindings, &ready_tx))
    };
    let handle = match handle {
        Ok(h) => h,
        Err(e) => {
            return vec![(
                "shortcuts".into(),
                format!("could not start the shortcut thread: {e}"),
            )];
        }
    };

    match ready_rx.recv() {
        Ok((thread_id, refused)) => {
            *state.worker.lock().unwrap() = Some(Worker { thread_id, handle });
            refused
        }
        Err(_) => {
            let _ = handle.join();
            vec![(
                "shortcuts".into(),
                "the shortcut thread stopped before it started".into(),
            )]
        }
    }
}

fn hotkey_thread(
    app: &tauri::AppHandle,
    bindings: Vec<Binding>,
    ready: &mpsc::Sender<(u32, Vec<(String, String)>)>,
) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

    let thread_id = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };

    let mut held: Vec<(i32, &Binding)> = Vec::new();
    let mut refused = Vec::new();
    for (i, b) in bindings.iter().enumerate() {
        let id = i as i32 + 1;
        let ok = unsafe { RegisterHotKey(None, id, HOT_KEY_MODIFIERS(b.mods), b.key) };
        match ok {
            Ok(()) => held.push((id, b)),
            Err(e) => {
                // 0x581 is ERROR_HOTKEY_ALREADY_REGISTERED, the refusal worth
                // words of its own: the combination is fine, somebody else got
                // there first.
                let why = if e.code().0 as u32 & 0xFFFF == 0x581 {
                    "another program is already using that shortcut".to_string()
                } else {
                    format!("Windows refused the shortcut: {e}")
                };
                refused.push((b.label.clone(), why));
            }
        }
    }

    if ready.send((thread_id, refused)).is_err() || held.is_empty() {
        for (id, _) in &held {
            unsafe {
                let _ = UnregisterHotKey(None, *id);
            }
        }
        return;
    }

    let mut msg = MSG::default();
    // GetMessage answers 0 for WM_QUIT, which is how the worker is ended.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message != WM_HOTKEY {
            continue;
        }
        let id = msg.wParam.0 as i32;
        let Some((_, b)) = held.iter().find(|(held_id, _)| *held_id == id) else {
            continue;
        };
        match &b.act {
            Act::ToggleWindow => crate::toggle_window(app),
            Act::OpenPage(page) => {
                // The window first, then the page: the event only means
                // something to a page that is on screen to receive it, and
                // the interface validates the id against its own routes.
                crate::show_window(app);
                let _ = app.emit("show-view", page.clone());
            }
            // Five percent a press: small enough to land on a level, large
            // enough that holding the combination gets somewhere.
            Act::VolumeUp => crate::nudge_outputs(app, 0.05),
            Act::VolumeDown => crate::nudge_outputs(app, -0.05),
            Act::MuteAll => crate::toggle_mute_all(app),
        }
    }
    for (id, _) in &held {
        unsafe {
            let _ = UnregisterHotKey(None, *id);
        }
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
