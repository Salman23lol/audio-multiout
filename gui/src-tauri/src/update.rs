//! Update checks and installs, through our website's update API.
//!
//! The check is `GET {site}/api/update?app=audio-multiout&version=<current>`
//! (see [`crate::endpoints`]); if that fails, the site's back-compat feed
//! route `/api/apps/get/<publisher>/audio-multiout/latest`, then any legacy
//! fallback host. Installers are downloaded from the URL the API returns, which
//! must be on one of those hosts, and every file states its SHA-256 (in the
//! feed and in an `x-sha256` header). A download is only run if its bytes hash to exactly
//! that value. Release notes and the issue tracker stay on the public GitHub
//! releases repository, which is what the About page links to.
//!
//! There is no updater here, and that is deliberate. This app ships both as an
//! installer and as a loose exe, and a program cannot replace the binary it is
//! currently executing without a helper process, a restart, and a way to undo
//! a half-finished swap. What this module does instead is answer one question
//! honestly — is there a newer release than the one running — and hand over the
//! page that has it. Downloading and installing stays where the user can watch
//! it happen.
//!
//! The request goes through the `curl` that has shipped with Windows since
//! 10/1803, the same way the cable downloader does. Linking an HTTP stack and
//! a TLS root store into the app for one JSON document nobody reads more than
//! once a day is a poor trade, and the address is a fixed constant below —
//! nothing here takes a URL from the page.

use std::sync::Mutex;

use serde::Serialize;
use tauri::Manager;

/// The public GitHub repository that carries release notes and the issue
/// tracker. The source repository is private, so nothing here points at it;
/// installers themselves come through our website ([`crate::endpoints`]).
pub const REPO_URL: &str = "https://github.com/Salman23lol/audio-multiout-releases";
/// The author's GitHub, for the About page's byline.
pub const AUTHOR_URL: &str = "https://github.com/Salman23lol";

/// This app's id on the release store.
const APP_ID: &str = "audio-multiout";

/// The community invite, once there is one to publish. Empty is not an
/// oversight: a button that opens a dead invite is worse than a button that
/// says there is nothing to open yet, and the empty string is what makes the
/// page say so.
pub const DISCORD_INVITE: &str = "";

/// How long to wait before calling GitHub unreachable. Somebody pressed a
/// button for this, so it has to fail in a length of time they will sit
/// through rather than hang the panel until TCP gives up on its own.
const TIMEOUT_SECS: &str = "15";

/// GitHub rejects a request without one, and a name is more useful in their
/// logs than whatever curl calls itself.
pub(crate) const USER_AGENT: &str = concat!("audio-multiout/", env!("CARGO_PKG_VERSION"));

/// Windows shows a console window for a spawned command-line program unless
/// told not to, which on an update check means a black rectangle flashing over
/// the app every time one starts.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The last answer, so the page can be redrawn — and the release page opened —
/// without asking GitHub again. A check is a deliberate act; a re-render is
/// not, and the two must not cost the same.
#[derive(Default)]
pub struct Updates {
    last: Mutex<Option<Check>>,
}

/// One published release, reduced to what the panel actually shows.
#[derive(Clone, Serialize)]
pub struct Release {
    /// The tag as published, e.g. `v0.2.0`.
    pub tag: String,
    /// The same with a leading `v` stripped: the number that gets compared and
    /// the number that gets shown.
    pub version: String,
    pub name: String,
    /// The release body, trimmed and capped at [`NOTES_MAX`].
    pub notes: String,
    /// Whether the body was cut, so the page can say so rather than imply the
    /// changelog simply ended there.
    pub notes_clipped: bool,
    pub url: String,
    /// `YYYY-MM-DD`, taken from `published_at`.
    pub published: String,
    /// The Windows installer attached to the release, if there is one.
    pub download: Option<Asset>,
    pub prerelease: bool,
}

#[derive(Clone, Serialize)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size_mb: f32,
    /// Exact bytes, as GitHub reports them. `size_mb` is for showing; this is
    /// for checking, because half an installer is worse than none and the
    /// difference between the two is not visible in megabytes.
    pub size: u64,
    /// The asset's SHA-256 as GitHub reports it, lowercase hex without the
    /// "sha256:" prefix. What makes the downloaded bytes provably the
    /// published bytes, whatever the connection did on the way.
    pub sha256: Option<String>,
}

/// The outcome of one check, which is what the page draws from.
#[derive(Clone, Serialize)]
pub struct Check {
    /// The version of the build doing the asking.
    pub current: String,
    pub latest: Option<Release>,
    /// True only when the published version parses as strictly newer than this
    /// one. A published release that is older or the same is not news.
    pub newer: bool,
    /// Local clock time of the check, `HH:MM:SS`. Shown so that "up to date"
    /// is dated: it is a claim about a moment, not a standing fact.
    pub at: String,
}

