//! Registering a Windows program to launch at login.
//!
//! This is a `Run` registry value rather than a scheduled task or a Startup
//! folder shortcut: it needs no elevation, and Task Manager's Startup tab can
//! show and disable it like any other startup entry.
//!
//! Written directly rather than through `tauri-plugin-autostart`, whose
//! `disable()` deletes the value unconditionally and so fails with
//! `ERROR_FILE_NOT_FOUND` whenever autostart was already off — which made
//! saving any startup preference fail while the box was unticked.

use std::io::ErrorKind;

use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Value name under `Run`. Also what Task Manager shows in its Startup tab.
const VALUE_NAME: &str = "Audio Chill";

/// The value name before the rename, removed whenever startup is applied so
/// an upgraded machine never launches the app twice.
const OLD_VALUE_NAME: &str = "Audio MultiOut";

/// The command Windows should run at login.
fn command(hidden: bool) -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("finding this program: {e}"))?;
    // Quote it: the path can contain spaces.
    let mut cmd = format!("\"{}\"", exe.display());
    if hidden {
        cmd.push_str(" --hidden");
    }
    Ok(cmd)
}

/// Register or unregister, and keep the recorded command line in step with the
/// "start hidden" preference. Safe to call repeatedly with the same values.
pub fn apply(enabled: bool, hidden: bool) -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(run) = hkcu.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) {
        let _ = run.delete_value(OLD_VALUE_NAME);
    }

    if enabled {
        // `create_subkey` opens the key or creates it if it is somehow absent,
        // where the plugin's `open_subkey` would simply fail.
        let (run, _) = hkcu
            .create_subkey(RUN_KEY)
            .map_err(|e| format!("opening the Run registry key: {e}"))?;
        run.set_value(VALUE_NAME, &command(hidden)?)
            .map_err(|e| format!("writing the startup entry: {e}"))?;
        return Ok(());
    }

    // Turning it off. Not being registered is success, not an error.
    let run = match hkcu.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("opening the Run registry key: {e}")),
    };
    match run.delete_value(VALUE_NAME) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("removing the startup entry: {e}")),
    }
}

/// Whether Windows is currently set to launch the app at login.
pub fn is_enabled() -> bool {
    let Ok(run) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, KEY_READ) else {
        return false;
    };
    run.get_value::<String, _>(VALUE_NAME).is_ok() || run.get_value::<String, _>(OLD_VALUE_NAME).is_ok()
}

/// Move a startup entry written under the old name to the new one, pointing
/// at this program. Called once at launch after the rename.
pub fn migrate_name(hidden: bool) {
    let Ok(run) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, KEY_READ | KEY_SET_VALUE) else {
        return;
    };
    if run.get_value::<String, _>(OLD_VALUE_NAME).is_ok() {
        let _ = run.delete_value(OLD_VALUE_NAME);
        if let Ok(cmd) = command(hidden) {
            let _ = run.set_value(VALUE_NAME, &cmd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the raw command line recorded under `Run`, if any.
    fn recorded() -> Option<String> {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey_with_flags(RUN_KEY, KEY_READ)
            .ok()?
            .get_value::<String, _>(VALUE_NAME)
            .ok()
    }

    /// Touches the real registry, so it restores whatever was there before.
    #[test]
    fn apply_is_idempotent_in_both_directions() {
        let before = recorded();

        // Turning it off when it was never on must succeed. This is the case
        // that used to fail with ERROR_FILE_NOT_FOUND and blocked saving any
        // startup preference.
        apply(false, false).expect("disabling when absent should be a no-op");
        assert!(!is_enabled());
        apply(false, false).expect("disabling twice should still be a no-op");

        // Enabling records a quoted path, and --hidden only when asked.
        apply(true, true).expect("enable");
        assert!(is_enabled());
        let cmd = recorded().expect("value should exist");
        assert!(cmd.starts_with('"'), "path must be quoted: {cmd}");
        assert!(cmd.ends_with("--hidden"), "expected --hidden: {cmd}");

        // Re-applying with a different hidden flag rewrites the command line
        // rather than leaving a stale one behind.
        apply(true, false).expect("re-enable without --hidden");
        let cmd = recorded().expect("value should exist");
        assert!(!cmd.contains("--hidden"), "stale --hidden left: {cmd}");
        assert!(is_enabled());

        // Enabling twice in a row is fine too.
        apply(true, false).expect("enable twice");
        assert!(is_enabled());

        apply(false, false).expect("disable");
        assert!(!is_enabled());

        // Put the machine back the way it was.
        if let Some(cmd) = before {
            let (run, _) = RegKey::predef(HKEY_CURRENT_USER)
                .create_subkey(RUN_KEY)
                .unwrap();
            run.set_value(VALUE_NAME, &cmd).unwrap();
        }
    }
}
