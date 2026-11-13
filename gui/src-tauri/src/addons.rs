//! Add-ons: separate programs that extend Audio Chill.
//!
//! An add-on is a zip published to the release store under its own app id
//! (`chill-addon-<id>`). It holds `addon.json`, an executable and a `ui/`
//! folder. The host
//!
//! * reads the catalog of what exists (`chill-addons` on the release store, whose
//!   `catalog.json` file lists the add-ons — see [`Catalog`]);
//! * installs one by downloading its zip, checking it against the SHA-256 the
//!   server states, and unpacking it into `<data>/addons/<id>/`;
//! * starts every enabled add-on as a child process and relays the page's
//!   requests to it over stdin/stdout (see `chill-addon-sdk`);
//! * serves the add-on's `ui/` folder at `addon://<id>/` for the page to frame.
//!
//! Nothing here runs code the user did not ask for: an add-on starts only once
//! installed and enabled, every download is hash-checked before it is
//! unpacked, and removing one stops it and deletes its folder.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::Manager;

use crate::update::{CREATE_NO_WINDOW, USER_AGENT, encode_segment, is_sha256, sha256_of, sha_header};

// Where the store lives is decided in one place, `crate::endpoints`: our
// website first, then any legacy fallback. Add-ons never see an address;
// they only talk to the host app.
/// The app id whose newest release carries `catalog.json`.
const CATALOG_APP: &str = "chill-addons";
/// How long a request to an add-on may take before the page is told so.
const CALL_TIMEOUT: Duration = Duration::from_secs(8);
/// Methods that wait for a person (press a key, choose a file).
const SLOW_CALL_TIMEOUT: Duration = Duration::from_secs(120);
fn call_timeout(method: &str) -> Duration {
    if matches!(method, "record" | "browseProgram" | "importKeys" | "installDriver") { SLOW_CALL_TIMEOUT } else { CALL_TIMEOUT }
}

pub fn app_id(addon: &str) -> String {
    format!("chill-addon-{addon}")
}

/// What the catalog says about one add-on.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Listing {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub icon: String,
    /// Shown on the card; the version actually installed comes from the feed.
    #[serde(default)]
    pub tagline: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Catalog {
    #[serde(default)]
    pub addons: Vec<Listing>,
}

/// `addon.json` inside an installed add-on.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub exe: String,
    #[serde(default = "default_ui")]
    pub ui: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub description: String,
    /// A small always-on-top window the add-on shows on the desktop, e.g.
    /// the Now Playing island.
    #[serde(default)]
    pub overlay: Option<Overlay>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Overlay {
    /// Page inside the add-on folder, e.g. `ui/island.html`.
    pub page: String,
    pub width: f64,
    pub height: f64,
    /// `top-center` (default) or `bottom-right`.
    #[serde(default)]
    pub anchor: String,
}

fn default_ui() -> String {
    "ui/index.html".into()
}

/// One add-on as the Add-ons page shows it.
#[derive(Clone, Debug, Serialize)]
pub struct AddonView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub icon: String,
    pub installed: Option<String>,
    pub latest: Option<String>,
    pub update: bool,
    pub enabled: bool,
    pub running: bool,
    /// Size of the download, for the Get button.
    pub size_mb: Option<f32>,
}

/// Per-add-on preferences, kept in `<data>/addons/state.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Prefs {
    #[serde(default)]
    disabled: Vec<String>,
    /// Install add-on updates by themselves. On unless switched off.
    #[serde(default = "yes")]
    auto_update: bool,
}

fn yes() -> bool {
    true
}

/// Requests waiting for their answer, by request id.
type Pending = Arc<Mutex<BTreeMap<u64, mpsc::Sender<Result<Value, String>>>>>;

struct Running {
    child: Child,
    stdin: ChildStdin,
    pending: Pending,
}

#[derive(Default)]
pub struct Addons {
    running: Mutex<BTreeMap<String, Running>>,
    next: AtomicU64,
    /// The last catalog and feed reading, so the page redraws without a fetch.
    catalog: Mutex<Option<(Catalog, BTreeMap<String, Release>)>>,
    busy: Mutex<Vec<String>>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    pub version: String,
    #[serde(default)]
    pub files: Vec<FeedFile>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct FeedFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/* ------------------------------------------------------------- folders --- */

pub fn root(app: &tauri::AppHandle) -> Option<PathBuf> {
    Some(crate::settings::config_dir(app)?.join("addons"))
}

fn dir_of(app: &tauri::AppHandle, id: &str) -> Result<PathBuf, String> {
    if !valid_id(id) {
        return Err(format!("\"{id}\" is not an add-on id"));
    }
    Ok(root(app).ok_or("no settings folder")?.join(id))
}

/// Lowercase letters, digits and dashes: safe as a folder, a URL host and a
/// release-store slug alike.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn manifest(app: &tauri::AppHandle, id: &str) -> Option<Manifest> {
    let text = std::fs::read_to_string(dir_of(app, id).ok()?.join("addon.json")).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

pub fn installed(app: &tauri::AppHandle) -> Vec<Manifest> {
    let Some(root) = root(app) else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| manifest(app, &e.file_name().to_string_lossy()))
        .collect()
}

impl Default for Prefs {
    fn default() -> Self {
        Self { disabled: Vec::new(), auto_update: true }
    }
}