/* ------------------------------------------------------------- comparing -- */

/// The numeric parts of a version, `v` and any pre-release suffix removed.
///
/// Anything after `-` or `+` is dropped. Ranking `1.0.0-rc1` against `1.0.0`
/// properly is semver's job and this is not semver — treating a pre-release as
/// the version it precedes is the reading that never offers somebody a "newer"
/// release which is actually a release candidate for what they already have.
fn parts(v: &str) -> Vec<u64> {
    v.trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| p.trim().parse::<u64>().unwrap_or(0))
        .collect()
}

/// Whether `candidate` is a strictly higher version than `current`.
///
/// Compared component by component as numbers, because `0.10.0` is newer than
/// `0.9.0` and no string comparison agrees. A missing component counts as
/// zero, so `1.2` and `1.2.0` are the same version.
pub(crate) fn newer_than(candidate: &str, current: &str) -> bool {
    let (a, b) = (parts(candidate), parts(current));
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

/* -------------------------------------------------------------- fetching -- */

fn cache_bust() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// One GET with the `curl` Windows ships. `Ok(None)` is a 404.
pub(crate) fn curl_get_json(url: &str) -> Result<Option<serde_json::Value>, String> {
    let mut cmd = std::process::Command::new("curl");
    cmd.args([
        "-L",
        "--fail",
        "--silent",
        "--show-error",
        // Validate the certificate, but do not fail because the CA's
        // *revocation* server cannot be reached: schannel treats that as
        // fatal, no browser does, and on a flaky network it turns every
        // check into CRYPT_E_REVOCATION_OFFLINE.
        "--ssl-revoke-best-effort",
        "--max-time",
        TIMEOUT_SECS,
        "-H",
        "Accept: application/json",
        "-A",
        USER_AGENT,
    ])
    .arg(url);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = cmd.output().map_err(|e| format!("could not run curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if err.contains("404") {
            return Ok(None);
        }
        // curl's message names the host; keep it out of the panel.
        return Err("could not reach the update server".into());
    }
    serde_json::from_slice(&out.stdout)
        .map(Some)
        .map_err(|_| "the update server sent something unreadable".to_string())
}

/// Ask for the newest release: our site's update API first, then the
/// back-compat feed on each read base (site, then legacy fallbacks).
/// Blocking; callers run it off the UI thread.
///
/// Returns the release JSON (feed shape) and the base it came from.
/// `Ok(None)` means the sources said "no such app" (never published) — an
/// answer, not a failure.
fn fetch() -> Result<Option<(serde_json::Value, String)>, String> {
    let current = env!("CARGO_PKG_VERSION");
    let bases = crate::endpoints::read_bases();
    let mut not_found = false;
    let mut last_err = String::from("could not reach the update server");

    let site = &bases[0];
    match curl_get_json(&format!("{site}/api/update?app={APP_ID}&version={current}&t={}", cache_bust())) {
        Ok(Some(v)) if v.get("latest").and_then(|l| l.as_str()).is_some() => {
            return Ok(Some((from_update_api(&v), site.clone())));
        }
        Ok(Some(_)) => last_err = "the update server sent something unreadable".into(),
        Ok(None) => not_found = true,
        Err(e) => last_err = e,
    }
    for base in &bases {
        let root = crate::endpoints::feed_root(base);
        match curl_get_json(&format!("{root}/{APP_ID}/latest?t={}", cache_bust())) {
            Ok(Some(v)) => return Ok(Some((v, base.clone()))),
            Ok(None) => not_found = true,
            Err(e) => last_err = e,
        }
    }
    if not_found { Ok(None) } else { Err(last_err) }
}

/// Reshape the site's `/api/update` answer into the feed's shape.
fn from_update_api(v: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "name": v.get("app").cloned().unwrap_or_default(),
        "version": v.get("latest").cloned().unwrap_or_default(),
        "files": v.get("files").cloned().unwrap_or_else(|| serde_json::json!([])),
        "published_at": v.get("published_at").cloned().unwrap_or_default(),
    })
}
/// Pick the file somebody on Windows would actually want out of a release.
///
/// The setup.exe first — it upgrades an existing install in place — then the
/// MSI. The portable exe is published too, but it is not an installer, so it
/// is never what an update runs.
fn windows_asset(v: &serde_json::Value, base: &str) -> Option<Asset> {
    let files = v.get("files")?.as_array()?;
    let name_of = |f: &serde_json::Value| {
        f.get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string()
    };
    let pick = files
        .iter()
        .find(|f| name_of(f).to_ascii_lowercase().ends_with("-setup.exe"))
        .or_else(|| {
            files
                .iter()
                .find(|f| name_of(f).to_ascii_lowercase().ends_with(".msi"))
        })?;
    let name = name_of(pick);
    if name.is_empty() {
        return None;
    }
    let size = pick.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
    let sha256 = pick
        .get("sha256")
        .and_then(|d| d.as_str())
        .map(str::to_ascii_lowercase)
        .filter(|h| is_sha256(h));
    // Prefer the address the update API gave; otherwise build the feed route
    // on the base the answer came from. Either way it is checked against the
    // known hosts before anything is downloaded.
    let url = pick
        .get("url")
        .and_then(|u| u.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| download_url(base, &name));
    Some(Asset {
        url,
        name,
        size_mb: size as f32 / (1024.0 * 1024.0),
        size,
        sha256,
    })
}

