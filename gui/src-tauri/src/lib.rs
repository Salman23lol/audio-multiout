//! Tauri backend: exposes the mirror engine to the web frontend.
//!
//! The engine owns the audio thread, so this layer holds the running engine
//! (or none) behind a mutex and translates to/from JSON. It also runs the app
//! as a background/tray program: closing the window hides it rather than
//! stopping audio, and the last setup can be resumed automatically at login.
//!
//! Devices are addressed by name, never by list position: indices shift the
//! moment a headset is plugged in or unplugged.

mod appinfo;
mod cursors;
mod hotkey;
#[cfg(windows)]
mod apps;
mod keyboard;
mod mini;
mod mixer;
mod rooms;
mod settings;
mod setup;
mod update;
#[cfg(windows)]
mod vcable;

use std::sync::Mutex;

use multiout_autostart as autostart;
use multiout_engine::devices;
use multiout_engine::{Engine, EngineConfig};
use serde::{Deserialize, Serialize};
use settings::Settings;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WindowEvent};

#[derive(Default)]
struct AppState {
    /// The version this launch replaced, present only on the first launch
    /// after an update. What the "what changed" banner is built from.
    updated_from: Mutex<Option<String>>,
    engine: Mutex<Option<Engine>>,
    settings: Mutex<Settings>,
    /// Network rooms: hosting, listening, and what is on the network.
    rooms: rooms::Rooms,
}

#[derive(Serialize)]
struct DeviceDto {
    index: usize,
    name: String,
    is_default: bool,
    detail: String,
    /// True for a virtual cable. It is an output to Windows and an input to
    /// something else, so playing into one is how audio goes somewhere nobody
    /// can hear it — the page defaults away from them.
    is_cable: bool,
}

#[derive(Serialize)]
struct TargetDto {
    name: String,
    detail: String,
    gain: f32,
    rate_converted: bool,
}

#[derive(Serialize)]
struct RunningDto {
    source_name: String,
    source_detail: String,
    latency_ms: u32,
    targets: Vec<TargetDto>,
}

#[derive(Serialize)]
struct StatusDto {
    running: bool,
    source_name: Option<String>,
    /// Populated whenever routing is live, so the dashboard can describe the
    /// graph without having been the thing that started it.
    source_detail: Option<String>,
    latency_ms: Option<u32>,
    /// Level arriving from the source, so the UI can show whether anything is
    /// being sent to the captured device at all.
    source_peak: f32,
    source_db: Option<f32>,
    fault: Option<String>,
    dropped: u64,
    gaps: u64,
    /// One entry per target currently receiving audio, in engine order.
    levels: Vec<LevelDto>,
}

#[derive(Serialize)]
struct LevelDto {
    name: String,
    gain_pct: u32,
    muted: bool,
    delay_ms: u32,
    /// "48000 Hz · 2 ch · F32", matching the target's opened format.
    detail: String,
    gain: f32,
    /// Loudest sample since the last poll, 0.0..=1.0.
    peak: f32,
    /// Same value in dBFS, or None when silent.
    db: Option<f32>,
    underruns: u64,
    rate_converted: bool,
}

/// Devices are named here, never numbered.
///
/// The page enumerates once and the engine enumerates again a moment later,
/// and in between a device can appear, vanish or — as happens when the default
/// output is switched — simply change places in the list. A position sent
/// across that gap silently means a different device on arrival, which is how
/// "start the chain" ended up capturing the wrong endpoint. Names survive it.
#[derive(Deserialize)]
struct StartRequest {
    source: String,
    targets: Vec<TargetRequest>,
    latency_ms: u32,
}

#[derive(Deserialize)]
struct TargetRequest {
    name: String,
    gain: f32,
}

fn to_dto(t: &multiout_engine::TargetInfo) -> TargetDto {
    TargetDto {
        name: t.name.clone(),
        detail: format!(
            "{} Hz · {} ch · {}",
            t.sample_rate, t.channels, t.sample_format
        ),
        gain: t.gain,
        rate_converted: t.rate_converted,
    }
}

/// List every output endpoint Windows currently has.
#[tauri::command]
fn list_devices() -> Result<Vec<DeviceDto>, String> {
    let entries = devices::output_devices().map_err(|e| format!("{e:#}"))?;
    Ok(entries
        .iter()
        .enumerate()
        .map(|(index, e)| DeviceDto {
            index,
            name: e.name.clone(),
            is_default: e.is_default,
            detail: e
                .default_config()
                .map(|c| format!("{} Hz · {} ch", c.sample_rate(), c.channels()))
                .unwrap_or_else(|_| "unavailable".into()),
            is_cable: is_cable(&e.name),
        })
        .collect())
}

#[cfg(windows)]
fn is_cable(name: &str) -> bool {
    vcable::family_of(name).is_some()
}

#[cfg(not(windows))]
fn is_cable(_name: &str) -> bool {
    false
}

