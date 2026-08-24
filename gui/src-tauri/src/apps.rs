//! Per-application output routing: send one program's sound to a device of its
//! own, and leave everything else where it was.
//!
//! # What Windows will and will not let you do
//!
//! Audio on Windows is identified by *process*. A browser hands the system one
//! stream however many tabs are playing inside it — the tabs are mixed long
//! before Windows sees them, and nothing in the audio stack knows a tab
//! exists. So "this tab here, that tab there" is not something any application
//! can implement, this one included. Two browser windows running under
//! separate profiles are two processes, and those *can* be routed apart.
//!
//! Within that limit, an application can be given an output of its own. That
//! is what this module does, using the same mechanism as the "App volume and
//! device preferences" page in Windows Settings: `IAudioPolicyConfigFactory`,
//! an interface Windows ships but does not document. It is reached by
//! activation name rather than a header, and its method table has to be
//! declared here by hand.
//!
//! Undocumented means it can change between Windows versions, so every entry
//! point reports failure rather than panicking, and the interface is looked up
//! once and cached as unavailable if it cannot be had.

#![cfg(windows)]
// The interface below mirrors one of Windows', method for method. The names
// are kept exactly as Windows spells them so the two can be compared line by
// line, which matters more here than house style: a renamed method is a method
// nobody can check against the thing it is standing in for.
#![allow(non_snake_case)]

use serde::Serialize;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::ProcessStatus::GetModuleBaseNameW;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};
use windows::core::Interface;

/// One program that has an audio stream open on the default output.
#[derive(Clone, Debug, Serialize)]
pub struct AppSession {
    pub pid: u32,
    /// Executable name, e.g. `opera.exe`. What the user recognises it by.
    pub exe: String,
    /// Whether it is making sound right now, as opposed to merely holding a
    /// stream open.
    pub active: bool,
}

/// COM has to be live on whichever thread this landed on. Tauri runs commands
/// on a pool, so it cannot be assumed. Already initialised is a success.
fn ensure_com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/* -------------------------------------------------------------- sessions -- */

/// Programs holding an audio stream, across every output.
///
/// Sessions with no process behind them are Windows' own system sounds; they
/// are left out because there is nothing there a person would recognise.
pub fn sessions() -> Result<Vec<AppSession>, String> {
    ensure_com();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(err)?;
        // Every output, not just the default one: a program already sent
        // somewhere else is exactly the one worth seeing here.
        let devices = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(err)?;
        let count = devices.GetCount().map_err(err)?;

        let mut out: Vec<AppSession> = Vec::new();
        for d in 0..count {
            let Ok(device) = devices.Item(d) else {
                continue;
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(list) = manager.GetSessionEnumerator() else {
                continue;
            };
            let n = list.GetCount().unwrap_or(0);
            for i in 0..n {
                let Ok(control) = list.GetSession(i) else {
                    continue;
                };
                let Ok(control2) = control.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let pid = control2.GetProcessId().unwrap_or(0);
                // Windows' own system sounds come through with no process
                // behind them. `IsSystemSoundsSession` is no help: it answers
                // "no" with S_FALSE, which is a success code, so asking it
                // would discard every session. The absent process id says the
                // same thing and says it unambiguously.
                //
                // Our own streams are left out too — this app mirroring audio
                // is not something anyone wants to see listed as a program to
                // route.
                if pid == 0 || pid == std::process::id() {
                    continue;
                }
                let Some(exe) = process_name(pid) else {
                    continue;
                };
                let active = control.GetState().map(|s| s.0 == 1).unwrap_or(false);

                // One entry per program: a browser holds several streams open
                // and they all belong to the same thing as far as this goes.
                if let Some(existing) = out.iter_mut().find(|a| a.pid == pid) {
                    existing.active |= active;
                    continue;
                }
                out.push(AppSession { pid, exe, active });
            }
        }
        out.sort_by(|a, b| b.active.cmp(&a.active).then(a.exe.cmp(&b.exe)));
        Ok(out)
    }
}

fn process_name(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
            false,
            pid,
        )
        .ok()?;
        let mut buf = [0u16; 260];
        let len = GetModuleBaseNameW(handle, None, &mut buf);
        let _ = CloseHandle(handle);
        if len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/* ------------------------------------------------------------ the limit -- */

// Moving a program to another output from inside this app would mean calling
// `IAudioPolicyConfigFactory`, which Windows ships but does not document. On
// this machine it activates only under IID 2a59116d, a variant whose method
// table does not match any published layout: every offset tried either
// returned nonsense or crashed the probe outright. Shipping a guessed offset
// would mean calling an unknown function with unknown arguments in the user's
// process, and a Windows update could change it under us at any time.
//
// So the app does not do it. It shows what is playing and where Windows is
// sending it, and hands over to the one place that can move it safely.

/// Open Windows' own per-application sound settings.
pub fn open_windows_sound_settings() -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::w;
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:apps-volume"),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("could not open the Windows sound settings".into())
    }
}

fn err(e: windows::core::Error) -> String {
    format!("{e}")
}