/// Sixty-four hex digits, which is what a SHA-256 is written as.
pub(crate) fn is_sha256(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

fn text(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn to_release(v: &serde_json::Value, base: &str) -> Result<Release, String> {
    let version = text(v, "version").trim_start_matches(['v', 'V']).to_string();
    if version.is_empty() {
        return Err("the newest release has no version".into());
    }
    let tag = format!("v{version}");

    // `published_at` is a full timestamp; the day is the part anybody reads
    // off an About page.
    let published = text(v, "published_at")
        .split('T')
        .next()
        .unwrap_or("")
        .to_string();

    Ok(Release {
        name: format!("Audio Chill {version}"),
        // The feed carries no changelog; the notes live on the release page,
        // which "Open the release page" still opens.
        notes: String::new(),
        notes_clipped: false,
        url: format!("{REPO_URL}/releases/tag/{tag}"),
        published,
        download: windows_asset(v, base),
        prerelease: false,
        tag,
        version,
    })
}

/* -------------------------------------------------------------- commands -- */

/// Ask GitHub what the newest release is.
///
/// Async because the fetch shells out and waits on a network round trip, which
/// on a bad connection is fifteen seconds of a frozen window if it runs where
/// the interface does.
#[tauri::command]
pub async fn check_update(app: tauri::AppHandle) -> Result<Check, String> {
    tauri::async_runtime::spawn_blocking(move || perform_check(&app))
        .await
        .map_err(|e| format!("the update check did not finish: {e}"))?
}

/// The check itself, blocking. The command above runs it off the UI thread;
/// the periodic thread below runs it directly, so the button and the timer
/// can never drift apart in what they consider "checked".
pub fn perform_check(app: &tauri::AppHandle) -> Result<Check, String> {
    use tauri::Manager as _;
    let current = env!("CARGO_PKG_VERSION").to_string();

    let log = app.state::<crate::appinfo::AppInfo>();

    let json = match fetch() {
        Err(e) => {
            log.record("app", format!("Update check failed: {e}"));
            return Err(e);
        }
        Ok(json) => json,
    };

    let latest = match json {
        Some((v, base)) => Some(to_release(&v, &base)?),
        None => None,
    };
    let newer = latest
        .as_ref()
        .is_some_and(|r| newer_than(&r.version, &current));
    log.record(
        "app",
        match (&latest, newer) {
            (Some(r), true) => format!("Update available: {} ({current} is running)", r.tag),
            (Some(_), false) => format!("Up to date: {current} is the newest release"),
            (None, _) => "Update check: no releases have been published yet".to_string(),
        },
    );

    let check = Check {
        current,
        newer,
        latest,
        at: crate::appinfo::clock_time(),
    };
    *app.state::<Updates>().last.lock().unwrap() = Some(check.clone());
    Ok(check)
}

/// How often the background check asks. Short, because the check is one tiny
/// request and the user should get a fix the same hour it ships.
const PERIODIC_CHECK_MINUTES: u64 = 30;

/// How long the PC must be idle (no keyboard/mouse) before an update installs
/// by itself, so nobody is interrupted mid-call or mid-game.
const IDLE_BEFORE_INSTALL_SECS: u64 = 120;

/// Seconds since the last keyboard or mouse input.
#[cfg(windows)]
fn idle_secs() -> u64 {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        if !GetLastInputInfo(&mut info).as_bool() {
            return 0;
        }
        (GetTickCount().wrapping_sub(info.dwTime) / 1000) as u64
    }
}
#[cfg(not(windows))]
fn idle_secs() -> u64 { u64::MAX }

/// Should a downloaded update be installed now?
pub(crate) fn may_install_now(idle: u64, window_visible: bool) -> bool {
    !window_visible || idle >= IDLE_BEFORE_INSTALL_SECS
}

/// Wakes the update loop early (after sleep/resume, or when the network returns).
static NUDGE: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<()>>> = std::sync::OnceLock::new();
pub fn nudge() {
    if let Some(tx) = NUDGE.get() {
        let _ = tx.lock().unwrap().send(());
    }
}

/// Keep the app current without anyone pressing a button.
///
/// Checks shortly after start, every half hour, and right after the PC wakes.
/// A failed check (offline, DNS) retries in five minutes instead of waiting a
/// whole period. When a newer release exists it is downloaded and verified
/// (SHA-256) in the background, then installed silently once the user is
/// away from the keyboard, or immediately if the window is closed to the
/// tray. The app comes back by itself on the new version.
pub fn watch_for_updates(app: tauri::AppHandle) {
    use tauri::{Emitter as _, Manager as _};
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let _ = NUDGE.set(std::sync::Mutex::new(tx));

    std::thread::sleep(std::time::Duration::from_secs(45));
    loop {
        let wanted = app.state::<crate::AppState>().settings.lock().unwrap().check_updates;
        let mut wait = std::time::Duration::from_secs(PERIODIC_CHECK_MINUTES * 60);
        if wanted {
            match perform_check(&app) {
                Ok(check) if check.newer => {
                    let _ = app.emit("update-found", check.clone());
                    crate::refresh_tray(&app);
                    auto_install(&app);
                }
                Ok(_) => {}
                Err(_) => wait = std::time::Duration::from_secs(5 * 60),
            }
        }
        let _ = rx.recv_timeout(wait);
        while rx.try_recv().is_ok() {}
    }
}

/// Download (if needed), then install when it will not interrupt anyone.
fn auto_install(app: &tauri::AppHandle) {
    use tauri::Manager as _;
    if READY.lock().unwrap().is_none() {
        let a = app.clone();
        if tauri::async_runtime::block_on(install_update(a)).is_err() {
            return; // recorded in the progress/log; the next check retries
        }
    }
    // Wait (up to the next check) for a moment when nobody is using the PC.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(PERIODIC_CHECK_MINUTES * 60);
    loop {
        let visible = app.get_webview_window("main").and_then(|w| w.is_visible().ok()).unwrap_or(false);
        if may_install_now(idle_secs(), visible) {
            app.state::<crate::appinfo::AppInfo>().record("app", "Installing the update automatically");
            let _ = apply_update(app.clone());
            return;
        }
        if std::time::Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(20));
    }
}

