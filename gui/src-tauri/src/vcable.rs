//! Making room for a middle-man on a machine that has none.
//!
//! # The problem this solves
//!
//! Loopback capture is a *tap on an output*: it asks an endpoint what it is
//! playing and copies that elsewhere. It cannot take audio away from the
//! device Windows is already feeding, which is why the source keeps playing to
//! its own speakers. On a laptop with one output that leaves nothing to do —
//! the only device is both the source and the only destination, so there is
//! nowhere for the equaliser to sit.
//!
//! What is missing is an *input*: an endpoint applications play into, which
//! this app reads and forwards to the real speakers with its processing in
//! between. That endpoint has to be a driver, and a driver has to be signed,
//! so this app does not ship one. What it can do is recognise a virtual cable
//! the user already has, make Windows send everything to it, and take it from
//! there:
//!
//! ```text
//!   every app ─→ CABLE Input (default output) ─╌ captured here ╌→ [EQ] ─→ speakers
//! ```
//!
//! # Setting the default output
//!
//! Windows exposes no documented way to do that. `IPolicyConfig` has been the
//! way for fifteen years, but it is undocumented all the same, so the rule
//! `apps.rs` sets applies here too: nothing is claimed that cannot be checked.
//! The difference is that this one *can* be checked — after setting a default
//! we ask Windows what the default is and compare. If the interface is missing
//! or the change does not take, the app says so and hands over to Windows'
//! own sound settings instead of pretending.

#![cfg(windows)]
// The vtable below mirrors one of Windows', method for method. The names are
// kept exactly as Windows spells them, for the same reason `apps.rs` does it:
// a renamed method is a method nobody can check against the thing it stands in
// for, and this one has to be checkable.
#![allow(non_snake_case)]

use serde::Serialize;
use std::os::windows::process::CommandExt;

/// Console programs started from a window app would flash a terminal; this keeps them hidden.
const NO_WINDOW: u32 = 0x0800_0000;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATEMASK_ALL, ERole, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::core::{GUID, IUnknown, Interface, PCWSTR};

/// Where to get a cable, for the machine that has none. VB-CABLE is the one
/// this points at: it is free for personal use, installs one endpoint pair,
/// and needs no configuration once installed.
pub const DOWNLOAD_URL: &str = "https://vb-audio.com/Cable/";

/// Endpoint names that mean "this is a cable, not a speaker".
///
/// Matching on the name is crude, but the alternative — a device property
/// saying "I am virtual" — does not exist: a virtual endpoint is an ordinary
/// render endpoint with an ordinary driver behind it. These are matched
/// case-insensitively against the friendly name Windows shows.
/// `vb-audio` on its own catches the lot — the pack installs `CABLE Input` and
/// `CABLE In 16ch`, and both carry the vendor name. Missing the second one
/// would offer it as somewhere to send audio, which is a cable feeding a cable.
const FAMILIES: &[(&str, &[&str])] = &[
    (
        "VB-Audio",
        &[
            "vb-audio",
            "cable input",
            "cable in ",
            "cable-a in",
            "cable-b in",
        ],
    ),
    ("VoiceMeeter", &["voicemeeter"]),
    (
        "Virtual Audio Cable",
        &["virtual audio cable", "line 1 (virtual", "line 2 (virtual"],
    ),
];

/// One output endpoint, as Windows sees it.
#[derive(Clone, Debug, Serialize)]
pub struct Endpoint {
    pub name: String,
    /// Which cable product it belongs to, or `None` for a real device.
    pub family: Option<String>,
    pub is_default: bool,
}

#[derive(Serialize)]
pub struct VirtualInput {
    /// Every active output, cables included.
    pub(crate) endpoints: Vec<Endpoint>,
    /// Outputs that are real hardware. The laptop case is exactly one.
    pub(crate) physical: Vec<String>,
    /// Outputs that are virtual cables, and so can act as an input.
    pub(crate) cables: Vec<String>,
    pub(crate) default_output: Option<String>,
    /// True when Windows is already sending everything to a cable — the state
    /// this app wants before it can be the middle-man.
    pub(crate) cable_is_default: bool,
    /// Whether the undocumented interface behind the default-device setting
    /// could be reached at all. When false the UI offers Windows' own page.
    pub(crate) can_set_default: bool,
    download_url: String,
    /// Cable endpoints Windows knows but that are disabled, unplugged or not present.
    inactive_cables: Vec<String>,
    /// Classification of the above: `not_installed`, `disabled` or `ready`.
    health: CableHealth,
}

