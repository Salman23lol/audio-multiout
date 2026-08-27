//! Cursor schemes: what Windows has installed, and switching between them.
//!
//! Windows keeps a cursor scheme as one comma-separated string of seventeen
//! file paths, in the order [`ROLES`] lists them. The schemes themselves live
//! under two keys — the ones a pack installed for this user, and the ones that
//! shipped with Windows — while the cursors actually in use are seventeen
//! separate values under `Control Panel\Cursors`. Activating a scheme means
//! copying its paths into those values and asking Windows to reload.
//!
//! Everything here is deliberately bounded:
//!
//! * It writes to `HKCU\Control Panel\Cursors` and nowhere else. That key is
//!   per-user and needs no elevation, and nothing outside it is touched.
//! * It never deletes a cursor file or a scheme. Removing a pack stays a job
//!   for whatever installed it.
//! * Every path is checked before it is written. A scheme with a missing file
//!   is refused rather than half-applied, because Windows silently falls back
//!   to a default for the ones it cannot find and you are left with a mixture
//!   nobody chose.
//! * The current configuration is written to a JSON snapshot before every
//!   change, and put back automatically if the change fails.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
#[cfg(windows)]
use tauri::Manager;

/// The seventeen values that make up the live configuration, and the schemes
/// list stores its paths in exactly this order.
const CURSOR_KEY: &str = r"Control Panel\Cursors";
/// Schemes installed for the signed-in user.
const USER_SCHEMES: &str = r"Control Panel\Cursors\Schemes";
/// Schemes that came with Windows.
const MACHINE_SCHEMES: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Control Panel\Cursors\Schemes";

/// The scheme Windows falls back to, and what "turn the custom pack off"
/// means. Named rather than blanked: clearing the values leaves Windows with
/// no cursors at all rather than with its own.
const WINDOWS_DEFAULT: &str = "Windows Aero";

/// How many snapshots to keep. Enough to undo a run of experiments and not so
/// many that the folder becomes something to clean up.
const KEEP_SNAPSHOTS: usize = 20;

/// Each cursor role: the registry value that holds it, what the Windows mouse
/// settings call it, and what it is for. The order is the order a scheme
/// string lists its paths in, and it must not be rearranged.
const ROLES: [(&str, &str, &str); 17] = [
    ("Arrow", "Normal select", "The everyday pointer"),
    ("Help", "Help select", "Help is available here"),
    ("AppStarting", "Working in background", "Busy, but still responsive"),
    ("Wait", "Busy", "Not accepting input"),
    ("Crosshair", "Precision select", "Pixel-accurate aiming"),
    ("IBeam", "Text select", "Select or edit text"),
    ("NWPen", "Handwriting", "Pen and ink input"),
    ("No", "Unavailable", "The action is blocked"),
    ("SizeNS", "Vertical resize", "Drag the height"),
    ("SizeWE", "Horizontal resize", "Drag the width"),
    ("SizeNWSE", "Diagonal resize 1", "Drag corner to corner"),
    ("SizeNESW", "Diagonal resize 2", "Drag corner to corner"),
    ("SizeAll", "Move", "Drag the whole thing"),
    ("UpArrow", "Alternate select", "The other pointer"),
    ("Hand", "Link select", "Follows a link"),
    ("Pin", "Location select", "Pick a place"),
    ("Person", "Choose a person", "Pick a person"),
];

/* ------------------------------------------------------------------ types */

/// One cursor role within a scheme, as the page shows it.
#[derive(Clone, Serialize)]
pub struct Role {
    /// The registry value name, e.g. `Arrow`.
    pub key: String,
    pub name: String,
    pub detail: String,
    /// The path with environment variables expanded, or empty for a role the
    /// scheme leaves to Windows.
    pub path: String,
    /// The file name alone, which is what is worth reading on a card.
    pub file: String,
    /// Whether the file is actually on disk.
    pub available: bool,
}

