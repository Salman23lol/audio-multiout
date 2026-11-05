//! Finding cursor packs online, and installing them without an installer.
//!
//! A pack is a zip of `.cur`/`.ani` files plus one or more `install.inf`
//! files, the format every Windows cursor theme ships in. Running an `.inf`
//! needs a right-click and an elevated prompt; this reads it instead, copies
//! the files to `<data>/cursors/packs/<pack>/` and writes the scheme under
//! `HKCU\Control Panel\Cursors\Schemes`, which needs no elevation. Nothing is
//! applied until the person presses "Use this pack".
//!
//! Sources:
//! * a curated list of well-known packs, each a direct GitHub release link;
//! * GitHub search, so anything published as a Windows cursor zip can be found;
//! * a pasted link to any `.zip`.
//!
//! Downloads run on a worker thread and the page polls [`status`], because a
//! request to an add-on is only allowed a few seconds.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::os::windows::process::CommandExt;
use std::process::Command;

/// Keep console programs (curl, tar) from flashing a terminal window.
const NO_WINDOW: u32 = 0x0800_0000;
use std::sync::Mutex;

use serde::Serialize;
use serde_json::{Value, json};

use crate::cursors::{ROLES, USER_SCHEMES};

const UA: &str = "AudioChill-CursorManager";

pub struct Entry {
    pub id: &'static str,
    pub name: &'static str,
    pub author: &'static str,
    pub blurb: &'static str,
    pub tags: &'static [&'static str],
    pub repo: &'static str,
    pub asset: &'static str,
    pub size_mb: f32,
}

/// Packs whose Windows zips are published as GitHub release assets. The link
/// is `releases/latest/download/<asset>`, so it needs no API call and always
/// points at the newest release.
pub const CATALOG: &[Entry] = &[
    Entry { id: "bibata-modern-classic", name: "Bibata Modern Classic", author: "ful1e5", blurb: "Sharp, rounded, black with a white edge. The most popular open-source set.", tags: &["modern", "dark", "popular"], repo: "ful1e5/Bibata_Cursor", asset: "Bibata-Modern-Classic-Windows.zip", size_mb: 10.6 },
    Entry { id: "bibata-modern-ice", name: "Bibata Modern Ice", author: "ful1e5", blurb: "The same shapes in white — made for dark desktops.", tags: &["modern", "light"], repo: "ful1e5/Bibata_Cursor", asset: "Bibata-Modern-Ice-Windows.zip", size_mb: 9.8 },
    Entry { id: "bibata-modern-amber", name: "Bibata Modern Amber", author: "ful1e5", blurb: "Warm amber pointer with a dark outline.", tags: &["modern", "colour"], repo: "ful1e5/Bibata_Cursor", asset: "Bibata-Modern-Amber-Windows.zip", size_mb: 11.4 },
    Entry { id: "bibata-original-classic", name: "Bibata Original Classic", author: "ful1e5", blurb: "The classic angular arrow, black.", tags: &["classic", "dark"], repo: "ful1e5/Bibata_Cursor", asset: "Bibata-Original-Classic-Windows.zip", size_mb: 10.6 },
    Entry { id: "macos", name: "macOS (black)", author: "ful1e5", blurb: "The Mac pointer, hand and spinner on Windows.", tags: &["apple", "dark", "popular"], repo: "ful1e5/apple_cursor", asset: "macOS-Windows.zip", size_mb: 2.7 },
    Entry { id: "macos-white", name: "macOS (white)", author: "ful1e5", blurb: "The Mac pointer in white.", tags: &["apple", "light"], repo: "ful1e5/apple_cursor", asset: "macOS-White-Windows.zip", size_mb: 2.5 },
    Entry { id: "breezex-dark", name: "BreezeX Dark", author: "ful1e5", blurb: "KDE's Breeze pointer, dark, with a soft outline.", tags: &["modern", "dark"], repo: "ful1e5/BreezeX_Cursor", asset: "BreezeX-Dark-Windows.zip", size_mb: 9.6 },
    Entry { id: "breezex-light", name: "BreezeX Light", author: "ful1e5", blurb: "KDE's Breeze pointer in light.", tags: &["modern", "light"], repo: "ful1e5/BreezeX_Cursor", asset: "BreezeX-Light-Windows.zip", size_mb: 10.4 },
    Entry { id: "xcursor-pro-dark", name: "XCursor Pro Dark", author: "ful1e5", blurb: "Crisp, pixel-tidy and neutral.", tags: &["modern", "dark"], repo: "ful1e5/XCursor-pro", asset: "XCursor-Pro-Dark-Windows.zip", size_mb: 7.4 },
    Entry { id: "xcursor-pro-red", name: "XCursor Pro Red", author: "ful1e5", blurb: "The same set with a red accent.", tags: &["modern", "colour"], repo: "ful1e5/XCursor-pro", asset: "XCursor-Pro-Red-Windows.zip", size_mb: 7.5 },
    Entry { id: "nordzy", name: "Nordzy", author: "alvatip", blurb: "Cool Nord-palette pointers, flat and friendly.", tags: &["flat", "colour"], repo: "alvatip/Nordzy-cursors", asset: "Nordzy-cursors_windows.zip", size_mb: 2.6 },
    Entry { id: "nordzy-white", name: "Nordzy White", author: "alvatip", blurb: "Nordzy with a white pointer.", tags: &["flat", "light"], repo: "alvatip/Nordzy-cursors", asset: "Nordzy-cursors-white_windows.zip", size_mb: 2.6 },
    Entry { id: "capitaine", name: "Capitaine", author: "sainnhe", blurb: "Soft, macOS-inspired set with Gruvbox, Nord and Palenight variants.", tags: &["apple", "colour"], repo: "sainnhe/capitaine-cursors", asset: "Windows.zip", size_mb: 3.2 },
];