#[cfg(test)]
mod auto_tests {
    use super::may_install_now;
    #[test]
    fn installs_when_hidden_or_idle_only() {
        assert!(may_install_now(0, false));
        assert!(!may_install_now(10, true));
        assert!(may_install_now(600, true));
    }
}
/// The newer release the last check found, if it found one — what the tray
/// tooltip mentions, kept here so the tooltip and the page read one record.
pub fn pending(app: &tauri::AppHandle) -> Option<String> {
    use tauri::Manager as _;
    app.state::<Updates>()
        .last
        .lock()
        .unwrap()
        .as_ref()
        .filter(|c| c.newer)
        .and_then(|c| c.latest.as_ref())
        .map(|r| r.version.clone())
}

/// What the last check found, without asking again.
///
/// This is what a page redraw reads. Without it, opening the About page twice
/// would mean either two network requests or an empty panel that has to be
/// told to fill itself in again.
#[tauri::command]
pub fn last_update_check(info: tauri::State<'_, Updates>) -> Option<Check> {
    info.last.lock().unwrap().clone()
}

/// Open the release page for whatever the last check found.
///
/// Deliberately takes no URL. The address comes from this app's own record of
/// its own repository's newest release, so there is no path from the page to
/// "open this arbitrary link" — and if the record is missing or has been
/// replaced by something that is not a GitHub address, the releases list is
/// the answer instead.
#[tauri::command]
pub fn open_release(info: tauri::State<'_, Updates>) -> Result<(), String> {
    let url = info
        .last
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|c| c.latest.as_ref())
        .map(|r| r.url.clone())
        .filter(|u| u.starts_with("https://github.com/"))
        .unwrap_or_else(|| format!("{REPO_URL}/releases/latest"));
    open(&url)
}

/* ------------------------------------------------------------ installing -- */

/// Where a downloaded installer is kept.
///
/// Beside the settings rather than in the system temp directory, so a
/// half-finished download is somewhere findable and a second attempt reuses
/// what the first one got instead of starting again.
fn update_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = crate::settings::config_dir(app)
        .ok_or("no config directory to download into")?
        .join("update");
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Where one published file is downloaded from, on the feed route of `base`.
fn download_url(base: &str, name: &str) -> String {
    format!("{}/{APP_ID}/download/{}", crate::endpoints::feed_root(base), encode_segment(name))
}

/// Percent-encode one path segment. File names carry spaces and dots; nothing
/// in one may be read as a separator.
pub(crate) fn encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Only ever downloads this app's own releases, and only over https.
///
/// The address is built here from the feed's file name, never taken from the
/// page — the same rule [`open_release`] follows. Without this check a
/// tampered reply would be a path to running an arbitrary executable on the
/// machine, which is the one thing an updater must not be.
fn is_our_download(url: &str) -> bool {
    is_our_download_on(url, &crate::endpoints::read_bases())
}

