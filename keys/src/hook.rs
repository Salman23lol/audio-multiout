//! The Win32 shell around [`crate::mapper`]: a low-level keyboard hook that
//! feeds real key events in and injects whatever comes out.
//!
//! A `WH_KEYBOARD_LL` hook only fires on the thread that installed it, and that
//! thread must pump messages. So the engine owns a dedicated thread that
//! installs the hook, runs a message loop, and is controlled by posting thread
//! messages to it. The mapper lives in that thread's local storage, which means
//! the hook callback touches it without locking — important, because Windows
//! silently drops a hook whose callback is too slow.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, MAX_PATH, WPARAM};
use windows::Win32::System::Threading::{
    GetCurrentThread, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, SetThreadPriority,
    THREAD_PRIORITY_ABOVE_NORMAL,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetMessageW,
    GetWindowThreadProcessId, HHOOK, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW,
    KillTimer, SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_KEYDOWN, WM_QUIT, WM_SYSKEYDOWN,
    WM_TIMER,
};

use crate::config::KeyConfig;
use crate::keycode::Key;
use crate::mapper::{Decision, Mapper, Synth};

/// Raw callback invocations, counted before anything else can go wrong.
/// Process-global rather than per-engine, so it still counts even if the
/// thread-local state is somehow missing.
pub static RAW_EVENTS: AtomicU64 = AtomicU64::new(0);

/// Stamped into every event we inject so the hook can recognise its own work
/// and pass it through untouched instead of remapping it again.
const SIGNATURE: usize = 0x4B45_5953; // "KEYS"

/// Posted to the hook thread when the configuration changes.
const WM_RELOAD: u32 = WM_APP + 1;
/// Posted to ask the hook thread to shut down.
const WM_SHUTDOWN: u32 = WM_APP + 2;

/// How often to reinstall the hook, in milliseconds.
///
/// Windows silently removes a low-level hook whose callback exceeds
/// `LowLevelHooksTimeout` (300ms by default) — no error, no notification, and
/// no API to ask whether you are still hooked. It just stops working forever.
/// A busy machine during app startup is enough to trigger it. Reinstalling on
/// a timer costs microseconds and means a silent removal heals by itself
/// instead of leaving the user with a mapper that quietly does nothing.
const REHOOK_INTERVAL_MS: u32 = 3000;

/// How often to check whether a held-back single tap is now due. Short enough
/// that the delay a user feels is the double-tap window itself, not this.
const TAP_POLL_MS: u32 = 25;

/// Counters and live state the UI reads.
#[derive(Default)]
pub struct Stats {
    /// Every key event the hook was handed, remapped or not. If this stays at
    /// zero while you type, the hook is installed but not receiving input.
    pub seen: AtomicU64,
    /// Key events that were changed or swallowed rather than passed through.
    pub remapped: AtomicU64,
    /// Executable owning the foreground window, e.g. `code.exe`.
    pub foreground: Mutex<Option<String>>,
    /// Name of the profile currently in effect.
    pub profile: Mutex<Option<String>>,
    /// Layers currently held down.
    pub layers: Mutex<Vec<String>>,
    /// Keys physically down right now, by name. Lets the UI light up the
    /// on-screen keyboard as you type.
    pub pressed: Mutex<Vec<String>>,
    /// How many times the hook has been reinstalled by the watchdog.
    pub rehooks: AtomicU64,
}

struct Shared {
    stats: Stats,
    /// Set by [`KeyEngine::set_config`]; picked up by the hook thread on
    /// `WM_RELOAD`. A mutex is fine here: it is only touched on reconfigure,
    /// never per keystroke.
    pending: Mutex<Option<KeyConfig>>,
}

struct HookState {
    mapper: Mapper,
    shared: Arc<Shared>,
    /// Layer triggers as of the last time `shared.stats.layers` was published.
    /// Lets the callback skip both the allocation and the mutex on the vast
    /// majority of keystrokes, where the held layers have not changed.
    published_layers: Vec<Key>,
}

thread_local! {
    static STATE: RefCell<Option<HookState>> = const { RefCell::new(None) };
    static HOOK: RefCell<Option<HHOOK>> = const { RefCell::new(None) };
}

/// The double-click time the user has set in Windows.
///
/// Muscle memory for "twice, quickly" is already trained by the mouse, so
/// matching it beats any number picked here.
pub fn system_double_tap_ms() -> u64 {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
    unsafe { GetDoubleClickTime() as u64 }
}

/// A running keyboard hook. Dropping it removes the hook and restores the
/// keyboard to normal.
pub struct KeyEngine {
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
    shared: Arc<Shared>,
}

