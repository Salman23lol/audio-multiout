//! Keeps the audio routing alive without anybody watching.
//!
//! The user says what should play where; this thread makes it so and keeps it
//! so. It wakes on every device change Windows announces (see
//! [`crate::devnotify`]) and on a one-second tick, compares the wanted
//! routing with what the engine is actually doing, and carries out the steps
//! [`multiout_engine::supervisor::plan`] decides on:
//!
//! - at boot, it waits for the source and outputs to appear — however long
//!   that takes — and starts the moment they do;
//! - an output that fails, stalls or is unplugged is dropped and reopened when
//!   it comes back, without disturbing the others;
//! - a failed capture rebuilds the whole graph;
//! - retries back off from half a second to thirty, and never give up.
//!
//! Every decision goes to the activity feed and the log file, so "it didn't
//! work after a reboot" now leaves an explanation behind.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use multiout_engine::supervisor::{Action, Backoff, Device, Observed, Want, plan};
use multiout_engine::{Engine, EngineConfig, devices};
use tauri::Manager;

use crate::AppState;

/// Why the supervisor is being woken.
pub enum Wake {
    /// Windows reported a device change.
    Devices(String),
    /// The user started, stopped or changed the routing.
    Routing,
}

/// How long an output may go without a callback before it counts as dead.
const STALL: Duration = Duration::from_secs(4);
/// Device changes arrive in bursts; wait for the burst to settle.
const SETTLE: Duration = Duration::from_millis(400);

#[derive(Default)]
pub struct Supervisor {
    /// Whether routing should be running at all. Set by Start and by
    /// auto-start at login; cleared only by the user stopping it.
    wanted: AtomicBool,
    /// One line for the interface: what is happening and why.
    status: Mutex<String>,
    tx: Mutex<Option<Sender<Wake>>>,
}

impl Supervisor {
    pub fn set_wanted(&self, on: bool) {
        self.wanted.store(on, Ordering::SeqCst);
        if !on {
            *self.status.lock().unwrap() = "Stopped".into();
        }
        self.wake(Wake::Routing);
    }

    pub fn wanted(&self) -> bool {
        self.wanted.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }

    pub fn wake(&self, why: Wake) {
        if let Some(tx) = self.tx.lock().unwrap().as_ref() {
            let _ = tx.send(why);
        }
    }
}

/// Start the supervisor thread and the device-change listener.
pub fn spawn(app: &tauri::AppHandle) {
    let (tx, rx) = mpsc::channel();
    *app.state::<AppState>().supervisor.tx.lock().unwrap() = Some(tx.clone());
    let handle = app.clone();
    let _ = std::thread::Builder::new()
        .name("audio-supervisor".into())
        .spawn(move || run(&handle, tx, rx));
}

struct Loop {
    graph: Backoff,
    outputs: HashMap<String, Backoff>,
    /// Last callback count per output and when it last moved.
    alive: HashMap<String, (u64, Instant)>,
    last_status: String,
    /// Names seen at the previous enumeration, for auto-attach.
    known: Option<Vec<String>>,
}

fn run(app: &tauri::AppHandle, tx: Sender<Wake>, rx: Receiver<Wake>) {
    // Registered on this thread and kept alive for as long as it runs.
    #[cfg(windows)]
    let _registration = match crate::devnotify::register(tx) {
        Ok(r) => Some(r),
        Err(e) => {
            note(app, &format!("device notifications unavailable ({e}); checking every second instead"));
            None
        }
    };
    #[cfg(not(windows))]
    drop(tx);

    let mut l = Loop {
        graph: Backoff::default(),
        outputs: HashMap::new(),
        alive: HashMap::new(),
        last_status: String::new(),
        known: None,
    };
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(Wake::Devices(why)) => {
                crate::diaglog::write("device", &why);
                // Let the burst finish, logging what else arrives.
                let until = Instant::now() + SETTLE;
                while let Some(left) = until.checked_duration_since(Instant::now()) {
                    match rx.recv_timeout(left) {
                        Ok(Wake::Devices(why)) => crate::diaglog::write("device", &why),
                        Ok(Wake::Routing) => {}
                        Err(_) => break,
                    }
                }
                // A device event is a fresh chance: do not sit out a backoff
                // that was set while the device was missing.
                l.graph.succeeded();
                l.outputs.clear();
            }
            Ok(Wake::Routing) => {
                l.graph.succeeded();
                l.outputs.clear();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        reconcile(app, &mut l);
    }
}

