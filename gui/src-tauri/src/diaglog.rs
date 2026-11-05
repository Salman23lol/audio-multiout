//! A log file that survives the process, for working out what happened at boot.
//!
//! The in-app activity feed is memory only, and the app usually starts hidden
//! with no console, so a failure at login used to leave no trace at all. This
//! appends one line per event to `logs\\audio.log` in the config directory,
//! rolling over to `audio.old.log` at 1 MB so it can never grow without bound.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

const MAX_BYTES: u64 = 1024 * 1024;

static PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Decide where the log goes. Called once at startup.
pub fn init(app: &tauri::AppHandle) {
    let Some(dir) = crate::settings::config_dir(app).map(|d| d.join("logs")) else {
        return;
    };
    if std::fs::create_dir_all(&dir).is_ok() {
        *PATH.lock().unwrap() = Some(dir.join("audio.log"));
    }
}

/// The log file, for "open the log".
pub fn path() -> Option<PathBuf> {
    PATH.lock().unwrap().clone()
}

/// Append one line. Never fails loudly: logging must not take the app down.
pub fn write(kind: &str, text: &str) {
    let guard = PATH.lock().unwrap();
    let Some(path) = guard.as_ref() else { return };
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(path, path.with_file_name("audio.old.log"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} {:<6} {}", timestamp(), kind, text);
    }
}

#[cfg(windows)]
fn timestamp() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

#[cfg(not(windows))]
fn timestamp() -> String {
    format!("{:?}", std::time::SystemTime::now())
}

/// Show the log file in Explorer.
#[tauri::command]
pub fn open_audio_log() -> Result<(), String> {
    let p = path().ok_or("there is no log file yet")?;
    crate::setup::reveal_path(p.display().to_string())
}