impl KeyEngine {
    /// Install the hook and start remapping.
    pub fn start(config: KeyConfig) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            stats: Stats::default(),
            pending: Mutex::new(None),
        });

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        let thread_shared = shared.clone();

        let handle = std::thread::Builder::new()
            .name("multiout-keys".into())
            .spawn(move || run_hook_thread(config, thread_shared, ready_tx))
            .map_err(|e| format!("spawning the keyboard thread: {e}"))?;

        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                handle: Some(handle),
                shared,
            }),
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => {
                let _ = handle.join();
                Err("the keyboard thread stopped before it started".into())
            }
        }
    }

    /// Replace the configuration without dropping the hook, so remapping keeps
    /// working while the user edits it.
    pub fn set_config(&self, config: KeyConfig) {
        *self.shared.pending.lock().unwrap() = Some(config);
        // Safety: posting a message to a thread id is always sound; a failure
        // just means the thread has already gone.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_RELOAD, WPARAM(0), LPARAM(0));
        }
    }

    pub fn stats(&self) -> &Stats {
        &self.shared.stats
    }

    /// Keys held right now, checked against the real keyboard.
    ///
    /// The hook only sees a key go up if it is still installed and the event
    /// reaches it; a key released during a focus change, or while the hook was
    /// being reinstalled, would otherwise stay lit on screen forever. Windows
    /// knows the truth, so ask it and drop anything that has since come up.
    pub fn held_keys(&self) -> Vec<String> {
        let mut held = self.shared.stats.pressed.lock().unwrap();
        held.retain(|name| match Key::parse(name) {
            Some(k) => unsafe { GetAsyncKeyState(k.code() as i32) as u16 & 0x8000 != 0 },
            None => false,
        });
        held.clone()
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_SHUTDOWN, WPARAM(0), LPARAM(0));
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for KeyEngine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_hook_thread(
    config: KeyConfig,
    shared: Arc<Shared>,
    ready: std::sync::mpsc::Sender<Result<u32, String>>,
) {
    unsafe {
        // Give the hook thread a little headroom: a starved callback is what
        // gets the hook silently removed in the first place.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);

        let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready.send(Err(format!("installing the keyboard hook: {e}")));
                return;
            }
        };
        HOOK.with(|h| *h.borrow_mut() = Some(hook));

        let mut mapper = Mapper::new(config);
        mapper.set_foreground(foreground_exe());
        *shared.stats.foreground.lock().unwrap() = foreground_exe();
        publish_profile(&mapper, &shared);

        STATE.with(|s| {
            *s.borrow_mut() = Some(HookState {
                mapper,
                shared: shared.clone(),
                published_layers: Vec::new(),
            })
        });

        // Watch for the foreground window changing, so per-app profiles follow
        // along. OUTOFCONTEXT keeps the callback on this thread.
        let win_event = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        // Thread timers (no window) post WM_TIMER straight to this queue.
        let rehook_timer = SetTimer(None, 0, REHOOK_INTERVAL_MS, None);
        let tap_timer = SetTimer(None, 0, TAP_POLL_MS, None);

        let thread_id = windows::Win32::System::Threading::GetCurrentThreadId();
        let _ = ready.send(Ok(thread_id));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            match msg.message {
                WM_RELOAD => {
                    if let Some(cfg) = shared.pending.lock().unwrap().take() {
                        STATE.with(|s| {
                            if let Some(st) = s.borrow_mut().as_mut() {
                                st.mapper.set_config(cfg);
                                publish_profile(&st.mapper, &st.shared);
                            }
                        });
                    }
                }
                WM_TIMER if msg.wParam.0 == tap_timer => {
                    // Fire a deferred single tap once its window has closed.
                    let now = GetTickCount() as u64;
                    let synth = STATE.with(|s| match s.borrow_mut().as_mut() {
                        Some(st) => st.mapper.poll(now),
                        None => Vec::new(),
                    });
                    if !synth.is_empty() {
                        send(&synth);
                    }
                }
                WM_TIMER => {
                    // Unhook then rehook. Doing it in this order means the two
                    // hooks are never both in the chain, which would process
                    // every key twice; the gap is microseconds wide.
                    HOOK.with(|h| {
                        let mut slot = h.borrow_mut();
                        if let Some(old) = slot.take() {
                            let _ = UnhookWindowsHookEx(old);
                        }
                        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0) {
                            Ok(new) => {
                                *slot = Some(new);
                                shared.stats.rehooks.fetch_add(1, Ordering::Relaxed);
                            }
                            // Leave it empty and try again on the next tick.
                            Err(_) => *slot = None,
                        }
                    });
                }
                WM_SHUTDOWN | WM_QUIT => break,
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }

        if rehook_timer != 0 {
            let _ = KillTimer(None, rehook_timer);
        }
        if tap_timer != 0 {
            let _ = KillTimer(None, tap_timer);
        }
        if !win_event.is_invalid() {
            let _ = UnhookWinEvent(win_event);
        }
        // The watchdog may have replaced the original handle by now.
        HOOK.with(|h| {
            if let Some(current) = h.borrow_mut().take() {
                let _ = UnhookWindowsHookEx(current);
            }
        });
        STATE.with(|s| *s.borrow_mut() = None);
    }
}

