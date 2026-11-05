//! Every layer of Windows that can silence a microphone, read and fixed.
//!
//! A mic that "records nothing" is almost never broken; it is muted
//! somewhere. Windows has several independent places:
//!
//! 1. **Privacy** — Settings → Privacy → Microphone: whole-system, and
//!    separately "let desktop apps use it" (HKCU + HKLM ConsentStore).
//! 2. **Endpoint** — the Recording device's own mute and level
//!    (IAudioEndpointVolume), what the Sound panel slider shows.
//! 3. **Hardware** — the driver's own mute and gain controls on the capture
//!    path (IDeviceTopology: IAudioMute / IAudioVolumeLevel parts), often
//!    a "Mic Boost" the Sound panel hides under Levels.
//! 4. **State** — disabled, unplugged or not present (DEVICE_STATE).
//! 5. **Exclusive mode** — another program holding the mic alone.
//! 6. **Defaults** — which mic is "default" and which is "default
//!    communications" (Discord and Teams often use the latter).
//! 7. **Signal** — after all that, whether sound actually arrives.

use serde::Serialize;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED, DEVICE_STATE_NOTPRESENT, DEVICE_STATE_UNPLUGGED,
    DEVICE_STATEMASK_ALL, IAudioMute, IAudioVolumeLevel, IConnector, IDeviceTopology, IMMDevice,
    IMMDeviceEnumerator, IPart, MMDeviceEnumerator, eCapture, eCommunications, eConsole,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
use windows::core::{GUID, Interface, PCWSTR};
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE};

#[derive(Serialize, Clone)]
pub struct HwControl {
    /// Where on the path it sits, e.g. "Microphone Boost".
    pub name: String,
    pub kind: String, // "mute" | "level"
    pub muted: Option<bool>,
    pub db: Option<f32>,
    pub min_db: Option<f32>,
    pub max_db: Option<f32>,
    pub index: usize,
}

#[derive(Serialize, Clone)]
pub struct Mic {
    pub id: String,
    pub name: String,
    pub state: String,
    pub is_default: bool,
    pub is_comm_default: bool,
    pub muted: Option<bool>,
    pub volume: Option<f32>,
    pub hardware: Vec<HwControl>,
    pub exclusive_allowed: Option<bool>,
}

#[derive(Serialize)]
pub struct Privacy {
    pub system: bool,
    pub desktop_apps: bool,
    /// Machine policy (admin-only to change).
    pub machine: bool,
}

#[derive(Serialize)]
pub struct Report {
    pub privacy: Privacy,
    pub mics: Vec<Mic>,
}