#[derive(Serialize)]
pub struct CatalogItem {
    id: String,
    name: String,
    author: String,
    blurb: String,
    tags: Vec<String>,
    repo: String,
    size_mb: f32,
    /// Names of schemes of this pack already installed.
    installed: bool,
}

pub fn catalog(data: &Path) -> Vec<CatalogItem> {
    let have = installed_packs(data);
    CATALOG
        .iter()
        .map(|e| CatalogItem {
            id: e.id.into(),
            name: e.name.into(),
            author: e.author.into(),
            blurb: e.blurb.into(),
            tags: e.tags.iter().map(|t| t.to_string()).collect(),
            repo: e.repo.into(),
            size_mb: e.size_mb,
            installed: have.iter().any(|p| p == e.id),
        })
        .collect()
}

fn packs_dir(data: &Path) -> PathBuf {
    data.join("cursors").join("packs")
}

fn installed_packs(data: &Path) -> Vec<String> {
    std::fs::read_dir(packs_dir(data))
        .map(|d| d.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default()
}

/* ------------------------------------------------------------ job state -- */

#[derive(Clone, Default, Serialize)]
pub struct Job {
    pub busy: bool,
    /// What it is doing: downloading, unpacking, registering.
    pub stage: String,
    /// Which pack.
    pub what: String,
    pub error: String,
    /// Scheme names installed by the last finished job.
    pub done: Vec<String>,
    /// Bumped whenever a job finishes, so the page knows to reload.
    pub serial: u64,
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);

fn set(f: impl FnOnce(&mut Job)) {
    let mut g = JOB.lock().unwrap();
    f(g.get_or_insert_with(Default::default));
}

pub fn status() -> Job {
    JOB.lock().unwrap().clone().unwrap_or_default()
}

/// Start an install on a worker thread. `source` is a catalog id, a direct
/// zip link, or `repo:owner/name` (a GitHub release is searched for a Windows
/// zip).
pub fn start_install(data: &Path, source: String, label: Option<String>) -> Result<(), String> {
    if status().busy {
        return Err("Another pack is still installing.".into());
    }
    let data = data.to_path_buf();
    let what = label.unwrap_or_else(|| source.clone());
    set(|j| *j = Job { busy: true, stage: "starting".into(), what, serial: j.serial, ..Default::default() });
    std::thread::spawn(move || {
        let r = install(&data, &source);
        set(|j| {
            j.busy = false;
            j.serial += 1;
            match r {
                Ok(names) => {
                    chill_addon_sdk::log(&format!("installed {}", names.join(", ")));
                    j.done = names;
                    j.error.clear();
                    j.stage = "done".into();
                }
                Err(e) => {
                    chill_addon_sdk::log(&format!("install failed: {e}"));
                    j.error = e;
                    j.stage = "error".into();
                }
            }
        });
    });
    Ok(())
}

fn stage(s: &str) {
    set(|j| j.stage = s.into());
}

/* ---------------------------------------------------------------- search -- */

#[derive(Serialize)]
pub struct Found {
    repo: String,
    name: String,
    description: String,
    stars: u64,
    url: String,
    updated: String,
}

fn curl_text(url: &str, max_secs: u32) -> Result<String, String> {
    let out = Command::new("curl")
        .creation_flags(NO_WINDOW)
        .args(["-L", "--fail", "--silent", "--show-error", "--ssl-revoke-best-effort", "--max-time"])
        .arg(max_secs.to_string())
        .args(["-H", &format!("User-Agent: {UA}"), "-H", "Accept: application/vnd.github+json"])
        .arg(url)
        .output()
        .map_err(|e| format!("running curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.contains("403") || err.contains("429") {
            "GitHub is limiting searches right now. Try again in a few minutes.".into()
        } else {
            format!("could not reach GitHub: {err}")
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

static CACHE: Mutex<Option<BTreeMap<String, (std::time::Instant, Vec<Value>)>>> = Mutex::new(None);

/// Search GitHub for Windows cursor packs. Results are cached for ten minutes
/// because the unauthenticated search API allows few requests.
pub fn search(query: &str) -> Result<Vec<Found>, String> {
    let q = query.trim();
    let key = q.to_lowercase();
    if let Some((at, v)) = CACHE.lock().unwrap().as_ref().and_then(|m| m.get(&key)).cloned()
        && at.elapsed().as_secs() < 600
    {
        return Ok(to_found(&v));
    }
    let terms = if q.is_empty() { "windows cursors".to_string() } else { format!("{q} cursor windows") };
    let enc: String = terms
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    let url = format!("https://api.github.com/search/repositories?q={enc}+in:name,description,topics&sort=stars&order=desc&per_page=24");
    let body = curl_text(&url, 6)?;
    let v: Value = serde_json::from_str(&body).map_err(|e| format!("GitHub answered something unreadable: {e}"))?;
    let items: Vec<Value> = v["items"].as_array().cloned().unwrap_or_default();
    CACHE
        .lock()
        .unwrap()
        .get_or_insert_with(Default::default)
        .insert(key, (std::time::Instant::now(), items.clone()));
    Ok(to_found(&items))
}

fn to_found(items: &[Value]) -> Vec<Found> {
    items
        .iter()
        .filter(|i| !i["archived"].as_bool().unwrap_or(false) && !i["fork"].as_bool().unwrap_or(false))
        .map(|i| Found {
            repo: i["full_name"].as_str().unwrap_or("").into(),
            name: i["name"].as_str().unwrap_or("").into(),
            description: i["description"].as_str().unwrap_or("").into(),
            stars: i["stargazers_count"].as_u64().unwrap_or(0),
            url: i["html_url"].as_str().unwrap_or("").into(),
            updated: i["pushed_at"].as_str().unwrap_or("").chars().take(10).collect(),
        })
        .filter(|f| !f.repo.is_empty())
        .collect()
}

/// The Windows zip in a repository's newest release, if it has one.
fn release_zip(repo: &str) -> Result<(String, String), String> {
    if repo.split('/').count() != 2 || repo.contains("..") || repo.chars().any(|c| !(c.is_ascii_alphanumeric() || "-_./".contains(c))) {
        return Err("That does not look like a GitHub repository.".into());
    }
    let body = curl_text(&format!("https://api.github.com/repos/{repo}/releases/latest"), 15)
        .map_err(|e| if e.contains("404") { format!("{repo} has no release to download.") } else { e })?;
    let v: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let mut zips: Vec<(String, String, u64)> = assets
        .iter()
        .filter_map(|a| Some((a["name"].as_str()?.to_string(), a["browser_download_url"].as_str()?.to_string(), a["size"].as_u64().unwrap_or(0))))
        .filter(|(n, _, _)| n.to_lowercase().ends_with(".zip"))
        .collect();
    let windows: Vec<_> = zips.iter().filter(|(n, _, _)| n.to_lowercase().contains("win")).cloned().collect();
    if !windows.is_empty() {
        zips = windows;
    } else {
        return Err(format!("{repo}'s latest release has no Windows cursor zip."));
    }
    zips.sort_by_key(|(_, _, s)| *s);
    let (n, u, _) = zips.into_iter().next().unwrap();
    Ok((n, u))
}

/* --------------------------------------------------------------- install -- */

fn download(url: &str, to: &Path) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Only https links can be installed.".into());
    }
    let out = Command::new("curl")
        .creation_flags(NO_WINDOW)
        .args(["-L", "--fail", "--silent", "--show-error", "--ssl-revoke-best-effort", "--connect-timeout", "20", "--max-time", "600", "--max-filesize", "104857600"])
        .args(["-H", &format!("User-Agent: {UA}"), "-o"])
        .arg(to)
        .arg(url)
        .output()
        .map_err(|e| format!("running curl: {e}"))?;
    let big_enough = to.metadata().map(|m| m.len() > 1024).unwrap_or(false);
    if !out.status.success() || !big_enough {
        let _ = std::fs::remove_file(to);
        return Err(friendly_download_error(&String::from_utf8_lossy(&out.stderr), out.status.success()));
    }
    Ok(())
}

fn safe_name(s: &str) -> String {
    let n: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || "-_ .()".contains(c) { c } else { '_' }).collect();
    n.trim().trim_matches('.').chars().take(60).collect()
}

fn install(data: &Path, source: &str) -> Result<Vec<String>, String> {
    let (id, label, url) = if let Some(e) = CATALOG.iter().find(|e| e.id == source) {
        (e.id.to_string(), e.name.to_string(), format!("https://github.com/{}/releases/latest/download/{}", e.repo, e.asset))
    } else if let Some(repo) = source.strip_prefix("repo:") {
        stage("finding the download");
        let (name, url) = release_zip(repo)?;
        (safe_name(&format!("{} {}", repo.replace('/', "-"), name.trim_end_matches(".zip"))), repo.to_string(), url)
    } else {
        let file = source.rsplit('/').next().unwrap_or("pack").split('?').next().unwrap_or("pack");
        let id = safe_name(file.trim_end_matches(".zip"));
        if id.is_empty() {
            return Err("That link does not name a zip file.".into());
        }
        (id.clone(), id, source.to_string())
    };

    let work = data.join("cursors").join("download");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("Could not make a temporary folder ({e})."))?;
    let _cleanup = Cleanup(work.clone());
    let zip = work.join("pack.zip");
    stage("downloading");
    download(&url, &zip)?;

    stage("checking the zip");
    validate_zip(&zip)?;
    stage("unpacking");
    let un = work.join("x");
    std::fs::create_dir_all(&un).map_err(|e| e.to_string())?;
    let mut child = Command::new("tar").creation_flags(NO_WINDOW).arg("-xf").arg(&zip).arg("-C").arg(&un)
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map_err(|e| format!("Could not unpack the zip ({e})."))?;
    let t0 = std::time::Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) if t0.elapsed().as_secs() > 120 => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Unpacking took too long, so it was stopped.".into());
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(e) => return Err(format!("Could not unpack the zip ({e}).")),
        }
    };
    if !ok {
        return Err("That file is not a readable zip.".into());
    }
    prune_unwanted(&un);

    stage("installing");
    let mut infs = Vec::new();
    find_infs(&un, &mut infs);
    infs.retain(|p| !p.file_stem().map(|s| s.to_string_lossy().to_lowercase().ends_with("_1x")).unwrap_or(false));
    if infs.is_empty() {
        return Err("This zip has no cursor install.inf, so it is not a Windows cursor pack.".into());
    }
    let dest_root = packs_dir(data).join(safe_name(&id));
    let _ = std::fs::remove_dir_all(&dest_root);
    let mut names = Vec::new();
    for inf in infs {
        match register(&inf, &dest_root) {
            Ok(n) => names.push(n),
            Err(e) => chill_addon_sdk::log(&format!("{}: {e}", inf.display())),
        }
    }
    if names.is_empty() {
        let _ = std::fs::remove_dir_all(&dest_root);
        return Err(format!("{label} has no cursor set this app could read."));
    }
    Ok(names)
}