/// Start mirroring. Replaces any run already in progress.
#[tauri::command]
fn start(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    req: StartRequest,
) -> Result<RunningDto, String> {
    let entries = devices::output_devices().map_err(|e| format!("{e:#}"))?;

    // Positions are resolved here, against the list the engine is about to use
    // — not against whatever the page was looking at when the button was hit.
    let find = |name: &str| {
        entries
            .iter()
            .position(|e| e.name == name)
            .ok_or_else(|| format!("{name} is not available right now"))
    };
    let source = find(&req.source)?;
    let mut targets = Vec::new();
    for t in &req.targets {
        let index = find(&t.name)?;
        // The source cannot also be a destination: it would be captured and
        // played back into itself.
        if index != source {
            targets.push((index, t.gain));
        }
    }
    if targets.is_empty() {
        return Err("none of the chosen outputs are available".into());
    }

    let running = {
        let mut slot = state.engine.lock().unwrap();
        // Release the old devices before claiming them again.
        *slot = None;
        let engine = Engine::start(EngineConfig {
            eq: state.settings.lock().unwrap().eq.clone(),
            source,
            targets,
            latency_ms: req.latency_ms,
        })
        .map_err(|e| format!("{e:#}"))?;
        let dto = describe(&engine);
        *slot = Some(engine);
        dto
    };

    // Remember this setup by name, so it can be resumed at the next login.
    {
        let mut s = state.settings.lock().unwrap();
        s.source = Some(running.source_name.clone());
        s.targets = running.targets.iter().map(|t| t.name.clone()).collect();
        s.latency_ms = req.latency_ms;
        let _ = settings::save(&app, &s);
    }

    for t in &running.targets {
        apply_target_setting(&state, &t.name);
    }

    // A room open across the restart is still holding the old engine's tap,
    // which nothing will ever fill again. Hand it the new one before anybody
    // notices the silence.
    {
        let slot = state.engine.lock().unwrap();
        if let Some(engine) = slot.as_ref()
            && let Err(e) = state.rooms.retap(engine)
        {
            app.state::<appinfo::AppInfo>()
                .record("audio", format!("the open room could not follow: {e}"));
        }
    }
    app.state::<appinfo::AppInfo>().record(
        "audio",
        format!(
            "Routing {} to {} output{}",
            running.source_name,
            running.targets.len(),
            if running.targets.len() == 1 { "" } else { "s" }
        ),
    );
    refresh_tray(&app);
    Ok(running)
}

fn describe(engine: &Engine) -> RunningDto {
    RunningDto {
        source_name: engine.source_name().to_string(),
        source_detail: format!(
            "{} Hz · {} ch",
            engine.source_rate(),
            engine.source_channels()
        ),
        latency_ms: engine.latency_ms(),
        targets: engine.targets().iter().map(to_dto).collect(),
    }
}

