//! Profiles: whole audio setups switched in one go.
//!
//! Applying a profile sets the source, the outputs and the equaliser, then
//! lets the supervisor bring the engine into line — the same path a manual
//! start takes, so a profile whose headset is unplugged simply waits for it.

use tauri::Manager;

use crate::AppState;
use crate::settings::{self, AudioProfile};

/// Make a profile the live setup.
pub fn apply(app: &tauri::AppHandle, name: &str, why: &str) -> Result<(), String> {
    let state = app.state::<AppState>();
    let (eq, changed) = {
        let mut s = state.settings.lock().unwrap();
        let p = s.profiles.iter().find(|p| p.name == name).cloned()
            .ok_or_else(|| format!("there is no profile called \"{name}\""))?;
        let changed = s.source != p.source || s.targets != p.targets;
        s.source = p.source.clone();
        s.targets = p.targets.clone();
        s.eq = p.eq.clone();
        s.active_profile = Some(p.name.clone());
        settings::save(app, &s)?;
        (p.eq, changed)
    };
    // The curve changes in place; a change of devices restarts the graph.
    {
        let slot = state.engine.lock().unwrap();
        if let Some(engine) = slot.as_ref() {
            engine.set_eq(eq);
        }
    }
    if changed {
        *state.engine.lock().unwrap() = None;
    }
    state.supervisor.set_wanted(true);
    app.state::<crate::appinfo::AppInfo>().record("audio", format!("Profile {name} {why}"));
    let _ = tauri::Emitter::emit(app, "profile-applied", name);
    crate::refresh_tray(app);
    Ok(())
}

#[tauri::command]
pub fn profile_apply(app: tauri::AppHandle, name: String) -> Result<settings::Settings, String> {
    apply(&app, &name, "on")?;
    Ok(app.state::<AppState>().settings.lock().unwrap().clone())
}

/// Save the current setup under a name, replacing a profile of that name.
#[tauri::command]
pub fn profile_save(app: tauri::AppHandle, name: String, icon: Option<String>, apps: Option<Vec<String>>) -> Result<settings::Settings, String> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 32 {
        return Err("a profile needs a name of up to 32 characters".into());
    }
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap();
    let old = s.profiles.iter().position(|p| p.name == name);
    let keep_apps = old.map(|i| s.profiles[i].apps.clone()).unwrap_or_default();
    let keep_icon = old.map(|i| s.profiles[i].icon.clone()).unwrap_or_default();
    let p = AudioProfile {
        name: name.clone(),
        icon: icon.unwrap_or(keep_icon),
        source: s.source.clone(),
        targets: s.targets.clone(),
        eq: s.eq.sanitised(),
        apps: apps.unwrap_or(keep_apps).into_iter().map(|a| a.trim().to_ascii_lowercase()).filter(|a| !a.is_empty()).collect(),
    };
    match old {
        Some(i) => s.profiles[i] = p,
        None => s.profiles.push(p),
    }
    s.active_profile = Some(name);
    settings::save(&app, &s)?;
    Ok(s.clone())
}

#[tauri::command]
pub fn profile_delete(app: tauri::AppHandle, name: String) -> Result<settings::Settings, String> {
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap();
    s.profiles.retain(|p| p.name != name);
    if s.active_profile.as_deref() == Some(&name) {
        s.active_profile = None;
    }
    settings::save(&app, &s)?;
    Ok(s.clone())
}

#[tauri::command]
pub fn profile_set_apps(app: tauri::AppHandle, name: String, apps: Vec<String>, icon: Option<String>) -> Result<settings::Settings, String> {
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap();
    let p = s.profiles.iter_mut().find(|p| p.name == name).ok_or("no such profile")?;
    p.apps = apps.into_iter().map(|a| a.trim().to_ascii_lowercase()).filter(|a| !a.is_empty()).collect();
    if let Some(i) = icon {
        p.icon = i;
    }
    settings::save(&app, &s)?;
    Ok(s.clone())
}

#[tauri::command]
pub fn profiles_auto(app: tauri::AppHandle, on: bool) -> Result<settings::Settings, String> {
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap();
    s.auto_profiles = on;
    settings::save(&app, &s)?;
    Ok(s.clone())
}

/* ------------------------------------------------------- auto-switching --- */

/// The executable of the window in front, lowercased.
#[cfg(windows)]
pub fn foreground_exe() -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(|s| s.to_ascii_lowercase())
    }
}

#[cfg(not(windows))]
pub fn foreground_exe() -> Option<String> {
    None
}

/// Watch the window in front and switch to the profile that claims it.
///
/// Once a second is plenty: switching apps is a human act. Only a *change* of
/// matching profile acts, so picking a profile by hand is not undone while
/// the same app stays in front.
pub fn watch(app: tauri::AppHandle) {
    let mut last: Option<String> = None;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        let (auto, profiles) = {
            let state = app.state::<AppState>();
            let s = state.settings.lock().unwrap();
            (s.auto_profiles, s.profiles.clone())
        };
        if !auto || profiles.iter().all(|p| p.apps.is_empty()) {
            last = None;
            continue;
        }
        let Some(exe) = foreground_exe() else { continue };
        let hit = profiles.iter().find(|p| p.apps.iter().any(|a| a == &exe)).map(|p| p.name.clone());
        if hit.is_some() && hit != last {
            let name = hit.clone().unwrap();
            let current = app.state::<AppState>().settings.lock().unwrap().active_profile.clone();
            if current.as_deref() != Some(&name) {
                let _ = apply(&app, &name, &format!("switched on for {exe}"));
            }
        }
        if hit.is_some() {
            last = hit;
        }
    }
}