/* ------------------------------------------------------------ validation -- */

const MAX_ENTRIES: usize = 2000;
const MAX_FILE_BYTES: u64 = 40 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 250 * 1024 * 1024;
/// File types a cursor pack needs (plus previews and notes). Anything else in
/// the zip is deleted after unpacking and never copied.
const ALLOWED_EXT: &[&str] = &["cur", "ani", "inf", "png", "jpg", "jpeg", "ico", "txt", "md"];

/// Removes the temporary download folder however `install` ends.
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn friendly_download_error(stderr: &str, curl_ok: bool) -> String {
    let e = stderr.to_lowercase();
    if curl_ok {
        "The download was empty or too small to be a cursor pack.".into()
    } else if e.contains("maximum file size") || e.contains("(63)") {
        "That pack is bigger than 100 MB, so it was not downloaded.".into()
    } else if e.contains("timed out") || e.contains("(28)") {
        "The download timed out. Check your connection and try again.".into()
    } else if e.contains("404") {
        "That download link no longer exists (404).".into()
    } else if e.contains("403") || e.contains("429") {
        "The server refused the download (rate-limited or blocked). Try again later.".into()
    } else if e.contains("resolve host") || e.contains("(6)") || e.contains("(7)") {
        "Could not reach the server. Check your internet connection.".into()
    } else {
        format!("The download failed: {}", stderr.trim())
    }
}

