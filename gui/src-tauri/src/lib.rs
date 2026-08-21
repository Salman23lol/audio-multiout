//! Tauri backend: exposes the mirror engine to the web frontend.
//!
//! The engine owns the audio thread, so all this layer does is hold the running
//! engine (or none) behind a mutex and translate to/from JSON.
//!
//! Devices are addressed by name, never by list position: indices shift the
//! moment a headset is plugged in or unplugged, and the frontend's view of the
//! list can be a moment out of date.

use std::sync::Mutex;

use multiout_engine::devices;
use multiout_engine::{Engine, EngineConfig};
use serde::{Deserialize, Serialize};

#[derive(Default)]
struct AppState {
    engine: Mutex<Option<Engine>>,
}

#[derive(Serialize)]
struct DeviceDto {
    index: usize,
    name: String,
    is_default: bool,
    detail: String,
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
    fault: Option<String>,
    dropped: u64,
    gaps: u64,
    /// One entry per target currently receiving audio, in engine order.
    levels: Vec<LevelDto>,
}

#[derive(Serialize)]
struct LevelDto {
    name: String,
    /// Loudest sample since the last poll, 0.0..=1.0.
    peak: f32,
    /// Same value in dBFS, or None when silent.
    db: Option<f32>,
    underruns: u64,
    rate_converted: bool,
}

#[derive(Deserialize)]
struct StartRequest {
    source: usize,
    targets: Vec<TargetRequest>,
    latency_ms: u32,
}

#[derive(Deserialize)]
struct TargetRequest {
    index: usize,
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
        })
        .collect())
}

/// Start mirroring. Replaces any run already in progress.
#[tauri::command]
fn start(state: tauri::State<'_, AppState>, req: StartRequest) -> Result<RunningDto, String> {
    let mut slot = state.engine.lock().unwrap();
    // Release the old devices before claiming them again.
    *slot = None;

    let engine = Engine::start(EngineConfig {
        source: req.source,
        targets: req.targets.iter().map(|t| (t.index, t.gain)).collect(),
        latency_ms: req.latency_ms,
    })
    .map_err(|e| format!("{e:#}"))?;

    let dto = RunningDto {
        source_name: engine.source_name().to_string(),
        source_detail: format!(
            "{} Hz · {} ch",
            engine.source_rate(),
            engine.source_channels()
        ),
        latency_ms: engine.latency_ms(),
        targets: engine.targets().iter().map(to_dto).collect(),
    };

    *slot = Some(engine);
    Ok(dto)
}

/// Start sending to one more device without interrupting the others.
#[tauri::command]
fn add_target(state: tauri::State<'_, AppState>, name: String) -> Result<TargetDto, String> {
    let slot = state.engine.lock().unwrap();
    let engine = slot.as_ref().ok_or("not running")?;
    engine
        .add_target(&name, 1.0)
        .map(|t| to_dto(&t))
        .map_err(|e| format!("{e:#}"))
}

/// Stop sending to one device, leaving the rest playing.
#[tauri::command]
fn remove_target(state: tauri::State<'_, AppState>, name: String) -> Result<(), String> {
    let slot = state.engine.lock().unwrap();
    let engine = slot.as_ref().ok_or("not running")?;
    engine.remove_target(&name).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn stop(state: tauri::State<'_, AppState>) {
    *state.engine.lock().unwrap() = None;
}

/// Polled about ten times a second to drive the level meters.
#[tauri::command]
fn status(state: tauri::State<'_, AppState>) -> StatusDto {
    let slot = state.engine.lock().unwrap();
    let Some(engine) = slot.as_ref() else {
        return StatusDto {
            running: false,
            fault: None,
            dropped: 0,
            gaps: 0,
            levels: Vec::new(),
        };
    };

    let snap = engine.snapshot();
    StatusDto {
        running: true,
        fault: engine.fault(),
        dropped: snap.dropped,
        gaps: snap.gaps,
        levels: snap
            .targets
            .iter()
            .map(|t| LevelDto {
                name: t.name.clone(),
                peak: t.peak,
                db: if t.peak > 0.0 {
                    Some(20.0 * t.peak.log10())
                } else {
                    None
                },
                underruns: t.underruns,
                rate_converted: t.rate_converted,
            })
            .collect(),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            list_devices,
            start,
            stop,
            status,
            add_target,
            remove_target
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
