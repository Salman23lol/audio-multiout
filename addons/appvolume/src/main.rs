//! App Volume: a slider for every program that is making sound.
//!
//! 0â€“100% is Windows' own per-session volume (ISimpleAudioVolume), so it is
//! exact and costs nothing. Above 100% Windows has no setting, so a boost is
//! done by turning the app's own session down to silence, capturing that one
//! program's audio with process loopback (Windows 10 2004+), and playing it
//! back louder on the same output.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use chill_addon_sdk::{Env, Value, json, log, param, serve};
use ringbuf::traits::Producer;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::core::Interface;

#[derive(Clone)]
struct Session {
    pid: u32,
    exe: String,
    path: String,
    title: String,
    active: bool,
    volume: f32,
    muted: bool,
    peak: f32,
    vols: Vec<ISimpleAudioVolume>,
}

/// Full path to the program, for its icon and its proper name.
fn process_path(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// "FileDescription" from the exe's version info â€” "Spotify", "Google Chrome".
fn friendly(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    use windows::core::{HSTRING, PCWSTR};
    unsafe {
        let p = HSTRING::from(path);
        let size = GetFileVersionInfoSizeW(&p, None);
        if size == 0 { return None }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(&p, None, size, buf.as_mut_ptr() as _).ok()?;
        let mut tr: *mut u16 = std::ptr::null_mut();
        let mut len = 0u32;
        let q = HSTRING::from("\\VarFileInfo\\Translation");
        if !VerQueryValueW(buf.as_ptr() as _, PCWSTR(q.as_ptr()), &mut tr as *mut _ as _, &mut len).as_bool() || len < 4 { return None }
        let lang = *tr; let cp = *tr.add(1);
        let key = HSTRING::from(format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
        let mut val: *mut u16 = std::ptr::null_mut();
        if !VerQueryValueW(buf.as_ptr() as _, PCWSTR(key.as_ptr()), &mut val as *mut _ as _, &mut len).as_bool() || len == 0 { return None }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(val, len as usize)).trim_end_matches('\0').trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

fn process_name(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), windows::core::PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]).rsplit(['\\', '/']).next().unwrap_or("").to_string())
    }
}

/// Every program with an audio session on the default output.
fn sessions() -> Vec<Session> {
    let mut out: Vec<Session> = Vec::new();
    unsafe {
        let Ok(en): windows::core::Result<IMMDeviceEnumerator> = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return out };
        let Ok(devices) = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return out };
        let n = devices.GetCount().unwrap_or(0);
        for d in 0..n {
            let Ok(dev) = devices.Item(d) else { continue };
            let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(list) = mgr.GetSessionEnumerator() else { continue };
            for i in 0..list.GetCount().unwrap_or(0) {
                let Ok(ctl) = list.GetSession(i) else { continue };
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else { continue };
                let pid = ctl2.GetProcessId().unwrap_or(0);
                if pid == 0 || pid == std::process::id() { continue }
                // Audio Chill's own outputs are not an app anyone wants to turn down here.
                if process_name(pid).is_some_and(|n| n.eq_ignore_ascii_case("audio-multiout-gui.exe")) { continue }
                let Ok(vol) = ctl.cast::<ISimpleAudioVolume>() else { continue };
                let Some(exe) = process_name(pid) else { continue };
                let active = ctl.GetState().map(|s| s.0 == 1).unwrap_or(false);
                let volume = vol.GetMasterVolume().unwrap_or(1.0);
                let muted = vol.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                let peak = ctl.cast::<IAudioMeterInformation>().ok().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.0);
                match out.iter_mut().find(|s| s.pid == pid) {
                    Some(s) => { s.active |= active; s.peak = s.peak.max(peak); s.vols.push(vol); }
                    None => {
                        let path = process_path(pid).unwrap_or_default();
                        let title = friendly(&path).unwrap_or_else(|| exe.trim_end_matches(".exe").to_string());
                        out.push(Session { pid, exe, path, title, active, volume, muted, peak, vols: vec![vol] })
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.active.cmp(&a.active).then(a.exe.to_lowercase().cmp(&b.exe.to_lowercase())));
    out
}

/// Boosting one app above 100%.
struct Boost {
    gain: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Boost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

fn default_output_name() -> Option<String> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let dev = en.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        let id = dev.GetId().ok()?.to_string().ok()?;
        multiout_engine::output_devices().ok()?.into_iter().find(|e| e.id.as_deref().is_some_and(|x| x.contains(&id) || id.contains(x))).map(|e| e.name)
    }
}