/// Start sending to one more device without interrupting the others.
#[tauri::command]
fn add_target(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<TargetDto, String> {
    let dto = {
        let slot = state.engine.lock().unwrap();
        let engine = slot.as_ref().ok_or("not running")?;
        engine
            .add_target(&name, 1.0)
            .map(|t| to_dto(&t))
            .map_err(|e| format!("{e:#}"))?
    };
    apply_target_setting(&state, &dto.name);
    remember_targets(&app, &state);
    app.state::<appinfo::AppInfo>()
        .record("audio", format!("{} connected", dto.name));
    refresh_tray(&app);
    Ok(dto)
}

/// Stop sending to one device, leaving the rest playing.
#[tauri::command]
fn remove_target(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<(), String> {
    let emptied = {
        let mut slot = state.engine.lock().unwrap();
        let engine = slot.as_ref().ok_or("not running")?;
        engine.remove_target(&name).map_err(|e| format!("{e:#}"))?;
        if engine.targets().is_empty() {
            // Nothing left to route to, so stop rather than sit there
            // capturing into the void and reporting "Running".
            *slot = None;
            true
        } else {
            false
        }
    };
    remember_targets(&app, &state);
    if emptied {
        app.state::<appinfo::AppInfo>()
            .record("audio", "Last output removed, routing stopped");
    }
    app.state::<appinfo::AppInfo>()
        .record("audio", format!("{name} disconnected"));
    refresh_tray(&app);
    Ok(())
}

/// Push a device's remembered volume, mute and delay into the engine.
fn apply_target_setting(state: &tauri::State<'_, AppState>, name: &str) {
    let setting = state
        .settings
        .lock()
        .unwrap()
        .target_settings
        .get(name)
        .cloned();
    let Some(setting) = setting else { return };

    let slot = state.engine.lock().unwrap();
    if let Some(engine) = slot.as_ref() {
        let _ = engine.configure_target(
            name,
            Some(setting.gain),
            Some(setting.muted),
            Some(setting.delay_ms),
        );
        if let Some(eq) = setting.eq {
            let _ = engine.set_target_eq(name, eq);
        }
    }
}

/// Set volume, mute or delay for one output, and remember it.
#[tauri::command]
fn set_target_config(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
    gain: Option<f32>,
    muted: Option<bool>,
    delay_ms: Option<u32>,
) -> Result<(), String> {
    {
        let slot = state.engine.lock().unwrap();
        if let Some(engine) = slot.as_ref() {
            engine
                .configure_target(&name, gain, muted, delay_ms)
                .map_err(|e| format!("{e:#}"))?;
        }
    }

    let mut s = state.settings.lock().unwrap();
    let entry = s.target_settings.entry(name).or_default();
    if let Some(g) = gain {
        entry.gain = g;
    }
    if let Some(m) = muted {
        entry.muted = m;
    }
    if let Some(d) = delay_ms {
        entry.delay_ms = d;
    }
    settings::save(&app, &s)
}

/// Keep the saved target list in step with what is actually playing.
fn remember_targets(app: &tauri::AppHandle, state: &tauri::State<'_, AppState>) {
    let names: Vec<String> = {
        let slot = state.engine.lock().unwrap();
        match slot.as_ref() {
            Some(e) => e.targets().into_iter().map(|t| t.name).collect(),
            None => return,
        }
    };
    let mut s = state.settings.lock().unwrap();
    s.targets = names;
    let _ = settings::save(app, &s);
}

#[tauri::command]
fn stop(app: tauri::AppHandle, state: tauri::State<'_, AppState>) {
    *state.engine.lock().unwrap() = None;
    app.state::<appinfo::AppInfo>()
        .record("audio", "Audio routing stopped");
    refresh_tray(&app);
}

/// Polled about ten times a second to drive the level meters.
#[tauri::command]
fn status(state: tauri::State<'_, AppState>) -> StatusDto {
    let slot = state.engine.lock().unwrap();
    let Some(engine) = slot.as_ref() else {
        return StatusDto {
            running: false,
            source_name: None,
            source_detail: None,
            latency_ms: None,
            source_peak: 0.0,
            source_db: None,
            fault: None,
            dropped: 0,
            gaps: 0,
            levels: Vec::new(),
        };
    };

    let snap = engine.snapshot();
    let targets = engine.targets();
    StatusDto {
        running: true,
        source_name: Some(engine.source_name().to_string()),
        source_detail: Some(format!(
            "{} Hz · {} ch",
            engine.source_rate(),
            engine.source_channels()
        )),
        latency_ms: Some(engine.latency_ms()),
        source_peak: snap.source_peak,
        source_db: if snap.source_peak > 0.0 {
            Some(20.0 * snap.source_peak.log10())
        } else {
            None
        },
        fault: engine.fault(),
        dropped: snap.dropped,
        gaps: snap.gaps,
        levels: snap
            .targets
            .iter()
            .map(|t| {
                let info = targets.iter().find(|i| i.name == t.name);
                LevelDto {
                    name: t.name.clone(),
                    gain_pct: info.map(|i| (i.gain * 100.0).round() as u32).unwrap_or(100),
                    muted: info.is_some_and(|i| i.muted),
                    delay_ms: info.map(|i| i.delay_ms).unwrap_or(0),
                    detail: info
                        .map(|i| {
                            format!(
                                "{} Hz · {} ch · {}",
                                i.sample_rate, i.channels, i.sample_format
                            )
                        })
                        .unwrap_or_default(),
                    gain: info.map(|i| i.gain).unwrap_or(1.0),
                    peak: t.peak,
                    db: if t.peak > 0.0 {
                        Some(20.0 * t.peak.log10())
                    } else {
                        None
                    },
                    underruns: t.underruns,
                    rate_converted: t.rate_converted,
                }
            })
            .collect(),
    }
}

/// Update the EQ. Applied to a running engine immediately, so sliders move
/// the sound as you drag them.
#[tauri::command]
fn set_eq(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    eq: multiout_engine::EqSettings,
) -> Result<(), String> {
    {
        let slot = state.engine.lock().unwrap();
        if let Some(engine) = slot.as_ref() {
            engine.set_eq(eq.clone());
        }
    }
    let mut s = state.settings.lock().unwrap();
    s.eq = eq;
    settings::save(&app, &s)
}

/// Save the current chain under a name, or overwrite a preset of that name.
///
/// The whole `EqSettings` is stored rather than the ten band gains alone: the
/// effects, the preamp and the headroom setting are as much a part of "how I
/// like my music" as the curve is, and a preset that dropped them would recall
/// something the user never saved.
#[tauri::command]
fn save_eq_preset(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<Vec<String>, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("a preset needs a name".into());
    }
    if name.chars().count() > 40 {
        return Err("that name is too long".into());
    }
    let mut s = state.settings.lock().unwrap();
    // Sanitised on the way in, so a preset can never carry a value the audio
    // path would have to defend itself against later.
    let eq = s.eq.sanitised();
    s.eq_presets.insert(name, eq);
    let names = s.eq_presets.keys().cloned().collect();
    settings::save(&app, &s)?;
    Ok(names)
}

/// Forget a saved preset. Unknown names are not an error: the page may be
/// working from a list somebody else's window has already changed.
#[tauri::command]
fn delete_eq_preset(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<Vec<String>, String> {
    let mut s = state.settings.lock().unwrap();
    s.eq_presets.remove(&name);
    let names = s.eq_presets.keys().cloned().collect();
    settings::save(&app, &s)?;
    Ok(names)
}

/// Load a saved preset into the live chain, applying it to running audio.
#[tauri::command]
fn apply_eq_preset(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<multiout_engine::EqSettings, String> {
    let eq = {
        let s = state.settings.lock().unwrap();
        s.eq_presets
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("there is no preset called \"{name}\""))?
    };
    set_eq(app, state, eq.clone())?;
    Ok(eq)
}

/// The EQ chain's magnitude response, for drawing the curve.
///
/// Computed by the same code that filters the audio, so the drawing cannot
/// drift away from what is actually being heard.
#[tauri::command]
fn eq_response(
    state: tauri::State<'_, AppState>,
    points: usize,
    device: Option<String>,
) -> Vec<[f32; 2]> {
    let eq = {
        let s = state.settings.lock().unwrap();
        match &device {
            // A device with no curve of its own draws flat, which is the
            // truth: it adds nothing to the master chain.
            Some(name) => s
                .target_settings
                .get(name)
                .and_then(|t| t.eq.clone())
                .unwrap_or_default(),
            None => s.eq.clone(),
        }
    };
    let rate = {
        let slot = state.engine.lock().unwrap();
        slot.as_ref().map(|e| e.source_rate()).unwrap_or(48_000)
    };

    // Log spacing: an octave should occupy the same width at either end.
    let n = points.clamp(2, 512);
    let (lo, hi) = (20.0f32, 20_000.0f32);
    let freqs: Vec<f32> = (0..n)
        .map(|i| lo * (hi / lo).powf(i as f32 / (n - 1) as f32))
        .collect();

    freqs
        .iter()
        .copied()
        .zip(eq.response_db(rate, &freqs))
        .map(|(hz, db)| [hz, db])
        .collect()
}

/// Remember the chosen look.
#[tauri::command]
fn set_theme(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    theme: String,
) -> Result<(), String> {
    let mut s = state.settings.lock().unwrap();
    s.theme = theme;
    settings::save(&app, &s)
}

/* -------------------------------------------------- network rooms --- */

/// Everything the Network Rooms page shows, in one call.
///
/// Discovery is started here rather than at launch: listening for rooms opens
/// a socket and puts the app on a broadcast port, which is not something to do
/// to somebody who never opens the page.
#[tauri::command]
fn rooms_state(app: tauri::AppHandle, state: tauri::State<'_, AppState>) -> rooms::RoomsState {
    state.rooms.watch();
    let running = state.engine.lock().unwrap().is_some();
    // Whoever is asking — the page, or the floating panel — has just made the
    // app read whether a room is live, so this is the moment the panel's own
    // reason to exist is known without any timer of its own.
    mini::sync(&app);
    state.rooms.state(running)
}

/// Open a room carrying what the engine is currently mirroring.
#[tauri::command]
fn host_room(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    room: String,
    key: String,
    port: u16,
) -> Result<(), String> {
    let slot = state.engine.lock().unwrap();
    let engine = slot
        .as_ref()
        .ok_or("start mirroring first — a room sends what the engine is capturing")?;
    state.rooms.host(engine, &room, &key, port)?;
    app.state::<appinfo::AppInfo>()
        .record("audio", format!("hosting the room \"{room}\""));
    Ok(())
}

#[tauri::command]
fn stop_hosting(app: tauri::AppHandle, state: tauri::State<'_, AppState>) {
    state.rooms.stop_hosting();
    app.state::<appinfo::AppInfo>()
        .record("audio", "closed the room");
}

#[tauri::command]
fn remove_receiver(state: tauri::State<'_, AppState>, id: u64) -> Result<(), String> {
    state.rooms.remove_receiver(id)
}

/// Join a room and play it on one of this machine's outputs.
#[tauri::command]
fn join_room(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    address: String,
    key: String,
    name: String,
    device: String,
) -> Result<(), String> {
    state.rooms.join(&address, &key, &name, &device)?;
    app.state::<appinfo::AppInfo>()
        .record("audio", format!("joined the room at {address}"));
    Ok(())
}

#[tauri::command]
fn leave_room(app: tauri::AppHandle, state: tauri::State<'_, AppState>) {
    state.rooms.stop_listening();
    app.state::<appinfo::AppInfo>()
        .record("audio", "left the room");
}

/// Volume and mute for the room being listened to, local to this machine.
#[tauri::command]
fn set_room_volume(
    state: tauri::State<'_, AppState>,
    gain: Option<f32>,
    muted: Option<bool>,
) -> Result<(), String> {
    state.rooms.set_listen_volume(gain, muted)
}

/* --------------------------------------------------- per-app routing --- */

/// Programs currently holding an audio stream, and where each one is sent.
#[tauri::command]
#[cfg(windows)]
fn app_sessions() -> Result<Vec<apps::AppSession>, String> {
    apps::sessions()
}

/// Hand over to Windows' own per-application sound settings.
#[tauri::command]
#[cfg(windows)]
fn open_sound_settings() -> Result<(), String> {
    apps::open_windows_sound_settings()
}

/* ------------------------------------------------------- virtual input --- */

/// What the machine's outputs look like, and whether a cable is in play.
#[tauri::command]
#[cfg(windows)]
fn virtual_input() -> Result<vcable::VirtualInput, String> {
    vcable::status()
}

/// Point Windows at one output, so everything plays into it.
#[tauri::command]
#[cfg(windows)]
fn set_default_output(app: tauri::AppHandle, name: String) -> Result<String, String> {
    let applied = vcable::set_default_output(&name)?;
    app.state::<appinfo::AppInfo>()
        .record("audio", format!("Windows output switched to {applied}"));
    Ok(applied)
}

/// Where to get a virtual cable, for a machine that has none.
#[tauri::command]
#[cfg(windows)]
fn open_cable_download() -> Result<(), String> {
    vcable::open_download_page()
}

/// Fetch and install the virtual cable, so nobody has to go and find it.
///
/// Async, and the work itself is handed to a blocking thread: this downloads a
/// driver, waits on an elevated installer and then waits again for Windows to
/// publish the device, which is minutes of not returning. Doing that on the
/// main thread would freeze the window it is reporting progress to.
#[tauri::command]
#[cfg(windows)]
async fn install_cable(app: tauri::AppHandle) -> Result<String, String> {
    let handle = app.clone();
    let name = tauri::async_runtime::spawn_blocking(move || vcable::install(&handle))
        .await
        .map_err(|e| format!("the installer task did not finish: {e}"))??;
    app.state::<appinfo::AppInfo>()
        .record("audio", format!("Virtual cable installed: {name}"));
    Ok(name)
}

/// Remove the cable again, with the same installer that put it there.
#[tauri::command]
#[cfg(windows)]
async fn uninstall_cable(app: tauri::AppHandle) -> Result<(), String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || vcable::uninstall(&handle))
        .await
        .map_err(|e| format!("the uninstaller task did not finish: {e}"))??;
    app.state::<appinfo::AppInfo>()
        .record("audio", "Virtual cable removed");
    Ok(())
}