/// Is this zip entry name safe to unpack into a folder?
fn entry_name_ok(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.starts_with('\\') || name.contains(':') || name.contains('\0') {
        return false;
    }
    !name.split(['/', '\\']).any(|seg| seg == "..")
}

/// Check a zip's central directory before anything is extracted: entry
/// names (zip-slip), count, and declared sizes (zip bombs).
fn validate_zip(path: &Path) -> Result<(), String> {
    let data = std::fs::read(path).map_err(|e| format!("Could not read the download ({e})."))?;
    check_zip_bytes(&data)
}

fn check_zip_bytes(d: &[u8]) -> Result<(), String> {
    let bad = || "That file is not a readable zip.".to_string();
    let u16at = |o: usize| d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let u32at = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64);
    if d.len() < 22 {
        return Err(bad());
    }
    let lo = d.len().saturating_sub(22 + 65535);
    let eocd = (lo..=d.len() - 22).rev().find(|&i| d[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]).ok_or_else(bad)?;
    let count = u16at(eocd + 10).ok_or_else(bad)?;
    let mut off = u32at(eocd + 16).ok_or_else(bad)? as usize;
    if count == 0xFFFF || off == 0xFFFF_FFFF {
        return Err("This zip uses a format that is too large to install.".into());
    }
    if count > MAX_ENTRIES {
        return Err(format!("This zip has {count} files; a cursor pack should have far fewer."));
    }
    let mut total = 0u64;
    for _ in 0..count {
        if d.get(off..off + 4) != Some(&[0x50, 0x4b, 0x01, 0x02]) {
            return Err(bad());
        }
        let size = u32at(off + 24).ok_or_else(bad)?;
        let (n, m, k) = (u16at(off + 28).ok_or_else(bad)?, u16at(off + 30).ok_or_else(bad)?, u16at(off + 32).ok_or_else(bad)?);
        let name = String::from_utf8_lossy(d.get(off + 46..off + 46 + n).ok_or_else(bad)?).to_string();
        if !entry_name_ok(&name) {
            return Err("This zip contains unsafe file paths, so it was not installed.".into());
        }
        if size > MAX_FILE_BYTES {
            return Err("This zip contains a file that is far too large for a cursor pack.".into());
        }
        total += size;
        if total > MAX_TOTAL_BYTES {
            return Err("This zip would unpack to more than 250 MB, so it was not installed.".into());
        }
        off += 46 + n + m + k;
    }
    Ok(())
}