fn start_boost(pid: u32, gain: f32) -> Result<Boost, String> {
    let out_name = default_output_name().ok_or("no default output")?;
    let g = Arc::new(AtomicU32::new(gain.to_bits()));
    let stop = Arc::new(AtomicBool::new(false));
    let (gg, ss) = (g.clone(), stop.clone());
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let thread = std::thread::Builder::new().name(format!("boost-{pid}")).spawn(move || {
        let _ = wasapi::initialize_mta().ok();
        let fmt = wasapi::WaveFormat::new(32, 32, &wasapi::SampleType::Float, 48_000, 2, None);
        let setup = (|| -> Result<_, String> {
            let mut client = wasapi::AudioClient::new_application_loopback_client(pid, true).map_err(|e| format!("capturing that app: {e}"))?;
            client.initialize_client(&fmt, &wasapi::Direction::Capture, &wasapi::StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 0 }).map_err(|e| e.to_string())?;
            let ev = client.set_get_eventhandle().map_err(|e| e.to_string())?;
            let cap = client.get_audiocaptureclient().map_err(|e| e.to_string())?;
            let (play, prod) = multiout_engine::Playback::open(&out_name, 48_000, 2, 60).map_err(|e| format!("{e:#}"))?;
            client.start_stream().map_err(|e| e.to_string())?;
            Ok((client, ev, cap, play, prod))
        })();
        let (client, ev, cap, _play, mut prod) = match setup {
            Ok(v) => { let _ = tx.send(Ok(())); v }
            Err(e) => { let _ = tx.send(Err(e)); return; }
        };
        let mut q: VecDeque<u8> = VecDeque::new();
        let mut frame: Vec<f32> = Vec::new();
        while !ss.load(Ordering::Relaxed) {
            if ev.wait_for_event(200).is_err() { continue; }
            if cap.read_from_device_to_deque(&mut q).is_err() { break; }
            let gain = f32::from_bits(gg.load(Ordering::Relaxed));
            frame.clear();
            while q.len() >= 4 {
                let (Some(b0), Some(b1), Some(b2), Some(b3)) = (q.pop_front(), q.pop_front(), q.pop_front(), q.pop_front()) else { break };
                let b = [b0, b1, b2, b3];
                // Soft clip so a big boost saturates gently instead of cracking.
                let x = f32::from_le_bytes(b) * gain;
                frame.push(x / (1.0 + x.abs() * 0.25).max(1.0));
            }
            prod.push_slice(&frame);
        }
        let _ = client.stop_stream();
    }).map_err(|e| e.to_string())?;
    match rx.recv() {
        Ok(Ok(())) => Ok(Boost { gain: g, stop, thread: Some(thread) }),
        Ok(Err(e)) => { let _ = thread.join(); Err(e) }
        Err(_) => Err("the boost thread stopped".into()),
    }
}