#[derive(Clone, Serialize)]
pub struct Scheme {
    pub name: String,
    /// `user` for a pack somebody installed, `windows` for a built-in one.
    pub source: String,
    pub active: bool,
    /// Roles the scheme names a file for. A scheme need not fill all
    /// seventeen; the rest stay whatever Windows uses.
    pub defined: usize,
    /// Of those, the ones whose file is really there.
    pub available: usize,
    /// File names that are named but missing, for saying which ones.
    pub missing: Vec<String>,
    /// Whether it can be activated: it names at least a pointer, and every
    /// file it names exists.
    pub healthy: bool,
    pub roles: Vec<Role>,
}

/// The whole library, in the shape the page draws.
#[derive(Serialize)]
pub struct Library {
    /// What `Control Panel\Cursors` says is in use. Empty when somebody has
    /// mixed cursors by hand and Windows has no name for the result.
    pub active: String,
    pub schemes: Vec<Scheme>,
    /// How many snapshots are on disk, so "restore" can say whether there is
    /// anything to restore.
    pub snapshots: usize,
    /// Where those snapshots live, for the page to offer to open.
    pub snapshot_dir: String,
}

/// The live configuration, saved before it is replaced.
#[derive(Serialize, Deserialize)]
struct Snapshot {
    /// The scheme name Windows had recorded, if it had one.
    scheme: String,
    /// Every cursor value, unexpanded, exactly as it was.
    values: BTreeMap<String, String>,
    /// Windows' own flag for where the scheme came from.
    source: u32,
    /// Local time, for naming the file and for saying what was restored.
    at: String,
}

/* -------------------------------------------------------------- registry */

/// Expand `%VAR%` the way the registry expects, without pulling in another
/// Win32 feature for it. An unknown variable is left alone rather than
/// replaced with nothing: `%NOPE%\arrow.cur` is a path that fails a file check
/// and gets reported, where `\arrow.cur` is a path that might accidentally
/// exist.
fn expand(raw: &str) -> String {
    let raw = unquote(raw);
    let raw = raw.as_str();
    if !raw.contains('%') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(value) => out.push_str(&value),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            // An unpaired % is not a variable; it is just a character.
            None => {
                out.push('%');
                rest = after;
                break;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Strip the padding and the quotes off one stored path.
///
/// Trimmed on both sides of the quotes, because a value written by hand is as
/// likely to read `" a.cur "` as `"a.cur"`, and a leading space makes the path
/// miss a file that is really there.
fn unquote(raw: &str) -> String {
    raw.trim().trim_matches('"').trim().to_string()
}

/// Split a scheme string into its seventeen slots.
///
/// Short strings are padded rather than rejected: plenty of schemes stop after
/// the roles they care about, and the ones they leave out are roles Windows
/// keeps for itself.
fn split_scheme(value: &str) -> Vec<String> {
    let mut parts: Vec<String> = value.split(',').map(unquote).collect();
    parts.resize(ROLES.len(), String::new());
    parts.truncate(ROLES.len());
    parts
}

fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Build a scheme from its raw registry string.
fn to_scheme(name: &str, raw: &str, source: &str, active_name: &str) -> Scheme {
    let paths = split_scheme(raw);
    let mut roles = Vec::with_capacity(ROLES.len());
    let mut defined = 0;
    let mut available = 0;
    let mut missing = Vec::new();

    for (i, (key, label, detail)) in ROLES.iter().enumerate() {
        let raw_path = paths[i].trim();
        let path = if raw_path.is_empty() {
            String::new()
        } else {
            expand(raw_path)
        };
        let exists = !path.is_empty() && Path::new(&path).is_file();
        if !raw_path.is_empty() {
            defined += 1;
            if exists {
                available += 1;
            } else {
                let f = file_name(&path);
                let f = if f.is_empty() { path.clone() } else { f };
                if !missing.contains(&f) {
                    missing.push(f);
                }
            }
        }
        roles.push(Role {
            key: (*key).to_string(),
            name: (*label).to_string(),
            detail: (*detail).to_string(),
            file: file_name(&path),
            path,
            available: exists,
        });
    }

    // A scheme that names nothing, or whose pointer is missing, is not one
    // anybody can sensibly switch to.
    let healthy = defined > 0 && missing.is_empty() && !paths[0].trim().is_empty();

    Scheme {
        name: name.to_string(),
        source: source.to_string(),
        active: name.eq_ignore_ascii_case(active_name),
        defined,
        available,
        missing,
        healthy,
        roles,
    }
}

#[cfg(windows)]
fn read_schemes(
    root: winreg::HKEY,
    path: &str,
    source: &str,
    active: &str,
    into: &mut Vec<Scheme>,
) {
    use winreg::RegKey;
    use winreg::enums::KEY_READ;
    use winreg::types::FromRegValue;

    let Ok(key) = RegKey::predef(root).open_subkey_with_flags(path, KEY_READ) else {
        return;
    };
    for (name, value) in key.enum_values().flatten() {
        if name.trim().is_empty() {
            continue;
        }
        // winreg decodes REG_EXPAND_SZ without expanding it, which is what is
        // wanted: the stored form is what gets written back.
        let Ok(raw) = String::from_reg_value(&value) else {
            continue;
        };
        if raw.trim().is_empty() {
            continue;
        }
        // A user scheme with the same name as a Windows one wins: it is the
        // one whose paths the machine will actually use.
        if let Some(slot) = into.iter_mut().find(|s| s.name.eq_ignore_ascii_case(&name)) {
            *slot = to_scheme(&name, &raw, source, active);
        } else {
            into.push(to_scheme(&name, &raw, source, active));
        }
    }
}

/// The name Windows records for the configuration in use.
#[cfg(windows)]
fn active_scheme_name() -> String {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(CURSOR_KEY, KEY_READ)
        .and_then(|k| k.get_value::<String, _>(""))
        .unwrap_or_default()
}

/* ------------------------------------------------------------- snapshots */

fn snapshot_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = crate::settings::config_dir(app)
        .ok_or("no configuration folder")?
        .join("cursors");
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    Ok(dir)
}

fn snapshot_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("cursors-") && n.ends_with(".json"))
        })
        .collect();
    // The name carries a sortable timestamp, so this is newest last without
    // asking the filesystem for modification times it may round.
    files.sort();
    files
}