fn prefs(app: &tauri::AppHandle) -> Prefs {
    root(app)
        .and_then(|r| std::fs::read_to_string(r.join("state.json")).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_prefs(app: &tauri::AppHandle, p: &Prefs) -> Result<(), String> {
    let r = root(app).ok_or("no settings folder")?;
    std::fs::create_dir_all(&r).map_err(|e| e.to_string())?;
    std::fs::write(r.join("state.json"), serde_json::to_string_pretty(p).unwrap())
        .map_err(|e| e.to_string())
}

pub fn enabled(app: &tauri::AppHandle, id: &str) -> bool {
    !prefs(app).disabled.iter().any(|d| d == id)
}

/* ----------------------------------------------------------- processes --- */

impl Addons {
    /// Start an installed, enabled add-on if it is not already running.
    pub fn start(&self, app: &tauri::AppHandle, id: &str) -> Result<(), String> {
        let mut running = self.running.lock().unwrap();
        if let Some(r) = running.get_mut(id) {
            if matches!(r.child.try_wait(), Ok(None)) {
                return Ok(());
            }
            running.remove(id);
        }
        let m = manifest(app, id).ok_or_else(|| format!("{id} is not installed"))?;
        let dir = dir_of(app, id)?;
        let exe = dir.join(&m.exe);
        if !exe.starts_with(&dir) || !exe.is_file() {
            return Err(format!("{} is missing its program file", m.name));
        }
        let data = crate::settings::config_dir(app).ok_or("no settings folder")?;
        let mut cmd = Command::new(&exe);
        cmd.arg("--addon").arg("--data-dir").arg(&data).arg("--addon-dir").arg(&dir)
            .current_dir(&dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(crate::update::CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("starting {}: {e}", m.name))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let pending: Pending = Arc::default();

        // One reader per add-on: answers are matched to their request by id.
        let p = pending.clone();
        let name = m.name.clone();
        let app2 = app.clone();
        let id2 = id.to_string();
        std::thread::Builder::new()
            .name(format!("addon-{id}"))
            .spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                    // A request *from* the add-on to the host.
                    if let Some(ask) = v.get("host").and_then(Value::as_str) {
                        let answer = match ask {
                            "share_audio" => crate::share::open(&app2).map(|s| serde_json::to_value(s).unwrap()),
                            other => Err(format!("unknown host request {other}")),
                        };
                        let tag = v.get("tag").cloned().unwrap_or(Value::Null);
                        let msg = match answer {
                            Ok(r) => json!({ "host_reply": tag, "result": r }),
                            Err(e) => json!({ "host_reply": tag, "error": e }),
                        };
                        if let Some(r) = app2.state::<Addons>().running.lock().unwrap().get_mut(&id2) {
                            let _ = writeln!(r.stdin, "{msg}");
                            let _ = r.stdin.flush();
                        }
                        continue;
                    }
                    // An unsolicited event from the add-on: pass it to the window, which
                    // hands it to that add-on's page.
                    if let Some(name) = v.get("event").and_then(Value::as_str) {
                        let _ = tauri::Emitter::emit(&app2, "addon-event", json!({ "id": id2, "name": name, "data": v.get("data").cloned().unwrap_or(Value::Null) }));
                        continue;
                    }
                    let Some(rid) = v.get("id").and_then(Value::as_u64) else { continue };
                    let reply = match v.get("error") {
                        Some(e) if !e.is_null() => Err(e.as_str().unwrap_or("error").to_string()),
                        _ => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    if let Some(tx) = p.lock().unwrap().remove(&rid) {
                        let _ = tx.send(reply);
                    }
                }
                // Whoever is still waiting hears why.
                for (_, tx) in std::mem::take(&mut *p.lock().unwrap()) {
                    let _ = tx.send(Err(format!("{name} stopped")));
                }
            })
            .map_err(|e| e.to_string())?;

        running.insert(id.to_string(), Running { child, stdin, pending });
        drop(running);
        sync_overlay(app, id);
        app.state::<crate::appinfo::AppInfo>()
            .record("app", format!("{} started", m.name));
        Ok(())
    }

    pub fn stop(&self, id: &str) {
        if let Some(mut r) = self.running.lock().unwrap().remove(id) {
            // Closing stdin is the polite way to ask; the kill is the backstop.
            drop(r.stdin);
            for _ in 0..20 {
                if matches!(r.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
    }

    pub fn stop_all(&self) {
        // Shares end with the add-ons that asked for them (they disconnect),
        // so there is nothing separate to close here.
        let ids: Vec<String> = self.running.lock().unwrap().keys().cloned().collect();
        for id in ids {
            self.stop(&id);
        }
    }

    pub fn is_running(&self, id: &str) -> bool {
        let mut running = self.running.lock().unwrap();
        match running.get_mut(id) {
            Some(r) => matches!(r.child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Send one request and wait for its answer.
    pub fn call(&self, app: &tauri::AppHandle, id: &str, method: &str, params: Value) -> Result<Value, String> {
        if !self.is_running(id) {
            if !enabled(app, id) {
                return Err("this add-on is switched off".into());
            }
            self.start(app, id)?;
        }
        let rid = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = mpsc::channel();
        {
            let mut running = self.running.lock().unwrap();
            let r = running.get_mut(id).ok_or("the add-on is not running")?;
            r.pending.lock().unwrap().insert(rid, tx);
            let line = json!({ "id": rid, "method": method, "params": params }).to_string();
            if writeln!(r.stdin, "{line}").and_then(|_| r.stdin.flush()).is_err() {
                r.pending.lock().unwrap().remove(&rid);
                return Err("the add-on is not answering".into());
            }
        }
        rx.recv_timeout(call_timeout(method))
            .map_err(|_| "the add-on took too long to answer".to_string())?
    }

    /// Start everything installed and enabled. Called at launch.
    pub fn start_enabled(&self, app: &tauri::AppHandle) {
        for m in installed(app) {
            if enabled(app, &m.id)
                && let Err(e) = self.start(app, &m.id)
            {
                app.state::<crate::appinfo::AppInfo>()
                    .record("app", format!("{} could not start: {e}", m.name));
            }
        }
    }
}

/* ---------------------------------------------------------- supervisor --- */

/// Restarts allowed within [`RESTART_WINDOW`] before giving up on a crashing add-on.
pub const MAX_RESTARTS: usize = 5;
pub const RESTART_WINDOW: Duration = Duration::from_secs(120);

/// How long to wait before restarting an add-on that has already been
/// restarted `recent` times within [`RESTART_WINDOW`]; `None` means give up.
pub fn restart_delay(recent: usize) -> Option<Duration> {
    const SCHEDULE: [u64; MAX_RESTARTS] = [2, 5, 15, 15, 15];
    SCHEDULE.get(recent).map(|s| Duration::from_secs(*s))
}

/// Drop restart times older than the window, so a long-lived add-on that
/// crashes now and then is never given up on.
pub fn prune_restarts(times: &mut Vec<std::time::Instant>, now: std::time::Instant) {
    times.retain(|t| now.duration_since(*t) < RESTART_WINDOW);
}

impl Addons {
    /// Ids of add-ons whose process has exited by itself. `stop` removes the
    /// entry before ending the process, so anything found dead here was not
    /// stopped on purpose (stop / disable / update / remove).
    fn take_exited(&self) -> Vec<(String, String)> {
        let mut running = self.running.lock().unwrap();
        let dead: Vec<(String, String)> = running
            .iter_mut()
            .filter_map(|(id, r)| match r.child.try_wait() {
                Ok(Some(status)) => Some((id.clone(), status.to_string())),
                _ => None,
            })
            .collect();
        for (id, _) in &dead {
            running.remove(id);
        }
        dead
    }

    /// Ids currently running (alive).
    pub fn running_ids(&self) -> Vec<String> {
        let mut running = self.running.lock().unwrap();
        running.iter_mut().filter_map(|(id, r)| matches!(r.child.try_wait(), Ok(None)).then(|| id.clone())).collect()
    }

    /// Stop and start every enabled, running add-on (after resume from sleep).
    pub fn restart_running(&self, app: &tauri::AppHandle) {
        let ids = self.running_ids();
        for id in &ids {
            if !enabled(app, id) || self.busy.lock().unwrap().iter().any(|b| b == id) {
                continue;
            }
            self.stop(id);
            if let Err(e) = self.start(app, id) {
                app.state::<crate::appinfo::AppInfo>().record("app", format!("{id} could not restart: {e}"));
            }
        }
        if !ids.is_empty() {
            app.state::<crate::appinfo::AppInfo>().record("app", "add-ons restarted after resume");
        }
    }
}

/// Watch for add-ons that exit by themselves and start them again, backing
/// off (2 s, 5 s, 15 s ...) and giving up after [`MAX_RESTARTS`] in two minutes.
pub fn supervise(app: tauri::AppHandle) {
    use std::time::Instant;
    let mut history: BTreeMap<String, Vec<Instant>> = BTreeMap::new();
    let mut given_up: std::collections::BTreeSet<String> = Default::default();
    // (id, when to restart)
    let mut due: Vec<(String, Instant)> = Vec::new();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let state = app.state::<Addons>();
        let now = Instant::now();
        for (id, status) in state.take_exited() {
            let info = app.state::<crate::appinfo::AppInfo>();
            if !enabled(&app, &id) || state.busy.lock().unwrap().iter().any(|b| b == &id) {
                continue;
            }
            let times = history.entry(id.clone()).or_default();
            prune_restarts(times, now);
            match restart_delay(times.len()) {
                Some(d) => {
                    info.record("app", format!("{id} stopped unexpectedly ({status}); restarting in {} s", d.as_secs()));
                    due.retain(|(i, _)| i != &id);
                    due.push((id.clone(), now + d));
                    given_up.remove(&id);
                }
                None => {
                    if given_up.insert(id.clone()) {
                        info.record("app", format!("{id} keeps stopping ({status}); not restarting it again. Switch it off and on to retry."));
                    }
                }
            }
        }
        let (ready, later): (Vec<_>, Vec<_>) = due.drain(..).partition(|(_, at)| *at <= now);
        due = later;
        for (id, _) in ready {
            // Switched off, removed, or already started (by the page or a restart) meanwhile.
            if !enabled(&app, &id) || state.is_running(&id) || state.busy.lock().unwrap().iter().any(|b| b == &id) {
                continue;
            }
            history.entry(id.clone()).or_default().push(Instant::now());
            if let Err(e) = state.start(&app, &id) {
                app.state::<crate::appinfo::AppInfo>().record("app", format!("{id} could not restart: {e}"));
            }
        }
    }
}

/// Restart running add-ons a few seconds after Windows resumes from sleep or
/// hibernation: keyboard hooks and audio endpoints they hold may be stale.
/// Uses a hidden top-level window (power broadcasts do not reach
/// message-only windows) on its own thread.
#[cfg(windows)]
pub fn watch_resume(app: tauri::AppHandle) {
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;

    static TX: OnceLock<Mutex<mpsc::Sender<()>>> = OnceLock::new();
    let (tx, rx) = mpsc::channel::<()>();
    let _ = TX.set(Mutex::new(tx));

    // Restarter: coalesces the two resume messages Windows usually sends.
    {
        let app = app.clone();
        let _ = std::thread::Builder::new().name("addon-resume".into()).spawn(move || {
            while rx.recv().is_ok() {
                std::thread::sleep(Duration::from_secs(5));
                while rx.try_recv().is_ok() {}
                app.state::<Addons>().restart_running(&app);
                // Sleep invalidates every audio endpoint the engine held: drop it so the
                // supervisor reopens the saved routing on fresh devices (same as Stop/Start).
                crate::restart_audio_after_resume(&app);
                crate::update::nudge();
            }
        });
    }

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_POWERBROADCAST {
            if wp.0 as u32 == PBT_APMRESUMEAUTOMATIC || wp.0 as u32 == PBT_APMRESUMESUSPEND {
                if let Some(tx) = TX.get() {
                    let _ = tx.lock().unwrap().send(());
                }
            }
            return LRESULT(1);
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    unsafe {
        let class = w!("AudioChillResumeWatch");
        let wc = WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, ..Default::default() };
        RegisterClassW(&wc);
        let Ok(_hwnd) = CreateWindowExW(Default::default(), class, w!(""), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, None, None) else {
            app.state::<crate::appinfo::AppInfo>().record("app", "resume watcher could not start");
            return;
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
pub fn watch_resume(_app: tauri::AppHandle) {}

#[cfg(test)]
mod supervisor_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn backoff_grows_then_gives_up() {
        let s: Vec<_> = (0..7).map(restart_delay).collect();
        assert_eq!(s[0], Some(Duration::from_secs(2)));
        assert_eq!(s[1], Some(Duration::from_secs(5)));
        assert_eq!(s[2], Some(Duration::from_secs(15)));
        assert!(s[3].is_some() && s[4].is_some());
        assert_eq!(s[5], None);
        assert_eq!(s[6], None);
    }

    #[test]
    fn old_restarts_are_forgotten() {
        let now = Instant::now() + Duration::from_secs(1000);
        let mut t = vec![now - Duration::from_secs(300), now - Duration::from_secs(119), now - Duration::from_secs(1)];
        prune_restarts(&mut t, now);
        assert_eq!(t.len(), 2);
        assert_eq!(restart_delay(t.len()), Some(Duration::from_secs(15)));
    }
}

/* ------------------------------------------------------------- network --- */

fn curl_json(url: &str) -> Result<Option<Value>, String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-L", "--fail", "--silent", "--show-error", "--ssl-revoke-best-effort", "--max-time", "15", "-A", USER_AGENT])
        .arg(url);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::update::CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| format!("could not run curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if err.contains("404") {
            return Ok(None);
        }
        let _ = err; // names the host; keep it out of the page
        return Err("could not reach the add-on store".into());
    }
    serde_json::from_slice(&out.stdout).map(Some).map_err(|e| format!("unreadable answer: {e}"))
}

fn latest(app_id: &str) -> Result<Option<Release>, String> {
    // The feed is cached at the edge; a cache-busting query makes sure a
    // release published a minute ago is seen now, not hours from now.
    let bust = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let mut last = Err("could not reach the add-on store".to_string());
    for base in crate::endpoints::read_bases() {
        let root = crate::endpoints::feed_root(&base);
        match curl_json(&format!("{root}/{app_id}/latest?t={bust}")) {
            Ok(Some(v)) => return Ok(serde_json::from_value(v).ok()),
            r @ Ok(None) => last = r.map(|_| None),
            Err(e) => {
                if last.is_err() {
                    last = Err(e)
                }
            }
        }
    }
    last
}

/// Per-add-on cancel requests. Pure bookkeeping, so it is unit-testable.
#[derive(Default)]
pub struct CancelFlags(Mutex<std::collections::BTreeSet<String>>);

impl CancelFlags {
    pub const fn new() -> Self {
        Self(Mutex::new(std::collections::BTreeSet::new()))
    }
    pub fn request(&self, id: &str) {
        self.0.lock().unwrap().insert(id.to_string());
    }
    pub fn clear(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }
    pub fn is_set(&self, id: &str) -> bool {
        self.0.lock().unwrap().contains(id)
    }
}

static CANCELS: CancelFlags = CancelFlags::new();

#[cfg(test)]
mod cancel_tests {
    use super::*;

    #[test]
    fn flags_are_per_id_and_clearable() {
        let f = CancelFlags::new();
        assert!(!f.is_set("a"));
        f.request("a");
        assert!(f.is_set("a"));
        assert!(!f.is_set("b"));
        f.clear("a");
        assert!(!f.is_set("a"));
    }

    #[test]
    fn cancelled_error_is_stable() {
        assert_eq!(CANCELLED, "cancelled");
    }
}

/// The error text for a cancelled install; the page matches on it.
pub const CANCELLED: &str = "cancelled";

/// Like `update::fetch_to`, but polls `cancelled` while curl runs; on cancel
/// it stops curl, removes the partial file and returns `CANCELLED`.
fn fetch_cancellable(url: &str, to: &Path, cancelled: &dyn Fn() -> bool) -> Result<Option<String>, String> {
    let headers = to.with_extension("headers");
    let mut cmd = Command::new("curl");
    cmd.args(["-L", "--fail", "--silent", "--show-error", "--ssl-revoke-best-effort", "--max-time", "600", "-A", USER_AGENT, "-D"])
        .arg(&headers)
        .arg("-o")
        .arg(to)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| format!("running curl: {e}"))?;
    let status = loop {
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(to);
            let _ = std::fs::remove_file(&headers);
            return Err(CANCELLED.into());
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("running curl: {e}")),
        }
    };
    let mut err = String::new();
    if let Some(mut s) = child.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut s, &mut err);
    }
    let sent = std::fs::read_to_string(&headers).unwrap_or_default();
    let _ = std::fs::remove_file(&headers);
    if status.success() {
        return Ok(sha_header(&sent));
    }
    let _ = std::fs::remove_file(to);
    let err = err.trim();
    Err(if err.is_empty() { "the download failed".into() } else { format!("the download failed: {err}") })
}

/// Ask a running install of `id` to stop. Harmless when none is running.
#[tauri::command]
pub fn addons_cancel(id: String) {
    CANCELS.request(&id);
}
/// Download one published file and prove it is the published bytes.
fn download(app_id: &str, file: &FeedFile, to: &Path, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    if !is_sha256(&file.sha256.to_ascii_lowercase()) {
        return Err("the store stated no checksum for that download".into());
    }
    // Our site first (it fails over to its own mirrors), then any legacy
    // fallback. The store occasionally answers 502 while its storage wakes up.
    let mut header = Err("could not reach the add-on store".to_string());
    for base in crate::endpoints::read_bases() {
        let url = format!("{}/{app_id}/download/{}", crate::endpoints::feed_root(&base), encode_segment(&file.name));
        header = fetch_cancellable(&url, to, cancelled);
        for _ in 0..3 {
            match &header {
                Err(e) if e.contains("502") || e.contains("503") => {
                    std::thread::sleep(Duration::from_secs(2));
                    header = fetch_cancellable(&url, to, cancelled);
                }
                _ => break,
            }
        }
        match &header {
            Ok(_) => break,
            Err(e) if e == CANCELLED => return Err(CANCELLED.into()),
            Err(_) => {}
        }
    }
    let header = header.map_err(|_| "the download failed: could not reach the add-on store".to_string())?;
    let refuse = |why: String| {
        let _ = std::fs::remove_file(to);
        Err(why)
    };
    let got = std::fs::metadata(to).map(|m| m.len()).unwrap_or(0);
    if got != file.size {
        return refuse(format!("the download is {got} bytes but should be {}", file.size));
    }
    let want = file.sha256.to_ascii_lowercase();
    if header.as_deref().is_some_and(|h| h != want) {
        return refuse("the store gave two different checksums".into());
    }
    if !sha256_of(to)?.eq_ignore_ascii_case(&want) {
        return refuse("the download does not match its published checksum".into());
    }
    Ok(())
}

/// The catalog: which add-ons exist, from the `chill-addons` release.
fn fetch_catalog(dir: &Path) -> Result<Catalog, String> {
    let rel = latest(CATALOG_APP)?.ok_or("the add-on store has nothing published yet")?;
    let file = rel.files.iter().find(|f| f.name == "catalog.json").ok_or("the store has no catalog")?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let to = dir.join("catalog.json");
    download(CATALOG_APP, file, &to, &|| false)?;
    let text = std::fs::read_to_string(&to).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("the catalog is unreadable: {e}"))
}

