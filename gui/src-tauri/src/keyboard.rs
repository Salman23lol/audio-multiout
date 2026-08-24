//! Tauri glue for the keyboard mapper.
//!
//! The hook engine owns its own thread, so this layer only holds it, persists
//! the configuration, and exposes both to the frontend.

use std::sync::Mutex;

use multiout_keys::{KeyConfig, KeyEngine, NAMED};
use serde::Serialize;
use tauri::Manager;

#[derive(Default)]
pub struct KeyboardState {
    engine: Mutex<Option<KeyEngine>>,
    config: Mutex<KeyConfig>,
}

#[derive(Serialize)]
pub struct KeysStatus {
    /// Whether the hook is currently installed.
    running: bool,
    /// Executable owning the foreground window.
    foreground: Option<String>,
    /// Profile currently in effect.
    profile: Option<String>,
    /// Layers being held right now.
    layers: Vec<String>,
    /// Key events changed or swallowed since the hook started.
    remapped: u64,
    /// Keys held down right now, for lighting up the on-screen board.
    pressed: Vec<String>,
    /// Every key event the hook was handed. Distinguishes "hook is dead" from
    /// "hook is alive but your mapping does not match anything".
    seen: u64,
    /// Times the watchdog has reinstalled the hook.
    rehooks: u64,
}

fn path(app: &tauri::AppHandle) -> Option<std::path::PathBuf> {
    Some(app.path().app_config_dir().ok()?.join("keys.json"))
}

/// Read the saved mapping, falling back to a starter configuration the first
/// time so the UI has something to show rather than an empty screen.
pub fn load(app: &tauri::AppHandle) -> KeyConfig {
    let Some(p) = path(app) else {
        return starter();
    };
    let mut cfg: KeyConfig = match std::fs::read_to_string(&p) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|_| starter()),
        Err(_) => starter(),
    };
    // A window of zero means "match the mouse", resolved here because the
    // mapper itself makes no Win32 calls.
    if cfg.double_tap_ms == 0 {
        cfg.double_tap_ms = multiout_keys::system_double_tap_ms();
    }
    cfg
}

fn save_to_disk(app: &tauri::AppHandle, cfg: &KeyConfig) -> Result<(), String> {
    let p = path(app).ok_or("no config directory available")?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(&p, text).map_err(|e| format!("writing {}: {e}", p.display()))
}

/// A single disabled profile, so the first run shows the shape of things
/// without changing anybody's keyboard until they ask for it.
fn starter() -> KeyConfig {
    KeyConfig {
        double_tap_ms: 250,
        enabled: false,
        profiles: vec![multiout_keys::Profile::new("Default")],
    }
}

/// Start or stop the hook to match `cfg.enabled`, and push the config to a
/// hook that is already running.
pub fn apply(state: &KeyboardState, cfg: &KeyConfig) -> Result<(), String> {
    let mut slot = state.engine.lock().unwrap();
    if cfg.enabled {
        match slot.as_ref() {
            Some(engine) => engine.set_config(cfg.clone()),
            None => *slot = Some(KeyEngine::start(cfg.clone())?),
        }
    } else {
        // Dropping the engine removes the hook and restores normal typing.
        *slot = None;
    }
    Ok(())
}

/// Append a line to a small log beside the config.
///
/// This is a background app with no console: without this, a hook that fails
/// to install is completely invisible to the user.
pub fn log(app: &tauri::AppHandle, line: &str) {
    use std::io::Write;
    let Some(dir) = app.path().app_config_dir().ok() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("keys-log.txt"))
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Turn mapping off and persist that, so it stays off after a restart.
///
/// Exists because a bad mapping can make the keyboard hard to use, and the
/// way out must not itself require the keyboard — this is reachable from the
/// tray with the mouse alone.
pub fn disable(app: &tauri::AppHandle, state: &KeyboardState) {
    let mut cfg = state.config.lock().unwrap().clone();
    cfg.enabled = false;
    let _ = apply(state, &cfg);
    let _ = save_to_disk(app, &cfg);
    *state.config.lock().unwrap() = cfg;
}

/// Remove the hook without changing what is saved, for shutdown.
pub fn shutdown(state: &KeyboardState) {
    *state.engine.lock().unwrap() = None;
}

/// Whether the hook is currently installed.
pub fn is_running(state: &KeyboardState) -> bool {
    state.engine.lock().unwrap().is_some()
}

pub fn set_initial(state: &KeyboardState, cfg: KeyConfig) {
    *state.config.lock().unwrap() = cfg;
}

#[tauri::command]
pub fn keys_config(state: tauri::State<'_, KeyboardState>) -> KeyConfig {
    state.config.lock().unwrap().clone()
}

/// Save and apply a configuration. Applied first: if installing the hook
/// fails, nothing is written and the UI keeps the old state.
#[tauri::command]
pub fn keys_save(
    app: tauri::AppHandle,
    state: tauri::State<'_, KeyboardState>,
    config: KeyConfig,
) -> Result<(), String> {
    apply(&state, &config)?;
    save_to_disk(&app, &config)?;
    *state.config.lock().unwrap() = config;
    Ok(())
}

#[tauri::command]
pub fn keys_status(state: tauri::State<'_, KeyboardState>) -> KeysStatus {
    let slot = state.engine.lock().unwrap();
    match slot.as_ref() {
        None => KeysStatus {
            running: false,
            foreground: None,
            profile: None,
            layers: Vec::new(),
            remapped: 0,
            pressed: Vec::new(),
            seen: 0,
            rehooks: 0,
        },
        Some(engine) => {
            let s = engine.stats();
            KeysStatus {
                running: true,
                foreground: s.foreground.lock().unwrap().clone(),
                profile: s.profile.lock().unwrap().clone(),
                layers: s.layers.lock().unwrap().clone(),
                remapped: s.remapped.load(std::sync::atomic::Ordering::Relaxed),
                pressed: engine.held_keys(),
                seen: s.seen.load(std::sync::atomic::Ordering::Relaxed),
                rehooks: s.rehooks.load(std::sync::atomic::Ordering::Relaxed),
            }
        }
    }
}

/// Every key name the picker can offer, in keyboard order.
#[tauri::command]
pub fn keys_available() -> Vec<&'static str> {
    NAMED.iter().map(|(n, _)| *n).collect()
}