/// Read the live configuration, exactly as stored.
#[cfg(windows)]
fn capture() -> Result<Snapshot, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(CURSOR_KEY, KEY_READ)
        .map_err(|e| format!("reading the current cursors: {e}"))?;

    let mut values = BTreeMap::new();
    for (name, _, _) in ROLES {
        values.insert(
            name.to_string(),
            key.get_value::<String, _>(name).unwrap_or_default(),
        );
    }
    Ok(Snapshot {
        scheme: key.get_value::<String, _>("").unwrap_or_default(),
        values,
        source: key.get_value::<u32, _>("Scheme Source").unwrap_or(1),
        at: crate::appinfo::clock_time(),
    })
}

#[cfg(windows)]
fn save_snapshot(app: &tauri::AppHandle, snap: &Snapshot) -> Result<PathBuf, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    let _ = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(CURSOR_KEY, KEY_READ);

    let dir = snapshot_dir(app)?;
    // Counting up rather than stamping the clock: the file name has to sort in
    // the order the snapshots were taken, and two in the same second must not
    // collide.
    let next = snapshot_files(&dir)
        .last()
        .and_then(|p| p.file_stem().and_then(|s| s.to_str()).map(String::from))
        .and_then(|s| s.trim_start_matches("cursors-").parse::<u64>().ok())
        .unwrap_or(0)
        + 1;
    let path = dir.join(format!("cursors-{next:08}.json"));
    let text = serde_json::to_string_pretty(snap).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("writing {}: {e}", path.display()))?;

    // Keep the folder from growing without limit. Only ever the oldest, and
    // only ever files this app wrote.
    let files = snapshot_files(&dir);
    if files.len() > KEEP_SNAPSHOTS {
        for old in &files[..files.len() - KEEP_SNAPSHOTS] {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(path)
}

/* ------------------------------------------------------------- activating */

/// Write seventeen paths and a scheme name into the live key.
#[cfg(windows)]
fn write_values(scheme: &str, paths: &[String], source: u32) -> Result<(), String> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE, REG_EXPAND_SZ};
    use winreg::{RegKey, RegValue};

    let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey_with_flags(CURSOR_KEY, KEY_SET_VALUE)
        .map_err(|e| format!("opening the cursor settings: {e}"))?;

    for (i, (name, _, _)) in ROLES.iter().enumerate() {
        let value = paths.get(i).cloned().unwrap_or_default();
        // REG_EXPAND_SZ, because Windows' own schemes are written with
        // %SystemRoot% in them and storing the expanded form would break the
        // moment the profile moved.
        let mut bytes: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
        bytes.extend_from_slice(&[0, 0]);
        key.set_raw_value(
            name,
            &RegValue {
                bytes,
                vtype: REG_EXPAND_SZ,
            },
        )
        .map_err(|e| format!("writing {name}: {e}"))?;
    }

    key.set_value("", &scheme.to_string())
        .map_err(|e| format!("writing the scheme name: {e}"))?;
    key.set_value("Scheme Source", &source)
        .map_err(|e| format!("writing the scheme source: {e}"))?;
    Ok(())
}