/// Unpack a verified zip into a fresh folder, refusing any entry that would
/// land outside it.
fn unpack(zip: &Path, into: &Path) -> Result<(), String> {
    let staging = into.with_extension("new");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let f = std::fs::File::open(zip).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(f).map_err(|e| format!("the download is not a valid add-on: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else {
            return Err("the add-on contains a path that points outside its folder".into());
        };
        let out = staging.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut w = std::fs::File::create(&out).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry, &mut w).map_err(|e| e.to_string())?;
    }
    let m: Manifest = std::fs::read_to_string(staging.join("addon.json"))
        .ok()
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .ok_or("the add-on has no readable addon.json")?;
    if !staging.join(&m.exe).is_file() {
        return Err("the add-on is missing its program".into());
    }
    let _ = std::fs::remove_dir_all(into);
    std::fs::rename(&staging, into).map_err(|e| format!("installing: {e}"))
}

/* ------------------------------------------------------------ commands --- */

fn view(app: &tauri::AppHandle, state: &Addons) -> Vec<AddonView> {
    let installed: BTreeMap<String, Manifest> = installed(app).into_iter().map(|m| (m.id.clone(), m)).collect();
    let cache = state.catalog.lock().unwrap().clone();
    let (catalog, feeds) = cache.unwrap_or_default();
    let mut ids: Vec<String> = catalog.addons.iter().map(|l| l.id.clone()).collect();
    for id in installed.keys() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids.into_iter()
        .map(|id| {
            let listing = catalog.addons.iter().find(|l| l.id == id);
            let m = installed.get(&id);
            let latest = feeds.get(&id);
            let zip = latest.and_then(|r| r.files.iter().find(|f| f.name.ends_with(".zip")));
            AddonView {
                name: m.map(|m| m.name.clone()).or_else(|| listing.map(|l| l.name.clone())).unwrap_or(id.clone()),
                description: listing.map(|l| l.description.clone()).or_else(|| m.map(|m| m.description.clone())).unwrap_or_default(),
                icon: listing.map(|l| l.icon.clone()).or_else(|| m.map(|m| m.icon.clone())).unwrap_or_default(),
                installed: m.map(|m| m.version.clone()),
                latest: latest.map(|r| r.version.clone()),
                update: matches!((m, latest), (Some(m), Some(l)) if crate::update::newer_than(&l.version, &m.version)),
                enabled: enabled(app, &id),
                running: state.is_running(&id),
                size_mb: zip.map(|z| z.size as f32 / (1024.0 * 1024.0)),
                id,
            }
        })
        .collect()
}

