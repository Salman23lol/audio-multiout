//! The contract between Audio Chill and an add-on.
//!
//! An add-on is its own program. The host starts it with
//!
//! ```text
//! <add-on>.exe --addon --data-dir <dir> --addon-dir <dir>
//! ```
//!
//! and talks to it over stdin/stdout, one JSON object per line:
//!
//! ```text
//! host  → add-on   {"id": 7, "method": "status", "params": {}}
//! add-on → host    {"id": 7, "result": {...}}      or   {"id": 7, "error": "why"}
//! ```
//!
//! When the host goes away its end of stdin closes, and [`serve`] returns, so
//! an add-on can never outlive the app that started it. Everything an add-on
//! prints to stdout is protocol: log with [`log`] instead, which appends to
//! `<data-dir>/logs/addon-<id>.log`.

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Mutex;

pub use serde_json::{Value, json};

/// Where this add-on was asked to keep things.
#[derive(Clone, Debug)]
pub struct Env {
    /// The app's settings folder. Shared with the host on purpose: an add-on
    /// that replaced a built-in page reads the same files the page did.
    pub data_dir: PathBuf,
    /// The folder this add-on was installed into (its exe, ui/, addon.json).
    pub addon_dir: PathBuf,
    /// The add-on's id, from its manifest folder name.
    pub id: String,
}

impl Env {
    /// Read the command line the host passes. Falls back to the current
    /// directory, so an add-on started by hand still runs.
    pub fn from_args() -> Env {
        let args: Vec<String> = std::env::args().collect();
        let get = |flag: &str| {
            args.iter()
                .position(|a| a == flag)
                .and_then(|i| args.get(i + 1))
                .map(PathBuf::from)
        };
        let cwd = std::env::current_dir().unwrap_or_default();
        let addon_dir = get("--addon-dir").unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(|p| p.to_path_buf()))
                .unwrap_or(cwd.clone())
        });
        let id = addon_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        Env {
            data_dir: get("--data-dir").unwrap_or(cwd),
            addon_dir,
            id,
        }
    }
}

static LOG: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Replies to requests this add-on made of the host, by tag.
type Replies = std::collections::BTreeMap<u64, std::sync::mpsc::Sender<Result<Value, String>>>;
static HOST_REPLIES: Mutex<Option<Replies>> = Mutex::new(None);
static NEXT_TAG: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static OUT: Mutex<()> = Mutex::new(());

/// Ask the host for something (e.g. `"share_audio"`). Must be called from a
/// thread other than the one running [`serve`]'s handler — typically a worker
/// the handler started — because the answer arrives on stdin.
pub fn ask_host(what: &str) -> Result<Value, String> {
    let tag = NEXT_TAG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = std::sync::mpsc::channel();
    HOST_REPLIES.lock().unwrap().get_or_insert_with(Default::default).insert(tag, tx);
    {
        let _g = OUT.lock().unwrap();
        let mut out = std::io::stdout().lock();
        writeln!(out, "{}", json!({ "host": what, "tag": tag })).map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())?;
    }
    rx.recv_timeout(std::time::Duration::from_secs(10)).map_err(|_| "the host did not answer".to_string())?
}

/// Append one line to this add-on's log file.
pub fn log(line: &str) {
    let path = LOG.lock().unwrap().clone();
    let Some(path) = path else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "{secs} {line}");
    }
}

/// Answer the host until it goes away.
///
/// `handle` is called for every request on the calling thread, in order. A
/// handler that needs to be slow should hand the work to a thread of its own:
/// the host waits at most a few seconds for each answer.
pub fn serve(env: &Env, mut handle: impl FnMut(&str, Value) -> Result<Value, String>) {
    let logs = env.data_dir.join("logs");
    let _ = std::fs::create_dir_all(&logs);
    *LOG.lock().unwrap() = Some(logs.join(format!("addon-{}.log", env.id)));
    log(&format!("started, version {}", env!("CARGO_PKG_VERSION")));

    // Requests run on their own thread so a handler can ask the host
    // something and still receive the answer on stdin.
    let (req_tx, req_rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            if let Some(tag) = v.get("host_reply").and_then(Value::as_u64) {
                let r = match v.get("error") {
                    Some(e) if !e.is_null() => Err(e.as_str().unwrap_or("error").to_string()),
                    _ => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                };
                if let Some(tx) = HOST_REPLIES.lock().unwrap().get_or_insert_with(Default::default).remove(&tag) {
                    let _ = tx.send(r);
                }
                continue;
            }
            if req_tx.send(v).is_err() { break }
        }
    });
    for req in req_rx {
        let reply = reply_to(&req, &mut handle);
        let _g = OUT.lock().unwrap();
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
    log("host went away, exiting");
}

/// Build the reply line for one request.
fn reply_to(req: &Value, handle: &mut impl FnMut(&str, Value) -> Result<Value, String>) -> Value {
    let line = req.to_string();
    match serde_json::from_str::<Value>(&line) {
        Ok(req) => {
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            match handle(method, params) {
                Ok(result) => json!({ "id": id, "result": result }),
                Err(error) => json!({ "id": id, "error": error }),
            }
        }
        Err(e) => json!({ "id": null, "error": format!("unreadable request: {e}") }),
    }
}

/// Pull one typed parameter out of a request.
pub fn param<T: serde::de::DeserializeOwned>(params: &Value, name: &str) -> Result<T, String> {
    let v = params.get(name).cloned().unwrap_or(Value::Null);
    serde_json::from_value(v).map_err(|e| format!("parameter \"{name}\": {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ok_reply_echoes_id_and_result() {
        let mut h = |m: &str, p: Value| Ok(json!({ "m": m, "p": p }));
        let r = reply_to(&json!({ "id": 7, "method": "status", "params": { "a": 1 } }), &mut h);
        assert_eq!(r, json!({ "id": 7, "result": { "m": "status", "p": { "a": 1 } } }));
    }

    #[test]
    fn error_reply_carries_message() {
        let mut h = |_: &str, _: Value| Err::<Value, _>("nope".to_string());
        assert_eq!(reply_to(&json!({ "id": "x", "method": "m" }), &mut h), json!({ "id": "x", "error": "nope" }));
    }

    #[test]
    fn missing_fields_default() {
        let mut seen = None;
        let mut h = |m: &str, p: Value| { seen = Some((m.to_string(), p)); Ok(Value::Null) };
        let r = reply_to(&json!({}), &mut h);
        assert_eq!(r, json!({ "id": null, "result": null }));
        assert_eq!(seen, Some((String::new(), Value::Null)));
    }

    #[test]
    fn param_reads_typed_values() {
        let p = json!({ "pid": 12, "name": "x", "f": 1.5 });
        assert_eq!(param::<u32>(&p, "pid"), Ok(12));
        assert_eq!(param::<String>(&p, "name"), Ok("x".into()));
        assert_eq!(param::<f32>(&p, "f"), Ok(1.5));
    }

    #[test]
    fn param_errors_name_the_parameter() {
        let p = json!({ "pid": "text" });
        assert!(param::<u32>(&p, "pid").unwrap_err().contains("parameter \"pid\""));
        assert!(param::<u32>(&p, "absent").unwrap_err().contains("\"absent\""));
        assert_eq!(param::<Option<u32>>(&p, "absent"), Ok(None));
    }
}