/// Windows' own output picker — the fallback whenever we cannot do it.
#[tauri::command]
#[cfg(windows)]
fn open_output_settings() -> Result<(), String> {
    vcable::open_sound_settings()
}

#[tauri::command]
fn get_settings(state: tauri::State<'_, AppState>) -> Settings {
    let mut s = state.settings.lock().unwrap().clone();
    // Trust Windows over the file: the entry can be removed behind our back,
    // e.g. from Task Manager's Startup tab.
    s.start_with_windows = autostart::is_enabled();
    s
}

/// Update the startup preferences. Returns what was actually applied, since
/// registering with Windows can fail independently of the rest.
#[tauri::command]
fn set_settings(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    start_with_windows: bool,
    auto_mirror: bool,
    start_hidden: bool,
    check_updates: bool,
    auto_attach: bool,
) -> Result<Settings, String> {
    // Register with Windows first: if that fails, don't record a lie on disk.
    // `start_hidden` is passed too, because it changes the command line that
    // gets recorded, not just what a manual launch does.
    autostart::apply(start_with_windows, start_hidden)
        .map_err(|e| format!("could not update Windows startup: {e}"))?;

    let mut s = state.settings.lock().unwrap();
    s.start_with_windows = start_with_windows;
    s.auto_mirror = auto_mirror;
    s.start_hidden = start_hidden;
    s.check_updates = check_updates;
    s.auto_attach = auto_attach;
    settings::save(&app, &s)?;
    Ok(s.clone())
}