/// Installed add-ons, without touching the network.
#[tauri::command]
pub fn addons_list(app: tauri::AppHandle, state: tauri::State<'_, Addons>) -> Vec<AddonView> {
    view(&app, &state)
}

/// Ask the store what exists and what is newest.
#[tauri::command]
pub async fn addons_refresh(app: tauri::AppHandle) -> Result<Vec<AddonView>, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || refresh(&handle))
        .await
        .map_err(|e| e.to_string())?
}

pub fn refresh(handle: &tauri::AppHandle) -> Result<Vec<AddonView>, String> {
    {
        let root = root(handle).ok_or("no settings folder")?;
        let catalog = fetch_catalog(&root.join(".store"))?;
        let mut feeds = BTreeMap::new();
        let mut ids: Vec<String> = catalog.addons.iter().map(|l| l.id.clone()).collect();
        ids.extend(installed(handle).into_iter().map(|m| m.id));
        ids.sort();
        ids.dedup();
        for id in ids {
            if let Ok(Some(r)) = latest(&app_id(&id)) {
                feeds.insert(id, r);
            }
        }
        let state = handle.state::<Addons>();
        *state.catalog.lock().unwrap() = Some((catalog, feeds));
        let v = view(handle, &state);
        let _ = tauri::Emitter::emit(handle, "addons-changed", &v);
        Ok(v)
    }
}