/// Ask Windows to pick up the values just written.
#[cfg(windows)]
fn reload() -> Result<(), String> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_SETCURSORS, SPIF_SENDCHANGE, SystemParametersInfoW,
    };
    unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, None, SPIF_SENDCHANGE) }
        .map_err(|e| format!("Windows did not reload the cursors: {e}"))
}

#[cfg(windows)]
fn apply_snapshot(snap: &Snapshot) -> Result<(), String> {
    let paths: Vec<String> = ROLES
        .iter()
        .map(|(name, _, _)| snap.values.get(*name).cloned().unwrap_or_default())
        .collect();
    write_values(&snap.scheme, &paths, snap.source)
}

/* ---------------------------------------------------------------- drawing */

/// Render a cursor file to a PNG data URI.
///
/// A `.cur` is a Win32 resource and a `.ani` is a container of them; neither is
/// something a browser will draw. Windows loads and draws both, so the picture
/// on the page is the picture the pointer will actually be.
///
/// Transparency is recovered by drawing the same cursor twice, on black and on
/// white. Compositing gives `black = c·a` and `white = c·a + 255(1−a)`, so the
/// difference is `255(1−a)` and both the alpha and the un-premultiplied colour
/// fall out of it. Reading the alpha channel of the bitmap directly does not
/// work: the old 1-bit cursors have no alpha to read, and every pixel of them
/// would come back fully transparent.
#[cfg(windows)]
fn render(path: &str, size: i32) -> Result<Vec<u8>, String> {
    let rgba = render_rgba(path, size)?;
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, size as u32, size as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("encoding the preview: {e}"))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| format!("encoding the preview: {e}"))?;
    }
    Ok(png)
}

