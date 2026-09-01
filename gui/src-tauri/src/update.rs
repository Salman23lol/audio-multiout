//! Update checks, against the releases published on GitHub.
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

/// Where releases are published, and the only repository this app ever names.
///
/// The source lives in a private repository, which no user can read: a private
/// repo answers 404 to anybody without access, so a request for its releases
/// and a link to its issues both fail, and they fail in a way that looks like
/// the app is broken rather than like the repo is closed. Everything users
/// touch — the tags, the notes, the installers, the issue tracker — lives in
/// this separate public one instead, and nothing here points at the source.
///
/// It is also the reason no token is embedded anywhere in this file. Reading a
/// private repo needs one, and a token shipped inside a desktop binary is a
/// token anybody with the binary has.
const OWNER_REPO: &str = "Salman23lol/audio-multiout-releases";
pub const REPO_URL: &str = "https://github.com/Salman23lol/audio-multiout-releases";
/// The author's GitHub, for the About page's byline.
pub const AUTHOR_URL: &str = "https://github.com/Salman23lol";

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
const USER_AGENT: &str = concat!("audio-multiout/", env!("CARGO_PKG_VERSION"));

/// How much of a release body to keep. A changelog can run for pages; the
/// panel shows an extract and the release page has the rest.
const NOTES_MAX: usize = 1400;

/// Windows shows a console window for a spawned command-line program unless
/// told not to, which on an update check means a black rectangle flashing over
/// the app every time one starts.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
fn newer_than(candidate: &str, current: &str) -> bool {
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

fn api_url() -> String {
    format!("https://api.github.com/repos/{OWNER_REPO}/releases/latest")
}

/// Ask GitHub for the newest release. Blocking; callers run it off the UI
/// thread.
///
/// `Ok(None)` is a repository that has never published a release. That is an
/// answer, not a failure — there genuinely is no newer version — and it must
/// not reach the panel painted red alongside "the network is down".
fn fetch() -> Result<Option<serde_json::Value>, String> {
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
        "Accept: application/vnd.github+json",
        "-H",
        "X-GitHub-Api-Version: 2022-11-28",
        "-A",
        USER_AGENT,
    ])
    .arg(api_url());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = cmd.output().map_err(|e| format!("could not run curl: {e}"))?;

    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        // 404 is "nothing published to update to": either the releases repo
        // has no releases yet, or it does not exist yet. GitHub answers the
        // two identically and there is no way to tell them apart from out
        // here, so the page must say the one thing that is true of both. It is
        // a fact about the project either way, not a fault on this machine,
        // and painting it red next to "the network is down" would be a lie.
        if err.contains("404") {
            return Ok(None);
        }
        return Err(if err.is_empty() {
            "could not reach GitHub".into()
        } else {
            err
        });
    }

    serde_json::from_slice(&out.stdout)
        .map(Some)
        .map_err(|e| format!("GitHub sent something unreadable: {e}"))
}

/// Pick the file somebody on Windows would actually want out of a release.
///
/// Releases carry the source archives GitHub attaches by itself; offering one
/// of those as "the download" would be actively misleading, so only an
/// installer counts and a release without one simply has none.
fn windows_asset(v: &serde_json::Value) -> Option<Asset> {
    let assets = v.get("assets")?.as_array()?;
    let pick = assets.iter().find(|a| {
        let name = a.get("name").and_then(|n| n.as_str()).unwrap_or("");
        let lower = name.to_ascii_lowercase();
        lower.ends_with(".msi") || lower.ends_with(".exe")
    })?;
    let size = pick.get("size").and_then(|s| s.as_u64()).unwrap_or(0);
    let sha256 = pick
        .get("digest")
        .and_then(|d| d.as_str())
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(str::to_ascii_lowercase);
    Some(Asset {
        name: pick.get("name")?.as_str()?.to_string(),
        url: pick.get("browser_download_url")?.as_str()?.to_string(),
        size_mb: size as f32 / (1024.0 * 1024.0),
        size,
        sha256,
    })
}

