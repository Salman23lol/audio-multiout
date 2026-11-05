//! Getting the app onto a machine, and off it again.
//!
//! The program is a single portable executable: nothing is registered with
//! Windows just by running it. That keeps first launch harmless, but it also
//! means the conveniences people expect from an installed app — a Start menu
//! entry, launching at login, a settings folder — only exist once something
//! creates them. This module is that something, and the uninstall half is its
//! exact inverse: every item it can create, it can remove.
//!
//! Each item is reported as a `Check` the UI renders as one row, so the setup
//! screen describes the real machine state rather than claiming steps it never
//! verified.

use std::path::{Path, PathBuf};

use multiout_autostart as autostart;
use serde::Serialize;
use tauri::Manager;

/// Shown in the Start menu, on the desktop, and in the uninstall list.
const APP_NAME: &str = "Audio Chill";

/// One row on the setup screen.
#[derive(Serialize)]
pub struct Check {
    /// Matches the `step` accepted by `setup_apply`.
    id: String,
    label: String,
    /// The current state, in words: a path, a count, a reason it is missing.
    detail: String,
    /// `done`, `missing`, or `info` for rows that are facts, not tasks.
    state: String,
    /// Whether `setup_apply` can switch this row on and off.
    actionable: bool,
    /// Whether a fresh install should turn it on. Drives "Run all steps".
    recommended: bool,
}

impl Check {
    fn new(id: &str, label: &str, done: bool, detail: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: detail.into(),
            state: if done {
                "done".into()
            } else {
                "missing".into()
            },
            actionable: true,
            recommended: true,
        }
    }

    /// A row that reports something rather than offering to change it.
    fn info(id: &str, label: &str, ok: bool, detail: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            detail: detail.into(),
            state: if ok { "info".into() } else { "missing".into() },
            actionable: false,
            recommended: false,
        }
    }

    fn optional(mut self) -> Self {
        self.recommended = false;
        self
    }
}

/// An entry Windows itself knows how to uninstall, present only when the app
/// arrived through the MSI or NSIS bundle rather than as a loose executable.
#[derive(Serialize)]
pub struct UninstallEntry {
    display_name: String,
    /// The command line Windows records for removing it.
    command: String,
}

#[derive(Serialize)]
pub struct SetupStatus {
    version: String,
    /// Full path of the running executable.
    exe: String,
    /// `installed` when Windows has an uninstall entry for it, else `portable`.
    install_kind: String,
    config_dir: String,
    checks: Vec<Check>,
    uninstaller: Option<UninstallEntry>,
    /// True once every recommended step is done.
    ready: bool,
}

/// Outcome of one setup or uninstall step, so a partial failure shows up on
/// the row it belongs to instead of collapsing the run into one error.
#[derive(Serialize)]
pub struct StepResult {
    step: String,
    ok: bool,
    detail: String,
}

/* ------------------------------------------------------------------ paths */

fn exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("finding this program: {e}"))
}

fn config_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    crate::settings::config_dir(app)
}

/// `%APPDATA%\Microsoft\Windows\Start Menu\Programs`. Per user, so writing
/// there needs no elevation — the same reason autostart uses HKCU.
fn start_menu_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs"),
    )
}

fn desktop_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    // Tauri knows the real folder even when it has been redirected to OneDrive;
    // the environment variable is only a fallback.
    app.path().desktop_dir().ok().or_else(|| {
        let home = std::env::var_os("USERPROFILE")?;
        Some(PathBuf::from(home).join("Desktop"))
    })
}

fn shortcut_in(dir: Option<PathBuf>) -> Option<PathBuf> {
    Some(dir?.join(format!("{APP_NAME}.lnk")))
}

/* -------------------------------------------------------------- shortcuts */