fn note(app: &tauri::AppHandle, text: &str) {
    app.state::<crate::appinfo::AppInfo>().record("audio", text);
}

fn set_status(app: &tauri::AppHandle, l: &mut Loop, text: String) {
    if l.last_status != text {
        note(app, &text);
        l.last_status = text.clone();
    }
    *app.state::<AppState>().supervisor.status.lock().unwrap() = text;
}

fn reconcile(app: &tauri::AppHandle, l: &mut Loop) {
    let state = app.state::<AppState>();
    let settings = state.settings.lock().unwrap().clone();

    let entries = match devices::output_devices() {
        Ok(e) => e,
        Err(e) => {
            if state.supervisor.wanted() {
                set_status(app, l, format!("Waiting for Windows audio: {e:#}"));
            }
            return;
        }
    };
    let list: Vec<Device> = entries
        .iter()
        .map(|e| Device {
            id: e.id.clone(),
            name: e.name.clone(),
        })
        .collect();
    auto_attach(app, l, &list, &settings);

    if !state.supervisor.wanted() {
        l.last_status.clear();
        return;
    }

    let want = |name: &str| Want {
        id: settings.device_ids.get(name).cloned(),
        name: name.to_string(),
    };
    // No remembered source means "whatever Windows plays to".
    let source = match &settings.source {
        Some(name) => want(name),
        None => match entries.iter().find(|e| e.is_default) {
            Some(e) => Want {
                id: e.id.clone(),
                name: e.name.clone(),
            },
            None => {
                set_status(app, l, "Waiting for a default output".into());
                return;
            }
        },
    };
    let targets: Vec<Want> = settings.targets.iter().map(|n| want(n)).collect();

    let mut slot = state.engine.lock().unwrap();
    let observed = observe(slot.as_ref(), l);
    let actions = plan(&source, &targets, &list, &observed);
    let now = Instant::now();

    // Map a current device name back to the setting it was chosen under, so a
    // headset that came back as "2- …" keeps its volume and voicing.
    let setting_for = |current: &str| {
        let key = targets
            .iter()
            .find(|t| {
                multiout_engine::supervisor::resolve(&list, t).map(|i| list[i].name.as_str())
                    == Some(current)
            })
            .map(|t| t.name.clone())
            .unwrap_or_else(|| current.to_string());
        settings.target_settings.get(&key).cloned().unwrap_or_default()
    };

    let mut changed = false;
    for action in actions {
        match action {
            Action::Wait(msg) => set_status(app, l, msg),
            Action::Stop(why) => {
                *slot = None;
                l.alive.clear();
                note(app, &format!("Routing paused: {why}"));
                changed = true;
            }
            Action::Start { source, targets } | Action::Restart { source, targets, .. }
                if !l.graph.ready(now) =>
            {
                let _ = (source, targets);
            }
            action @ (Action::Start { .. } | Action::Restart { .. }) => {
                let (source, targets) = match action {
                    Action::Restart { reason, source, targets } => {
                        note(app, &format!("Restarting audio: {reason}"));
                        (source, targets)
                    }
                    Action::Start { source, targets } => (source, targets),
                    _ => unreachable!(),
                };
                *slot = None;
                l.alive.clear();
                let src_name = list[source].name.clone();
                let result = Engine::start(EngineConfig {
                    eq: settings.eq.clone(),
                    source,
                    targets: targets
                        .iter()
                        .map(|&i| (i, setting_for(&list[i].name).gain))
                        .collect(),
                    latency_ms: settings.latency_ms.clamp(10, 2000),
                })
                // The engine enumerates again; if the list moved under us it
                // may have opened something else. Better to retry than to
                // capture the wrong device.
                .and_then(|e| {
                    if e.source_name() == src_name {
                        Ok(e)
                    } else {
                        Err(anyhow::anyhow!("the device list changed while starting"))
                    }
                });
                match result {
                    Ok(engine) => {
                        for t in engine.targets() {
                            let s = setting_for(&t.name);
                            let _ = engine.configure_target(&t.name, None, Some(s.muted), Some(s.delay_ms));
                            if let Some(eq) = s.eq {
                                let _ = engine.set_target_eq(&t.name, eq);
                            }
                        }
                        if let Err(e) = state.rooms.retap(&engine) {
                            note(app, &format!("the open room could not follow: {e}"));
                        }
                        let names: Vec<String> = engine.targets().into_iter().map(|t| t.name).collect();
                        set_status(app, l, format!("Playing {} → {}", src_name, names.join(", ")));
                        *slot = Some(engine);
                        l.graph.succeeded();
                        changed = true;
                    }
                    Err(e) => {
                        let wait = l.graph.failed(now);
                        set_status(
                            app,
                            l,
                            format!("Could not start ({e:#}); retrying in {:.1}s", wait.as_secs_f32()),
                        );
                    }
                }
            }
            Action::Remove { name, reason } => {
                if let Some(engine) = slot.as_ref() {
                    let _ = engine.remove_target(&name);
                    l.alive.remove(&name);
                    note(app, &format!("{name} dropped: {reason}"));
                    changed = true;
                }
            }
            Action::Add(name) => {
                let Some(engine) = slot.as_ref() else { continue };
                let backoff = l.outputs.entry(name.clone()).or_default();
                if !backoff.ready(now) {
                    continue;
                }
                let s = setting_for(&name);
                match engine.add_target(&name, s.gain) {
                    Ok(_) => {
                        let _ = engine.configure_target(&name, None, Some(s.muted), Some(s.delay_ms));
                        if let Some(eq) = s.eq {
                            let _ = engine.set_target_eq(&name, eq);
                        }
                        backoff.succeeded();
                        note(app, &format!("{name} connected"));
                        changed = true;
                    }
                    Err(e) => {
                        let wait = backoff.failed(now);
                        note(app, &format!("{name} could not be opened ({e:#}); retrying in {:.1}s", wait.as_secs_f32()));
                    }
                }
            }
        }
    }

    if changed {
        if let Some(engine) = slot.as_ref() {
            let names: Vec<String> = engine.targets().into_iter().map(|t| t.name).collect();
            set_status(app, l, format!("Playing {} → {}", engine.source_name(), names.join(", ")));
        }
        drop(slot);
        crate::refresh_tray(app);
    }
}