/// Change one global shortcut — the window toggle, or a page — and put the
/// whole set back in force. Empty turns that one off.
///
/// Registered with Windows first and saved only if the changed one took, so
/// the file never records a shortcut that is not actually in force. A refusal
/// restores what was there before rather than leaving nothing: mis-typing a
/// new shortcut must not cost the one that worked.
#[tauri::command]
fn set_shortcut(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    what: String,
    combo: String,
) -> Result<Settings, String> {
    let label = if what == "toggle" { "show/hide" } else { what.as_str() };
    if what != "toggle"
        && !hotkey::PAGES.contains(&what.as_str())
        && !hotkey::ACTIONS.contains(&what.as_str())
    {
        return Err(format!("no shortcut target called {what}"));
    }

    let previous = state.settings.lock().unwrap().clone();
    let mut next = previous.clone();
    if what == "toggle" {
        next.toggle_hotkey = combo.trim().to_string();
    } else if combo.trim().is_empty() {
        next.page_hotkeys.remove(&what);
    } else {
        next.page_hotkeys.insert(what.clone(), combo.trim().to_string());
    }

    // Only a refusal of the shortcut being changed is this call's failure.
    // Some *other* stale one failing (it was already off) must not block it.
    let failures = hotkey::apply_settings(&app, &next);
    if let Some((_, why)) = failures.iter().find(|(l, _)| l == label) {
        let why = why.clone();
        let _ = hotkey::apply_settings(&app, &previous);
        return Err(why);
    }

    let mut s = state.settings.lock().unwrap();
    *s = next;
    settings::save(&app, &s)?;
    app.state::<appinfo::AppInfo>().record(
        "app",
        if combo.trim().is_empty() {
            format!("The {label} shortcut was turned off")
        } else {
            format!("The {label} shortcut is now {}", combo.trim())
        },
    );
    Ok(s.clone())
}

/// Give one output a voicing of its own, or take it away, and remember it.
///
/// `None` clears: the engine is handed a default (disabled, flat) chain,
/// which its callback builds and immediately bypasses, and the file simply
/// stops carrying a curve for the device.
#[tauri::command]
fn set_target_eq(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    name: String,
    eq: Option<multiout_engine::EqSettings>,
) -> Result<(), String> {
    {
        let slot = state.engine.lock().unwrap();
        if let Some(engine) = slot.as_ref() {
            let applied = eq.clone().unwrap_or_default();
            // A device not currently routed is not an error: the curve is
            // being written for the next time it is.
            let _ = engine.set_target_eq(&name, applied);
        }
    }
    let mut s = state.settings.lock().unwrap();
    s.target_settings.entry(name).or_default().eq = eq;
    settings::save(&app, &s)
}

/// The version this launch replaced, if this is the first launch since an
/// update. Read once by the page to offer "what changed"; launches that did
/// not follow an update answer nothing.
#[tauri::command]
fn updated_from(state: tauri::State<'_, AppState>) -> Option<String> {
    state.updated_from.lock().unwrap().clone()
}

/// Record that the first-run walkthrough is finished — or that it should be
/// shown again, which is how "Run the walkthrough" on the Settings page works.
#[tauri::command]
fn set_onboarded(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    done: bool,
) -> Result<Settings, String> {
    let mut s = state.settings.lock().unwrap();
    s.onboarded = done;
    settings::save(&app, &s)?;
    if done {
        app.state::<appinfo::AppInfo>()
            .record("app", "First-run setup completed");
    }
    Ok(s.clone())
}

/// Tell the page whether its window is on screen.
///
/// Hiding a window to the tray does not fire the web `visibilitychange`
/// event, so without this the interface would go on polling the backend and
/// redrawing for a window nobody can see — which, for an app that spends most
/// of its life in the tray, is where nearly all of its cost was.
pub(crate) fn announce_visibility(app: &tauri::AppHandle, visible: bool) {
    let _ = app.emit("window-visible", visible);
}

