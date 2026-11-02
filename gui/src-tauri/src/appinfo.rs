//! Process-level facts the dashboard shows: uptime, memory, CPU, and a rolling
//! activity log, plus the window controls the custom title bar needs.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Instant;

use serde::Serialize;
use tauri::Manager;

/// How many entries the activity log keeps. Enough to fill the panel and
/// scroll a little; it is a live feed, not an audit trail.
const LOG_CAPACITY: usize = 200;

#[derive(Clone, Serialize)]
pub struct Event {
    /// Local clock time, pre-formatted as HH:MM:SS for display.
    pub at: String,
    /// Which subsystem it came from, used to pick the row's icon and colour.
    pub kind: String,
    pub text: String,
}

pub struct AppInfo {
    started: Instant,
    log: Mutex<VecDeque<Event>>,
    /// Previous CPU sample, so usage is measured over the gap between polls
    /// rather than averaged since launch.
    cpu: Mutex<Option<CpuSample>>,
}

struct CpuSample {
    at: Instant,
    /// Combined kernel + user time, in 100ns units.
    busy: u64,
}

impl Default for AppInfo {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            log: Mutex::new(VecDeque::with_capacity(LOG_CAPACITY)),
            cpu: Mutex::new(None),
        }
    }
}

impl AppInfo {
    pub fn record(&self, kind: &str, text: impl Into<String>) {
        let text = text.into();
        crate::diaglog::write(kind, &text);
        let mut log = self.log.lock().unwrap();
        if log.len() == LOG_CAPACITY {
            log.pop_back();
        }
        log.push_front(Event {
            at: clock_time(),
            kind: kind.to_string(),
            text,
        });
    }

    fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }
}

/// Current local time as HH:MM:SS.
#[cfg(windows)]
pub fn clock_time() -> String {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

#[cfg(not(windows))]
pub fn clock_time() -> String {
    String::from("--:--:--")
}

/// Working set in megabytes.
#[cfg(windows)]
fn memory_mb() -> f32 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;

    unsafe {
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
        .is_ok()
        {
            counters.WorkingSetSize as f32 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }
}

#[cfg(not(windows))]
fn memory_mb() -> f32 {
    0.0
}

/// Total kernel + user CPU time for this process, in 100ns units.
#[cfg(windows)]
fn cpu_busy_100ns() -> Option<u64> {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    unsafe {
        let (mut creation, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .ok()?;
        let to_u64 = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
        Some(to_u64(kernel) + to_u64(user))
    }
}

#[cfg(not(windows))]
fn cpu_busy_100ns() -> Option<u64> {
    None
}

fn cpu_count() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1)
}

#[derive(Serialize)]
pub struct Stats {
    pub uptime: String,
    pub memory_mb: f32,
    pub cpu_percent: f32,
    pub version: String,
}

#[tauri::command]
pub fn app_stats(info: tauri::State<'_, AppInfo>) -> Stats {
    // CPU as a share of one core's worth of time since the previous poll.
    let cpu_percent = match cpu_busy_100ns() {
        None => 0.0,
        Some(busy) => {
            let now = Instant::now();
            let mut prev = info.cpu.lock().unwrap();
            let pct = match prev.as_ref() {
                Some(p) => {
                    let elapsed = now.duration_since(p.at).as_secs_f64();
                    if elapsed <= 0.0 {
                        0.0
                    } else {
                        let busy_secs = (busy.saturating_sub(p.busy)) as f64 / 10_000_000.0;
                        ((busy_secs / elapsed) * 100.0 / cpu_count() as f64) as f32
                    }
                }
                None => 0.0,
            };
            *prev = Some(CpuSample { at: now, busy });
            pct.clamp(0.0, 100.0)
        }
    };

    let secs = info.uptime_secs();
    Stats {
        uptime: format!(
            "{:02}:{:02}:{:02}",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        ),
        memory_mb: memory_mb(),
        cpu_percent,
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

#[tauri::command]
pub fn activity_log(info: tauri::State<'_, AppInfo>) -> Vec<Event> {
    info.log.lock().unwrap().iter().cloned().collect()
}

// ------------------------------------------------------------ window controls
//
// The window is frameless so the title bar can be drawn in HTML; these back the
// buttons at its right-hand end.

#[tauri::command]
pub fn win_minimize(window: tauri::Window) {
    let _ = window.minimize();
}

#[tauri::command]
pub fn win_toggle_maximize(window: tauri::Window) {
    match window.is_maximized() {
        Ok(true) => {
            let _ = window.unmaximize();
        }
        _ => {
            let _ = window.maximize();
        }
    }
}

/// Closing hides to the tray rather than quitting: the whole point of the app
/// is to keep working while out of sight.
/// Whether the window is actually on screen.
///
/// The page is told about hides and shows as they happen, but it also checks
/// here on a slow timer: a missed event would otherwise leave the interface
/// frozen in front of somebody, which is a far worse failure than the idling
/// it is trying to avoid.
#[tauri::command]
pub fn win_visible(window: tauri::Window) -> bool {
    window.is_visible().unwrap_or(true) && !window.is_minimized().unwrap_or(false)
}

#[tauri::command]
pub fn win_hide(window: tauri::Window) {
    // Tell the page first: a hidden window never gets `visibilitychange`, so
    // this is what stops it polling and animating for nobody.
    crate::announce_visibility(window.app_handle(), false);
    // A hide that fails leaves the window on screen with the page believing it
    // is gone — polling stopped, nothing redrawing — which looks far more like
    // a frozen app than like a button that did not work. Swallowing the error
    // is how that becomes impossible to diagnose.
    if let Err(e) = window.hide() {
        window
            .app_handle()
            .state::<AppInfo>()
            .record("app", format!("could not hide the window: {e}"));
        crate::announce_visibility(window.app_handle(), true);
        return;
    }
    // With the window gone, a room that is still running has nothing on screen
    // to say so. This is where the floating panel takes over.
    crate::mini::sync(window.app_handle());
}