/// Check the store now and then, and install add-on updates by themselves
/// unless the user switched that off. An add-on that is running is stopped,
/// replaced and started again — the same as pressing Update.
pub fn watch(app: tauri::AppHandle) {
    std::thread::sleep(Duration::from_secs(20));
    loop {
        if let Ok(list) = refresh(&app)
            && prefs(&app).auto_update
        {
            for a in list.iter().filter(|a| a.update) {
                match install(&app, &a.id) {
                    Ok(v) => {
                        app.state::<crate::appinfo::AppInfo>().record("app", format!("{} updated to {}", a.name, a.latest.clone().unwrap_or_default()));
                        let _ = tauri::Emitter::emit(&app, "addons-changed", &v);
                    }
                    Err(e) => app.state::<crate::appinfo::AppInfo>().record("app", format!("{} could not update: {e}", a.name)),
                }
            }
        }
        std::thread::sleep(Duration::from_secs(30 * 60));
    }
}

#[tauri::command]
pub fn addons_auto_update(app: tauri::AppHandle, on: Option<bool>) -> Result<bool, String> {
    let mut p = prefs(&app);
    if let Some(on) = on {
        p.auto_update = on;
        save_prefs(&app, &p)?;
    }
    Ok(p.auto_update)
}

/// Download, verify, unpack and start one add-on (also how updating works).
#[tauri::command]
pub async fn addons_install(app: tauri::AppHandle, id: String) -> Result<Vec<AddonView>, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || install(&handle, &id))
        .await
        .map_err(|e| e.to_string())?
}