/// Write a `.lnk` pointing at this executable.
///
/// A shortcut file is a COM object, not a text format, so this goes through
/// `IShellLink` rather than writing bytes. Nothing else in the app uses COM,
/// hence the local initialise — it is reference counted per thread and cheap
/// to repeat.
#[cfg(windows)]
fn write_shortcut(link: &Path, target: &Path, description: &str) -> Result<(), String> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface};

    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    }

    unsafe {
        // Already-initialised is a success code here, not a failure.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("creating the shortcut object: {e}"))?;
        shell_link
            .SetPath(&HSTRING::from(target))
            .map_err(|e| format!("setting the shortcut target: {e}"))?;
        if let Some(dir) = target.parent() {
            let _ = shell_link.SetWorkingDirectory(&HSTRING::from(dir));
        }
        let _ = shell_link.SetDescription(&HSTRING::from(description));
        let _ = shell_link.SetIconLocation(&HSTRING::from(target), 0);

        let file: IPersistFile = shell_link
            .cast()
            .map_err(|e| format!("preparing the shortcut for saving: {e}"))?;
        file.Save(&HSTRING::from(link), true)
            .map_err(|e| format!("writing {}: {e}", link.display()))
    }
}

#[cfg(not(windows))]
fn write_shortcut(_link: &Path, _target: &Path, _description: &str) -> Result<(), String> {
    Err("shortcuts are a Windows feature".into())
}

fn remove_file_if_present(p: &Path) -> Result<(), String> {
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("removing {}: {e}", p.display())),
    }
}

/* ------------------------------------------------------- uninstall lookup */

/// Look for an entry in either uninstall list. A copied executable has none;
/// one installed from the bundle does, and then Windows owns the removal.
#[cfg(windows)]
fn windows_uninstaller() -> Option<UninstallEntry> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};

    const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Ok(list) = RegKey::predef(root).open_subkey_with_flags(UNINSTALL, KEY_READ) else {
            continue;
        };
        for name in list.enum_keys().flatten() {
            let Ok(entry) = list.open_subkey_with_flags(&name, KEY_READ) else {
                continue;
            };
            let display: String = entry.get_value("DisplayName").unwrap_or_default();
            if !display.contains(APP_NAME) {
                continue;
            }
            let command: String = entry
                .get_value("QuietUninstallString")
                .or_else(|_| entry.get_value("UninstallString"))
                .unwrap_or_default();
            if command.is_empty() {
                continue;
            }
            return Some(UninstallEntry {
                display_name: display,
                command,
            });
        }
    }
    None
}

#[cfg(not(windows))]
fn windows_uninstaller() -> Option<UninstallEntry> {
    None
}

/* ---------------------------------------------------------------- status */

/// Describe what is and is not set up on this machine.
#[tauri::command]
pub fn setup_status(app: tauri::AppHandle) -> SetupStatus {
    let exe = exe_path().unwrap_or_default();
    let cfg = config_dir(&app);
    let cfg_exists = cfg.as_ref().is_some_and(|d| d.exists());
    let start_menu = shortcut_in(start_menu_dir());
    let desktop = shortcut_in(desktop_dir(&app));
    let uninstaller = windows_uninstaller();
    let autostart_on = autostart::is_enabled();

    let devices = multiout_engine::devices::output_devices();
    let (device_count, device_detail) = match &devices {
        Ok(list) => (
            list.len(),
            match list.iter().find(|d| d.is_default) {
                Some(d) => format!("{} found · default is {}", list.len(), d.name),
                None => format!("{} found · no default endpoint", list.len()),
            },
        ),
        Err(e) => (0, format!("could not read the device list: {e:#}")),
    };

    let keys_running = app.state::<crate::addons::Addons>().is_running("keyboard");

    let checks = vec![
        Check::new(
            "config_dir",
            "Settings folder",
            cfg_exists,
            match &cfg {
                Some(d) if cfg_exists => d.display().to_string(),
                Some(d) => format!("will be created at {}", d.display()),
                None => "no configuration folder is available".into(),
            },
        ),
        Check::new(
            "autostart",
            "Start with Windows",
            autostart_on,
            if autostart_on {
                "registered under the current user"
            } else {
                "not registered — the app only runs when you open it"
            },
        ),
        Check::new(
            "start_menu",
            "Start menu entry",
            start_menu.as_ref().is_some_and(|p| p.exists()),
            match &start_menu {
                Some(p) if p.exists() => p.display().to_string(),
                Some(_) => "not created".into(),
                None => "no Start menu folder found".into(),
            },
        ),
        Check::new(
            "desktop",
            "Desktop shortcut",
            desktop.as_ref().is_some_and(|p| p.exists()),
            match &desktop {
                Some(p) if p.exists() => p.display().to_string(),
                Some(_) => "not created".into(),
                None => "no desktop folder found".into(),
            },
        )
        .optional(),
        Check::info("devices", "Audio outputs", device_count > 0, device_detail),
        Check::info(
            "keys",
            "Keyboard hook",
            true,
            if keys_running {
                "installed and receiving key events"
            } else {
                "not installed — the mapper is switched off"
            },
        ),
    ];

    let ready = checks.iter().all(|c| !c.recommended || c.state == "done") && device_count > 0;

    SetupStatus {
        version: env!("CARGO_PKG_VERSION").to_string(),
        exe: exe.display().to_string(),
        install_kind: if uninstaller.is_some() {
            "installed".into()
        } else {
            "portable".into()
        },
        config_dir: cfg.map(|d| d.display().to_string()).unwrap_or_default(),
        checks,
        uninstaller,
        ready,
    }
}

