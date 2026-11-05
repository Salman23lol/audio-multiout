//! Cursor Manager: Windows cursor schemes as an Audio Chill add-on.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cursors;
mod store;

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
            "catalog" => Ok(serde_json::to_value(store::catalog(&data)).unwrap_or(Value::Null)),
            "search" => store::search(&param::<String>(&params, "query").unwrap_or_default()).map(|r| serde_json::to_value(r).unwrap_or(Value::Null)),
            "install" => {
                let source: String = param(&params, "source")?;
                store::start_install(&data, source, param(&params, "label").ok())?;
                Ok(store::status_json())
            }
            "installStatus" => Ok(store::status_json()),
            "remove" => to(store::remove(&data, &param::<String>(&params, "name")?)),
            "openLink" => {
                let url: String = param(&params, "url")?;
                if !url.starts_with("https://github.com/") {
                    return Err("Only GitHub links can be opened from here.".into());
                }
                use std::os::windows::process::CommandExt;
                let mut c = std::process::Command::new("rundll32"); c.creation_flags(0x0800_0000);
                c.args(["url.dll,FileProtocolHandler", &url]).spawn().map_err(|e| e.to_string())?;
                Ok(Value::Null)
            }
            "summary" => {
                let lib = cursors::cursor_schemes(&data)?;
                Ok(json!({ "running": true, "text": if lib.active.is_empty() { "Custom mix".to_string() } else { lib.active } }))
            }
            other => Err(format!("unknown method {other}")),
        }
    });
}