/// Tell the page how an install is going: stage and bytes.
fn progress(app: &tauri::AppHandle, id: &str, stage: &str, received: u64, total: u64) {
    let _ = tauri::Emitter::emit(app, "addon-progress", json!({ "id": id, "stage": stage, "received": received, "total": total }));
}

pub fn install(app: &tauri::AppHandle, id: &str) -> Result<Vec<AddonView>, String> {
    let dir = dir_of(app, id)?;
    let state = app.state::<Addons>();
    {
        let mut busy = state.busy.lock().unwrap();
        if busy.iter().any(|b| b == id) {
            return Err("already installing".into());
        }
        busy.push(id.to_string());
    }
    CANCELS.clear(id);
    progress(app, id, "downloading", 0, 0);
    let result = (|| {
        let rel = latest(&app_id(id))?.ok_or_else(|| format!("{id} is not in the store"))?;
        let zip = rel.files.iter().find(|f| f.name.ends_with(".zip")).ok_or("that release has no package")?;
        let root = root(app).ok_or("no settings folder")?;
        let tmp = root.join(".store");
        std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
        let file = tmp.join(&zip.name);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (d, f, h, i, total) = (done.clone(), file.clone(), app.clone(), id.to_string(), zip.size);
            std::thread::spawn(move || {
                while !d.load(Ordering::Relaxed) {
                    let got = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                    progress(&h, &i, "downloading", got, total);
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
        }
        let got = download(&app_id(id), zip, &file, &|| CANCELS.is_set(id));
        done.store(true, Ordering::Relaxed);
        got?;
        progress(app, id, "installing", zip.size, zip.size);
        state.stop(id);
        unpack(&file, &dir)?;
        let _ = std::fs::remove_file(&file);
        let m = manifest(app, id).ok_or("installed, but its manifest is unreadable")?;
        app.state::<crate::appinfo::AppInfo>()
            .record("app", format!("{} {} installed", m.name, m.version));
        if enabled(app, id) {
            state.start(app, id)?;
        }
        Ok(view(app, &state))
    })();
    state.busy.lock().unwrap().retain(|b| b != id);
    let stage = match &result { Ok(_) => "done", Err(e) if e == CANCELLED => "cancelled", Err(_) => "error" };
    CANCELS.clear(id);
    progress(app, id, stage, 0, 0);
    result
}

#[tauri::command]
pub fn addons_remove(app: tauri::AppHandle, state: tauri::State<'_, Addons>, id: String) -> Result<Vec<AddonView>, String> {
    let dir = dir_of(&app, &id)?;
    let name = manifest(&app, &id).map(|m| m.name).unwrap_or(id.clone());
    state.stop(&id);
    sync_overlay(&app, &id);
    std::fs::remove_dir_all(&dir).map_err(|e| format!("removing {}: {e}", dir.display()))?;
    app.state::<crate::appinfo::AppInfo>().record("app", format!("{name} removed"));
    Ok(view(&app, &state))
}

#[tauri::command]
pub fn addons_set_enabled(app: tauri::AppHandle, state: tauri::State<'_, Addons>, id: String, on: bool) -> Result<Vec<AddonView>, String> {
    let mut p = prefs(&app);
    p.disabled.retain(|d| d != &id);
    if !on {
        p.disabled.push(id.clone());
    }
    save_prefs(&app, &p)?;
    if on {
        state.start(&app, &id)?;
    } else {
        state.stop(&id);
    }
    sync_overlay(&app, &id);
    Ok(view(&app, &state))
}

/// Relay one request from an add-on's page to its process.
#[tauri::command]
pub async fn addon_call(app: tauri::AppHandle, id: String, method: String, params: Option<Value>) -> Result<Value, String> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        handle.state::<Addons>().call(&handle, &id, &method, params.unwrap_or(Value::Null))
    })
    .await
    .map_err(|e| e.to_string())?
}