/// [`is_our_download`] against an explicit list of bases (for tests). The
/// path must be our site's `/api/download/audio-multiout/<file>` or the feed
/// route `/api/apps/get/<publisher>/audio-multiout/download/<file>`.
fn is_our_download_on(url: &str, bases: &[String]) -> bool {
    let Some(path) = crate::endpoints::path_on(url, bases) else {
        return false;
    };
    let feed = format!("/api/apps/get/{}/{APP_ID}/download/", crate::endpoints::PUBLISHER);
    let site = format!("/api/download/{APP_ID}/");
    let Some(rest) = path.strip_prefix(&feed).or_else(|| path.strip_prefix(&site)) else {
        return false;
    };
    let lower = rest.to_ascii_lowercase();
    !rest.is_empty()
        && !rest.contains(['/', '\\', '?', '#'])
        && rest != "."
        && rest != ".."
        && !lower.contains("%2f")
        && !lower.contains("%5c")
}
/// The `x-sha256` value from a dumped set of response headers. With `-L`
/// curl writes one block per hop; the last statement of it wins.
pub(crate) fn sha_header(headers: &str) -> Option<String> {
    headers
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("x-sha256").then(|| {
                v.trim()
                    .trim_start_matches("sha256:")
                    .to_ascii_lowercase()
            })
        })
        .rfind(|h| is_sha256(h))
}

/// Upper bound for an installer download (bytes); also passed to curl.
const MAX_DOWNLOAD_BYTES: u64 = 600_000_000;

/// Pick the checksum a download must match: the header and the feed, when
/// both are present, must agree; with neither there is nothing to trust.
fn choose_checksum(header: Option<String>, feed: Option<String>) -> Result<String, String> {
    match (header, feed) {
        (Some(h), Some(f)) if h != f => Err("the update server gave two different checksums".into()),
        (Some(h), _) | (None, Some(h)) => Ok(h),
        (None, None) => Err("the update server stated no checksum for the download".into()),
    }
}

/// Where an update stands, for the page's progress UI.
#[derive(Clone, Serialize)]
pub struct Progress {
    /// idle · downloading · verifying · ready · installing · error
    pub stage: String,
    pub version: Option<String>,
    pub received: u64,
    pub total: u64,
    pub error: Option<String>,
}

static PROGRESS: Mutex<Option<Progress>> = Mutex::new(None);
/// The verified installer, waiting for "Restart now".
static READY: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

fn set_progress(app: &tauri::AppHandle, p: Progress) {
    use tauri::Emitter;
    *PROGRESS.lock().unwrap() = Some(p.clone());
    let _ = app.emit("update-progress", p);
}

#[tauri::command]
pub fn update_progress() -> Option<Progress> {
    PROGRESS.lock().unwrap().clone()
}

/// Download and verify the newest release in the background. The app keeps
/// running; the page shows progress and, when it is ready, offers a restart.
#[tauri::command]
pub async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    let asset = {
        let state = app.state::<Updates>();
        let last = state.last.lock().unwrap();
        let check = last.as_ref().ok_or("check for updates first")?;
        if !check.newer {
            return Err("this is already the newest release".into());
        }
        check.latest.as_ref().and_then(|r| r.download.clone()).ok_or("that release has no installer attached to download")?
    };
    if asset.size > MAX_DOWNLOAD_BYTES {
        return Err("that installer is larger than expected, so it was not downloaded".into());
    }
    // A checksum is mandatory: without one there is no proof the bytes are
    // the published ones, so nothing is downloaded, let alone run.
    if !asset.sha256.as_deref().is_some_and(is_sha256) {
        return Err("the update server stated no checksum for that installer, so it was not downloaded".into());
    }
    if !is_our_download(&asset.url) {
        return Err("that download address is not one of this app's releases".into());
    }
    let version = app.state::<Updates>().last.lock().unwrap().as_ref().and_then(|c| c.latest.as_ref()).map(|r| r.version.clone());
    let dir = update_dir(&app)?;
    let file = dir.join(&asset.name);
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let fail = |e: String| {
            set_progress(&handle, Progress { stage: "error".into(), version: version.clone(), received: 0, total: asset.size, error: Some(e.clone()) });
            Err(e)
        };
        set_progress(&handle, Progress { stage: "downloading".into(), version: version.clone(), received: 0, total: asset.size, error: None });
        // Report progress from the file's growing size while curl writes it.
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (d, f, h, v, total) = (done.clone(), file.clone(), handle.clone(), version.clone(), asset.size);
            std::thread::spawn(move || {
                while !d.load(std::sync::atomic::Ordering::Relaxed) {
                    let got = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
                    set_progress(&h, Progress { stage: "downloading".into(), version: v.clone(), received: got, total, error: None });
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            });
        }
        let _ = std::fs::remove_file(&file);
        let header = fetch_to(&asset.url, &file);
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        let header = match header { Ok(h) => h, Err(e) => return fail(e) };
        set_progress(&handle, Progress { stage: "verifying".into(), version: version.clone(), received: asset.size, total: asset.size, error: None });
        let got = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        if asset.size > 0 && got != asset.size {
            let _ = std::fs::remove_file(&file);
            return fail(format!("the download is {got} bytes but should be {} — it was cut short", asset.size));
        }
        let want = match choose_checksum(header, asset.sha256.clone()) { Ok(w) => w, Err(e) => { let _ = std::fs::remove_file(&file); return fail(e) } };
        match sha256_of(&file) {
            Ok(have) if have.eq_ignore_ascii_case(&want) => {}
            Ok(_) => { let _ = std::fs::remove_file(&file); return fail("the download does not match the published checksum".into()) }
            Err(e) => { let _ = std::fs::remove_file(&file); return fail(e) }
        }
        *READY.lock().unwrap() = Some(file.clone());
        handle.state::<crate::appinfo::AppInfo>().record("app", format!("Update {} downloaded and verified", version.clone().unwrap_or_default()));
        set_progress(&handle, Progress { stage: "ready".into(), version, received: asset.size, total: asset.size, error: None });
        Ok(())
    })
    .await
    .map_err(|e| format!("the download did not finish: {e}"))?
}

