//! Cursor Manager: Windows cursor schemes as an Audio Chill add-on.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cursors;

use chill_addon_sdk::{Env, Value, json, param, serve};

fn main() {
    let env = Env::from_args();
    let data = env.data_dir.clone();
    serve(&env, |method, params| {
        let to = |r: Result<String, String>| r.map(Value::String);
        match method {
            "schemes" => cursors::cursor_schemes(&data).map(|l| serde_json::to_value(l).unwrap_or(Value::Null)),
            "activate" => to(cursors::cursor_activate(&data, param(&params, "name")?)),
            "reset" => to(cursors::cursor_reset(&data)),
            "restore" => to(cursors::cursor_restore(&data)),
            "preview" => to(cursors::cursor_preview(param(&params, "path")?, param(&params, "size").ok())),
            "summary" => {
                let lib = cursors::cursor_schemes(&data)?;
                Ok(json!({ "running": true, "text": if lib.active.is_empty() { "Custom mix".to_string() } else { lib.active } }))
            }
            other => Err(format!("unknown method {other}")),
        }
    });
}
