//! Print every audio session Windows knows about, with the process behind it.
//!
//! Answers one question directly: does a browser present one audio session per
//! tab, and if so, do those sessions belong to different processes? Routing can
//! only ever be as fine-grained as what Windows exposes here.

#[cfg(windows)]
fn main() -> windows::core::Result<()> {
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

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let ndev = devices.GetCount()?;
        println!(
            "{ndev} active outputs
"
        );
        println!(
            "{:<8} {:<28} {:<10} {}",
            "PID", "PROCESS", "STATE", "ON DEVICE"
        );
        println!("{}", "-".repeat(90));

        for d in 0..ndev {
            let device = devices.Item(d)?;
            let dev_id = device
                .GetId()
                .ok()
                .and_then(|p| p.to_string().ok())
                .unwrap_or_default();
            let manager: IAudioSessionManager2 = match device.Activate(CLSCTX_ALL, None) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let sessions = match manager.GetSessionEnumerator() {
                Ok(s) => s,
                Err(_) => continue,
            };
            let count = sessions.GetCount().unwrap_or(0);
            for i in 0..count {
                let Ok(ctl) = sessions.GetSession(i) else {
                    continue;
                };
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                let pid = ctl2.GetProcessId().unwrap_or(0);
                let state = ctl.GetState().map(|s| s.0).unwrap_or(-1);

                let mut name = String::from("(system)");
                if pid != 0 {
                    if let Ok(h) = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                        false,
                        pid,
                    ) {
                        let mut buf = [0u16; 260];
                        let n = GetModuleBaseNameW(h, None, &mut buf);
                        if n > 0 {
                            name = String::from_utf16_lossy(&buf[..n as usize]);
                        }
                        let _ = windows::Win32::Foundation::CloseHandle(h);
                    }
                }
                println!(
                    "{pid:<8} {name:<28} {state:<10} {}",
                    &dev_id[..dev_id.len().min(46)]
                );
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