/* ----------------------------------------------------------------- apply */

/// Turn one setup step on or off. Returns the refreshed status, so the screen
/// redraws from the machine rather than from what it hoped happened.
#[tauri::command]
pub fn setup_apply(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    step: String,
    enable: bool,
) -> Result<SetupStatus, String> {
    let exe = exe_path()?;

    match step.as_str() {
        "config_dir" => {
            // Deleting it is the Uninstall page's job: there the consequence
            // is stated and confirmed, rather than hidden behind a row button.
            if !enable {
                return Err("the settings folder is removed from the Uninstall page".into());
            }
            let dir = config_dir(&app).ok_or("no configuration folder is available")?;
            std::fs::create_dir_all(&dir)
                .map_err(|e| format!("creating {}: {e}", dir.display()))?;
            // Write the current settings, so the folder holds something
            // readable rather than being an empty directory.
            let s = state.settings.lock().unwrap().clone();
            crate::settings::save(&app, &s)?;
        }
        "autostart" => {
            let mut s = state.settings.lock().unwrap();
            // The recorded command line depends on the tray preference, so
            // pass it through rather than re-deriving it here.
            autostart::apply(enable, s.start_hidden)
                .map_err(|e| format!("could not update Windows startup: {e}"))?;
            s.start_with_windows = enable;
            crate::settings::save(&app, &s)?;
        }
        "start_menu" | "desktop" => {
            let link = if step == "start_menu" {
                shortcut_in(start_menu_dir()).ok_or("no Start menu folder found")?
            } else {
                shortcut_in(desktop_dir(&app)).ok_or("no desktop folder found")?
            };
            if enable {
                write_shortcut(
                    &link,
                    &exe,
                    "Mirror Windows audio to several outputs at once",
                )?;
            } else {
                remove_file_if_present(&link)?;
            }
        }
        other => return Err(format!("unknown setup step: {other}")),
    }

    app.state::<crate::appinfo::AppInfo>().record(
        "app",
        format!(
            "Setup: {step} {}",
            if enable { "enabled" } else { "removed" }
        ),
    );
    Ok(setup_status(app))
}

/// Show a folder — or a file inside its folder — in Explorer, for the "where
/// did that go?" link next to each path.
#[tauri::command]
pub fn reveal_path(path: String) -> Result<(), String> {
    let p = PathBuf::from(&path);
    if !p.exists() {
        return Err(format!("{path} does not exist"));
    }
    let mut cmd = std::process::Command::new("explorer");
    if p.is_dir() {
        cmd.arg(&p);
    } else {
        cmd.arg("/select,").arg(&p);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::update::CREATE_NO_WINDOW);
    }
    // Explorer returns a non-zero exit code even when it succeeds, so only
    // failing to launch it at all counts as an error.
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("opening Explorer: {e}"))
}