/// `IPart::Activate` hands back a raw pointer; this gives a typed interface.
fn part_iface<T: Interface>(p: &IPart) -> Option<T> {
    unsafe {
        let mut raw = std::ptr::null_mut();
        p.Activate(CLSCTX_ALL.0, &T::IID, Some(&mut raw)).ok()?;
        if raw.is_null() { return None }
        Some(T::from_raw(raw))
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn id_of(d: &IMMDevice) -> String {
    unsafe { d.GetId().ok().and_then(|p| p.to_string().ok()).unwrap_or_default() }
}

fn name_of(d: &IMMDevice) -> String {
    unsafe {
        let Ok(store) = d.OpenPropertyStore(STGM_READ) else { return String::new() };
        let Ok(v) = store.GetValue(&PKEY_Device_FriendlyName) else { return String::new() };
        v.to_string()
    }
}

fn state_name(s: DEVICE_STATE) -> &'static str {
    if s == DEVICE_STATE_ACTIVE { "active" }
    else if s == DEVICE_STATE_DISABLED { "disabled" }
    else if s == DEVICE_STATE_UNPLUGGED { "unplugged" }
    else if s == DEVICE_STATE_NOTPRESENT { "not present" }
    else { "unknown" }
}

fn default_id(en: &IMMDeviceEnumerator, role: windows::Win32::Media::Audio::ERole) -> String {
    unsafe { en.GetDefaultAudioEndpoint(eCapture, role).map(|d| id_of(&d)).unwrap_or_default() }
}

/// Walk the capture path from the endpoint back towards the hardware,
/// collecting every mute and level control the driver exposes.
fn hardware_controls(d: &IMMDevice) -> Vec<(HwControl, IPart)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(topo) = d.Activate::<IDeviceTopology>(CLSCTX_ALL, None) else { return out };
        let Ok(conn) = topo.GetConnector(0) else { return out };
        let Ok(other) = conn.GetConnectedTo() else { return out };
        let Ok(part) = other.cast::<IPart>() else { return out };
        let mut stack = vec![part];
        let mut seen: Vec<u32> = Vec::new();
        while let Some(p) = stack.pop() {
            let lid = p.GetLocalId().unwrap_or(0);
            if seen.contains(&lid) || seen.len() > 64 { continue }
            seen.push(lid);
            let name = p.GetName().ok().and_then(|n| n.to_string().ok()).unwrap_or_default();
            if let Ok(m) = part_iface::<IAudioMute>(&p).ok_or(()) {
                let muted = m.GetMute().ok().map(|b| b.as_bool());
                out.push((HwControl { name: if name.is_empty() { "Mute".into() } else { name.clone() }, kind: "mute".into(), muted, db: None, min_db: None, max_db: None, index: 0 }, p.clone()));
            }
            if let Ok(v) = part_iface::<IAudioVolumeLevel>(&p).ok_or(()) {
                let (mut min, mut max, mut step) = (0f32, 0f32, 0f32);
                let _ = v.GetLevelRange(0, &mut min, &mut max, &mut step);
                let db = v.GetLevel(0).ok();
                out.push((HwControl { name: if name.is_empty() { "Level".into() } else { name.clone() }, kind: "level".into(), muted: None, db, min_db: Some(min), max_db: Some(max), index: 0 }, p.clone()));
            }
            // Capture flows from the jack towards the endpoint, so walk
            // "incoming" — away from the endpoint.
            for list in [p.EnumPartsIncoming(), p.EnumPartsOutgoing()].into_iter().flatten() {
                let n = list.GetCount().unwrap_or(0);
                for i in 0..n {
                    if let Ok(q) = list.GetPart(i) { stack.push(q) }
                }
            }
        }
    }
    for (i, (c, _)) in out.iter_mut().enumerate() { c.index = i; }
    out
}

/// Exclusive-mode permission lives in the endpoint's property store as
/// PKEY_AudioEndpoint_Supports_EventDriven_Mode's neighbour, which Windows
/// does not expose to apps; the Sound panel writes it to the registry under
/// MMDevices. Read it from there.
fn exclusive_allowed(id: &str) -> Option<bool> {
    let guid = id.rsplit('.').next()?.to_string();
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Capture\{guid}\Properties"), KEY_READ)
        .ok()?;
    // {b3f8fa53-0004-438e-9003-51a46e139bfc},3 = allow exclusive control
    let v: u32 = key.get_value("{b3f8fa53-0004-438e-9003-51a46e139bfc},3").ok()?;
    Some(v != 0)
}

fn privacy() -> Privacy {
    let read = |root, path: &str| -> bool {
        RegKey::predef(root).open_subkey_with_flags(path, KEY_READ)
            .and_then(|k| k.get_value::<String, _>("Value"))
            .map(|v| v != "Deny").unwrap_or(true)
    };
    let base = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
    Privacy {
        system: read(HKEY_CURRENT_USER, base),
        desktop_apps: read(HKEY_CURRENT_USER, &format!(r"{base}\NonPackaged")),
        machine: read(HKEY_LOCAL_MACHINE, &base.replace("Software", "SOFTWARE")),
    }
}

pub fn report() -> Result<Report, String> {
    let en = enumerator().map_err(|e| e.to_string())?;
    let def = default_id(&en, eConsole);
    let comm = default_id(&en, eCommunications);
    let mut mics = Vec::new();
    unsafe {
        let list = en.EnumAudioEndpoints(eCapture, DEVICE_STATE(DEVICE_STATEMASK_ALL)).map_err(|e| e.to_string())?;
        for i in 0..list.GetCount().unwrap_or(0) {
            let Ok(d) = list.Item(i) else { continue };
            let state = d.GetState().unwrap_or(DEVICE_STATE(0));
            // Not-present devices are ghosts of things once plugged in; skip.
            if state == DEVICE_STATE_NOTPRESENT { continue }
            let id = id_of(&d);
            let (muted, volume) = match d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) {
                Ok(v) => (v.GetMute().ok().map(|b| b.as_bool()), v.GetMasterVolumeLevelScalar().ok()),
                Err(_) => (None, None),
            };
            let hardware = if state == DEVICE_STATE_ACTIVE { hardware_controls(&d).into_iter().map(|(c, _)| c).collect() } else { Vec::new() };
            mics.push(Mic {
                is_default: id == def, is_comm_default: id == comm,
                exclusive_allowed: exclusive_allowed(&id),
                name: name_of(&d), state: state_name(state).into(), muted, volume, hardware, id,
            });
        }
    }
    mics.sort_by(|a, b| (a.state != "active").cmp(&(b.state != "active")).then(b.is_default.cmp(&a.is_default)));
    Ok(Report { privacy: privacy(), mics })
}

