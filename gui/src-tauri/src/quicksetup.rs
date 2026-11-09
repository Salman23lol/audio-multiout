//! Quick setup: the one-click first run.
//!
//! Installs the virtual cable if it is missing, remembers which output Windows
//! used before, points Windows at the cable, routes the cable to the outputs
//! the person ticked, and turns on "resume at login". Every decision that can
//! be made without touching Windows lives in the pure functions at the top, so
//! it can be tested; the command at the bottom only sequences them.

use serde::Serialize;

/// The stages, in the order they run. Names are what the page receives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Cable,
    Remember,
    Default,
    Route,
    Finish,
}

impl Step {
    pub fn as_str(self) -> &'static str {
        match self {
            Step::Cable => "cable",
            Step::Remember => "remember",
            Step::Default => "default",
            Step::Route => "route",
            Step::Finish => "finish",
        }
    }
}

/// What happens after a step fails.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Carry on; the note is shown to the person.
    Continue(String),
    /// Stop the whole run with this outcome.
    Stop(Outcome),
}

/// How a run ended, as the page sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Done,
    /// The driver is in but Windows wants a restart before it shows up.
    Restart,
    /// The UAC prompt was refused.
    Declined,
    Failed,
}

/// The steps a run takes. A machine that already has a cable skips the install.
pub fn plan(cable_present: bool) -> Vec<Step> {
    let mut v = Vec::new();
    if !cable_present {
        v.push(Step::Cable);
    }
    v.extend([Step::Remember, Step::Default, Step::Route, Step::Finish]);
    v
}

/// Sort an install error into restart / declined / other.
pub fn classify_install_error(e: &str) -> Outcome {
    let l = e.to_ascii_lowercase();
    if l.contains("restart") {
        Outcome::Restart
    } else if l.contains("was not started") || l.contains("cancel") || l.contains("0x800704c7") {
        // ShellExecuteEx reports a refused UAC prompt as ERROR_CANCELLED.
        Outcome::Declined
    } else {
        Outcome::Failed
    }
}

/// What a failure at `step` does to the run. Only the Windows default switch
/// is survivable: it has a manual fallback (Sound settings).
pub fn on_failure(step: Step, error: &str) -> Flow {
    match step {
        Step::Cable => Flow::Stop(classify_install_error(error)),
        Step::Default => Flow::Continue(format!(
            "Windows didn't switch automatically. Open Sound settings and choose the cable as your output. ({error})"
        )),
        Step::Remember | Step::Finish => Flow::Continue(error.to_string()),
        Step::Route => Flow::Stop(Outcome::Failed),
    }
}

/// Outputs pre-ticked on the first screen: every real device, never a cable.
pub fn preselect<'a>(devices: impl IntoIterator<Item = (&'a str, bool)>) -> Vec<String> {
    devices
        .into_iter()
        .filter(|(_, cable)| !cable)
        .map(|(n, _)| n.to_string())
        .collect()
}

/// Targets actually routed: the chosen names that are real and present, in
/// the order chosen, without duplicates.
pub fn routable(chosen: &[String], physical: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in chosen {
        if physical.contains(c) && !out.contains(c) {
            out.push(c.clone());
        }
    }
    out
}