/// Read the engine's health, adding outputs that have stopped calling back.
fn observe(engine: Option<&Engine>, l: &mut Loop) -> Observed {
    let Some(engine) = engine else {
        return Observed::default();
    };
    let health = engine.health();
    let now = Instant::now();
    let mut failed = Vec::new();
    for t in &health.targets {
        if let Some(why) = &t.fault {
            failed.push((t.name.clone(), why.clone()));
            continue;
        }
        let entry = l.alive.entry(t.name.clone()).or_insert((t.callbacks, now));
        if entry.0 != t.callbacks {
            *entry = (t.callbacks, now);
        } else if now.duration_since(entry.1) > STALL {
            failed.push((t.name.clone(), "it stopped responding".into()));
        }
    }
    l.alive.retain(|n, _| health.targets.iter().any(|t| &t.name == n));
    Observed {
        running: true,
        source: Some(engine.source_name().to_string()),
        targets: health.targets.iter().map(|t| t.name.clone()).collect(),
        capture_failed: health.capture_fault,
        failed_targets: failed,
    }
}

/// With auto-attach on, a device that appears for the first time joins the
/// remembered outputs. The first enumeration only sets the baseline.
fn auto_attach(app: &tauri::AppHandle, l: &mut Loop, list: &[Device], settings: &crate::settings::Settings) {
    let names: Vec<String> = list.iter().map(|d| d.name.clone()).collect();
    let Some(before) = l.known.replace(names.clone()) else { return };
    if !settings.auto_attach {
        return;
    }
    let fresh: Vec<&String> = names
        .iter()
        .filter(|n| !before.contains(n))
        .filter(|n| !settings.targets.contains(n))
        .filter(|n| settings.source.as_ref() != Some(n))
        .filter(|n| !crate::is_cable(n))
        .collect();
    if fresh.is_empty() {
        return;
    }
    let state = app.state::<AppState>();
    let mut s = state.settings.lock().unwrap();
    for name in fresh {
        s.targets.push(name.clone());
        if let Some(id) = list.iter().find(|d| &d.name == name).and_then(|d| d.id.clone()) {
            s.device_ids.insert(name.clone(), id);
        }
        note(app, &format!("{name} was plugged in and joined the outputs"));
    }
    let _ = crate::settings::save(app, &s);
}