/// Delete everything unpacked that is not a cursor-pack file type, and any
/// link/reparse point, so only wanted files can ever be copied.
fn prune_unwanted(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            let _ = std::fs::remove_file(&p).or_else(|_| std::fs::remove_dir(&p));
        } else if ft.is_dir() {
            prune_unwanted(&p);
        } else if !p.extension().is_some_and(|x| ALLOWED_EXT.contains(&x.to_string_lossy().to_lowercase().as_str())) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

fn find_infs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            find_infs(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("inf")) {
            out.push(p);
        }
    }
    out.sort();
}

/// Read one `.inf`, copy its folder, register the scheme. Returns its name.
fn register(inf: &Path, dest_root: &Path) -> Result<String, String> {
    let bytes = std::fs::read(inf).map_err(|e| e.to_string())?;
    let text = if bytes.starts_with(&[0xFF, 0xFE]) {
        String::from_utf16_lossy(&bytes[2..].chunks(2).map(|c| u16::from_le_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect::<Vec<_>>())
    } else {
        String::from_utf8_lossy(&bytes).to_string()
    };
    let parsed = parse_inf(&text);
    let name = parsed.name.clone().filter(|n| !n.is_empty()).ok_or("no scheme name")?;
    let slots = parsed.slots().ok_or("no cursor list")?;

    let src_dir = inf.parent().ok_or("no folder")?;
    let dest = dest_root.join(safe_name(&name));
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(src_dir).map_err(|e| e.to_string())?.flatten() {
        let p = e.path();
        let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if p.is_file() && (ext == "cur" || ext == "ani") {
            std::fs::copy(&p, dest.join(e.file_name())).map_err(|e| e.to_string())?;
        }
    }
    // Resolve each file name to the copy, matching case-insensitively.
    let have: Vec<String> = std::fs::read_dir(&dest).map_err(|e| e.to_string())?.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    let paths: Vec<String> = slots
        .iter()
        .map(|f| {
            if f.is_empty() {
                return String::new();
            }
            have.iter().find(|h| h.eq_ignore_ascii_case(f)).map(|h| dest.join(h).to_string_lossy().to_string()).unwrap_or_default()
        })
        .collect();
    if paths[0].is_empty() {
        return Err("the normal pointer file is missing".into());
    }

    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey_with_flags(USER_SCHEMES, KEY_SET_VALUE)
        .map_err(|e| format!("opening the scheme list: {e}"))?;
    key.set_value(&name, &paths.join(",")).map_err(|e| format!("registering {name}: {e}"))?;
    Ok(name)
}

#[derive(Default)]
struct Inf {
    name: Option<String>,
    strings: BTreeMap<String, String>,
    /// `HKCU,"Control Panel\Cursors",<Role>,...,"<path>"` lines, role -> file.
    roles: BTreeMap<String, String>,
    /// The `Schemes` line, as file names in registry order.
    scheme: Vec<String>,
}

impl Inf {
    fn resolve(&self, token: &str) -> String {
        // "%10%\%CUR_DIR%\%pointer%" -> the file name that %pointer% stands for.
        let last = token.trim().trim_matches('"').rsplit('\\').next().unwrap_or("").trim().to_string();
        let mut s = last;
        for _ in 0..3 {
            if let Some(a) = s.find('%')
                && let Some(b) = s[a + 1..].find('%')
            {
                let var = s[a + 1..a + 1 + b].to_lowercase();
                let val = self.strings.get(&var).cloned().unwrap_or_default();
                s = format!("{}{}{}", &s[..a], val, &s[a + b + 2..]);
            } else {
                break;
            }
        }
        s.trim().trim_matches('"').rsplit('\\').next().unwrap_or("").to_string()
    }

    /// Seventeen file names in [`ROLES`] order.
    fn slots(&self) -> Option<Vec<String>> {
        let mut out = vec![String::new(); ROLES.len()];
        if !self.roles.is_empty() {
            for (i, (key, _, _)) in ROLES.iter().enumerate() {
                if let Some(f) = self.roles.get(&key.to_lowercase()) {
                    out[i] = f.clone();
                }
            }
            // Some packs name only the roles Windows knows by another name
            // (macOS: `dng1`, `unavailiable`); fill those from the strings.
            let by_var = |names: &[&str]| names.iter().find_map(|n| self.strings.get(*n).cloned());
            let fill = |out: &mut Vec<String>, role: &str, names: &[&str]| {
                if let Some(i) = ROLES.iter().position(|r| r.0 == role)
                    && out[i].is_empty()
                    && let Some(f) = by_var(names)
                {
                    out[i] = f;
                }
            };
            fill(&mut out, "No", &["unavailable", "unavailiable"]);
            fill(&mut out, "SizeNWSE", &["dgn1", "dng1"]);
            fill(&mut out, "SizeNESW", &["dgn2", "dng2"]);
        } else if !self.scheme.is_empty() {
            for (i, f) in self.scheme.iter().take(ROLES.len()).enumerate() {
                out[i] = f.clone();
            }
        } else {
            return None;
        }
        Some(out)
    }
}

fn parse_inf(text: &str) -> Inf {
    let mut inf = Inf::default();
    let mut section = String::new();
    // First pass: the strings, which everything else refers to.
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') && l.ends_with(']') {
            section = l[1..l.len() - 1].to_lowercase();
        } else if section == "strings" && !l.starts_with(';') {
            if let Some((k, v)) = l.split_once('=') {
                inf.strings.insert(k.trim().to_lowercase(), v.trim().trim_matches('"').to_string());
            }
        }
    }
    inf.name = inf.strings.get("scheme_name").cloned();
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with(';') || !l.to_uppercase().starts_with("HKCU") {
            continue;
        }
        let parts = split_csv(l);
        if parts.len() < 5 {
            continue;
        }
        let key = parts[1].trim().trim_matches('"').to_lowercase();
        if key.ends_with(r"control panel\cursors\schemes") {
            let value = parts[4..].join(",");
            let value = value.trim().trim_matches('"').to_string();
            inf.scheme = value.split(',').map(|t| inf.resolve(t)).collect();
        } else if key.ends_with(r"control panel\cursors") {
            let role = parts[2].trim().trim_matches('"').to_lowercase();
            if !role.is_empty() {
                let f = inf.resolve(&parts[4]);
                if !f.is_empty() {
                    inf.roles.insert(role, f);
                }
            }
        }
    }
    inf
}