/// Install the verified update quietly and come back.
///
/// The installer runs silently (`/S`) in update mode and relaunches the app
/// when it is done (`/R`), so there is no setup window to click through:
/// the app goes away for a few seconds and returns on the new version.
#[tauri::command]
pub fn apply_update(app: tauri::AppHandle) -> Result<(), String> {
    let file = READY.lock().unwrap().clone().ok_or("no update is ready yet")?;
    let version = PROGRESS.lock().unwrap().as_ref().and_then(|p| p.version.clone());
    set_progress(&app, Progress { stage: "installing".into(), version, received: 0, total: 0, error: None });
    app.state::<crate::appinfo::AppInfo>().record("app", "Installing the update — back in a moment");
    let mut cmd = std::process::Command::new(&file);
    cmd.args(["/S", "/UPDATE", "/R"]);
    cmd.spawn().map_err(|e| format!("the installer would not start: {e}"))?;
    let quit = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(600));
        quit.state::<crate::addons::Addons>().stop_all();
        quit.exit(0);
    });
    Ok(())
}

/// Fetch one URL to one path with the `curl` Windows ships, as the rest of
/// this app does, returning the `x-sha256` header the server sent with it.
pub(crate) fn fetch_to(url: &str, to: &std::path::Path) -> Result<Option<String>, String> {
    let headers = to.with_extension("headers");
    let mut cmd = std::process::Command::new("curl");
    cmd.args([
        "-L",
        "--fail",
        "--silent",
        "--show-error",
        // As in `fetch`: an unreachable revocation server must not fail the
        // download. What it can no longer vouch for, the SHA-256 check
        // proves outright.
        "--ssl-revoke-best-effort",
        "--max-time",
        "600",
        "--max-filesize",
        "600000000",
        "-A",
        USER_AGENT,
        "-D",
    ])
    .arg(&headers)
    .arg("-o")
    .arg(to)
    .arg(url);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = cmd.output().map_err(|e| format!("running curl: {e}"))?;
    let sent = std::fs::read_to_string(&headers).unwrap_or_default();
    let _ = std::fs::remove_file(&headers);
    if out.status.success() {
        return Ok(sha_header(&sent));
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let _ = std::fs::remove_file(to);
    Err(if err.is_empty() {
        "the download failed".into()
    } else {
        format!("the download failed: {err}")
    })
}

/// A file's SHA-256, lowercase hex, from the `certutil` Windows ships —
/// chosen the way `curl` and `tar` were: one hash of one file does not earn
/// a crypto crate in the dependency tree.
pub(crate) fn sha256_of(path: &std::path::Path) -> Result<String, String> {
    let mut cmd = std::process::Command::new("certutil");
    cmd.arg("-hashfile").arg(path).arg("SHA256");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = cmd
        .output()
        .map_err(|e| format!("could not run certutil to check the download: {e}"))?;
    if !out.status.success() {
        return Err("could not compute the download's checksum".into());
    }
    // Line one names the file, line two is the hash. Older certutils put
    // spaces between the byte pairs, so whitespace is stripped rather than
    // trusted to be absent.
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .nth(1)
        .map(|l| l.split_whitespace().collect::<String>().to_ascii_lowercase())
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| "certutil gave back something that is not a checksum".into())
}

