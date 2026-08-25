// audio-multiout — the floating room panel.
//
// The window this runs in exists only while the main one is away and a room is
// live; the backend creates and destroys it, and this page never has to
// wonder whether it should be here. All it does is read the same room state
// the Network Rooms page reads, once a second, and offer the two or three
// things worth doing without the app back.
//
// It shares the main page's stylesheet and icon set but none of its code: a
// panel that had to load the whole interface to draw four words would be a
// second copy of the app running behind a pill.

const invoke = window.__TAURI__.core.invoke;
const panelWindow = window.__TAURI__.window.getCurrentWindow();

const panel = document.getElementById("panel");

/// What the last poll said, and what was drawn from it. A poll that changes
/// nothing leaves the DOM alone, so the live dot is never caught mid-pulse and
/// restarted once a second.
let rooms = null;
let painted = "";

/* ------------------------------------------------------------------ utils */

// The same two helpers the main page builds its DOM with, kept here because
// the panel loads none of it.

function h(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
}

function btn(cls, label, onClick, iconName, iconSize = 13) {
  const b = h("button", cls);
  if (iconName) b.append(icon(iconName, iconSize));
  if (label) b.append(h("span", null, label));
  b.addEventListener("click", onClick);
  return b;
}

/* ------------------------------------------------------------------ state */

async function tick() {
  try {
    rooms = await invoke("rooms_state");
  } catch {
    // A backend that will not answer is not worth guessing at. The panel is
    // about to be taken off the screen by the same state it could not read.
    return;
  }
  const now = signature();
  if (now === painted) return;
  painted = now;
  render();
}

/// Everything the panel actually shows, in one string.
function signature() {
  const host = rooms && rooms.hosting;
  const listen = rooms && rooms.listening;
  if (host) return `h|${host.room}|${host.receivers.length}`;
  if (listen) return `l|${listen.room}|${listen.state}|${listen.muted}|${listen.device}`;
  return "none";
}

/* ----------------------------------------------------------------- render */

function render() {
  const host = rooms && rooms.hosting;
  const listen = rooms && rooms.listening;
  // No room means the panel is on its way out. Leaving the last frame up for
  // the moment that takes is better than blanking it first.
  if (!host && !listen) return;

  panel.replaceChildren(...(host ? hosting(host) : listening(listen)));
  paintIcons(panel);
}

function hosting(room) {
  const n = room.receivers.length;
  const listeners =
    n === 0 ? "nobody listening yet" : n === 1 ? "1 listening" : `${n} listening`;

  const acts = h("div", "acts");
  acts.append(btn("btn sm", "Open", () => openApp(), "monitor"));
  acts.append(
    btn("btn sm danger", "Close room", async () => {
      await invoke("stop_hosting").catch(() => {});
      await tick();
    }, "power"),
  );

  return [headRow(room.room, listeners, "green", true, "good", "live"), acts];
}

function listening(room) {
  // The state word is the honest one the backend uses; the dot only pulses
  // while there is actually sound coming out.
  const tone =
    room.state === "playing" ? "green" : room.state === "reconnecting" ? "amber" : "grey";
  const sub = room.muted ? "muted here" : room.device;

  const acts = h("div", "acts");
  acts.append(btn("btn sm", "Open", () => openApp(), "monitor"));
  acts.append(
    btn("btn sm", room.muted ? "Unmute" : "Mute", async () => {
      // Local to this machine, exactly as it is on the page: it changes what
      // is played here, never what the host sends.
      await invoke("set_room_volume", { gain: null, muted: !room.muted }).catch(() => {});
      await tick();
    }, room.muted ? "speakerOff" : "speaker"),
  );
  acts.append(
    btn("btn sm danger", "Leave", async () => {
      await invoke("leave_room").catch(() => {});
      await tick();
    }, "power"),
  );

  return [
    headRow(room.room || "Room", sub, tone, room.state === "playing", room.state, room.state),
    acts,
  ];
}

/// The head of the panel: a dot, what the room is called, and one word for
/// what it is doing.
///
/// Not called `top`: a script's function declarations become properties of the
/// window, and that one is already spoken for and cannot be replaced.
function headRow(name, sub, tone, pulse, healthClass, healthText) {
  const row = h("div", "top");
  row.append(h("span", `dot ${tone}${pulse ? " live" : ""}`));

  const who = h("button", "who");
  who.append(h("span", "name", name));
  who.append(h("span", "sub", sub));
  who.title = "Open Network Rooms";
  // Pressing the name of a room asks for the room, not the dashboard.
  who.addEventListener("click", () => openApp("rooms"));
  row.append(who);

  row.append(h("span", `health ${healthClass}`, healthText));
  return row;
}

/// Bring the app back. The panel goes with it: showing the window is one of
/// the moments the backend decides this window should no longer exist.
function openApp(view) {
  invoke("open_main_window", { view: view || null }).catch(() => {});
}

/* --------------------------------------------------------------- position */

/// Remember where the panel was dragged to.
///
/// The window is built afresh every time a room opens, so without this it
/// would come back in the corner however many times it had been moved out of
/// the way. Written on a trailing timer: one drag is hundreds of move events,
/// and each one would otherwise be a write to the settings file.
let moveTimer = null;

async function watchPosition() {
  await panelWindow.onMoved(() => {
    clearTimeout(moveTimer);
    moveTimer = setTimeout(remember, 500);
  });
}

async function remember() {
  try {
    const [pos, scale] = await Promise.all([
      panelWindow.outerPosition(),
      panelWindow.scaleFactor(),
    ]);
    // Logical pixels, because that is the unit the window was placed in.
    // Storing the physical ones would move the panel across the screen every
    // time it came back on a display at a different scaling.
    await invoke("set_mini_position", { x: pos.x / scale, y: pos.y / scale });
  } catch {
    // Somewhere to sit is a convenience, not a feature. Losing it is not
    // worth saying anything about on a panel this size.
  }
}

/* ------------------------------------------------------------------- boot */

async function boot() {
  // The panel follows the app's theme rather than having one of its own. Read
  // once: the theme is chosen on a page that only exists while the window is
  // here, and this window only exists while it is not.
  try {
    const settings = await invoke("get_settings");
    if (settings && settings.theme) document.documentElement.dataset.theme = settings.theme;
  } catch {
    // The stylesheet's own defaults are the Midnight palette, so an
    // unanswered call costs the panel nothing but the chosen colours.
  }

  await tick();
  setInterval(tick, 1000);
  watchPosition();
}

boot();