/// The output to restore on undo. A cable is never worth remembering (that
/// is what we are about to set), and an earlier real answer is kept when the
/// wizard is run again after it already switched Windows to the cable.
pub fn previous_to_remember(
    current_default: Option<&str>,
    current_is_cable: bool,
    already: Option<&str>,
) -> Option<String> {
    match current_default {
        Some(d) if !current_is_cable => Some(d.to_string()),
        _ => already.map(str::to_string),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum UndoAction {
    /// Make this output the Windows default again.
    Restore(String),
    /// It was remembered but is not plugged in now: pick the first real one.
    Fallback { wanted: String, using: String },
    /// Nothing to restore to.
    Nothing,
}

/// Decide what undo should switch Windows back to.
pub fn undo_plan(previous: Option<&str>, physical: &[String]) -> UndoAction {
    match previous {
        Some(p) if physical.iter().any(|x| x == p) => UndoAction::Restore(p.to_string()),
        Some(p) => match physical.first() {
            Some(f) => UndoAction::Fallback { wanted: p.to_string(), using: f.clone() },
            None => UndoAction::Nothing,
        },
        None => match physical.first() {
            Some(f) => UndoAction::Restore(f.clone()),
            None => UndoAction::Nothing,
        },
    }
}

#[derive(Serialize, Clone)]
pub struct Progress {
    pub step: &'static str,
    pub detail: String,
}

#[derive(Serialize, Default)]
pub struct QuickSetupResult {
    pub outcome: Option<Outcome>,
    pub message: String,
    pub cable: Option<String>,
    pub targets: Vec<String>,
    /// Set when Windows could not be switched automatically.
    pub default_note: Option<String>,
    /// Only one real output: still useful for the equaliser.
    pub single_output: bool,
}

/* ---------------------------------------------------- the command itself -- */

#[cfg(windows)]
mod run {
    use super::*;
    use crate::{AppState, StartRequest, TargetRequest, appinfo, settings, vcable};
    use tauri::{Emitter, Manager};

    fn emit(app: &tauri::AppHandle, step: &'static str, detail: impl Into<String>) {
        let _ = app.emit("quick-setup", Progress { step, detail: detail.into() });
    }

    fn save(app: &tauri::AppHandle, f: impl FnOnce(&mut settings::Settings)) {
        let state = app.state::<AppState>();
        let mut s = state.settings.lock().unwrap();
        f(&mut s);
        let _ = settings::save(app, &s);
        drop(s);
        let _ = app.emit("settings-changed", ());
    }

    fn stop(outcome: Outcome, message: String, mut r: QuickSetupResult) -> QuickSetupResult {
        r.outcome = Some(outcome);
        r.message = message;
        r
    }

    pub fn quick_setup(app: &tauri::AppHandle, chosen: Vec<String>, latency_ms: u32) -> QuickSetupResult {
        let mut r = QuickSetupResult::default();
        let status = match vcable::status() {
            Ok(s) => s,
            Err(e) => return stop(Outcome::Failed, format!("Couldn't read your sound devices: {e}"), r),
        };
        let mut cable = status.cables.first().cloned();
        // Nothing chosen (e.g. resumed after a restart with no saved list):
        // every real output, as the first screen would have ticked.
        let chosen = if chosen.is_empty() {
            preselect(status.endpoints.iter().map(|e| (e.name.as_str(), e.family.is_some())))
        } else {
            chosen
        };
        let latency = if latency_ms == 0 {
            app.state::<AppState>().settings.lock().unwrap().latency_ms
        } else {
            latency_ms
        };

        // Remember the choice now, so a restart in the middle can resume with it.
        save(app, |s| {
            s.targets = chosen.clone();
            s.latency_ms = latency;
        });

        for step in plan(cable.is_some()) {
            emit(app, step.as_str(), "");
            let result: Result<(), String> = match step {
                Step::Cable => {
                    emit(app, "cable", "Installing the free VB-CABLE driver. Windows will ask for permission.");
                    match vcable::install(app) {
                        Ok(name) => {
                            // Prefer the plain stereo cable status() sorts first.
                            cable = vcable::status().ok().and_then(|s| s.cables.first().cloned()).or(Some(name));
                            save(app, |s| s.setup_pending = false);
                            Ok(())
                        }
                        Err(e) => Err(e),
                    }
                }
                Step::Remember => {
                    let current = vcable::status().ok();
                    let def = current.as_ref().and_then(|s| s.default_output.clone());
                    let is_cable = current.as_ref().is_some_and(|s| s.cable_is_default);
                    save(app, |s| {
                        s.previous_default_output = previous_to_remember(
                            def.as_deref(),
                            is_cable,
                            s.previous_default_output.as_deref(),
                        );
                    });
                    Ok(())
                }
                Step::Default => {
                    let name = cable.clone().unwrap_or_default();
                    emit(app, "default", format!("Sending Windows sound to {name}"));
                    vcable::set_default_output(&name).map(|_| ())
                }
                Step::Route => {
                    let physical = vcable::status().map(|s| s.physical).unwrap_or_default();
                    let targets = routable(&chosen, &physical);
                    if targets.is_empty() {
                        Err("None of the chosen outputs are plugged in right now.".into())
                    } else {
                        r.single_output = targets.len() == 1;
                        r.targets = targets.clone();
                        let req = StartRequest {
                            source: cable.clone().unwrap_or_default(),
                            targets: targets
                                .iter()
                                .map(|n| TargetRequest {
                                    gain: app
                                        .state::<AppState>()
                                        .settings
                                        .lock()
                                        .unwrap()
                                        .target_settings
                                        .get(n)
                                        .map(|t| t.gain)
                                        .unwrap_or(1.0),
                                    name: n.clone(),
                                })
                                .collect(),
                            latency_ms: latency,
                        };
                        crate::start_routing(app, req).map(|_| ())
                    }
                }
                Step::Finish => {
                    let hidden = app.state::<AppState>().settings.lock().unwrap().start_hidden;
                    let autostart = multiout_autostart::apply(true, hidden);
                    save(app, |s| {
                        s.auto_mirror = true;
                        s.start_with_windows = autostart.is_ok();
                        s.onboarded = true;
                        s.setup_pending = false;
                    });
                    autostart.map_err(|e| format!("Couldn't add Audio Chill to Windows startup: {e}"))
                }
            };
            if let Err(e) = result {
                match on_failure(step, &e) {
                    Flow::Continue(note) => {
                        if step == Step::Default {
                            r.default_note = Some(note.clone());
                        }
                        emit(app, step.as_str(), note);
                    }
                    Flow::Stop(outcome) => {
                        if outcome == Outcome::Restart {
                            save(app, |s| s.setup_pending = true);
                        }
                        let msg = match outcome {
                            Outcome::Restart => "The driver is installed, but Windows needs one restart before it shows up. Restart your PC and Audio Chill will finish setting up on its own.".to_string(),
                            Outcome::Declined => "Windows didn't get permission to install the driver. Click Try again and choose Yes when Windows asks.".to_string(),
                            _ => e,
                        };
                        app.state::<appinfo::AppInfo>().record("app", format!("Quick setup stopped: {msg}"));
                        return stop(outcome, msg, r);
                    }
                }
            }
        }
        r.cable = cable;
        emit(app, "done", "");
        app.state::<appinfo::AppInfo>().record("app", "Quick setup finished");
        crate::refresh_tray(app);
        stop(Outcome::Done, "You're all set.".into(), r)
    }

    /// Undo: Windows back to the old output, routing off. The cable stays.
    pub fn undo(app: &tauri::AppHandle) -> Result<String, String> {
        let state = app.state::<AppState>();
        state.supervisor.set_wanted(false);
        *state.engine.lock().unwrap() = None;
        let previous = state.settings.lock().unwrap().previous_default_output.clone();
        let physical = vcable::status().map(|s| s.physical).unwrap_or_default();
        let msg = match undo_plan(previous.as_deref(), &physical) {
            UndoAction::Restore(n) => {
                vcable::set_default_output(&n)?;
                format!("Windows sound is back on {n}. Routing stopped.")
            }
            UndoAction::Fallback { wanted, using } => {
                vcable::set_default_output(&using)?;
                format!("{wanted} isn't connected, so Windows sound went to {using}. Routing stopped.")
            }
            UndoAction::Nothing => "Routing stopped. No real output to switch Windows back to.".into(),
        };
        save(app, |s| {
            s.auto_mirror = false;
            s.previous_default_output = None;
            s.setup_pending = false;
        });
        app.state::<appinfo::AppInfo>().record("app", format!("Quick setup undone: {msg}"));
        crate::refresh_tray(app);
        Ok(msg)
    }
}

#[cfg(windows)]
#[tauri::command]
pub async fn quick_setup(app: tauri::AppHandle, targets: Vec<String>, latency_ms: u32) -> Result<QuickSetupResult, String> {
    tauri::async_runtime::spawn_blocking(move || run::quick_setup(&app, targets, latency_ms))
        .await
        .map_err(|e| format!("the setup task did not finish: {e}"))
}

#[cfg(windows)]
#[tauri::command]
pub async fn undo_quick_setup(app: tauri::AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || run::undo(&app))
        .await
        .map_err(|e| format!("the undo task did not finish: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preselect_takes_every_real_output_and_no_cable() {
        let got = preselect([
            ("Headphones (USB)", false),
            ("CABLE Input (VB-Audio Virtual Cable)", true),
            ("Speakers (Realtek)", false),
            ("LG TV (NVIDIA High Definition Audio)", false),
            ("Headset (WH-1000XM4 Hands-Free)", false),
        ]);
        assert_eq!(got, vec!["Headphones (USB)", "Speakers (Realtek)", "LG TV (NVIDIA High Definition Audio)", "Headset (WH-1000XM4 Hands-Free)"]);
    }

    #[test]
    fn plan_skips_the_install_when_a_cable_exists() {
        assert_eq!(plan(false)[0], Step::Cable);
        assert_eq!(plan(true), vec![Step::Remember, Step::Default, Step::Route, Step::Finish]);
    }

    #[test]
    fn failures_stop_or_continue_correctly() {
        assert_eq!(on_failure(Step::Cable, "The driver installed, but ... after a restart."), Flow::Stop(Outcome::Restart));
        assert_eq!(on_failure(Step::Cable, "the installer was not started: The operation was canceled by the user."), Flow::Stop(Outcome::Declined));
        assert_eq!(on_failure(Step::Cable, "could not download the driver"), Flow::Stop(Outcome::Failed));
        assert!(matches!(on_failure(Step::Default, "Windows kept X"), Flow::Continue(_)));
        assert_eq!(on_failure(Step::Route, "x"), Flow::Stop(Outcome::Failed));
        assert!(matches!(on_failure(Step::Finish, "x"), Flow::Continue(_)));
    }

    #[test]
    fn routable_drops_absent_cables_and_duplicates() {
        let phys = vec!["A".to_string(), "B".to_string()];
        let chosen = vec!["B".into(), "CABLE Input".into(), "B".into(), "A".into(), "Gone".into()];
        assert_eq!(routable(&chosen, &phys), vec!["B", "A"]);
    }

    #[test]
    fn previous_default_never_becomes_the_cable() {
        assert_eq!(previous_to_remember(Some("Speakers"), false, None).as_deref(), Some("Speakers"));
        assert_eq!(previous_to_remember(Some("CABLE Input"), true, Some("Speakers")).as_deref(), Some("Speakers"));
        assert_eq!(previous_to_remember(Some("CABLE Input"), true, None), None);
        assert_eq!(previous_to_remember(None, false, Some("X")).as_deref(), Some("X"));
    }

    #[test]
    fn undo_restores_or_falls_back() {
        let phys = vec!["Speakers".to_string(), "Headphones".to_string()];
        assert_eq!(undo_plan(Some("Headphones"), &phys), UndoAction::Restore("Headphones".into()));
        assert_eq!(undo_plan(Some("TV"), &phys), UndoAction::Fallback { wanted: "TV".into(), using: "Speakers".into() });
        assert_eq!(undo_plan(None, &phys), UndoAction::Restore("Speakers".into()));
        assert_eq!(undo_plan(Some("TV"), &[]), UndoAction::Nothing);
    }
}