/// What the cable looks like to Windows, ignoring any install in progress
/// (the UI layers that on top, since only it knows).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CableHealth {
    /// No cable endpoint of any state.
    NotInstalled,
    /// Installed, but Windows lists no active cable: disabled or unplugged.
    Disabled,
    /// At least one active cable endpoint.
    Ready,
}

/// Classify from counts of active and inactive cable endpoints. Pure.
pub fn classify_health(active: usize, inactive: usize) -> CableHealth {
    if active > 0 {
        CableHealth::Ready
    } else if inactive > 0 {
        CableHealth::Disabled
    } else {
        CableHealth::NotInstalled
    }
}

/// Names of cable endpoints that exist but are not active. Read-only.
fn inactive_cables() -> Vec<String> {
    ensure_com();
    unsafe {
        let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return Vec::new();
        };
        let Ok(list) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE(DEVICE_STATEMASK_ALL)) else {
            return Vec::new();
        };
        let count = list.GetCount().unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..count {
            let Ok(device) = list.Item(i) else { continue };
            if device.GetState().map(|s| s == DEVICE_STATE_ACTIVE).unwrap_or(true) {
                continue;
            }
            if let Some(name) = friendly_name(&device)
                && family_of(&name).is_some()
            {
                out.push(name);
            }
        }
        out
    }
}

/// COM has to be live on whichever thread this landed on. Tauri runs commands
/// on a pool, so it cannot be assumed. Already initialised is a success.
fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn err(e: windows::core::Error) -> String {
    format!("{e}")
}

/// Which cable product a name belongs to, if any.
///
/// Public because a cable is not somewhere anybody wants audio *played*: the
/// device list is marked with this so a room, or anything else choosing an
/// output on somebody's behalf, never picks one by accident.
pub fn family_of(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    FAMILIES
        .iter()
        .find(|(_, patterns)| patterns.iter().any(|p| lower.contains(p)))
        .map(|(family, _)| (*family).to_string())
}

/// The friendly name Windows shows for an endpoint.
///
/// The property store hands back a raw `PROPVARIANT`, which owns its string
/// and has to be cleared afterwards; anything that is not a string is treated
/// as no name at all rather than guessed at.
fn friendly_name(device: &IMMDevice) -> Option<String> {
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ).ok()?;
        let mut value = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let text = if value.Anonymous.Anonymous.vt == VT_LPWSTR {
            value.Anonymous.Anonymous.Anonymous.pwszVal.to_string().ok()
        } else {
            None
        };
        let _ = PropVariantClear(&mut value);
        text
    }
}

/// The endpoint id — the string `IPolicyConfig` addresses devices by.
fn endpoint_id(device: &IMMDevice) -> Option<String> {
    unsafe { device.GetId().ok().and_then(|id| id.to_string().ok()) }
}

/// Every active output, with the current default marked.
pub fn endpoints() -> Result<Vec<Endpoint>, String> {
    ensure_com();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err)?;
        // No default endpoint at all is a real state — every output unplugged —
        // not an error.
        let default_id = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .ok()
            .as_ref()
            .and_then(endpoint_id);

        let list = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(err)?;
        let count = list.GetCount().map_err(err)?;

        let mut out = Vec::new();
        for i in 0..count {
            let Ok(device) = list.Item(i) else { continue };
            let Some(name) = friendly_name(&device) else {
                continue;
            };
            let is_default = match (&default_id, endpoint_id(&device)) {
                (Some(a), Some(b)) => *a == b,
                _ => false,
            };
            out.push(Endpoint {
                family: family_of(&name),
                name,
                is_default,
            });
        }
        Ok(out)
    }
}

/// What the machine looks like, and whether the chain can be set up on it.
pub fn status() -> Result<VirtualInput, String> {
    let endpoints = endpoints()?;
    // Plain stereo cables first. VB-Audio's pack also installs a 16-channel
    // endpoint, which works but is not what a person means by "the cable" —
    // picking it by accident would leave them wondering why their two-channel
    // audio arrived on a sixteen-channel device.
    let mut cables: Vec<String> = endpoints
        .iter()
        .filter(|e| e.family.is_some())
        .map(|e| e.name.clone())
        .collect();
    cables.sort_by_key(|name| {
        let lower = name.to_ascii_lowercase();
        let plain = lower.contains("cable input")
            || lower.contains("voicemeeter input")
            || lower.contains("line 1 (");
        (!plain, lower.clone())
    });
    let physical: Vec<String> = endpoints
        .iter()
        .filter(|e| e.family.is_none())
        .map(|e| e.name.clone())
        .collect();
    let default_output = endpoints
        .iter()
        .find(|e| e.is_default)
        .map(|e| e.name.clone());
    let cable_is_default = endpoints.iter().any(|e| e.is_default && e.family.is_some());

    let inactive = inactive_cables();
    let health = classify_health(cables.len(), inactive.len());
    Ok(VirtualInput {
        inactive_cables: inactive,
        health,
        can_set_default: policy_config().is_ok(),
        endpoints,
        physical,
        cables,
        default_output,
        cable_is_default,
        download_url: DOWNLOAD_URL.to_string(),
    })
}

