//! Keyboard Mapper: the remapping hook as an Audio Chill add-on.
//!
//! Reads and writes `keys.json` in the app's settings folder — the same file
//! the built-in page used — so remaps made before add-ons existed keep working
//! the moment this is installed.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use chill_addon_sdk::{Env, Value, json, log, param, serve};
use multiout_keys::{KeyConfig, KeyEngine, NAMED, Profile};

struct State {
    path: PathBuf,
    config: KeyConfig,
    engine: Option<KeyEngine>,
}

impl State {
    fn apply(&mut self, cfg: &KeyConfig) -> Result<(), String> {
        if cfg.enabled {
            match self.engine.as_ref() {
                Some(engine) => engine.set_config(cfg.clone()),
                None => self.engine = Some(KeyEngine::start(cfg.clone())?),
            }
        } else {
            // Dropping the engine removes the hook and restores normal typing.
            self.engine = None;
        }
        Ok(())
    }

    fn save(&self, cfg: &KeyConfig) -> Result<(), String> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("json.new");
        std::fs::write(&tmp, text).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| format!("replacing {}: {e}", self.path.display()))
    }

    fn status(&self) -> Value {
        match self.engine.as_ref() {
            None => json!({ "running": false, "foreground": null, "profile": null, "layers": [],
                            "remapped": 0, "pressed": [], "seen": 0, "rehooks": 0 }),
            Some(engine) => {
                let s = engine.stats();
                json!({
                    "running": true,
                    "foreground": s.foreground.lock().unwrap().clone(),
                    "profile": s.profile.lock().unwrap().clone(),
                    "layers": s.layers.lock().unwrap().clone(),
                    "remapped": s.remapped.load(Ordering::Relaxed),
                    "pressed": engine.held_keys(),
                    "seen": s.seen.load(Ordering::Relaxed),
                    "rehooks": s.rehooks.load(Ordering::Relaxed),
                })
            }
        }
    }
}

fn load(path: &PathBuf) -> KeyConfig {
    let mut cfg: KeyConfig = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_else(|| KeyConfig {
            double_tap_ms: 250,
            enabled: false,
            profiles: vec![Profile::new("Default")],
        });
    if cfg.double_tap_ms == 0 {
        cfg.double_tap_ms = multiout_keys::system_double_tap_ms();
    }
    cfg
}

fn main() {
    let env = Env::from_args();
    let path = env.data_dir.join("keys.json");
    let config = load(&path);
    let mut state = State { path, config: config.clone(), engine: None };
    match state.apply(&config) {
        Ok(()) => log(&format!("hook installed = {}", state.engine.is_some())),
        Err(e) => log(&format!("hook FAILED: {e}")),
    }

    serve(&env, |method, params| match method {
        "config" => Ok(serde_json::to_value(&state.config).unwrap_or(Value::Null)),
        "save" => {
            let cfg: KeyConfig = param(&params, "config")?;
            state.apply(&cfg)?;
            state.save(&cfg)?;
            state.config = cfg;
            Ok(Value::Null)
        }
        "status" => Ok(state.status()),
        "available" => Ok(json!(NAMED.iter().map(|(n, _)| *n).collect::<Vec<_>>())),
        // From the tray: the way out of a bad mapping must not need the keyboard.
        "disable" => {
            let mut cfg = state.config.clone();
            cfg.enabled = false;
            state.apply(&cfg)?;
            state.save(&cfg)?;
            state.config = cfg;
            Ok(Value::Null)
        }
        "summary" => Ok(json!({
            "running": state.engine.is_some(),
            "text": match state.engine.as_ref() {
                Some(e) => format!("{} keys changed", e.stats().remapped.load(Ordering::Relaxed)),
                None => "Off".into(),
            },
        })),
        other => Err(format!("unknown method {other}")),
    });
    // Leaving drops the engine, which removes the hook.
}