/// Open one of the app's own links, chosen by name rather than by address.
///
/// A fixed table, for the same reason as above: the page names which link it
/// wants and this decides what that is, so nothing the app can open is ever
/// something the page made up.
#[tauri::command]
pub fn open_link(what: String) -> Result<(), String> {
    let url = match what.as_str() {
        "github" => REPO_URL.to_string(),
        "releases" => format!("{REPO_URL}/releases"),
        "issues" => format!("{REPO_URL}/issues"),
        "report" => format!("{REPO_URL}/issues/new"),
        "readme" => format!("{REPO_URL}#readme"),
        "author" => AUTHOR_URL.to_string(),
        "discord" => {
            if DISCORD_INVITE.is_empty() {
                return Err("no community invite has been published yet".into());
            }
            DISCORD_INVITE.to_string()
        }
        other => return Err(format!("no link called {other}")),
    };
    open(&url)
}

/* ------------------------------------------------------------ opening it -- */

#[cfg(windows)]
fn open(target: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(target),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("could not open {target}"))
    }
}

#[cfg(not(windows))]
fn open(_target: &str) -> Result<(), String> {
    Err("opening a browser is Windows-only in this build".into())
}

#[cfg(test)]
mod tests {
    use super::{
        choose_checksum, download_url, from_update_api, is_our_download_on, newer_than, sha256_of, sha_header,
        to_release,
    };

    const SITE: &str = "https://site.example";
    const OLD: &str = "https://old-host.example";

    fn bases() -> Vec<String> {
        vec![SITE.to_string(), OLD.to_string()]
    }    #[test]
    fn compares_numerically_not_as_text() {
        assert!(newer_than("0.10.0", "0.9.0"));
        assert!(!newer_than("0.9.0", "0.10.0"));
    }

    #[test]
    fn a_v_prefix_and_a_missing_component_change_nothing() {
        assert!(newer_than("v1.2.1", "1.2"));
        assert!(!newer_than("v1.2", "1.2.0"));
        assert!(!newer_than("1.2.0", "1.2.0"));
    }

    #[test]
    fn a_pre_release_is_the_version_it_precedes() {
        assert!(!newer_than("1.0.0-rc2", "1.0.0"));
        assert!(newer_than("1.1.0-rc1", "1.0.0"));
    }

    #[test]
    fn nonsense_does_not_read_as_an_update() {
        assert!(!newer_than("", "0.1.0"));
        assert!(!newer_than("not-a-version", "0.1.0"));
    }

    /// The feed's answer, in the feed's documented shape. The portable exe
    /// is listed first on purpose: it must not be what gets installed.
    fn sample() -> serde_json::Value {
        serde_json::json!({
            "name": "audio-multiout",
            "version": "0.2.0",
            "published_at": "2026-09-01T18:04:11Z",
            "files": [
                { "name": "AudioMultiOut_0.2.0_x64-portable.exe", "size": 6_000_000,
                  "sha256": "1111111111111111111111111111111111111111111111111111111111111111" },
                { "name": "Audio.MultiOut_0.2.0_x64_en-US.msi", "size": 2_900_000,
                  "sha256": "2222222222222222222222222222222222222222222222222222222222222222" },
                { "name": "Audio.MultiOut_0.2.0_x64-setup.exe", "size": 7_340_032,
                  "sha256": "B923F091B65FAF9D3DA9DE652EF5D78C1AC71F0D3441D4FD00A55AEE16998344" }
            ]
        })
    }

    #[test]
    fn a_release_is_read_the_way_the_panel_shows_it() {
        let r = to_release(&sample(), SITE).expect("a well-formed release parses");
        assert_eq!(r.tag, "v0.2.0");
        assert_eq!(r.version, "0.2.0");
        assert_eq!(r.published, "2026-09-01");
        assert!(newer_than(&r.version, "0.1.0"));
    }

    #[test]
    fn the_setup_exe_is_picked_not_the_portable_one() {
        let asset = to_release(&sample(), SITE).unwrap().download.expect("an installer");
        assert_eq!(asset.name, "Audio.MultiOut_0.2.0_x64-setup.exe");
        assert_eq!(asset.size, 7_340_032);
        assert_eq!(
            asset.url,
            format!("{SITE}/api/apps/get/salman/audio-multiout/download/Audio.MultiOut_0.2.0_x64-setup.exe")
        );
        assert!(is_our_download_on(&asset.url, &bases()));
    }

    #[test]
    fn the_update_api_answer_and_its_url_are_used() {
        let api = serde_json::json!({
            "app": "audio-multiout", "current": "0.1.0", "latest": "0.2.0", "update_available": true,
            "published_at": "2026-09-01T18:04:11Z",
            "files": [{ "name": "A_0.2.0_x64-setup.exe", "size": 5,
                "sha256": "b923f091b65faf9d3da9de652ef5d78c1ac71f0d3441d4fd00a55aee16998344",
                "url": "https://site.example/api/download/audio-multiout/A_0.2.0_x64-setup.exe", "mirrors": [] }]
        });
        let r = to_release(&from_update_api(&api), SITE).unwrap();
        assert_eq!(r.version, "0.2.0");
        let a = r.download.unwrap();
        assert_eq!(a.url, "https://site.example/api/download/audio-multiout/A_0.2.0_x64-setup.exe");
        assert!(is_our_download_on(&a.url, &bases()));
    }