/* ------------------------------------------------- the default endpoint -- */

const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_POLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

/// `IPolicyConfig`, method for method.
///
/// Only `SetDefaultEndpoint` is ever called; the rest are here to place it at
/// the right offset, and are left as opaque pointers precisely so that a
/// mistyped signature cannot be called by accident. The order is the published
/// one, unchanged since Windows Vista and still what the shipping interface
/// uses — and every call is checked against Windows afterwards, so a layout
/// that ever stops matching shows up as "the change did not take" rather than
/// as silent nonsense.
#[repr(C)]
struct PolicyConfigVtbl {
    QueryInterface: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *const GUID,
        *mut *mut core::ffi::c_void,
    ) -> windows::core::HRESULT,
    AddRef: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
    Release: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32,
    GetMixFormat: usize,
    GetDeviceFormat: usize,
    ResetDeviceFormat: usize,
    SetDeviceFormat: usize,
    GetProcessingPeriod: usize,
    SetProcessingPeriod: usize,
    GetShareMode: usize,
    SetShareMode: usize,
    GetPropertyValue: usize,
    SetPropertyValue: usize,
    SetDefaultEndpoint:
        unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, ERole) -> windows::core::HRESULT,
    SetEndpointVisibility: usize,
}

/// The object itself, released when it goes out of scope.
struct PolicyConfig(IUnknown);

impl PolicyConfig {
    unsafe fn set_default(&self, id: &str, role: ERole) -> Result<(), String> {
        let raw = self.0.as_raw();
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let vtbl = *(raw as *mut *const PolicyConfigVtbl);
            ((*vtbl).SetDefaultEndpoint)(raw, PCWSTR(wide.as_ptr()), role)
                .ok()
                .map_err(err)
        }
    }
}

/// Reach the interface, or say why not.
fn policy_config() -> Result<PolicyConfig, String> {
    ensure_com();
    unsafe {
        let unknown: IUnknown = CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)
            .map_err(|e| {
                format!("this Windows build does not offer the audio policy service: {e}")
            })?;
        let mut raw = std::ptr::null_mut();
        unknown
            .query(&IID_POLICY_CONFIG, &mut raw)
            .ok()
            .map_err(|e| format!("the audio policy interface is not available here: {e}"))?;
        // Wrapped so the extra reference `query` handed out is released with
        // everything else when this object is dropped.
        Ok(PolicyConfig(IUnknown::from_raw(raw)))
    }
}

/// Make one output the default for every role, then check that Windows agrees.
///
/// All three roles move together on purpose: leaving communications behind
/// would send voice chat straight past the chain the user just set up, which
/// is exactly the kind of half-applied setting this app should never leave.
pub fn set_default_output(name: &str) -> Result<String, String> {
    ensure_com();
    let id = unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err)?;
        let list = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(err)?;
        let count = list.GetCount().map_err(err)?;
        let mut found = None;
        for i in 0..count {
            let Ok(device) = list.Item(i) else { continue };
            if friendly_name(&device).as_deref() == Some(name) {
                found = endpoint_id(&device);
                break;
            }
        }
        found.ok_or_else(|| format!("{name} is not an active output right now"))?
    };

    let policy = policy_config()?;
    for role in [eConsole, eMultimedia, eCommunications] {
        unsafe { policy.set_default(&id, role)? };
    }

    // Ask Windows rather than assume. An undocumented call that returned
    // success and changed nothing must not be reported as done.
    let now = endpoints()?
        .into_iter()
        .find(|e| e.is_default)
        .map(|e| e.name);
    match now {
        Some(current) if current == name => Ok(current),
        Some(current) => Err(format!(
            "Windows kept {current} as the output. Set it by hand in Sound settings."
        )),
        None => Err("Windows reports no default output at all after the change.".into()),
    }
}