/* ------------------------------------------------------------- uninstall */

/// Undo what setup created. Each part is optional and reported separately: a
/// locked shortcut file must not stop the settings from being removed.
///
/// The executable itself is left alone. A running program cannot delete its
/// own file on Windows, and guessing which folder is "the app's" would risk
/// taking a directory the user put other things in.
#[tauri::command]
pub fn uninstall(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    startup: bool,
    shortcuts: bool,
    config: bool,
) -> Vec<StepResult> {
    let mut out = Vec::new();

    if startup {
        let detail = match autostart::apply(false, false) {
            Ok(()) => "Windows startup entry removed".to_string(),
            Err(e) => e,
        };
        let ok = !autostart::is_enabled();
        if ok {
            let mut s = state.settings.lock().unwrap();
            s.start_with_windows = false;
            let _ = crate::settings::save(&app, &s);
        }
        out.push(StepResult {
            step: "startup".into(),
            ok,
            detail,
        });
    }

    if shortcuts {
        let mut errors = Vec::new();
        let mut removed = 0;
        for link in [
            shortcut_in(start_menu_dir()),
            shortcut_in(desktop_dir(&app)),
        ]
        .into_iter()
        .flatten()
        {
            if !link.exists() {
                continue;
            }
            match remove_file_if_present(&link) {
                Ok(()) => removed += 1,
                Err(e) => errors.push(e),
            }
        }
        out.push(StepResult {
            step: "shortcuts".into(),
            ok: errors.is_empty(),
            detail: if errors.is_empty() {
                format!("{removed} shortcut(s) removed")
            } else {
                errors.join("; ")
            },
        });
    }

    if config {
        // Stop first: the audio engine and the keyboard hook both write their
        // state back, which would recreate the files being deleted here.
        *state.engine.lock().unwrap() = None;
        app.state::<crate::addons::Addons>().stop_all();

        let mut errors = Vec::new();
        match config_dir(&app) {
            None => errors.push("no configuration folder is available".to_string()),
            Some(dir) => {
                let _ = std::fs::remove_dir_all(dir.join("addons"));
                for name in ["settings.json", "keys.json", "keys-log.txt", "mictools.json"] {
                    if let Err(e) = remove_file_if_present(&dir.join(name)) {
                        errors.push(e);
                    }
                }
                // Only if it is now empty: anything else in there was not ours
                // to delete.
                let _ = std::fs::remove_dir(&dir);
                if errors.is_empty() {
                    // Back to defaults in memory too, so the running app stops
                    // showing settings that no longer exist on disk.
                    *state.settings.lock().unwrap() = crate::settings::Settings::default();
                }
            }
        }
        out.push(StepResult {
            step: "config".into(),
            ok: errors.is_empty(),
            detail: if errors.is_empty() {
                "settings, profiles and log removed".into()
            } else {
                errors.join("; ")
            },
        });
    }

    app.state::<crate::appinfo::AppInfo>()
        .record("app", "Uninstall steps completed");
    out
}

/// Hand over to the installer own uninstaller and quit, so it can remove the
/// program files this process is holding open.
#[tauri::command]
pub fn run_windows_uninstaller(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
) -> Result<(), String> {
    let entry = windows_uninstaller().ok_or("Windows has no uninstall entry for this app")?;

    // Silent: the app already asked "are you sure" in its own window, so the
    // uninstaller runs without a wizard. Add-ons and the app's settings go
    // with it (removed by the app first, see the page).
    #[cfg(windows)]
    let spawned = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .raw_arg(format!("/C {} /S", entry.command))
            .creation_flags(crate::update::CREATE_NO_WINDOW)
            .spawn()
    };
    #[cfg(not(windows))]
    let spawned = std::process::Command::new("sh")
        .arg("-c")
        .arg(&entry.command)
        .spawn();

    spawned.map_err(|e| format!("starting the uninstaller: {e}"))?;

    // Release the devices and the hook before the files go away.
    *state.engine.lock().unwrap() = None;
    app.state::<crate::addons::Addons>().stop_all();
    app.exit(0);
    Ok(())
}