/// Split an `.inf` line on commas outside quotes.
fn split_csv(l: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    for c in l.chars() {
        match c {
            '"' => {
                q = !q;
                cur.push(c);
            }
            ',' if !q => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/* ---------------------------------------------------------------- remove -- */

/// Remove a pack this add-on installed: its registry entry and its files.
/// The scheme in use is never removed.
pub fn remove(data: &Path, name: &str) -> Result<String, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};
    if crate::cursors::active_scheme_name().eq_ignore_ascii_case(name) {
        return Err("That pack is in use. Switch to another pack first.".into());
    }
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(USER_SCHEMES, KEY_READ | KEY_SET_VALUE)
        .map_err(|e| e.to_string())?;
    let raw: String = key.get_value(name).map_err(|_| format!("{name} is not installed"))?;
    let first = raw.split(',').next().unwrap_or("").trim().trim_matches('"').to_string();
    let dir = Path::new(&first).parent().map(|p| p.to_path_buf()).ok_or("no folder")?;
    let root = packs_dir(data);
    let inside = std::fs::canonicalize(&dir).ok().zip(std::fs::canonicalize(&root).ok()).is_some_and(|(d, r)| d.starts_with(r));
    if !inside {
        return Err(format!("{name} was not installed from here, so it will not be removed."));
    }
    key.delete_value(name).map_err(|e| format!("removing {name}: {e}"))?;
    let _ = std::fs::remove_dir_all(&dir);
    // Drop an empty pack folder.
    if let Some(parent) = dir.parent()
        && parent != root
    {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(format!("{name} was removed."))
}

pub fn status_json() -> Value {
    serde_json::to_value(status()).unwrap_or(json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIBATA: &str = r#"
[Wreg]
HKCU,"Control Panel\Cursors",,0x00020000,"%SCHEME_NAME%"
HKCU,"Control Panel\Cursors",Arrow,0x00020000,"%10%\%CUR_DIR%\%pointer%"
HKCU,"Control Panel\Cursors",No,0x00020000,"%10%\%CUR_DIR%\%unavailable%"
HKCU,"Control Panel\Cursors",SizeNWSE,0x00020000,"%10%\%CUR_DIR%\%dgn1%"
[Strings]
CUR_DIR = "Cursors\Bibata"
SCHEME_NAME = "Bibata Classic"
pointer = "Pointer.cur"
unavailable = "Unavailable.cur"
dgn1 = "Dgn1.cur"
"#;

    const NORDZY: &str = r#"
[Scheme.Reg]
HKCU,"Control Panel\Cursors\Schemes","%SCHEME_NAME%",,"%10%\%CUR_DIR%\%pointer%,%10%\%CUR_DIR%\%help%,%10%\%CUR_DIR%\%work%"
[Strings]
SCHEME_NAME = "Nordzy"
pointer = "normal-select.cur"
help = "help-select.cur"
work = "working.ani"
"#;

    #[test]
    fn roles_are_read_by_name() {
        let inf = parse_inf(BIBATA);
        assert_eq!(inf.name.as_deref(), Some("Bibata Classic"));
        let s = inf.slots().unwrap();
        assert_eq!(s[0], "Pointer.cur");
        let no = ROLES.iter().position(|r| r.0 == "No").unwrap();
        assert_eq!(s[no], "Unavailable.cur");
        let nwse = ROLES.iter().position(|r| r.0 == "SizeNWSE").unwrap();
        assert_eq!(s[nwse], "Dgn1.cur");
    }

    #[test]
    fn a_plain_scheme_line_is_read_in_order() {
        let s = parse_inf(NORDZY).slots().unwrap();
        assert_eq!(&s[..3], ["normal-select.cur", "help-select.cur", "working.ani"]);
        assert!(s[3].is_empty());
    }

    #[test]
    fn names_cannot_escape_the_pack_folder() {
        assert!(!safe_name("..\\..\\evil").contains('\\'));
        assert!(!safe_name("a/b").contains('/'));
    }

    #[test]
    fn repo_names_are_checked() {
        assert!(release_zip("../etc").is_err());
        assert!(release_zip("a b/c").is_err());
    }

    #[test]
    fn safe_name_sanitises_and_limits() {
        assert_eq!(safe_name("My Pack (v2)"), "My Pack (v2)");
        assert_eq!(safe_name("..\\..\\evil"), "_.._evil");
        assert_eq!(safe_name("  ..hidden.. "), "hidden");
        assert_eq!(safe_name("a:b*c?"), "a_b_c_");
        assert_eq!(safe_name(&"x".repeat(100)).len(), 60);
        assert_eq!(safe_name("..."), "");
    }

    #[test]
    fn split_csv_respects_quotes() {
        assert_eq!(split_csv(r#"a,"b,c",d"#), ["a", r#""b,c""#, "d"]);
        assert_eq!(split_csv(""), [""]);
        assert_eq!(split_csv("a,,b"), ["a", "", "b"]);
    }

    #[test]
    fn resolve_expands_percent_vars() {
        let inf = parse_inf("[Strings]\nA = \"x.cur\"\nB=\"%A%\"\n");
        assert_eq!(inf.resolve(r#""%10%\Cursors\%A%""#), "x.cur");
        assert_eq!(inf.resolve("%B%"), "x.cur");
        assert_eq!(inf.resolve("%missing%"), "");
        assert_eq!(inf.resolve("plain.cur"), "plain.cur");
    }

    #[test]
    fn parse_inf_ignores_comments_and_short_lines() {
        let inf = parse_inf("[Strings]\n; c = \"no\"\nK=\"v\"\n[Reg]\n; HKCU,\"Control Panel\\Cursors\",Arrow,0,\"a.cur\"\nHKCU,x\n");
        assert!(!inf.strings.contains_key("; c".trim()));
        assert!(inf.roles.is_empty() && inf.scheme.is_empty());
        assert!(inf.slots().is_none());
        assert!(inf.name.is_none());
    }

    #[test]
    fn to_found_filters_and_maps() {
        let items = vec![
            json!({"full_name":"a/b","name":"b","description":"d","stargazers_count":5,"html_url":"u","pushed_at":"2024-01-02T03:04:05Z"}),
            json!({"full_name":"a/old","archived":true}),
            json!({"full_name":"a/fork","fork":true}),
            json!({"name":"noname"}),
        ];
        let f = to_found(&items);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].repo, "a/b");
        assert_eq!(f[0].stars, 5);
        assert_eq!(f[0].updated, "2024-01-02");
    }

    fn make_zip(names: &[(&str, u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (n, size) in names {
            let off = out.len() as u32;
            out.extend([0x50, 0x4b, 0x03, 0x04]);
            out.extend(std::iter::repeat(0u8).take(26));
            out.extend(n.as_bytes());
            cd.extend([0x50, 0x4b, 0x01, 0x02]);
            let mut h = vec![0u8; 42];
            h[20..24].copy_from_slice(&size.to_le_bytes());
            h[24..26].copy_from_slice(&(n.len() as u16).to_le_bytes());
            h[38..42].copy_from_slice(&off.to_le_bytes());
            cd.extend(h);
            cd.extend(n.as_bytes());
        }
        let cd_off = out.len() as u32;
        let cd_len = cd.len() as u32;
        out.extend(cd);
        out.extend([0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        out.extend((names.len() as u16).to_le_bytes());
        out.extend((names.len() as u16).to_le_bytes());
        out.extend(cd_len.to_le_bytes());
        out.extend(cd_off.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn zip_slip_names_are_rejected() {
        for n in ["../evil.cur", "a/../../b.cur", "..\\evil.cur", "/abs.cur", "C:\\x.cur", "\\\\srv\\x.cur"] {
            assert!(!entry_name_ok(n), "{n}");
            assert!(check_zip_bytes(&make_zip(&[(n, 10)])).is_err(), "{n}");
        }
        assert!(entry_name_ok("Pack/sub/Pointer.cur"));
    }

    #[test]
    fn good_zip_passes_and_garbage_fails() {
        assert!(check_zip_bytes(&make_zip(&[("install.inf", 100), ("a/b.cur", 4000)])).is_ok());
        assert!(check_zip_bytes(b"<html>not a zip</html> ..............").is_err());
        assert!(check_zip_bytes(&[]).is_err());
    }

    #[test]
    fn zip_size_and_count_caps() {
        assert!(check_zip_bytes(&make_zip(&[("big.cur", (MAX_FILE_BYTES + 1) as u32)])).is_err());
        let many: Vec<(String, u32)> = (0..MAX_ENTRIES + 1).map(|i| (format!("{i}.cur"), 1)).collect();
        let refs: Vec<(&str, u32)> = many.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        assert!(check_zip_bytes(&make_zip(&refs)).is_err());
        let spread: Vec<(String, u32)> = (0..10).map(|i| (format!("{i}.cur"), MAX_FILE_BYTES as u32)).collect();
        let refs: Vec<(&str, u32)> = spread.iter().map(|(n, s)| (n.as_str(), *s)).collect();
        assert!(check_zip_bytes(&make_zip(&refs)).unwrap_err().contains("250 MB"));
    }

    #[test]
    fn download_errors_are_friendly() {
        assert!(friendly_download_error("curl: (63) Maximum file size exceeded", false).contains("100 MB"));
        assert!(friendly_download_error("curl: (28) Operation timed out", false).contains("timed out"));
        assert!(friendly_download_error("curl: (22) The requested URL returned error: 404", false).contains("404"));
        assert!(friendly_download_error("curl: (6) Could not resolve host", false).contains("internet"));
        assert!(friendly_download_error("", true).contains("empty"));
    }

    #[test]
    fn prune_keeps_only_cursor_files_and_cleanup_removes_dir() {
        let d = std::env::temp_dir().join(format!("cur-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sub")).unwrap();
        for f in ["a.cur", "sub/b.ANI", "install.inf", "p.png", "evil.exe", "sub/x.dll", "run.bat"] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        prune_unwanted(&d);
        assert!(d.join("a.cur").exists() && d.join("sub/b.ANI").exists() && d.join("install.inf").exists() && d.join("p.png").exists());
        assert!(!d.join("evil.exe").exists() && !d.join("sub/x.dll").exists() && !d.join("run.bat").exists());
        drop(Cleanup(d.clone()));
        assert!(!d.exists());
    }
}