/// Open the page where a cable can be had, for the machine that has none.
pub fn open_download_page() -> Result<(), String> {
    open(DOWNLOAD_URL)
}

/// Windows' own output picker, the fallback whenever this module cannot do it.
pub fn open_sound_settings() -> Result<(), String> {
    open("ms-settings:sound")
}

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

/* --------------------------------------------------------- installing it -- */

/// Where the driver comes from.
///
/// VB-Audio publish one zip per release and version the file name, so the
/// newest known pack is tried first and older ones are the fallback — a
/// machine that cannot reach any of them is told to use the download page
/// rather than left with a silent failure.
const PACKS: &[&str] = &[
    "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip",
    "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack43.zip",
];

/// How long to keep looking for the new endpoint after the installer exits.
/// Windows publishes it a moment later, and on some machines not until a
/// reboot — which is a real outcome the caller has to be able to report.
const APPEAR_TIMEOUT_SECS: u64 = 45;

/// Progress, so a two-minute job is not a frozen button.
fn stage(app: &tauri::AppHandle, what: &str) {
    use tauri::Emitter;
    let _ = app.emit("cable-stage", what);
}

fn cable_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = crate::settings::config_dir(app)
        .ok_or("no configuration folder")?
        .join("cable");
    std::fs::create_dir_all(&dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    Ok(dir)
}