/// Draw the cursor and hand back straight (un-premultiplied) RGBA.
#[cfg(windows)]
fn render_rgba(path: &str, size: i32) -> Result<Vec<u8>, String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, GetDC, HBITMAP, HGDIOBJ, ReleaseDC, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DI_NORMAL, DestroyCursor, DrawIconEx, HICON, IMAGE_CURSOR, LR_LOADFROMFILE, LoadImageW,
    };
    use windows::core::HSTRING;

    if !Path::new(path).is_file() {
        return Err(format!("{path} is not there"));
    }
    let px = (size * size) as usize;

    unsafe {
        let handle = LoadImageW(
            None,
            &HSTRING::from(path),
            IMAGE_CURSOR,
            size,
            size,
            LR_LOADFROMFILE,
        )
        .map_err(|e| format!("Windows could not load {}: {e}", file_name(path)))?;
        if handle.is_invalid() {
            return Err(format!("Windows could not load {}", file_name(path)));
        }
        let cursor = HICON(handle.0);

        let screen = GetDC(Some(HWND(std::ptr::null_mut())));
        let dc = CreateCompatibleDC(Some(screen));
        ReleaseDC(Some(HWND(std::ptr::null_mut())), screen);
        if dc.is_invalid() {
            let _ = DestroyCursor(windows::Win32::UI::WindowsAndMessaging::HCURSOR(handle.0));
            return Err("no device context to draw into".into());
        }

        // Negative height for a top-down bitmap, so the rows come out in the
        // order a PNG wants them rather than upside down.
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        // Draw once on each background. Two passes, one bitmap apiece.
        let mut passes: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
        for (pass, fill) in [(0usize, 0x00u8), (1usize, 0xFFu8)] {
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap: HBITMAP =
                match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(b) if !b.is_invalid() && !bits.is_null() => b,
                    _ => {
                        let _ = DeleteDC(dc);
                        let _ =
                            DestroyCursor(windows::Win32::UI::WindowsAndMessaging::HCURSOR(handle.0));
                        return Err("could not make a bitmap to draw into".into());
                    }
                };
            let previous = SelectObject(dc, HGDIOBJ(bitmap.0));

            let buffer = std::slice::from_raw_parts_mut(bits as *mut u8, px * 4);
            // Opaque, so alpha blending has something to blend against.
            for chunk in buffer.chunks_exact_mut(4) {
                chunk[0] = fill;
                chunk[1] = fill;
                chunk[2] = fill;
                chunk[3] = 0xFF;
            }

            let drawn = DrawIconEx(dc, 0, 0, cursor, size, size, 0, None, DI_NORMAL).is_ok();
            passes[pass] = buffer.to_vec();

            SelectObject(dc, previous);
            let _ = DeleteObject(HGDIOBJ(bitmap.0));

            if !drawn {
                let _ = DeleteDC(dc);
                let _ = DestroyCursor(windows::Win32::UI::WindowsAndMessaging::HCURSOR(handle.0));
                return Err(format!("Windows could not draw {}", file_name(path)));
            }
        }

        let _ = DeleteDC(dc);
        let _ = DestroyCursor(windows::Win32::UI::WindowsAndMessaging::HCURSOR(handle.0));

        // GDI hands back BGRA; PNG wants RGBA.
        let (black, white) = (&passes[0], &passes[1]);
        let mut rgba = vec![0u8; px * 4];
        for i in 0..px {
            let (b, w) = (&black[i * 4..i * 4 + 3], &white[i * 4..i * 4 + 3]);
            // Averaged across the channels: on a pixel the cursor did not
            // touch the three differences are identical, and on one it did they
            // agree closely enough that the mean is steadier than any single
            // channel.
            let diff = (0..3).map(|c| w[c].saturating_sub(b[c]) as u32).sum::<u32>() / 3;
            let alpha = 255u32.saturating_sub(diff);
            let out = &mut rgba[i * 4..i * 4 + 4];
            if alpha == 0 {
                out.fill(0);
                continue;
            }
            // Un-premultiply: what was drawn on black is the colour times its
            // own alpha.
            for c in 0..3 {
                let straight = (b[2 - c] as u32 * 255 / alpha).min(255);
                out[c] = straight as u8;
            }
            out[3] = alpha as u8;
        }

        Ok(rgba)
    }
}

/* -------------------------------------------------------------- commands */

/// Every scheme this machine has, and which one is in use.
#[tauri::command]
#[cfg(windows)]
pub fn cursor_schemes(app: tauri::AppHandle) -> Result<Library, String> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let active = active_scheme_name();
    let mut schemes = Vec::new();
    read_schemes(
        HKEY_LOCAL_MACHINE,
        MACHINE_SCHEMES,
        "windows",
        &active,
        &mut schemes,
    );
    read_schemes(
        HKEY_CURRENT_USER,
        USER_SCHEMES,
        "user",
        &active,
        &mut schemes,
    );

    // Active first, then the packs somebody chose to install, then Windows'
    // own, each alphabetically. The one in use is the one being looked for.
    schemes.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then_with(|| a.source.cmp(&b.source))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let dir = snapshot_dir(&app).unwrap_or_default();
    Ok(Library {
        active,
        schemes,
        snapshots: snapshot_files(&dir).len(),
        snapshot_dir: dir.to_string_lossy().to_string(),
    })
}