/// Quit for real, releasing every device.
#[tauri::command]
fn quit(app: tauri::AppHandle, state: tauri::State<'_, AppState>) {
    *state.engine.lock().unwrap() = None;
    keyboard::shutdown(&app.state::<keyboard::KeyboardState>());
    app.exit(0);
}

fn show_window(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        announce_visibility(app, true);
        mini::sync(app);
    }
}

/// What the global shortcut does: a visible window goes to the tray, a hidden
/// or minimised one comes back focused.
///
/// Minimised counts as away. Somebody pressing the shortcut at a minimised
/// window wants it in front of them, and "press it twice" is not an answer
/// anyone should need to discover.
pub(crate) fn toggle_window(app: &tauri::AppHandle) {
    let Some(w) = app.get_webview_window("main") else {
        return;
    };
    let visible = w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false);
    if visible {
        announce_visibility(app, false);
        let _ = w.hide();
        mini::sync(app);
    } else {
        show_window(app);
    }
}

/// Step every output's volume by `delta`, remembering the result.
///
/// Every output rather than one: the shortcut is "the room, louder", and a
/// keystroke cannot name a device. Each output moves by the same absolute
/// step, so their balance — set on the Audio page — is preserved rather than
/// stretched.
pub(crate) fn nudge_outputs(app: &tauri::AppHandle, delta: f32) {
    let state = app.state::<AppState>();
    let slot = state.engine.lock().unwrap();
    let Some(engine) = slot.as_ref() else { return };

    for t in engine.targets() {
        let gain = (t.gain + delta).clamp(0.0, 2.0);
        if let Ok(info) = engine.configure_target(&t.name, Some(gain), None, None) {
            let mut s = state.settings.lock().unwrap();
            s.target_settings.entry(t.name).or_default().gain = info.gain;
        }
    }
    drop(slot);
    let s = state.settings.lock().unwrap().clone();
    let _ = settings::save(app, &s);
}

/// One keystroke for silence: if anything is audible, mute everything; if
/// all of it is muted, bring it all back. The half-and-half case reads as
/// "some sound is on", and the press means "make it stop".
pub(crate) fn toggle_mute_all(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();
    let slot = state.engine.lock().unwrap();
    let Some(engine) = slot.as_ref() else { return };

    let targets = engine.targets();
    let mute = targets.iter().any(|t| !t.muted);
    for t in &targets {
        if engine.configure_target(&t.name, None, Some(mute), None).is_ok() {
            let mut s = state.settings.lock().unwrap();
            s.target_settings.entry(t.name.clone()).or_default().muted = mute;
        }
    }
    drop(slot);
    let s = state.settings.lock().unwrap().clone();
    let _ = settings::save(app, &s);
    app.state::<appinfo::AppInfo>().record(
        "audio",
        if mute { "Outputs muted by shortcut" } else { "Outputs unmuted by shortcut" },
    );
}

/// Attach devices that appear while audio is routing, when asked to.
///
/// Every few seconds is enough: plugging in a headset is a human act, and
/// enumeration walks each device's property store, so this deliberately runs
/// at the same unhurried cadence the page itself reads the device list at.
///
/// The first successful enumeration only sets the baseline. Everything
/// already present when the app started is not "newly attached", however
/// recently it arrived — attaching a machine's whole device list because the
/// app launched is the bug, not the feature.
fn watch_for_new_devices(app: &tauri::AppHandle) {
    let mut known: Option<Vec<String>> = None;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3));

        let Ok(entries) = devices::output_devices() else {
            continue;
        };
        let names: Vec<String> = entries.into_iter().map(|e| e.name).collect();
        let Some(before) = known.replace(names.clone()) else {
            continue; // the baseline, nothing to compare against yet
        };
        let fresh: Vec<&String> = names.iter().filter(|n| !before.contains(n)).collect();
        if fresh.is_empty() {
            continue;
        }

        let state = app.state::<AppState>();
        let (auto_attach, auto_mirror, saved_targets) = {
            let s = state.settings.lock().unwrap();
            (s.auto_attach, s.auto_mirror, s.targets.clone())
        };

        // Nothing routing yet — typically a headset that connected after the
        // app launched at boot. Start the saved setup now that it is here.
        if state.engine.lock().unwrap().is_none() {
            if auto_mirror && fresh.iter().any(|n| saved_targets.contains(n)) {
                let s = state.settings.lock().unwrap().clone();
                auto_start(app, &s);
            }
            continue;
        }

        // A device the user already chose always comes back; an unknown one
        // only joins when auto-attach is on.
        let fresh: Vec<&String> = fresh
            .into_iter()
            .filter(|n| auto_attach || saved_targets.contains(n))
            .collect();

        for name in fresh {
            // The saved per-device volume applies from the first sample: a
            // headset somebody had at 40% must not come back at full blast.
            let setting = state
                .settings
                .lock()
                .unwrap()
                .target_settings
                .get(name)
                .cloned()
                .unwrap_or_default();

            let attached = {
                let slot = state.engine.lock().unwrap();
                let Some(engine) = slot.as_ref() else { break };
                engine.add_target(name, setting.gain).map(|_| {
                    let _ = engine.configure_target(
                        name,
                        None,
                        Some(setting.muted),
                        Some(setting.delay_ms),
                    );
                })
            };

            let info = app.state::<appinfo::AppInfo>();
            match attached {
                Ok(()) => {
                    info.record("audio", format!("{name} was plugged in and joined the outputs"));
                    // Remembered by name, so the next manual start includes it.
                    let mut s = state.settings.lock().unwrap();
                    if !s.targets.iter().any(|t| t == name) {
                        s.targets.push(name.clone());
                        let _ = settings::save(app, &s);
                    }
                    refresh_tray(app);
                }
                // "Already sending" and "that is the source" are not news:
                // the device came back to a graph that already carries it.
                Err(e) => {
                    let why = format!("{e:#}");
                    if !why.contains("already") && !why.contains("source device") {
                        info.record("audio", format!("{name} appeared but could not join: {why}"));
                    }
                }
            }
        }
    }
}