/* ------------------------------------------------------------ protocol --- */

/// Serve `addon://localhost/<id>/<path>` from the add-on's `ui/` folder.
///
/// On Windows the page reaches it as `http://addon.localhost/<id>/...`:
/// WebView2 maps a custom scheme onto one host, so the add-on id is the first
/// path segment rather than part of the host.
pub fn serve(app: &tauri::AppHandle, request: &tauri::http::Request<Vec<u8>>) -> tauri::http::Response<Vec<u8>> {
    let not_found = || tauri::http::Response::builder().status(404).body(Vec::new()).unwrap();
    let path = request.uri().path().trim_start_matches('/');
    let (id, rest) = path.split_once('/').unwrap_or((path, ""));
    let Ok(dir) = dir_of(app, id) else { return not_found() };
    let Some(m) = manifest(app, id) else { return not_found() };
    let ui_root = dir.join(Path::new(&m.ui).parent().unwrap_or(Path::new("ui")));
    let mut rel = percent_decode(rest);
    if rel.is_empty() {
        rel = Path::new(&m.ui).file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or("index.html".into());
    }
    let file = ui_root.join(&rel);
    let (Ok(canon), Ok(base)) = (file.canonicalize(), ui_root.canonicalize()) else { return not_found() };
    if !canon.starts_with(&base) {
        return not_found();
    }
    let Ok(bytes) = std::fs::read(&canon) else { return not_found() };
    let mime = match canon.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "json" => "application/json",
        _ => "application/octet-stream",
    };
    tauri::http::Response::builder()
        .header("content-type", mime)
        .header("access-control-allow-origin", "*")
        .body(bytes)
        .unwrap()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len()
            && let Some(hex) = s.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/* ----------------------------------------------------------- migration --- */

/// Keep everything that worked before add-ons existed working after.
///
/// Before 0.7.0 the keyboard mapper was built in. Somebody who had it switched
/// on would otherwise update and find their keys back to normal, so the first
/// launch installs the Keyboard Mapper add-on for them — it reads the same
/// `keys.json`. Done once, and not again if they later remove it.
pub fn migrate(app: &tauri::AppHandle) {
    let Some(root) = root(app) else { return };
    let marker = root.join(".migrated-0.7");
    if marker.exists() {
        return;
    }
    let _ = std::fs::create_dir_all(&root);
    let keys_on = crate::settings::config_dir(app)
        .and_then(|d| std::fs::read_to_string(d.join("keys.json")).ok())
        .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
        .is_some_and(|v| v.get("enabled").and_then(Value::as_bool).unwrap_or(false));
    let info = app.state::<crate::appinfo::AppInfo>();
    if keys_on && manifest(app, "keyboard").is_none() {
        // The network may not be up yet this early after login; keep trying
        // for a while rather than leaving the keyboard unmapped.
        let mut done = false;
        for attempt in 0..20 {
            match install(app, "keyboard") {
                Ok(_) => {
                    info.record("app", "Your key mappings moved to the Keyboard Mapper add-on");
                    done = true;
                    break;
                }
                Err(e) => {
                    if attempt == 0 {
                        info.record("app", format!("Installing the Keyboard Mapper add-on: {e}; retrying"));
                    }
                    std::thread::sleep(Duration::from_secs(15));
                }
            }
        }
        if !done {
            // Try again next launch.
            return;
        }
    }
    let _ = std::fs::write(&marker, "");
}

/* ------------------------------------------------------------- overlays --- */

fn overlay_label(id: &str) -> String {
    format!("overlay-{id}")
}

/// Show or hide an add-on's desktop overlay to match whether it is installed,
/// enabled and running.
pub fn sync_overlay(app: &tauri::AppHandle, id: &str) {
    let app = app.clone();
    let id = id.to_string();
    // Creating a webview from a command or event handler deadlocks on
    // Windows; do it off that thread, as the room panel does.
    tauri::async_runtime::spawn_blocking(move || {
        let label = overlay_label(&id);
        let want = enabled(&app, &id) && app.state::<Addons>().is_running(&id);
        let m = manifest(&app, &id);
        let existing = app.get_webview_window(&label);
        match (want, m.and_then(|m| m.overlay), existing) {
            (true, Some(ov), None) => build_overlay(&app, &id, &ov),
            (false, _, Some(w)) | (true, None, Some(w)) => {
                let _ = w.destroy();
            }
            _ => {}
        }
    });
}