/// Switch to a scheme, having first written down what is there now.
///
/// A failure puts the old values back before returning, so a rejected change
/// never leaves the pointer in a state nobody asked for.
#[tauri::command]
#[cfg(windows)]
pub fn cursor_activate(app: tauri::AppHandle, name: String) -> Result<String, String> {
    let library = cursor_schemes(app.clone())?;
    let scheme = library
        .schemes
        .iter()
        .find(|s| s.name == name)
        .ok_or_else(|| format!("{name} is not installed on this machine"))?;

    if !scheme.healthy {
        return Err(if scheme.missing.is_empty() {
            format!("{name} does not name a pointer to use.")
        } else {
            format!(
                "{name} is missing {} of its cursor files ({}). Applying it would leave a mixture of packs.",
                scheme.missing.len(),
                scheme.missing.join(", ")
            )
        });
    }

    let before = capture()?;
    let saved = save_snapshot(&app, &before)?;

    // The stored, unexpanded paths are what gets written; the expanded ones
    // were only ever for checking the files were there.
    let raw = raw_scheme_paths(&name)?;

    if let Err(e) = write_values(&name, &raw, 1).and_then(|()| reload()) {
        let _ = apply_snapshot(&before).and_then(|()| reload());
        return Err(format!(
            "Windows would not take that cursor scheme, so the previous one was put back. {e}"
        ));
    }

    app.state::<crate::appinfo::AppInfo>()
        .record("cursors", format!("Cursor scheme set to {name}"));
    Ok(format!(
        "{name} is now the pointer. The previous settings were saved to {}.",
        saved
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default()
    ))
}

/// The paths a scheme stores, unexpanded, straight out of the registry.
#[cfg(windows)]
fn raw_scheme_paths(name: &str) -> Result<Vec<String>, String> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

    for (root, path) in [
        (HKEY_CURRENT_USER, USER_SCHEMES),
        (HKEY_LOCAL_MACHINE, MACHINE_SCHEMES),
    ] {
        let Ok(key) = RegKey::predef(root).open_subkey_with_flags(path, KEY_READ) else {
            continue;
        };
        if let Ok(raw) = key.get_value::<String, _>(name) {
            return Ok(split_scheme(&raw));
        }
    }
    Err(format!("{name} disappeared from the registry while reading it"))
}

/// Put Windows' own cursors back.
#[tauri::command]
#[cfg(windows)]
pub fn cursor_reset(app: tauri::AppHandle) -> Result<String, String> {
    cursor_activate(app, WINDOWS_DEFAULT.to_string()).map_err(|e| {
        if e.contains("is not installed") {
            format!("This machine has no {WINDOWS_DEFAULT} scheme to go back to.")
        } else {
            e
        }
    })
}

/// Undo the last change, from the snapshot taken before it.
#[tauri::command]
#[cfg(windows)]
pub fn cursor_restore(app: tauri::AppHandle) -> Result<String, String> {
    let dir = snapshot_dir(&app)?;
    let files = snapshot_files(&dir);
    let newest = files
        .last()
        .ok_or("Nothing has been changed yet, so there is nothing to undo.")?;

    let text = std::fs::read_to_string(newest)
        .map_err(|e| format!("reading {}: {e}", newest.display()))?;
    let snap: Snapshot =
        serde_json::from_str(&text).map_err(|e| format!("that snapshot is unreadable: {e}"))?;

    apply_snapshot(&snap).and_then(|()| reload())?;

    // Used up: leaving it would make a second undo put back what the first one
    // just undid, which is not what anybody means by undo.
    let _ = std::fs::remove_file(newest);

    let what = if snap.scheme.is_empty() {
        "the cursors from before".to_string()
    } else {
        snap.scheme.clone()
    };
    app.state::<crate::appinfo::AppInfo>()
        .record("cursors", format!("Cursors restored to {what}"));
    Ok(format!("Put back {what}, as saved at {}.", snap.at))
}

/// A cursor file, drawn, as a PNG data URI the page can put in an `img`.
#[tauri::command]
#[cfg(windows)]
pub async fn cursor_preview(path: String, size: Option<i32>) -> Result<String, String> {
    // Drawing seventeen of these is seventeen file reads and seventeen GDI
    // round trips, which is not work for the thread painting the window.
    let size = size.unwrap_or(64).clamp(16, 128);
    let png = tauri::async_runtime::spawn_blocking(move || render(&path, size))
        .await
        .map_err(|e| format!("the preview did not finish: {e}"))??;

    use base64::Engine;
    Ok(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    ))
}