fn main() {
    let env = Env::from_args();
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    // Boosts by executable name, so they survive the app restarting.
    let mut boosts: BTreeMap<String, (u32, Boost)> = BTreeMap::new();
    serve(&env, |method, params| match method {
        "list" => {
            let list = sessions();
            Ok(json!(list.iter().map(|s| {
                let boost = boosts.get(&s.exe.to_lowercase()).map(|(_, b)| f32::from_bits(b.gain.load(Ordering::Relaxed)));
                json!({ "pid": s.pid, "exe": s.exe, "title": s.title, "path": s.path, "active": s.active, "peak": s.peak,
                        "volume": boost.unwrap_or(s.volume), "muted": s.muted, "boosted": boost.is_some() })
            }).collect::<Vec<_>>()))
        }
        "set" => {
            let pid: u32 = param(&params, "pid")?;
            let volume: f32 = clamp_volume(param::<f32>(&params, "volume")?);
            let list = sessions();
            let s = list.iter().find(|s| s.pid == pid).ok_or("that app has stopped")?;
            let key = s.exe.to_lowercase();
            if volume > 1.0 {
                // Silence the original and replay it louder.
                for v in &s.vols { unsafe { let _ = v.SetMasterVolume(0.0, std::ptr::null()); } }
                match boosts.get(&key) {
                    Some((p, b)) if *p == pid => b.gain.store(volume.to_bits(), Ordering::Relaxed),
                    _ => {
                        boosts.remove(&key);
                        match start_boost(pid, volume) {
                            Ok(b) => { boosts.insert(key, (pid, b)); }
                            Err(e) => {
                                for v in &s.vols { unsafe { let _ = v.SetMasterVolume(1.0, std::ptr::null()); } }
                                log(&format!("boost failed for {}: {e}", s.exe));
                                return Err(format!("Boosting above 100% needs Windows 10 version 2004 or newer: {e}"));
                            }
                        }
                    }
                }
            } else {
                boosts.remove(&key);
                for v in &s.vols { unsafe { let _ = v.SetMasterVolume(volume, std::ptr::null()); } }
            }
            Ok(Value::Null)
        }
        "mute" => {
            let pid: u32 = param(&params, "pid")?;
            let muted: bool = param(&params, "muted")?;
            let list = sessions();
            let s = list.iter().find(|s| s.pid == pid).ok_or("that app has stopped")?;
            for v in &s.vols { unsafe { let _ = v.SetMute(muted, std::ptr::null()); } }
            Ok(Value::Null)
        }
        "icon" => {
            let path: String = param(&params, "path")?;
            icon_png(&path).map(Value::String)
        }
        "summary" => Ok(json!({ "running": true, "text": format!("{} apps", sessions().len()) })),
        other => Err(format!("unknown method {other}")),
    });
    // Leaving: put every boosted app back to full volume.
    for (_, (pid, b)) in std::mem::take(&mut boosts) {
        drop(b);
        if let Some(s) = sessions().into_iter().find(|s| s.pid == pid) {
            for v in &s.vols { unsafe { let _ = v.SetMasterVolume(1.0, std::ptr::null()); } }
        }
    }
}

/// The program's own icon as a PNG data URI, for the mixer row.
fn icon_png(path: &str) -> Result<String, String> {
    use windows::Win32::Graphics::Gdi::{BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits, SelectObject, CreateDIBSection, BI_RGB};
    use windows::Win32::UI::Shell::ExtractIconExW;
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, DI_NORMAL, HICON};
    use windows::core::HSTRING;
    const S: i32 = 48;
    unsafe {
        let mut large = HICON::default();
        let n = ExtractIconExW(&HSTRING::from(path), 0, Some(&mut large), None, 1);
        if n == 0 || large.is_invalid() { return Err("no icon".into()) }
        let dc = CreateCompatibleDC(None);
        let mut bi = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: S, biHeight: -S, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &mut bi, DIB_RGB_COLORS, &mut bits, None, 0).map_err(|e| e.to_string())?;
        let old = SelectObject(dc, bmp.into());
        let _ = DrawIconEx(dc, 0, 0, large, S, S, 0, None, DI_NORMAL);
        let mut px = vec![0u8; (S * S * 4) as usize];
        GetDIBits(dc, bmp, 0, S as u32, Some(px.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
        SelectObject(dc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        let _ = DestroyIcon(large);
        for c in px.chunks_exact_mut(4) { c.swap(0, 2); }
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, S as u32, S as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().and_then(|mut w| w.write_image_data(&px)).map_err(|e| e.to_string())?;
        }
        use base64::Engine;
        Ok(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)))
    }
}

/// Max gain the add-on accepts (4x = +12 dB boost).
const MAX_VOLUME: f32 = 4.0;

/// Clamp a requested volume to 0..=MAX_VOLUME; NaN becomes 1.0 (unity).
fn clamp_volume(v: f32) -> f32 {
    if v.is_nan() { 1.0 } else { v.clamp(0.0, MAX_VOLUME) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clamps() {
        assert_eq!(clamp_volume(-1.0), 0.0);
        assert_eq!(clamp_volume(0.5), 0.5);
        assert_eq!(clamp_volume(9.0), 4.0);
        assert_eq!(clamp_volume(f32::NAN), 1.0);
    }
}