fn build_overlay(app: &tauri::AppHandle, id: &str, ov: &Overlay) {
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    let page = ov.page.strip_prefix("ui/").unwrap_or(&ov.page);
    let Ok(url) = format!("http://addon.localhost/{id}/{page}").parse() else { return };
    let (mut x, mut y) = (40.0, 12.0);
    if let Ok(Some(m)) = app.primary_monitor() {
        let s = m.scale_factor();
        let area = m.work_area();
        let pos = area.position.to_logical::<f64>(s);
        let size = area.size.to_logical::<f64>(s);
        if ov.anchor == "bottom-right" {
            x = pos.x + size.width - ov.width - 24.0;
            y = pos.y + size.height - ov.height - 24.0;
        } else {
            x = pos.x + (size.width - ov.width) / 2.0;
            y = pos.y + 8.0;
        }
    }
    let built = WebviewWindowBuilder::new(app, overlay_label(id), WebviewUrl::External(url))
        .title("Audio Chill")
        .inner_size(ov.width, ov.height)
        .position(x, y)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .focused(false)
        .visible(true)
        .build();
    if let Err(e) = built {
        app.state::<crate::appinfo::AppInfo>().record("app", format!("the {id} overlay could not open: {e}"));
    }
}

/// Relay for overlay windows: the same as `addon_call`, but the add-on is
/// taken from the window that is asking, so an overlay can only ever reach
/// its own add-on.
#[tauri::command]
pub async fn overlay_call(window: tauri::WebviewWindow, method: String, params: Option<Value>) -> Result<Value, String> {
    let id = window.label().strip_prefix("overlay-").ok_or("not an add-on overlay")?.to_string();
    let app = window.app_handle().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<Addons>().call(&app, &id, &method, params.unwrap_or(Value::Null))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Bring the main window to an add-on's page.
#[tauri::command]
pub fn overlay_open_app(window: tauri::WebviewWindow) {
    let id = window.label().strip_prefix("overlay-").unwrap_or("").to_string();
    let app = window.app_handle();
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
    let _ = tauri::Emitter::emit(app, "show-view", format!("addon:{id}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn ids_are_lowercase_digits_and_dashes_only() {
        assert!(valid_id("keyboard-2"));
        assert!(!valid_id(""));
        assert!(!valid_id("Key"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(".."));
        assert!(!valid_id("a b"));
        assert!(valid_id(&"a".repeat(32)));
        assert!(!valid_id(&"a".repeat(33)));
    }

    #[test]
    fn slow_methods_get_the_long_timeout() {
        assert_eq!(call_timeout("record"), SLOW_CALL_TIMEOUT);
        assert_eq!(call_timeout("installDriver"), SLOW_CALL_TIMEOUT);
        assert_eq!(call_timeout("status"), CALL_TIMEOUT);
        assert_eq!(call_timeout(""), CALL_TIMEOUT);
    }

    #[test]
    fn app_id_is_prefixed() {
        assert_eq!(app_id("x"), "chill-addon-x");
    }

    #[test]
    fn prefs_default_to_auto_update_on() {
        assert!(Prefs::default().auto_update);
        let p: Prefs = serde_json::from_str("{}").unwrap();
        assert!(p.auto_update && p.disabled.is_empty());
        let p: Prefs = serde_json::from_str(r#"{"auto_update":false,"disabled":["a"]}"#).unwrap();
        assert!(!p.auto_update && p.disabled == ["a"]);
    }

    #[test]
    fn percent_decoding_handles_plain_bad_and_truncated_input() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("%2e%2E/x"), "../x");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%2"), "%2");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%ff"), "\u{fffd}");
        assert_eq!(percent_decode("%C3%A9"), "é");
    }

    #[test]
    fn percent_decoding_does_not_panic_inside_a_multibyte_char() {
        // "%a" followed by a 2-byte char: slicing 3 bytes would split it.
        assert_eq!(percent_decode("%aé"), "%aé");
        assert_eq!(percent_decode("x%é1"), "x%é1");
    }

    fn zip_with(name: &str, entries: &[(&str, &str)]) -> PathBuf {
        let p = std::env::temp_dir().join(format!("amo-addons-test-{}-{name}.zip", std::process::id()));
        let mut w = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
        for (n, c) in entries {
            w.start_file(*n, zip::write::SimpleFileOptions::default()).unwrap();
            w.write_all(c.as_bytes()).unwrap();
        }
        w.finish().unwrap();
        p
    }

    #[test]
    fn unpack_refuses_entries_that_escape_the_folder() {
        let z = zip_with("slip", &[("../evil.txt", "x")]);
        let into = std::env::temp_dir().join(format!("amo-addons-test-{}-slip", std::process::id()));
        let err = unpack(&z, &into).unwrap_err();
        assert!(err.contains("outside"), "{err}");
        assert!(!into.parent().unwrap().join("evil.txt").exists());
        assert!(!into.exists());
        let _ = std::fs::remove_file(&z);
        let _ = std::fs::remove_dir_all(into.with_extension("new"));
    }

    #[test]
    fn unpack_requires_a_manifest_and_its_program() {
        let z = zip_with("nomanifest", &[("readme.txt", "x")]);
        let into = std::env::temp_dir().join(format!("amo-addons-test-{}-nm", std::process::id()));
        assert!(unpack(&z, &into).unwrap_err().contains("addon.json"));
        let _ = std::fs::remove_file(&z);
        let _ = std::fs::remove_dir_all(into.with_extension("new"));
    }

    #[test]
    fn unpack_rejects_garbage() {
        let p = std::env::temp_dir().join(format!("amo-addons-test-{}-bad.zip", std::process::id()));
        std::fs::write(&p, b"not a zip").unwrap();
        let into = std::env::temp_dir().join(format!("amo-addons-test-{}-bad", std::process::id()));
        assert!(unpack(&p, &into).unwrap_err().contains("not a valid add-on"));
        let _ = std::fs::remove_file(&p);
        let _ = std::fs::remove_dir_all(into.with_extension("new"));
    }
}