/* ---------------------------------------------------- everywhere else --- */
//
// The whole feature is registry and GDI. Off Windows the commands exist so the
// page can be built, and say so rather than being missing.

#[tauri::command]
#[cfg(not(windows))]
pub fn cursor_schemes(_app: tauri::AppHandle) -> Result<Library, String> {
    Err("Cursor schemes are a Windows feature.".into())
}

#[tauri::command]
#[cfg(not(windows))]
pub fn cursor_activate(_app: tauri::AppHandle, _name: String) -> Result<String, String> {
    Err("Cursor schemes are a Windows feature.".into())
}

#[tauri::command]
#[cfg(not(windows))]
pub fn cursor_reset(_app: tauri::AppHandle) -> Result<String, String> {
    Err("Cursor schemes are a Windows feature.".into())
}

#[tauri::command]
#[cfg(not(windows))]
pub fn cursor_restore(_app: tauri::AppHandle) -> Result<String, String> {
    Err("Cursor schemes are a Windows feature.".into())
}

#[tauri::command]
#[cfg(not(windows))]
pub async fn cursor_preview(_path: String, _size: Option<i32>) -> Result<String, String> {
    Err("Cursor schemes are a Windows feature.".into())
}

#[cfg(test)]
mod tests {
    use super::{ROLES, expand, split_scheme, to_scheme};

    #[test]
    fn a_scheme_string_fills_every_role_it_can() {
        let paths = split_scheme(r"a.cur,b.cur,c.cur");
        assert_eq!(paths.len(), ROLES.len());
        assert_eq!(paths[0], "a.cur");
        assert_eq!(paths[2], "c.cur");
        // The roles a scheme says nothing about are left to Windows, not
        // blanked out with something wrong.
        assert!(paths[16].is_empty());
    }

    #[test]
    fn quotes_and_padding_come_off_the_paths() {
        let paths = split_scheme("\" a.cur \" , \"b.cur\"");
        assert_eq!(paths[0], "a.cur");
        assert_eq!(paths[1], "b.cur");
    }

    #[test]
    fn a_scheme_longer_than_the_roles_is_cut_rather_than_overflowing() {
        let paths = split_scheme(&vec!["x.cur"; 40].join(","));
        assert_eq!(paths.len(), ROLES.len());
    }

    #[test]
    fn an_unknown_variable_is_left_visible_rather_than_dropped() {
        // Dropping it would turn a bad path into a plausible one, and a
        // plausible one might exist.
        let out = expand(r"%NO_SUCH_VARIABLE_HERE%\arrow.cur");
        assert!(out.starts_with("%NO_SUCH_VARIABLE_HERE%"));
    }

    #[test]
    fn a_path_with_no_variables_is_returned_as_it_is() {
        assert_eq!(expand(r"  C:\cursors\arrow.cur  "), r"C:\cursors\arrow.cur");
        assert_eq!(expand("\"C:\\a.cur\""), r"C:\a.cur");
    }

    #[test]
    fn a_lone_percent_is_a_character_not_a_variable() {
        assert_eq!(expand(r"C:\50%\a.cur"), r"C:\50%\a.cur");
    }

    #[test]
    fn a_scheme_whose_files_are_absent_is_not_offered_as_healthy() {
        let s = to_scheme(
            "Ghost",
            r"C:\definitely\not\here\arrow.cur",
            "user",
            "Windows Aero",
        );
        assert!(!s.healthy);
        assert_eq!(s.defined, 1);
        assert_eq!(s.available, 0);
        assert_eq!(s.missing, vec!["arrow.cur"]);
        assert!(!s.active);
    }

    #[test]
    fn a_scheme_defining_nothing_is_not_healthy_either() {
        let s = to_scheme("Empty", ",,,", "user", "");
        assert!(!s.healthy);
        assert_eq!(s.defined, 0);
        assert_eq!(s.roles.len(), ROLES.len());
    }

    #[test]
    fn the_active_scheme_is_matched_regardless_of_case() {
        let s = to_scheme("Windows Aero", "a.cur", "windows", "WINDOWS AERO");
        assert!(s.active);
    }