fn publish_profile(mapper: &Mapper, shared: &Shared) {
    let name = mapper
        .config()
        .profile_for(shared.stats.foreground.lock().unwrap().as_deref())
        .map(|p| p.name.clone());
    *shared.stats.profile.lock().unwrap() = name;
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    let exe = foreground_exe();
    STATE.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            *st.shared.stats.foreground.lock().unwrap() = exe.clone();
            st.mapper.set_foreground(exe);
            let shared = st.shared.clone();
            publish_profile(&st.mapper, &shared);
        }
    });
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    RAW_EVENTS.fetch_add(1, Ordering::Relaxed);
    if code < 0 {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };

    // Our own injected events must never be remapped again.
    if info.dwExtraInfo == SIGNATURE {
        return unsafe { CallNextHookEx(None, code, wparam, lparam) };
    }

    let down = wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN;
    let key = Key(info.vkCode as u16);

    let decision = STATE.with(|s| match s.borrow_mut().as_mut() {
        None => Decision::default(),
        Some(st) => {
            st.shared.stats.seen.fetch_add(1, Ordering::Relaxed);
            // Track what is held so the UI can mirror the real keyboard.
            {
                let mut held = st.shared.stats.pressed.lock().unwrap();
                let name = key.name();
                if down {
                    if !held.iter().any(|k| *k == name) {
                        held.push(name);
                    }
                } else {
                    held.retain(|k| *k != name);
                }
            }

            let d = st.mapper.on_key_at(key, down, info.time as u64);
            if d.swallow {
                st.shared.stats.remapped.fetch_add(1, Ordering::Relaxed);
            }
            // Only touch the display state when the held layers actually
            // change. Everything else here is a few comparisons.
            if st.mapper.triggers_differ(&st.published_layers) {
                st.published_layers.clear();
                st.published_layers.extend(st.mapper.active_triggers());
                *st.shared.stats.layers.lock().unwrap() = st.mapper.active_layer_names();
            }
            d
        }
    });

    if !decision.synth.is_empty() {
        send(&decision.synth);
    }

    if decision.swallow {
        LRESULT(1)
    } else {
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }
}

/// Keys that need the extended-key flag, or applications receive the wrong one
/// — arrows would arrive as numpad digits, for instance.
fn is_extended(vk: u16) -> bool {
    use crate::keycode::*;
    matches!(
        vk,
        0x21..=0x28      // PageUp/PageDown/End/Home/arrows
            | 0x2D | 0x2E // Insert, Delete
            | 0x2C        // PrintScreen
            | 0x90        // NumLock
            | 0x6F        // Numpad divide
            | VK_RCONTROL
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
            | 0x5D        // Menu
            | 0xA6..=0xB7 // browser and media keys
    )
}

fn key_input(vk: u16, up: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if is_extended(vk) {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SIGNATURE,
            },
        },
    }
}

/// One UTF-16 unit typed as a Unicode event, which bypasses the keyboard
/// layout entirely — the text arrives the same on any layout.
fn char_input(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: SIGNATURE,
            },
        },
    }
}

fn send(synth: &[Synth]) {
    let mut inputs: Vec<INPUT> = Vec::with_capacity(synth.len() * 2);
    for s in synth {
        match s {
            Synth::Down(k) => inputs.push(key_input(k.code(), false)),
            Synth::Up(k) => inputs.push(key_input(k.code(), true)),
            Synth::Text(text) => {
                for unit in text.encode_utf16() {
                    inputs.push(char_input(unit, false));
                    inputs.push(char_input(unit, true));
                }
            }
        }
    }
    if inputs.is_empty() {
        return;
    }
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Executable name of the foreground window, lowercased, e.g. `code.exe`.
fn foreground_exe() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        ok.ok()?;

        let path = String::from_utf16_lossy(&buf[..len as usize]);
        Some(
            path.rsplit(['\\', '/'])
                .next()
                .unwrap_or(&path)
                .to_lowercase(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_and_right_hand_modifiers_are_extended() {
        // Without the extended flag these arrive as numpad keys.
        for name in ["Left", "Right", "Up", "Down", "Home", "End", "Insert", "Delete"] {
            let k = Key::parse(name).unwrap();
            assert!(is_extended(k.code()), "{name} should be extended");
        }
        assert!(is_extended(Key::parse("RightCtrl").unwrap().code()));
        assert!(is_extended(Key::parse("RightAlt").unwrap().code()));
        assert!(is_extended(Key::parse("MediaPlayPause").unwrap().code()));
    }

    #[test]
    fn ordinary_keys_are_not_extended() {
        for name in ["A", "1", "F5", "Space", "LeftCtrl", "LeftShift", "Numpad4"] {
            let k = Key::parse(name).unwrap();
            assert!(!is_extended(k.code()), "{name} should not be extended");
        }
    }
}