/// Shown in the tray tooltip and the startup registration.
const APP_NAME: &str = "Audio MultiOut";

/// Keep the tray tooltip describing what is actually happening, so the app is
/// legible while its window is hidden.
pub(crate) fn refresh_tray(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();
    let audio = {
        let slot = state.engine.lock().unwrap();
        slot.as_ref().map(|e| e.targets().len())
    };
    let keys_on = keyboard::is_running(&app.state::<keyboard::KeyboardState>());

    let mut parts = Vec::new();
    match audio {
        Some(n) => parts.push(format!(
            "audio to {n} device{}",
            if n == 1 { "" } else { "s" }
        )),
        None => parts.push("audio off".to_string()),
    }
    parts.push(if keys_on { "keys on" } else { "keys off" }.to_string());
    // News belongs where somebody hovering the tray will read it; the page
    // says the same thing in more words when it is open.
    if let Some(v) = update::pending(app) {
        parts.push(format!("v{v} available"));
    }
    let text = format!("{APP_NAME} — {}", parts.join(", "));
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(&text));
    }
}

/// Resume the saved setup at launch. Best effort: if a remembered device is
/// gone, mirror to whatever is left rather than failing to start at all.
fn auto_start(app: &tauri::AppHandle, s: &Settings) {
    if app.state::<AppState>().engine.lock().unwrap().is_some() {
        return;
    }
    let Ok(entries) = devices::output_devices() else {
        return;
    };

    let source = match &s.source {
        Some(name) => entries.iter().position(|e| &e.name == name),
        None => entries.iter().position(|e| e.is_default),
    };
    let Some(source) = source.or_else(|| entries.iter().position(|e| e.is_default)) else {
        return;
    };

    let targets: Vec<(usize, f32)> = s
        .targets
        .iter()
        .filter_map(|name| entries.iter().position(|e| &e.name == name))
        .filter(|i| *i != source)
        .map(|i| (i, 1.0))
        .collect();
    if targets.is_empty() {
        return;
    }

    match Engine::start(EngineConfig {
        eq: s.eq.clone(),
        source,
        targets,
        latency_ms: s.latency_ms,
    }) {
        Ok(engine) => {
            *app.state::<AppState>().engine.lock().unwrap() = Some(engine);
            refresh_tray(app);
        }
        Err(e) => eprintln!("auto-start failed: {e:#}"),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::default())
        .manage(keyboard::KeyboardState::default())
        .manage(appinfo::AppInfo::default())
        .manage(update::Updates::default())
        .manage(hotkey::Hotkeys::default())
        .invoke_handler(tauri::generate_handler![
            list_devices,
            start,
            stop,
            status,
            add_target,
            remove_target,
            get_settings,
            set_settings,
            set_onboarded,
            set_shortcut,
            set_target_eq,
            updated_from,
            setup::setup_status,
            setup::setup_apply,
            setup::reveal_path,
            setup::uninstall,
            setup::run_windows_uninstaller,
            set_eq,
            eq_response,
            save_eq_preset,
            delete_eq_preset,
            apply_eq_preset,
            set_theme,
            set_target_config,
            quit,
            keyboard::keys_config,
            keyboard::keys_save,
            keyboard::keys_status,
            keyboard::keys_available,
            appinfo::app_stats,
            appinfo::activity_log,
            appinfo::win_minimize,
            appinfo::win_toggle_maximize,
            appinfo::win_hide,
            appinfo::win_visible,
            app_sessions,
            rooms_state,
            host_room,
            stop_hosting,
            remove_receiver,
            join_room,
            leave_room,
            set_room_volume,
            rooms::open_room_remote,
            rooms::close_room_remote,
            rooms::join_room_remote,
            rooms::join_room_invite,
            rooms::set_room_mic,
            rooms::set_rendezvous_server,
            mini::open_main_window,
            mini::set_mini_position,
            open_sound_settings,
            virtual_input,
            set_default_output,
            install_cable,
            uninstall_cable,
            open_cable_download,
            open_output_settings,
            cursors::cursor_schemes,
            cursors::cursor_activate,
            cursors::cursor_reset,
            cursors::cursor_restore,
            cursors::cursor_preview,
            update::check_update,
            update::last_update_check,
            update::open_release,
            update::install_update,
            update::open_link
        ])
        .on_window_event(|window, event| {
            match event {
                // Closing the window must not stop the audio; hide to tray instead.
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    announce_visibility(window.app_handle(), false);
                    if let Err(e) = window.hide() {
                        window
                            .app_handle()
                            .state::<appinfo::AppInfo>()
                            .record("app", format!("could not hide the window: {e}"));
                        announce_visibility(window.app_handle(), true);
                        return;
                    }
                    mini::sync(window.app_handle());
                }
                // Whatever put the window back on screen — the tray, the task
                // bar, another program — it ends up focused. Telling the page
                // here means it can never be left frozen because something
                // showed the window by a route we did not know about.
                WindowEvent::Focused(true) => {
                    announce_visibility(window.app_handle(), true);
                }
                _ => {}
            }
        })
        .setup(|app| {
            // The audio callbacks put themselves on the multimedia scheduler,
            // but they are fed by ordinary threads, and a starved feeder
            // empties a ring buffer just as surely as a late callback does.
            multiout_engine::boost_process();

            let handle = app.handle().clone();
            let mut saved = settings::load(&handle);

            // The first launch after an update knows what it updated from,
            // for exactly one launch: the stamp is rewritten immediately, so
            // a crash later cannot make the banner a permanent fixture.
            let current_version = env!("CARGO_PKG_VERSION");
            let updated_from = (!saved.last_run_version.is_empty()
                && saved.last_run_version != current_version)
                .then(|| saved.last_run_version.clone());
            if saved.last_run_version != current_version {
                saved.last_run_version = current_version.to_string();
                let _ = settings::save(&handle, &saved);
            }
            *app.state::<AppState>().updated_from.lock().unwrap() = updated_from;

            *app.state::<AppState>().settings.lock().unwrap() = saved.clone();

            // The copy that lives in the tray still hears about releases.
            std::thread::Builder::new().name("update-watch".into()).spawn({
                let handle = handle.clone();
                move || update::watch_for_updates(handle)
            })?;

            // A room's jitter buffer is upstream of the speaker's own, and the
            // drift correction can only steer on what it can see. This is what
            // shows it the rest — for as long as the app runs, because the
            // page it used to depend on stops polling the moment the window is
            // hidden, which is exactly when a room is most likely to be live.
            std::thread::Builder::new()
                .name("room-depth".into())
                .spawn({
                    let handle = handle.clone();
                    move || {
                        loop {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                            handle.state::<AppState>().rooms.report_depth();
                        }
                    }
                })?;

            // The global shortcuts. A combination another program holds is
            // a log line, not a failed launch: the tray still opens the
            // window, and the Settings page shows the same refusal if a new
            // combination is set there.
            for (label, why) in hotkey::apply_settings(&handle, &saved) {
                app.state::<appinfo::AppInfo>()
                    .record("app", format!("The {label} shortcut is off: {why}"));
            }

            // Watch for devices arriving, so one plugged in mid-session can
            // join the running outputs without anybody opening the window.
            // A thread rather than the page's poll, because the page stops
            // polling the moment the window is hidden — which is exactly when
            // audio is most likely to be left running.
            std::thread::Builder::new()
                .name("device-watch".into())
                .spawn({
                    let handle = handle.clone();
                    move || watch_for_new_devices(&handle)
                })?;

            build_tray(&handle)?;

            // Show the window unless we were told to start in the tray. The
            // window is configured invisible so there is no flash either way.
            let hidden = saved.start_hidden || std::env::args().any(|a| a == "--hidden");
            if !hidden {
                show_window(&handle);
            }

            // At boot, Bluetooth and USB headsets often appear seconds after
            // the app does. Keep trying for two minutes rather than giving up
            // on the first enumeration.
            if saved.auto_mirror {
                let handle = handle.clone();
                std::thread::spawn(move || {
                    for _ in 0..40 {
                        let s = handle.state::<AppState>().settings.lock().unwrap().clone();
                        auto_start(&handle, &s);
                        if handle.state::<AppState>().engine.lock().unwrap().is_some() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(3));
                    }
                });
            }

            // The keyboard mapper is independent of the audio module: it
            // starts whenever its own config says it is enabled.
            let keys_cfg = keyboard::load(&handle);
            let keys_state = app.state::<keyboard::KeyboardState>();
            keyboard::log(
                &handle,
                &format!(
                    "startup: enabled={} profiles={}",
                    keys_cfg.enabled,
                    keys_cfg.profiles.len()
                ),
            );
            let info = app.state::<appinfo::AppInfo>();
            info.record("app", "Application started");
            if keys_cfg.enabled {
                info.record(
                    "keys",
                    format!(
                        "Keyboard mapper enabled ({} profiles)",
                        keys_cfg.profiles.len()
                    ),
                );
            }
            match keyboard::apply(&keys_state, &keys_cfg) {
                Ok(()) => keyboard::log(
                    &handle,
                    &format!("hook installed = {}", keyboard::is_running(&keys_state)),
                ),
                Err(e) => keyboard::log(&handle, &format!("hook FAILED: {e}")),
            }
            keyboard::set_initial(&keys_state, keys_cfg);

            refresh_tray(&handle);
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

fn build_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
    let stop_item = MenuItem::with_id(app, "stop", "Stop mirroring", true, None::<&str>)?;
    // The way out of a bad key mapping must not need the keyboard.
    let keys_off = MenuItem::with_id(
        app,
        "keys_off",
        "Disable keyboard mapping",
        true,
        None::<&str>,
    )?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &stop_item, &keys_off, &quit_item])?;

    TrayIconBuilder::with_id("main")
        .icon(app.default_window_icon().unwrap().clone())
        .tooltip("Audio MultiOut")
        .menu(&menu)
        // Left click opens the window; the menu stays on right click.
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_window(app),
            "stop" => {
                *app.state::<AppState>().engine.lock().unwrap() = None;
                refresh_tray(app);
            }
            "keys_off" => {
                let state = app.state::<keyboard::KeyboardState>();
                keyboard::disable(app, &state);
                refresh_tray(app);
            }
            "quit" => {
                *app.state::<AppState>().engine.lock().unwrap() = None;
                // Drop the hook explicitly; otherwise exit() can take the
                // process down with the keyboard still hooked.
                let keys = app.state::<keyboard::KeyboardState>();
                keyboard::shutdown(&keys);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}