    /* ------------------------------------------------------------ drawing --
     *
     * The alpha in a preview is recovered from two passes rather than read out
     * of the bitmap, because the old 1-bit cursors have no alpha to read. That
     * is easy to get subtly wrong and impossible to notice from the code, so
     * these draw a cursor Windows itself ships and check the result is a
     * picture: partly solid, partly see-through, and not one flat colour.
     */

    #[cfg(windows)]
    fn a_windows_cursor() -> Option<String> {
        let root = std::env::var("SystemRoot").ok()?;
        [
            "aero_arrow.cur",
            "arrow_r.cur",
            "aero_busy.ani",
            "aero_link.cur",
        ]
        .iter()
        .map(|f| format!(r"{root}\Cursors\{f}"))
        .find(|p| std::path::Path::new(p).is_file())
    }

    #[cfg(windows)]
    #[test]
    fn a_drawn_cursor_is_a_picture_and_not_a_blank_square() {
        let Some(path) = a_windows_cursor() else {
            // A machine without the stock cursors is not a failing build.
            eprintln!("no stock Windows cursor to draw; skipping");
            return;
        };
        let size = 64;
        let rgba = super::render_rgba(&path, size).expect("Windows draws its own cursor");
        assert_eq!(rgba.len(), (size * size) as usize * 4);

        let alphas: Vec<u8> = rgba.chunks_exact(4).map(|p| p[3]).collect();
        let opaque = alphas.iter().filter(|&&a| a > 200).count();
        let clear = alphas.iter().filter(|&&a| a < 40).count();

        // A pointer covers a corner of its box: solid where it is drawn, empty
        // everywhere else. Neither count being zero is the whole point — all
        // clear would be the bug this two-pass business exists to avoid, and
        // all opaque would mean the transparency was never recovered.
        assert!(opaque > 100, "the cursor drew almost nothing ({opaque} solid pixels)");
        assert!(clear > 500, "nothing came out transparent ({clear} clear pixels)");

        // And it must not be a single flat colour, which is what a failed draw
        // that still fills the buffer would look like.
        let lit: Vec<[u8; 3]> = rgba
            .chunks_exact(4)
            .filter(|p| p[3] > 200)
            .map(|p| [p[0], p[1], p[2]])
            .collect();
        assert!(
            lit.iter().any(|c| c != &lit[0]),
            "every solid pixel is the same colour, so nothing was really drawn"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_file_that_is_not_a_cursor_is_refused_rather_than_drawn_as_noise() {
        let junk = std::env::temp_dir().join("multiout-not-a-cursor.bin");
        std::fs::write(&junk, b"this is not a cursor").unwrap();
        let out = super::render_rgba(&junk.to_string_lossy(), 32);
        let _ = std::fs::remove_file(&junk);
        assert!(out.is_err(), "junk should not load as a cursor");
    }

    #[cfg(windows)]
    #[test]
    fn a_missing_file_says_so_before_it_reaches_windows() {
        assert!(super::render_rgba(r"C:\no\such\cursor.cur", 32).is_err());
    }

    /// Diagnostic, not a check: prints what this machine's registry actually
    /// says, for when the page and the registry disagree.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn dump_what_the_registry_says() {
        eprintln!("active name = {:?}", super::active_scheme_name());
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
        let key = RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(super::CURSOR_KEY, KEY_READ)
            .unwrap();
        for (name, value) in key.enum_values().flatten() {
            eprintln!("  value {name:?} type {:?}", value.vtype);
        }
        eprintln!("default via get_value = {:?}", key.get_value::<String, _>(""));
    }

    /// Not a test of behaviour: it writes the rendered cursor out so a human
    /// can look at it. Ignored by default; run with
    /// `cargo test -p audio-multiout-gui --lib -- --ignored draw_a_cursor`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn draw_a_cursor_to_look_at() {
        let path = a_windows_cursor().expect("a stock cursor");
        let png = super::render(&path, 64).expect("renders");
        let out = std::env::var("CURSOR_PREVIEW_OUT")
            .unwrap_or_else(|_| "cursor-preview.png".to_string());
        std::fs::write(&out, png).unwrap();
        eprintln!("wrote {out} from {path}");
    }
}