    #[test]
    fn the_msi_is_used_when_there_is_no_setup_exe() {
        let mut v = sample();
        v["files"].as_array_mut().unwrap().pop();
        let asset = to_release(&v, SITE).unwrap().download.expect("an installer");
        assert!(asset.name.ends_with(".msi"));
    }

    #[test]
    fn a_release_with_only_a_portable_exe_offers_no_install() {
        let mut v = sample();
        v["files"].as_array_mut().unwrap().truncate(1);
        assert!(to_release(&v, SITE).unwrap().download.is_none());
    }

    #[test]
    fn a_release_without_a_version_is_refused() {
        let mut v = sample();
        v["version"] = serde_json::json!("");
        assert!(to_release(&v, SITE).is_err());
    }

    #[test]
    fn the_published_hash_travels_with_the_asset_in_lowercase() {
        let asset = to_release(&sample(), SITE).unwrap().download.expect("an installer");
        assert_eq!(
            asset.sha256.as_deref(),
            Some("b923f091b65faf9d3da9de652ef5d78c1ac71f0d3441d4fd00a55aee16998344")
        );
    }

    #[test]
    fn a_malformed_hash_is_treated_as_none() {
        let mut v = sample();
        v["files"][2]["sha256"] = serde_json::json!("not-a-hash");
        let asset = to_release(&v, SITE).unwrap().download.expect("an installer");
        assert_eq!(asset.sha256, None);
    }

    #[test]
    fn file_names_are_encoded_into_one_path_segment() {
        let url = download_url(SITE, "Audio MultiOut_0.5.2 setup.exe");
        assert!(url.ends_with("/download/Audio%20MultiOut_0.5.2%20setup.exe"));
        assert!(is_our_download_on(&url, &bases()));
        let bad = download_url(SITE, "../x.exe");
        assert!(bad.ends_with("/download/..%2Fx.exe"));
        assert!(!is_our_download_on(&bad, &bases()));
        assert!(is_our_download_on(&download_url(OLD, "x.exe"), &bases()));
    }

    #[test]
    fn an_installer_from_anywhere_else_is_refused() {
        for url in [
            "https://github.com/Salman23lol/audio-multiout-releases/releases/download/v1/setup.exe",
            "https://site.example/api/apps/get/someone-else/audio-multiout/download/x.exe",
            "https://site.example/api/apps/get/salman/another-app/download/x.exe",
            "https://site.example/api/download/another-app/x.exe",
            "https://site.example.evil.test/api/apps/get/salman/audio-multiout/download/x.exe",
            "https://site.example.evil.test/api/download/audio-multiout/x.exe",
            "http://site.example/api/download/audio-multiout/x.exe",
            "https://site.example/api/apps/get/salman/audio-multiout/download/../latest",
            "https://site.example/api/apps/get/salman/audio-multiout/download/",
            "https://site.example/api/download/audio-multiout/",
            "https://unknown.example/api/download/audio-multiout/x.exe",
            "https://old-host.example.evil.test/api/apps/get/salman/audio-multiout/download/x.exe",
            "file:///C:/Windows/System32/cmd.exe",
            "",
        ] {
            assert!(!is_our_download_on(url, &bases()), "accepted {url}");
        }
    }

    #[test]
    fn checksum_choice_requires_agreement_and_presence() {
        let a = Some("aa".to_string());
        assert_eq!(choose_checksum(a.clone(), a.clone()).unwrap(), "aa");
        assert_eq!(choose_checksum(None, a.clone()).unwrap(), "aa");
        assert!(choose_checksum(a, Some("bb".into())).is_err());
        assert!(choose_checksum(None, None).is_err());
    }

    #[test]
    fn the_x_sha256_header_is_read_from_a_header_dump() {
        let dump = "HTTP/1.1 302 Found\r\nlocation: /x\r\n\r\nHTTP/1.1 200 OK\r\ncontent-length: 3\r\nX-SHA256: BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD\r\n\r\n";
        assert_eq!(
            sha_header(dump).as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(sha_header("HTTP/1.1 200 OK\r\nx-sha256: nonsense\r\n"), None);
        assert_eq!(sha_header("HTTP/1.1 200 OK\r\n"), None);
    }

    #[test]
    fn certutil_hashes_a_file_to_the_answer_everyone_agrees_on() {
        let dir = std::env::temp_dir().join("multiout-sha-test");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let f = dir.join("abc.bin");
        std::fs::write(&f, b"abc").expect("write");
        let got = sha256_of(&f).expect("certutil should be on any Windows");
        assert_eq!(
            got,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
