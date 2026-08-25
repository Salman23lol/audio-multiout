//! The floating panel: what is left on screen when the window is not.
//!
//! Closing the window hides the app to the tray and everything carries on,
//! which is the whole point of it — but a room is the one thing still running
//! that other people can hear, and with the window away there was nothing on
//! screen to say so. This is a second window, a pill of one, that exists
//! exactly while both of those are true: the main window is hidden and this
//! machine is in a room. It names the room, says what it is doing, and carries
//! the two or three actions worth having without the app back.
//!
//! It is built here rather than declared in `tauri.conf.json` because a window
//! in the static list exists from launch, and this one must not exist at all
//! for most of the app's life.

use std::sync::Mutex;

use tauri::{AppHandle, Emitter, Manager, Monitor, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// How the panel is addressed. Everything else in the app asks for "main".
const LABEL: &str = "mini";

/// Logical size: wide enough for a room name and a row of buttons, short
/// enough to read as a pill somebody left on the desktop rather than a window
/// they now have to manage.
const WIDTH: f64 = 320.0;
const HEIGHT: f64 = 92.0;

/// Gap between the panel and the edge of the screen, for a first appearance
/// nobody has chosen a place for.
const MARGIN: f64 = 24.0;

/// Serialises the decision.
///
/// Two syncs can arrive at once — a hide and a poll land within the same
/// millisecond quite happily — and without this both could look, both find no
/// panel, and both build one.
static DECIDING: Mutex<()> = Mutex::new(());

/// Bring the panel into line with what the app is doing.
///
/// Cheap and idempotent, so it can be called from anywhere either of the two
/// facts it reads might have just changed: the window going away or coming
/// back, and the room state being read.
pub fn sync(app: &AppHandle) {
    let app = app.clone();
    // Building a webview from a synchronous command or a window event handler
    // deadlocks on Windows — WebView2 wants the message loop the caller is
    // standing in — and every caller here is one or the other. A short-lived
    // thread takes the work off that loop and costs nothing next to opening a
    // window.
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = DECIDING.lock().unwrap();
        apply(&app);
    });
}

fn apply(app: &AppHandle) {
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    // Hidden means hidden to the tray. A minimised window is still on the task
    // bar, one click from being back, so it does not need anything floating
    // over the desktop on its behalf.
    let away = !main.is_visible().unwrap_or(true);
    let live = app.state::<crate::AppState>().rooms.live();

    match app.get_webview_window(LABEL) {
        Some(panel) if away && live => {
            // Also how it first appears: it is built hidden, and revealed by
            // the sync its own first poll causes, so nothing is put on screen
            // until the page behind it has a room to draw.
            if !panel.is_visible().unwrap_or(false) {
                let _ = panel.show();
            }
        }
        Some(panel) => {
            // Destroyed, not closed: closing *asks* a window to close, and
            // this app answers every such request by hiding to the tray. A
            // panel told to go away would only go quiet.
            let _ = panel.destroy();
        }
        None if away && live => build(app),
        None => {}
    }
}

fn build(app: &AppHandle) {
    let state = app.state::<crate::AppState>();
    let saved = {
        let s = state.settings.lock().unwrap();
        s.mini_x.zip(s.mini_y)
    };
    let (x, y) = placement(app, saved);

    let built = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("mini.html".into()))
        .title("Audio MultiOut room")
        .inner_size(WIDTH, HEIGHT)
        .position(x, y)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .shadow(true)
        .visible(false)
        .build();

    let panel = match built {
        Ok(panel) => panel,
        Err(e) => {
            app.state::<crate::appinfo::AppInfo>()
                .record("app", format!("the room panel could not open: {e}"));
            return;
        }
    };

    let handle = app.clone();
    panel.on_window_event(move |event| {
        // The app tells the page it is on screen whenever one of its windows
        // takes focus, and this is one of its windows: without saying so
        // again, pressing a button here would wake the hidden interface into
        // polling and redrawing for nobody.
        if let WindowEvent::Focused(true) = event {
            let visible = handle
                .get_webview_window("main")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(true);
            crate::announce_visibility(&handle, visible);
        }
    });
}

/// Where to put the panel: where it was left, if that is still somewhere a
/// screen exists, and otherwise out of the way in the corner.
///
/// The remembered position is checked rather than trusted, because a laptop
/// that was docked when the panel was moved will not always be docked when it
/// comes back, and a panel restored onto a monitor that has gone is a panel
/// nobody can find — or close.
fn placement(app: &AppHandle, saved: Option<(f64, f64)>) -> (f64, f64) {
    let monitors = app.available_monitors().unwrap_or_default();
    if let Some((x, y)) = saved
        && monitors.iter().any(|m| holds(m, x, y))
    {
        return (x, y);
    }

    let corner = app
        .primary_monitor()
        .ok()
        .flatten()
        .or_else(|| monitors.into_iter().next());
    let Some(m) = corner else {
        return (MARGIN, MARGIN);
    };
    // The work area rather than the whole screen, so the panel does not open
    // underneath the task bar.
    let (ox, oy, w, h) = work_area(&m);
    (ox + w - WIDTH - MARGIN, oy + h - HEIGHT - MARGIN)
}

/// One monitor's usable region in logical pixels, as (x, y, width, height).
///
/// Logical throughout, because that is the unit a window is placed in: mixing
/// the two moves the panel across the screen on any machine not at 100%.
fn work_area(m: &Monitor) -> (f64, f64, f64, f64) {
    let scale = m.scale_factor();
    let area = m.work_area();
    let pos = area.position.to_logical::<f64>(scale);
    let size = area.size.to_logical::<f64>(scale);
    (pos.x, pos.y, size.width, size.height)
}

/// Whether a monitor would show a panel placed at this point.
///
/// Half of it hanging over an edge is still somewhere it can be seen and
/// dragged back; the whole of it past the edge is not.
fn holds(m: &Monitor, x: f64, y: f64) -> bool {
    let (ox, oy, w, h) = work_area(m);
    x >= ox - WIDTH / 2.0 && x <= ox + w - WIDTH / 2.0 && y >= oy && y <= oy + h - HEIGHT / 2.0
}

/* ---------------------------------------------------------- commands ----- */

/// Bring the app back, optionally on a particular page.
///
/// Both ways out of the panel come through here. The room name carries a page
/// with it because somebody who presses the name of a room wants the room, not
/// the dashboard; the plain button leaves the app wherever it was.
#[tauri::command]
pub fn open_main_window(app: AppHandle, view: Option<String>) {
    // Showing the window is itself one of the moments the panel is decided
    // again, so this is also what takes it off the screen.
    crate::show_window(&app);
    if let Some(view) = view {
        // The page owns its own navigation; this only says where to be.
        let _ = app.emit("show-view", view);
    }
}

/// Remember where the panel was dragged to.
///
/// The window is built afresh every time a room opens, so without this it
/// would come back in the corner however many times it had been moved out of
/// the way. Coordinates are logical, matching what the builder places it with.
#[tauri::command]
pub fn set_mini_position(
    app: AppHandle,
    state: tauri::State<'_, crate::AppState>,
    x: f64,
    y: f64,
) -> Result<(), String> {
    let mut s = state.settings.lock().unwrap();
    s.mini_x = Some(x);
    s.mini_y = Some(y);
    crate::settings::save(&app, &s)
}