fn device(id: &str) -> Result<IMMDevice, String> {
    let en = enumerator().map_err(|e| e.to_string())?;
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { en.GetDevice(PCWSTR(wide.as_ptr())).map_err(|e| e.to_string()) }
}

pub fn set_endpoint(id: &str, muted: Option<bool>, volume: Option<f32>) -> Result<(), String> {
    let d = device(id)?;
    unsafe {
        let v = d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).map_err(|e| e.to_string())?;
        if let Some(m) = muted { v.SetMute(m, std::ptr::null()).map_err(|e| e.to_string())?; }
        if let Some(x) = volume { v.SetMasterVolumeLevelScalar(x.clamp(0.0, 1.0), std::ptr::null()).map_err(|e| e.to_string())?; }
    }
    Ok(())
}

pub fn set_hardware(id: &str, index: usize, muted: Option<bool>, db: Option<f32>) -> Result<(), String> {
    let d = device(id)?;
    let controls = hardware_controls(&d);
    let (c, part) = controls.get(index).ok_or("that control is gone")?;
    unsafe {
        if c.kind == "mute" {
            if let (Some(m), Ok(x)) = (muted, part_iface::<IAudioMute>(part).ok_or(())) {
                x.SetMute(m, None).map_err(|e| e.to_string())?;
            }
        } else if let (Some(level), Ok(x)) = (db, part_iface::<IAudioVolumeLevel>(part).ok_or(())) {
            let n = x.GetChannelCount().unwrap_or(1);
            for ch in 0..n { x.SetLevel(ch, level, None).map_err(|e| e.to_string())?; }
        }
    }
    Ok(())
}

/// Turn the per-user privacy switches back on. The machine-wide policy needs
/// an administrator and is only reported.
pub fn allow_privacy() -> Result<(), String> {
    let base = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
    for path in [base.to_string(), format!(r"{base}\NonPackaged")] {
        let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(&path).map_err(|e| e.to_string())?;
        k.set_value("Value", &"Allow").map_err(|e| e.to_string())?;
    }
    let _ = KEY_SET_VALUE;
    Ok(())
}

/// `IPolicyConfig::SetDefaultEndpoint` — the same call the Sound panel makes.
pub fn set_default(id: &str, comm_only: bool) -> Result<(), String> {
    #[repr(C)]
    struct Vtbl {
        qi: usize, add_ref: usize, release: usize,
        _f: [usize; 10],
        set_default: unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, windows::Win32::Media::Audio::ERole) -> windows::core::HRESULT,
    }
    const CLSID: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    unsafe {
        let unk: windows::core::IUnknown = CoCreateInstance(&CLSID, None, CLSCTX_ALL).map_err(|e| e.to_string())?;
        let mut raw = std::ptr::null_mut();
        unk.query(&IID, &mut raw).ok().map_err(|e| e.to_string())?;
        let obj = windows::core::IUnknown::from_raw(raw);
        let vt = *(obj.as_raw() as *mut *const Vtbl);
        let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
        let roles: &[windows::Win32::Media::Audio::ERole] = if comm_only { &[eCommunications] } else { &[eConsole, windows::Win32::Media::Audio::eMultimedia, eCommunications] };
        for r in roles { ((*vt).set_default)(obj.as_raw(), PCWSTR(wide.as_ptr()), *r).ok().map_err(|e| e.to_string())?; }
    }
    Ok(())
}

/// Open Windows' own pages for the things only Windows should change.
pub fn open(what: &str) -> Result<(), String> {
    let target = match what {
        "privacy" => "ms-settings:privacy-microphone",
        "sound" => "ms-settings:sound",
        "panel" => "mmsys.cpl,1",
        "devices" => "devmgmt.msc",
        _ => return Err("unknown page".into()),
    };
    let (prog, arg) = if target.starts_with("mmsys") { ("control", target) } else if target.ends_with(".msc") { ("mmc", target) } else { ("explorer", target) };
    std::process::Command::new(prog).arg(arg).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[allow(dead_code)]
fn _unused(_: &IConnector) {}