/// Fetch the driver pack, using the `curl` and `tar` that ship with Windows.
///
/// Both have been in the OS since Windows 10 1803. Shelling out to them keeps
/// an HTTP stack and a zip reader out of an app that otherwise needs neither,
/// and the address is a fixed vendor URL rather than anything user-supplied.
fn fetch_pack(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = cable_dir(app)?;
    let zip = dir.join("vbcable.zip");
    let unpacked = dir.join("pack");

    // A pack already fetched is reused: re-running the install after a refused
    // prompt should not mean downloading it a second time.
    if setup_exe(&unpacked).is_some() {
        return Ok(unpacked);
    }

    stage(app, "downloading");
    let mut last = String::from("no download address answered");
    let mut got = false;
    for url in PACKS {
        let out = std::process::Command::new("curl")
            .creation_flags(NO_WINDOW)
            // Best-effort revocation for the same reason the updater asks
            // for it: an unreachable revocation server is not a bad
            // certificate.
            .args(["-L", "--fail", "--silent", "--show-error", "--ssl-revoke-best-effort", "-o"])
            .arg(&zip)
            .arg(url)
            .output()
            .map_err(|e| format!("running curl: {e}"))?;
        if out.status.success() && zip.metadata().map(|m| m.len() > 100_000).unwrap_or(false) {
            got = true;
            break;
        }
        last = String::from_utf8_lossy(&out.stderr).trim().to_string();
    }
    if !got {
        return Err(format!("could not download the driver: {last}"));
    }

    stage(app, "extracting");
    std::fs::create_dir_all(&unpacked)
        .map_err(|e| format!("creating {}: {e}", unpacked.display()))?;
    let out = std::process::Command::new("tar")
        .creation_flags(NO_WINDOW)
        .arg("-xf")
        .arg(&zip)
        .arg("-C")
        .arg(&unpacked)
        .output()
        .map_err(|e| format!("running tar: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "could not unpack the driver: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(unpacked)
}

/// The installer inside the pack, 64-bit for preference.
fn setup_exe(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    for name in ["VBCABLE_Setup_x64.exe", "VBCABLE_Setup.exe"] {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Run a program elevated and wait for it to finish.
///
/// Installing a driver needs administrator rights, and nothing this app can do
/// avoids that: the UAC prompt is Windows asking the person at the keyboard,
/// which is exactly who should be asked.
fn run_elevated(exe: &std::path::Path, args: &str) -> Result<u32, String> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{HSTRING, w};

    let file = HSTRING::from(exe);
    let params = HSTRING::from(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };

    unsafe {
        // A refused UAC prompt lands here, and is a decision, not a fault.
        ShellExecuteExW(&mut info).map_err(|e| format!("the installer was not started: {e}"))?;
        if info.hProcess.is_invalid() {
            return Err("the installer gave back no process to wait for".into());
        }
        let waited = WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        if waited != WAIT_OBJECT_0 {
            return Err("lost track of the installer while it ran".into());
        }
        Ok(code)
    }
}

/// Wait for Windows to publish a cable endpoint, or give up saying so.
fn wait_for_cable(app: &tauri::AppHandle, present_before: &[String]) -> Option<String> {
    stage(app, "waiting");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(APPEAR_TIMEOUT_SECS);
    while std::time::Instant::now() < deadline {
        if let Ok(list) = endpoints()
            && let Some(found) = list
                .iter()
                .find(|e| e.family.is_some() && !present_before.contains(&e.name))
        {
            return Some(found.name.clone());
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
    None
}

/// Download and install a virtual cable, then report what appeared.
///
/// This is somebody else's driver — VB-Audio's, free for personal use — and it
/// is fetched from their site at the moment the user asks for it rather than
/// bundled. The app never claims it as its own, and can take it away again.
pub fn install(app: &tauri::AppHandle) -> Result<String, String> {
    let before: Vec<String> = endpoints()
        .unwrap_or_default()
        .into_iter()
        .filter(|e| e.family.is_some())
        .map(|e| e.name)
        .collect();

    let dir = fetch_pack(app)?;
    let exe = setup_exe(&dir).ok_or("the driver pack did not contain an installer")?;

    stage(app, "installing");
    // `-i` installs and `-h` keeps VB-Audio's own window out of the way, so the
    // UAC prompt is the only thing anybody has to answer.
    let code = run_elevated(&exe, "-i -h")?;

    match wait_for_cable(app, &before) {
        Some(name) => {
            stage(app, "done");
            Ok(name)
        }
        None if code == 0 => Err("The driver installed, but Windows has not published the \
             device yet. It usually appears after a restart."
            .into()),
        None => Err(format!(
            "The installer finished with code {code} and no new device appeared."
        )),
    }
}

/// Take the cable back off the machine, using the same pack that installed it.
pub fn uninstall(app: &tauri::AppHandle) -> Result<(), String> {
    let dir = fetch_pack(app)?;
    let exe = setup_exe(&dir).ok_or("the driver pack did not contain an installer")?;
    stage(app, "removing");
    let code = run_elevated(&exe, "-u -h")?;
    if code == 0 {
        stage(app, "done");
        Ok(())
    } else {
        Err(format!("the uninstaller finished with code {code}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_is_classified() {
        assert_eq!(classify_health(0, 0), CableHealth::NotInstalled);
        assert_eq!(classify_health(0, 2), CableHealth::Disabled);
        assert_eq!(classify_health(1, 0), CableHealth::Ready);
        assert_eq!(classify_health(1, 1), CableHealth::Ready);
    }

    /// Name matching is the whole of cable detection, so it is worth pinning:
    /// a speaker must never be taken for a cable, and the endpoint names the
    /// three common products actually create must all be recognised.
    #[test]
    fn cables_are_told_apart_from_speakers() {
        for name in [
            "CABLE Input (VB-Audio Virtual Cable)",
            // The same pack installs this one, and it is just as much a cable.
            "CABLE In 16ch (VB-Audio Virtual Cable)",
            "CABLE-A Input (VB-Audio Cable A)",
            "VoiceMeeter Input (VB-Audio VoiceMeeter VAIO)",
            "Line 1 (Virtual Audio Cable)",
        ] {
            assert!(family_of(name).is_some(), "should be a cable: {name}");
        }
        for name in [
            "Speakers (Realtek(R) Audio)",
            "Speakers (USB AUDIO)",
            "Headphones (Arctis 7 Chat)",
            "LG TV (NVIDIA High Definition Audio)",
        ] {
            assert!(family_of(name).is_none(), "should not be a cable: {name}");
        }
    }

    /// Reads the real endpoint list. Changes nothing, and a machine with no
    /// outputs at all is still a pass — the point is that the enumeration and
    /// the property-store read work, not what this particular box has.
    #[test]
    fn endpoints_can_be_read() {
        let list = endpoints().expect("enumerating outputs");
        for e in &list {
            assert!(!e.name.trim().is_empty(), "an endpoint came back unnamed");
        }
        assert!(
            list.iter().filter(|e| e.is_default).count() <= 1,
            "more than one output claims to be the default"
        );
    }

    /// `IPolicyConfig` is undocumented, so the app must never assume it is
    /// there. This checks it can be reached on the machine the build runs on;
    /// it deliberately does not *use* it, because setting a default output is
    /// a change to the machine and a test has no business making one.
    #[test]
    fn policy_config_is_reachable() {
        match policy_config() {
            Ok(_) => {}
            Err(e) => panic!(
                "the default-output interface could not be reached: {e}\n\
                 The app degrades to Windows' own sound settings when this happens, \
                 so this is a warning about this machine, not a broken build."
            ),
        }
    }
}