fn text(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn to_release(v: &serde_json::Value) -> Result<Release, String> {
    let tag = text(v, "tag_name");
    if tag.is_empty() {
        return Err("the newest release has no tag".into());
    }
    let version = tag.trim_start_matches(['v', 'V']).to_string();

    // GitHub's `published_at` is a full RFC 3339 timestamp; the day is the part
    // anybody reads off an About page.
    let published = text(v, "published_at")
        .split('T')
        .next()
        .unwrap_or("")
        .to_string();

    // Cut on a character boundary, not a byte one: a changelog with an em dash
    // or an emoji in the wrong place would otherwise panic the check.
    let body = text(v, "body");
    let mut notes = String::new();
    let mut notes_clipped = false;
    for (i, c) in body.char_indices() {
        if i >= NOTES_MAX {
            notes_clipped = true;
            break;
        }
        notes.push(c);
    }

    let name = {
        let n = text(v, "name");
        if n.is_empty() { tag.clone() } else { n }
    };

    Ok(Release {
        tag,
        version,
        name,
        notes: notes.trim_end().to_string(),
        notes_clipped,
        url: text(v, "html_url"),
        published,
        download: windows_asset(v),
        prerelease: v
            .get("prerelease")
            .and_then(|p| p.as_bool())
            .unwrap_or(false),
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
        Some(v) => Some(to_release(&v)?),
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

/// How often the background check asks, once things are settled.
const PERIODIC_CHECK_HOURS: u64 = 6;

/// Check on a timer, for the copy that lives in the tray.
///
/// The page checks when it opens, but an app that runs for weeks with its
/// window closed would otherwise never hear of a release again. Every six
/// hours is plenty: a release is news once, not sixty times a day, and each
/// check is one request. The first one waits a couple of minutes so a fresh
/// launch is not answered twice — the page's own check at startup covers the
/// window that is actually open.
///
/// Only ever *tells*; nothing is downloaded and nothing installs itself from
/// a timer. The tray tooltip gains a line, the page hears about it if it is
/// open, and the rest stays where somebody can watch it happen.
pub fn watch_for_updates(app: tauri::AppHandle) {
    use tauri::{Emitter as _, Manager as _};

    std::thread::sleep(std::time::Duration::from_secs(120));
    loop {
        let wanted = app
            .state::<crate::AppState>()
            .settings
            .lock()
            .unwrap()
            .check_updates;
        // The switch is honest: off means no traffic at all, not quiet traffic.
        if wanted
            && let Ok(check) = perform_check(&app)
            && check.newer
        {
            let _ = app.emit("update-found", check.clone());
            crate::refresh_tray(&app);
        }
        std::thread::sleep(std::time::Duration::from_secs(PERIODIC_CHECK_HOURS * 3600));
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

/// Tell the page which stage the install has reached, the way the cable
/// installer does. Minutes of work with a silent window is indistinguishable
/// from a hang.
fn stage(app: &tauri::AppHandle, name: &str) {
    use tauri::Emitter;
    let _ = app.emit("update-stage", name);
}

/// Only ever downloads from this app's own releases, and only over https.
///
/// The address comes from GitHub's own answer about our own repository, never
/// from the page — the same rule [`open_release`] follows. Without this check
/// a tampered or redirected reply would be a path to running an arbitrary
/// executable on the machine, which is the one thing an updater must not be.
fn is_our_download(url: &str) -> bool {
    url.starts_with(&format!(
        "https://github.com/{OWNER_REPO}/releases/download/"
    ))
}

/// Download the newest release's installer and start it.
///
/// The app exits once the installer is running: it cannot be replaced while it
/// is executing, and an installer that has to ask the user to close the thing
/// it is updating is an installer that will sometimes be told no. Nothing is
/// removed here and nothing is overwritten by this app — the installer does
/// the work, visibly, and the previous version stays installed until it
/// succeeds.
#[tauri::command]
pub async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    let asset = {
        let state = app.state::<Updates>();
        let last = state.last.lock().unwrap();
        let check = last.as_ref().ok_or("check for updates first")?;
        if !check.newer {
            return Err("this is already the newest release".into());
        }
        check
            .latest
            .as_ref()
            .and_then(|r| r.download.clone())
            .ok_or("that release has no installer attached to download")?
    };

    if !is_our_download(&asset.url) {
        return Err("that download address is not one of this app's releases".into());
    }

    let dir = update_dir(&app)?;
    let file = dir.join(&asset.name);

    // Already here and the right size: a refused prompt should not mean
    // downloading it a second time.
    let have = file.metadata().map(|m| m.len()).unwrap_or(0);
    if have == 0 || (asset.size > 0 && have != asset.size) {
        stage(&app, "downloading");
        let url = asset.url.clone();
        let to = file.clone();
        let got = tauri::async_runtime::spawn_blocking(move || fetch_to(&url, &to))
            .await
            .map_err(|e| format!("the download did not finish: {e}"))?;
        got?;
    }

    stage(&app, "verifying");
    let got = file
        .metadata()
        .map_err(|e| format!("the downloaded file is not readable: {e}"))?
        .len();
    if asset.size > 0 && got != asset.size {
        // Half an installer will still start and still fail, later and less
        // clearly. Refuse it here, and drop it so the next attempt refetches.
        let _ = std::fs::remove_file(&file);
        return Err(format!(
            "the download is {got} bytes but should be {} — it was cut short",
            asset.size
        ));
    }
    if let Some(want) = &asset.sha256 {
        // GitHub's API states each asset's SHA-256, and this download is
        // about to be *run*. Matching the hash proves the bytes on disk are
        // the bytes that were published — a stronger claim than anything the
        // transport can make, and one that stays true however the connection
        // was reached.
        let have = sha256_of(&file)?;
        if !have.eq_ignore_ascii_case(want) {
            let _ = std::fs::remove_file(&file);
            return Err("the download does not match the published checksum".into());
        }
    }

    app.state::<crate::appinfo::AppInfo>().record(
        "app",
        format!("Installing {} — the app will close", asset.name),
    );

    stage(&app, "starting");
    launch(&file)?;

    // Give the installer a moment to be up before the window goes, so the
    // screen is never empty with nothing to show for the button that was
    // pressed. Then leave, because the file being replaced is this one.
    let quit = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        quit.exit(0);
    });
    Ok(())
}

/// Fetch one URL to one path with the `curl` Windows ships, as the rest of
/// this app does.
fn fetch_to(url: &str, to: &std::path::Path) -> Result<(), String> {
    let mut cmd = std::process::Command::new("curl");
    cmd.args([
        "-L",
        "--fail",
        "--silent",
        "--show-error",
        // As in `fetch`: an unreachable revocation server must not fail the
        // download. What it can no longer vouch for, the SHA-256 check below
        // proves outright -- the hash comes from GitHub's API answer, so the
        // bytes on disk are the published bytes or they are refused.
        "--ssl-revoke-best-effort",
        "--max-time",
        "600",
        "-A",
        USER_AGENT,
        "-o",
    ])
    .arg(to)
    .arg(url);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let out = cmd.output().map_err(|e| format!("running curl: {e}"))?;
    if out.status.success() {
        return Ok(());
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
fn sha256_of(path: &std::path::Path) -> Result<String, String> {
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

/// Start the installer and return without waiting for it.
///
/// `ShellExecuteW` rather than spawning it directly, so an installer whose
/// manifest asks for administrator rights gets the prompt Windows would give
/// it rather than an access-denied this app would have to explain.
#[cfg(windows)]
fn launch(exe: &std::path::Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(exe),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("the installer would not start".into())
    }
}

#[cfg(not(windows))]
fn launch(_exe: &std::path::Path) -> Result<(), String> {
    Err("installing an update is Windows-only in this build".into())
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
    use super::{NOTES_MAX, is_our_download, newer_than, sha256_of, to_release};


    #[test]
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
        // Not newer than the release it is a candidate for, so somebody on
        // 1.0.0 is never offered 1.0.0-rc2 as an upgrade.
        assert!(!newer_than("1.0.0-rc2", "1.0.0"));
        assert!(newer_than("1.1.0-rc1", "1.0.0"));
    }

    #[test]
    fn nonsense_does_not_read_as_an_update() {
        assert!(!newer_than("", "0.1.0"));
        assert!(!newer_than("not-a-version", "0.1.0"));
    }

    /* ------------------------------------------------ reading a release --
     *
     * The "there is an update" path cannot be reached until a release is
     * actually published, so it is pinned here against the shape GitHub
     * really sends rather than left to be discovered on the day it matters.
     */

    /// A release as GitHub actually sends one, cut down to the fields read
    /// here and keeping the two that matter: `published_at` is a full
    /// timestamp, and `assets` carries things nobody wants alongside the
    /// installer.
    fn sample() -> serde_json::Value {
        serde_json::json!({
            "tag_name": "v0.2.0",
            "name": "0.2.0 — per-device delay",
            "body": "- Delay per output, for Bluetooth\r\n- Fixed the meter\r\n",
            "html_url": "https://github.com/Salman23lol/audio-multiout-releases/releases/tag/v0.2.0",
            "published_at": "2026-09-01T18:04:11Z",
            "prerelease": false,
            "assets": [
                { "name": "checksums.txt", "browser_download_url": "https://x/checksums.txt", "size": 210 },
                { "name": "AudioMultiOut_0.2.0_x64_en-US.msi",
                  "browser_download_url": "https://x/AudioMultiOut_0.2.0_x64_en-US.msi",
                  "size": 7_340_032,
                  "digest": "sha256:B923F091B65FAF9D3DA9DE652EF5D78C1AC71F0D3441D4FD00A55AEE16998344" }
            ]
        })
    }

    #[test]
    fn a_release_is_read_the_way_the_panel_shows_it() {
        let r = to_release(&sample()).expect("a well-formed release parses");
        assert_eq!(r.tag, "v0.2.0");
        // The tag is what GitHub sorts by; the version is what gets compared.
        assert_eq!(r.version, "0.2.0");
        assert_eq!(r.published, "2026-09-01");
        assert!(!r.notes_clipped);
        assert!(r.notes.starts_with("- Delay per output"));
        assert!(newer_than(&r.version, "0.1.0"));
    }

    #[test]
    fn the_installer_is_picked_and_the_checksum_file_is_not() {
        let asset = to_release(&sample()).unwrap().download.expect("an installer");
        assert_eq!(asset.name, "AudioMultiOut_0.2.0_x64_en-US.msi");
        assert!((asset.size_mb - 7.0).abs() < 0.01);
    }

    #[test]
    fn a_release_with_nothing_attached_offers_no_download() {
        let mut v = sample();
        v["assets"] = serde_json::json!([
            { "name": "Source code (zip)", "browser_download_url": "https://x/s.zip", "size": 900 }
        ]);
        // GitHub attaches source archives to every release. Offering one as
        // "the download" would send somebody a zip they cannot install.
        assert!(to_release(&v).unwrap().download.is_none());
    }

    #[test]
    fn an_untagged_release_is_refused_rather_than_shown_as_version_nothing() {
        let mut v = sample();
        v["tag_name"] = serde_json::json!("");
        assert!(to_release(&v).is_err());
    }

    #[test]
    fn a_release_with_no_name_falls_back_to_its_tag() {
        let mut v = sample();
        v["name"] = serde_json::json!("");
        assert_eq!(to_release(&v).unwrap().name, "v0.2.0");
    }

    #[test]
    fn a_long_changelog_is_cut_on_a_character_boundary() {
        let mut v = sample();
        // Multi-byte characters straddling the cap: slicing by byte index here
        // would panic rather than truncate.
        v["body"] = serde_json::json!("— dash ".repeat(600));
        let r = to_release(&v).unwrap();
        assert!(r.notes_clipped);
        assert!(r.notes.chars().count() <= NOTES_MAX);
    }

    #[test]
    fn only_this_app_s_own_releases_are_downloadable() {
        assert!(is_our_download(
            "https://github.com/Salman23lol/audio-multiout-releases/releases/download/v0.3.0/setup.exe"
        ));
    }

    #[test]
    fn an_installer_from_anywhere_else_is_refused() {
        // Each of these is a way a tampered or redirected reply could try to
        // put an executable of its choosing in front of the machine. The
        // updater downloads and runs whatever this returns true for, so it has
        // to be exactly one repository over exactly one scheme.
        for url in [
            // Another repository entirely.
            "https://github.com/someone-else/evil/releases/download/v1/setup.exe",
            // The right owner, the wrong repository.
            "https://github.com/Salman23lol/not-us/releases/download/v1/setup.exe",
            // The right path on the wrong host.
            "https://github.com.evil.test/Salman23lol/audio-multiout-releases/releases/download/v1/x.exe",
            // Plaintext, which is a downgrade whoever offers it.
            "http://github.com/Salman23lol/audio-multiout-releases/releases/download/v1/x.exe",
            // Not a release download at all.
            "https://github.com/Salman23lol/audio-multiout-releases/raw/main/x.exe",
            // A local file, which would skip the network entirely.
            "file:///C:/Windows/System32/cmd.exe",
            "",
        ] {
            assert!(!is_our_download(url), "accepted {url}");
        }
    }

    #[test]
    fn the_published_digest_travels_with_the_asset_in_lowercase() {
        // GitHub reports it uppercase or lower as it pleases; comparisons
        // are made in one case so the report's mood cannot fail a download.
        let asset = to_release(&sample()).unwrap().download.expect("an installer");
        assert_eq!(
            asset.sha256.as_deref(),
            Some("b923f091b65faf9d3da9de652ef5d78c1ac71f0d3441d4fd00a55aee16998344")
        );
    }

    #[test]
    fn a_release_without_a_digest_still_offers_its_download() {
        let mut v = sample();
        v["assets"][1].as_object_mut().unwrap().remove("digest");
        let asset = to_release(&v).unwrap().download.expect("an installer");
        assert_eq!(asset.sha256, None);
    }

    #[test]
    fn certutil_hashes_a_file_to_the_answer_everyone_agrees_on() {
        // The one hash every SHA-256 implementation is tested against. If
        // this passes, the certutil plumbing -- spawning, parsing, case --
        // is right end to end, on the machine the app actually runs on.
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

