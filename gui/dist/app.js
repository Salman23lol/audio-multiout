// audio-multiout — Audio & Input Control Hub.
//
// One state object holds everything the backend told us; every view is a pure
// render of it. Polling refreshes the state and re-renders the active view, so
// the dashboard tracks reality without any view keeping its own copy.

const invoke = window.__TAURI__.core.invoke;

const S = {
  devices: [],
  audio: { running: false, levels: [], dropped: 0, gaps: 0, source_name: null },
  routing: null, // description of the running graph, from start()
  keys: { enabled: false, profiles: [] },
  keysStatus: { running: false, layers: [], remapped: 0, seen: 0 },
  stats: { uptime: "00:00:00", memory_mb: 0, cpu_percent: 0, version: "" },
  log: [],
  settings: {},
  keyNames: [],
  // Per-application routing, read only while its page is open.
  appSessions: [],
  // Network rooms, read only while their page is open.
  rooms: { can_host: false, hosting: null, listening: null, discovered: [], discovery_error: null },
  roomForm: { name: "", address: "", invite: "", device: "", myName: "", server: "" },
  // Which of the rooms page's explanations have been asked for. Nothing there
  // explains itself unprompted; the words are behind a `?` per panel.
  roomHints: new Set(),
  // Whether the room key is spelled out rather than elided, and whether the
  // internet-access block has been opened for setting up.
  roomKeyShown: false,
  roomSetup: false,
  // One line for where a remote join has got to. It lives here rather than in
  // the backend because the join call blocks until it lands or fails — until
  // it returns there is nothing over there to poll.
  roomBusy: null,
  // Outputs as Windows sees them, and whether a virtual cable is in play.
  vin: null,
  vinLoading: false,
  /// Set once the outputs have been read, so a machine that cannot be read
  /// is not asked again on every frame.
  vinTried: false,
  // The real output Windows used before the cable took over, so the chain can
  // be handed back to exactly where it came from.
  vinPrevious: null,
  // Which step of the driver install is running, for the progress line.
  cableStage: null,
  // UI-only
  view: "dashboard",
  // Install state read from the machine by setup_status, never assumed.
  setup: null,
  setupBusy: null,
  setupLoading: false,
  setupTried: false,
  // Which walkthrough step is showing, or null when it is closed.
  onboard: null,
  // What the uninstall screen has ticked, and what a run of it reported.
  removePick: { startup: true, shortcuts: true, config: false },
  removeConfirm: false,
  removeResults: null,
  // Cursor schemes, read only while their page is open. `cursorPreview` is the
  // pack being tried on, which is a place in the page rather than a setting.
  cursors: null,
  cursorsLoading: false,
  cursorsTried: false,
  cursorError: null,
  cursorBusy: false,
  cursorSearch: "",
  cursorFilter: "all",
  cursorPreview: null,
  // What the last update check found, whether one is running, and why the
  // last one failed. Kept apart: an error must not erase the answer before it.
  update: null,
  // Which step of downloading-and-running the installer is in force, or null.
  installStage: null,
  // Which chain the Equaliser page edits: null for the master chain, or an
  // output device's name for its own voicing.
  eqTarget: null,
  // The version this launch replaced, on the first launch after an update.
  // Cleared when the banner is dismissed; gone on its own by the next launch.
  updatedFrom: null,
  updateBusy: false,
  updateError: null,
  profileIndex: 0,
  selectedKey: "F5",
  selectedDevices: new Set(),
  latency: 80,
  message: null,
  messageOk: false,
  busy: new Set(),
};

let saveTimer = null;
/// True from the moment the equaliser is touched until its save lands, so the
/// poll knows not to overwrite a value that has not been written yet.
let eqDirty = false;
/// Set once the buffer has been changed by hand: the saved value stays stale
/// until routing starts and writes it, and must not be adopted before then.
let latencyTouched = false;
let pollTimer = null;
let meterTimer = null;
let watchdogTimer = null;

/* ------------------------------------------------------------------ utils */

function h(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined) n.textContent = text;
  return n;
}

function el(tag, cls, ...kids) {
  const n = h(tag, cls);
  for (const k of kids) if (k) n.append(k);
  return n;
}

/* ------------------------------------------------------------- dropdown --
 *
 * Native <select> is unusable here: WebView2 draws its popup with the OS
 * light theme, so it flashes white over a dark UI and ignores every style.
 * This is a plain div/button menu instead — themed, searchable for the long
 * key list, and closable with Escape or a click outside.
 */

/// True while a menu is open, so the polling re-render leaves it alone.
let ddOpen = false;

function dropdown(options, value, onChange, cfg = {}) {
  const wrap = h("div", `dd${cfg.wide ? " wide" : ""}`);
  const chosen = options.find((o) => o.value === value);

  const button = h("button", "dd-btn");
  if (cfg.disabled) button.disabled = true;
  const val = h("span", "dd-val", chosen ? chosen.label : value || "—");
  button.append(val, icon("chevron", 13, "dd-caret"));
  wrap.append(button);

  const menu = h("div", "dd-menu");
  let search = null;
  // A handful of options is faster to scan than to type; 130 key names is not.
  if (options.length > 12) {
    search = document.createElement("input");
    search.type = "text";
    search.className = "dd-search";
    search.placeholder = "Search…";
    menu.append(search);
  }
  const list = h("div", "dd-list");
  menu.append(list);
  wrap.append(menu);

  function paintList(filter = "") {
    list.innerHTML = "";
    const needle = filter.trim().toLowerCase();
    const shown = options.filter(
      (o) => !needle || o.label.toLowerCase().includes(needle),
    );
    if (!shown.length) {
      list.append(h("div", "dd-none", "No match"));
      return;
    }
    for (const o of shown) {
      const item = h("button", `dd-opt${o.value === value ? " selected" : ""}`);
      const t = h("span", "dd-opt-text");
      t.append(h("span", "dd-opt-label", o.label));
      if (o.detail) t.append(h("span", "dd-opt-detail", o.detail));
      item.append(t);
      if (o.value === value) item.append(icon("check", 13, "dd-tick"));
      item.addEventListener("mousedown", (e) => {
        // mousedown, not click: the outside-click handler would otherwise
        // close the menu before the click landed.
        e.preventDefault();
        close();
        if (o.value !== value) onChange(o.value);
      });
      list.append(item);
    }
    paintIcons(list);
  }

  function close() {
    if (!wrap.classList.contains("open")) return;
    wrap.classList.remove("open");
    ddOpen = false;
    document.removeEventListener("mousedown", onOutside, true);
    document.removeEventListener("keydown", onKey, true);
  }

  function onOutside(e) {
    if (!wrap.contains(e.target)) close();
  }
  function onKey(e) {
    if (e.key === "Escape") {
      e.preventDefault();
      close();
    }
  }

  function open() {
    // Only one menu at a time.
    for (const other of document.querySelectorAll(".dd.open")) {
      other.classList.remove("open");
    }
    paintList("");
    if (search) search.value = "";
    wrap.classList.add("open");
    ddOpen = true;

    // Flip upwards when there is not enough room below.
    const box = button.getBoundingClientRect();
    wrap.classList.toggle("up", window.innerHeight - box.bottom < 240);

    document.addEventListener("mousedown", onOutside, true);
    document.addEventListener("keydown", onKey, true);
    if (search) search.focus();
  }

  button.addEventListener("click", (e) => {
    e.preventDefault();
    e.stopPropagation();
    if (wrap.classList.contains("open")) close();
    else open();
  });
  if (search) search.addEventListener("input", () => paintList(search.value));

  paintList("");
  return wrap;
}

function btn(cls, label, onClick, iconName, iconSize = 15, title) {
  const b = h("button", cls);
  if (iconName) b.append(icon(iconName, iconSize));
  if (label) b.append(h("span", null, label));
  if (title) b.title = title;
  if (onClick) b.addEventListener("click", onClick);
  return b;
}

/* ---------------------------------------------------------------- stepper --
 *
 * Numbers are changed by pressing, not by dragging.
 *
 * A slider is a poor control for a value you want to *set*: it has no visible
 * step, it needs a steady hand, and on a trackpad landing on a particular
 * number is genuinely hard. Arrows move by a fixed amount, holding one repeats,
 * and the value is spelled out in the middle where it can be read at a glance.
 */

/// True while an arrow is held down, so the one-second poll does not replace
/// the DOM out from under a finger.
let stepperHeld = false;

function stepper(cfg) {
  const {
    min,
    max,
    step,
    format = (v) => String(v),
    onChange,
    disabled = false,
    vertical = false,
    title,
  } = cfg;

  // Rounding to the step keeps halves honest: repeated 0.5s on a float
  // otherwise drift into 4.499999999 and print as the wrong number.
  const snap = (v) => {
    const n = Math.round((v - min) / step) * step + min;
    return Number(Math.min(max, Math.max(min, n)).toFixed(4));
  };

  let current = snap(cfg.value);

  const box = h("div", `stepper${vertical ? " vert" : ""}${disabled ? " off" : ""}`);
  if (title) box.title = title;
  const read = h("div", "stepper-value", format(current));
  const less = h("button", "stepper-btn");
  const more = h("button", "stepper-btn");
  less.append(icon(vertical ? "caretDown" : "caretLeft", 12));
  more.append(icon(vertical ? "caretUp" : "caretRight", 12));

  const paint = () => {
    read.textContent = format(current);
    less.disabled = disabled || current <= min;
    more.disabled = disabled || current >= max;
  };

  const nudge = (delta) => {
    const next = snap(current + delta);
    if (next === current) return false;
    current = next;
    paint();
    onChange(current);
    return true;
  };

  // Press, then hold to keep going. The repeat stops on pointer-up anywhere,
  // not just on the button — and gives up if a re-render has replaced the row
  // it belongs to, so a detached node can never keep counting.
  const hold = (button, delta) => {
    let delay = null;
    let repeat = null;
    const stop = () => {
      clearTimeout(delay);
      clearInterval(repeat);
      delay = repeat = null;
      stepperHeld = false;
      window.removeEventListener("pointerup", stop);
    };
    button.addEventListener("pointerdown", (e) => {
      if (button.disabled) return;
      e.preventDefault();
      nudge(delta);
      stepperHeld = true;
      window.addEventListener("pointerup", stop);
      delay = setTimeout(() => {
        repeat = setInterval(() => {
          if (!box.isConnected || !nudge(delta)) stop();
        }, 70);
      }, 380);
    });
    button.addEventListener("pointerleave", stop);
    button.addEventListener("pointercancel", stop);
  };
  hold(less, -step);
  hold(more, step);

  // The readout takes the keyboard, so arrow keys work like the buttons do.
  read.tabIndex = disabled ? -1 : 0;
  read.addEventListener("keydown", (e) => {
    const by = { ArrowLeft: -step, ArrowDown: -step, ArrowRight: step, ArrowUp: step }[e.key];
    if (by === undefined) return;
    e.preventDefault();
    nudge(by);
  });

  paint();
  box.append(vertical ? more : less, read, vertical ? less : more);
  return box;
}

function say(text, ok = false) {
  S.message = text || null;
  S.messageOk = ok;
  render();
}

/* --------------------------------------------------------------- backend */

/// Ticks until the slow half of the state is read again.
let slowCountdown = 0;

/// Read the backend state into `S`.
///
/// It is split by how fast each thing can actually change. Enumerating output
/// devices walks the WASAPI endpoint list *and* asks every endpoint for its
/// mix format; doing that once a second, for a list that only changes when
/// somebody plugs in a headset, was most of what the app cost while idle.
/// The poll takes the cheap half every second and the rest every few seconds;
/// anything the user just did passes `force` and gets everything at once.
async function refresh(force = true) {
  const [audio, keysStatus, stats] = await Promise.all([
    invoke("status").catch(() => S.audio),
    invoke("keys_status").catch(() => S.keysStatus),
    invoke("app_stats").catch(() => S.stats),
  ]);
  S.audio = audio;
  S.keysStatus = keysStatus;
  S.stats = stats;

  if (force || slowCountdown-- <= 0) {
    slowCountdown = 5;
    // Settings belong here rather than on the fast tick: nothing changes them
    // but this app, every call that changes one hands back the new settings,
    // and re-reading the whole file — every remembered device, every per-device
    // gain — once a second only ever confirmed what we already knew.
    const settings = await invoke("get_settings").catch(() => S.settings);
    // Adopting the backend's settings wholesale would undo a change made in
    // the last fraction of a second: the equaliser saves on a short debounce,
    // and a poll landing in that window used to overwrite the new value with
    // the old one and then save *that*. Anything still on its way out stays
    // ours.
    const pendingEq = eqDirty ? S.settings.eq : null;
    const pendingTargets = eqDirty ? S.settings.target_settings : null;
    S.settings = settings;
    if (pendingEq) S.settings.eq = pendingEq;
    if (pendingTargets) S.settings.target_settings = pendingTargets;

    const [devices, keys, log] = await Promise.all([
      invoke("list_devices").catch(() => S.devices),
      invoke("keys_config").catch(() => S.keys),
      invoke("activity_log").catch(() => S.log),
    ]);
    S.devices = devices;
    S.keys = keys;
    S.log = log;
    // Endpoint enumeration walks every device's property store, so it belongs
    // here with the rest of the once-in-a-while reads rather than on the
    // one-second tick.
    if (S.view === "audio") await refreshVin(true);
  }

  if (S.view === "apps") await refreshApps(true);
  if (S.view === "rooms") await refreshRooms(true);
  // The buffer is only written to disk when routing starts, so until then the
  // saved value is the old one and adopting it would undo what was just set.
  // `S.settings`, not the local: settings are only re-read on the slow tick
  // now, so on the other four ticks there is no local to read.
  if (S.settings.latency_ms && !latencyTouched) S.latency = S.settings.latency_ms;
  if (S.settings.theme && document.documentElement.dataset.theme !== S.settings.theme) {
    applyTheme(S.settings.theme);
  }

  // Adopt whatever the engine is actually feeding.
  if (audio.running) S.selectedDevices = new Set(audio.levels.map((l) => l.name));
}

/* ------------------------------------------------------------ live values --
 *
 * A handful of readouts move on their own every second. Re-rendering the page
 * for them would rebuild the DOM — and restart every CSS animation on it —
 * once a second, which is what made the app look like it was reloading. They
 * are written straight into their own elements instead.
 */

const LIVE = {
  cpu: () => `${S.stats.cpu_percent.toFixed(1)}%`,
  uptime: () => S.stats.uptime,
  memory: () => `${S.stats.memory_mb.toFixed(1)} MB`,
  dropped: () => String(S.audio.dropped),
  gaps: () => String(S.audio.gaps),
  resamplers: () => String(S.audio.levels.filter((l) => l.rate_converted).length),
  health: () =>
    S.audio.levels.reduce((a, l) => a + l.underruns, 0) === 0 ? "Good" : "Rebuffering",
  seen: () => String(S.keysStatus.seen),
  remapped: () => String(S.keysStatus.remapped),
};

function tickLive() {
  for (const el of document.querySelectorAll("[data-live]")) {
    const f = LIVE[el.dataset.live];
    if (!f) continue;
    const v = f();
    if (el.textContent !== v) el.textContent = v;
  }
}

/// Everything the views actually read, minus the values above. When this is
/// unchanged there is nothing to redraw.
function stateSignature() {
  const a = S.audio;
  const k = S.keysStatus;
  return JSON.stringify([
    S.view, S.profileIndex, S.selectedKey, editingLayer, S.message, S.messageOk,
    [...S.selectedDevices], S.latency, [...S.busy],
    S.devices, S.keys, S.settings, S.log, S.routing, S.stats.version,
    a.running, a.source_name, a.latency_ms,
    a.levels.map((l) => [l.name, l.rate_converted, l.muted, l.gain, l.delay_ms]),
    k.running, k.foreground, k.profile, k.layers,
    S.appSessions, roomsSignature(), S.vin, S.cableStage,
    [...S.roomHints], S.roomKeyShown, S.roomSetup, roomTab,
    S.onboard, S.setup, S.setupBusy, S.removePick, S.removeConfirm, S.removeResults,
    S.update, S.updateBusy, S.updateError, S.installStage,
    cursorSignature(), S.cursorBusy, S.cursorPreview, S.cursorError,
  ]);
}

/// The cursor library, reduced to the handful of facts a redraw depends on.
///
/// The whole library is twenty-five packs of seventeen roles, and putting it
/// in the signature made that string 112KB instead of 20KB — stringified twice
/// a second to answer a question none of those paths can change the answer to.
/// Only activating a pack moves any of this, and that re-reads and re-renders
/// on its own.
function cursorSignature() {
  const c = S.cursors;
  return c ? [c.active, c.schemes.length, c.snapshots] : null;
}

let lastSignature = null;

function scheduleKeysSave() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(saveKeys, 350);
}

async function saveKeys() {
  try {
    await invoke("keys_save", { config: S.keys });
    S.message = null;
  } catch (e) {
    // The backend applies before it saves, so on failure the old mapping still
    // stands and nothing was written.
    S.message = String(e);
    S.messageOk = false;
  }
  render();
}

/* ------------------------------------------------------- derived numbers */

const activeProfile = () =>
  S.keys.profiles.find((p) => p.name === S.keysStatus.profile) ||
  S.keys.profiles.find((p) => p.enabled && !p.apps.length) ||
  S.keys.profiles[0];

const editedProfile = () => S.keys.profiles[S.profileIndex];

function countMappings() {
  let n = 0;
  for (const p of S.keys.profiles) {
    n += p.remaps.length;
    for (const l of p.layers) n += l.remaps.length;
  }
  return n;
}

function countMacros() {
  let n = 0;
  for (const p of S.keys.profiles) {
    n += p.remaps.filter((r) => r.to.kind === "text").length;
    for (const l of p.layers) n += l.remaps.filter((r) => r.to.kind === "text").length;
  }
  return n;
}

const countLayers = () => S.keys.profiles.reduce((a, p) => a + p.layers.length, 0);
const countTapHold = () =>
  S.keys.profiles.reduce((a, p) => a + p.layers.filter((l) => l.tap_sends_original).length, 0);

/* ------------------------------------------------------------------- nav */

/* ---------------------------------------------------------------- themes */
//
// Five, and each one has to earn its place: its own palette, its own motion —
// how fast things move, how they ease, how much they glow — and one signature
// detail that belongs to it alone. All of that lives in themes.css, so
// switching changes how the interface behaves, not just what colour it is.

const THEMES = [
  { id: "midnight", name: "Midnight",
    note: "Deep navy, lit by one cold lamp at the top-left. The calm default.",
    swatch: ["#070a10", "#121926", "#3b82f6", "#7cb0ff", "#4ade80"] },
  { id: "graphite", name: "Graphite",
    note: "Monochrome instrument. Square corners, motion that takes no time, and a drafting grid behind it.",
    swatch: ["#0a0a0a", "#191919", "#6b6b6b", "#d4d4d4", "#6fce93"] },
  { id: "daylight", name: "Daylight",
    note: "Warm paper by a window. Real shadows, and surfaces that lift under the pointer.",
    swatch: ["#f1efeb", "#ffffff", "#4f46e5", "#9333ea", "#0f9960"] },
  { id: "synthwave", name: "Synthwave",
    note: "Neon on violet, with a scanline crossing the window.",
    swatch: ["#14082a", "#251349", "#b14aff", "#ff2d95", "#00f0b5"] },
];

function applyTheme(name) {
  const theme = THEMES.some((t) => t.id === name) ? name : "midnight";
  document.documentElement.dataset.theme = theme;
  S.settings.theme = theme;
  // A settings file naming a theme this build no longer has — Nord, say —
  // would otherwise be coerced back to the default on every poll for the rest
  // of the app's life. Record the fallback once and be done with it.
  if (theme !== name) invoke("set_theme", { theme }).catch(() => {});
}

async function chooseTheme(name) {
  applyTheme(name);
  try {
    await invoke("set_theme", { theme: name });
  } catch (e) {
    S.message = String(e);
  }
  render();
}

/// The title-bar button steps through the themes, for trying them quickly.
function cycleTheme() {
  const i = THEMES.findIndex((t) => t.id === (S.settings.theme || "midnight"));
  chooseTheme(THEMES[(i + 1) % THEMES.length].id);
}

function themePanel() {
  const body = h("div", "panel-body");
  const grid = h("div", "theme-grid");

  for (const t of THEMES) {
    const card = h("button", `theme-card${S.settings.theme === t.id ? " active" : ""}`);
    // The preview is painted in the theme's own colours, so the card shows
    // what it is rather than describing it.
    const strip = h("div", "theme-swatch");
    strip.style.background = t.swatch[0];
    t.swatch.slice(1).forEach((c, i) => {
      const bar = document.createElement("i");
      bar.style.background = c;
      bar.style.height = `${28 + i * 9}px`;
      strip.append(bar);
    });
    card.append(strip);

    const title = h("div", "theme-name");
    title.append(h("span", null, t.name));
    if (S.settings.theme === t.id) title.append(icon("check", 13));
    card.append(title);
    card.append(h("div", "theme-note", t.note));

    card.addEventListener("click", () => chooseTheme(t.id));
    grid.append(card);
  }

  body.append(grid);
  return panel("THEME", "sun", [], body);
}

const NAV = [
  { id: "dashboard", label: "Dashboard", icon: "home" },
  { id: "audio", label: "Audio", icon: "speaker" },
  { id: "equalizer", label: "Equaliser", icon: "sliders" },
  { id: "apps", label: "Apps", icon: "apps" },
  { id: "keyboard", label: "Keyboard", icon: "keyboard" },
  { id: "cursors", label: "Cursors", icon: "pointer" },
  { sep: true },
  { id: "settings", label: "Settings", icon: "gear" },
  { id: "setup", label: "Setup", icon: "install" },
  { id: "uninstall", label: "Uninstall", icon: "trash" },
  { id: "about", label: "About", icon: "info" },
];

function renderNav() {
  const nav = document.getElementById("nav");

  // Rebuilding the sidebar restarts any animation a theme puts on the active
  // item, so once it is built only the highlight moves.
  if (nav.dataset.built) {
    for (const b of nav.querySelectorAll("[data-view]")) {
      b.classList.toggle("active", b.dataset.view === S.view);
    }
    paintUpdateBadge(nav);
    return;
  }
  nav.dataset.built = "1";

  for (const item of NAV) {
    if (item.group) {
      nav.append(h("div", "nav-group", item.group));
    } else if (item.sep) {
      nav.append(h("div", "nav-sep"));
    } else {
      const b = h("button", `nav-item${S.view === item.id ? " active" : ""}`);
      b.dataset.view = item.id;
      b.append(icon(item.icon, 17), h("span", null, item.label));
      b.addEventListener("click", () => {
        S.view = item.id;
        S.message = null;
        render();
      });
      nav.append(b);
    }
  }
  paintUpdateBadge(nav);
  paintIcons(nav);
}

/* --------------------------------------------------------------- panels */

/// A dot on About when there is a newer release.
///
/// The sidebar is built once and never rebuilt, so this is a class toggled on
/// an item that already exists — and it is the only place the news appears
/// unprompted, because a modal about a version number is not an emergency.
function paintUpdateBadge(nav) {
  const item = nav.querySelector('[data-view="about"]');
  if (!item) return;
  const news = Boolean(S.update?.newer);
  item.classList.toggle("has-news", news);
  item.title = news ? `Version ${S.update.latest.version} is available` : "";
}

function panel(title, leadIcon, headExtras, body) {
  const head = el("div", "panel-head");
  if (leadIcon) head.append(icon(leadIcon, 17, "lead"));
  head.append(h("h2", null, title));
  head.append(h("div", "grow"));
  for (const x of headExtras || []) head.append(x);
  const p = el("div", "panel", head);
  if (body) p.append(body);
  return p;
}

function statCard(tone, title, value, unit, iconName) {
  const card = h("div", `stat ${tone}`);
  card.append(h("div", "title", title));
  const row = h("div", "row");
  const left = h("div");
  const v = h("span", "value", String(value));
  left.append(v);
  if (unit) left.append(h("span", "unit", unit));
  row.append(left);
  const ic = h("div", "icon");
  ic.append(icon(iconName, 18));
  row.append(ic);
  card.append(row);
  return card;
}

/* ====================================================== keyboard drawing */

// A full-size board, laid out in keyboard units so rows line up the way a
// real keyboard does: the main block is 15u wide, the nav column 3u, and the
// numpad 4u. Tall numpad keys reserve their matching cell in the next row.
//
// Each key is [label, keyName, width, shiftedLegend, rowSpan]. A null entry is
// a reserved physical cell beneath a two-row key or an intentionally empty
// part of the board.
const U = {
  // Row 0 is split into the four groups a real board has.
  fnRow: [
    [["Esc", "Escape", 1]],
    [["F1", "F1", 1], ["F2", "F2", 1], ["F3", "F3", 1], ["F4", "F4", 1]],
    [["F5", "F5", 1], ["F6", "F6", 1], ["F7", "F7", 1], ["F8", "F8", 1]],
    [["F9", "F9", 1], ["F10", "F10", 1], ["F11", "F11", 1], ["F12", "F12", 1]],
  ],
  fnNav: [["PrtSc", "PrintScreen", 1], ["ScrLk", "ScrollLock", 1], ["Pause", "Pause", 1]],

  numbers: [
    ["`", "Backtick", 1, "~"], ["1", "1", 1, "!"], ["2", "2", 1, "@"],
    ["3", "3", 1, "#"], ["4", "4", 1, "$"], ["5", "5", 1, "%"],
    ["6", "6", 1, "^"], ["7", "7", 1, "&"], ["8", "8", 1, "*"],
    ["9", "9", 1, "("], ["0", "0", 1, ")"], ["-", "Minus", 1, "_"],
    ["=", "Equals", 1, "+"], ["Backspace", "Backspace", 2],
  ],
  numbersNav: [["Ins", "Insert", 1], ["Home", "Home", 1], ["PgUp", "PageUp", 1]],

  top: [
    ["Tab", "Tab", 1.5], ["Q", "Q", 1], ["W", "W", 1], ["E", "E", 1],
    ["R", "R", 1], ["T", "T", 1], ["Y", "Y", 1], ["U", "U", 1], ["I", "I", 1],
    ["O", "O", 1], ["P", "P", 1], ["[", "LeftBracket", 1, "{"],
    ["]", "RightBracket", 1, "}"], ["\\", "Backslash", 1.5, "|"],
  ],
  topNav: [["Del", "Delete", 1], ["End", "End", 1], ["PgDn", "PageDown", 1]],

  home: [
    ["Caps", "CapsLock", 1.75], ["A", "A", 1], ["S", "S", 1],
    ["D", "D", 1], ["F", "F", 1], ["G", "G", 1], ["H", "H", 1], ["J", "J", 1],
    ["K", "K", 1], ["L", "L", 1], [";", "Semicolon", 1, ":"],
    ["'", "Quote", 1, '"'], ["Enter", "Enter", 2.25],
  ],

  // Modifiers print what a real keycap prints. Which hand's Ctrl this is is
  // said by where it sits, and exactly by the tooltip, which carries the key
  // name every cap is mapped by. Spelling "Right Ctrl" across a 1.25u cap
  // only ever produced "Ri...".
  bottom: [
    ["Shift", "LeftShift", 2.25], ["Z", "Z", 1], ["X", "X", 1],
    ["C", "C", 1], ["V", "V", 1], ["B", "B", 1], ["N", "N", 1], ["M", "M", 1],
    [",", "Comma", 1, "<"], [".", "Period", 1, ">"], ["/", "Slash", 1, "?"],
    ["Shift", "RightShift", 2.75],
  ],

  mods: [
    ["Ctrl", "LeftCtrl", 1.25], ["Win", "LeftWin", 1.25],
    ["Alt", "LeftAlt", 1.25], ["Space", "Space", 6.25],
    ["Alt", "RightAlt", 1.25], ["Fn", null, 1.25],
    ["▤", "Menu", 1.25], ["Ctrl", "RightCtrl", 1.25],
  ],

  // The numpad, read the way a grid fills: left to right, top to bottom. The
  // fourth entry is how many rows a key covers — Add and Enter are two tall,
  // which is why this is a grid rather than another row of flex boxes.
  // Columns at index 2 and rows at index 4, because index 3 is the shifted
  // legend every other key prints above its label.
  pad: [
    ["Num", "NumLock", 1, null, 1], ["/", "NumpadDivide", 1, null, 1],
    ["*", "NumpadMultiply", 1, null, 1], ["−", "NumpadSubtract", 1, null, 1],
    ["7", "Numpad7", 1, null, 1], ["8", "Numpad8", 1, null, 1],
    ["9", "Numpad9", 1, null, 1], ["+", "NumpadAdd", 1, null, 2],
    ["4", "Numpad4", 1, null, 1], ["5", "Numpad5", 1, null, 1],
    ["6", "Numpad6", 1, null, 1],
    ["1", "Numpad1", 1, null, 1], ["2", "Numpad2", 1, null, 1],
    ["3", "Numpad3", 1, null, 1],
    // Windows reports this as ordinary Return with an extended flag rather
    // than a key of its own, so there is nothing here to map separately. It
    // is drawn because the board would look wrong without it, and left
    // unmappable rather than quietly standing in for the main Enter.
    ["Enter", null, 1, null, 2],
    ["0", "Numpad0", 2, null, 1], [".", "NumpadDecimal", 1, null, 1],
  ],
};

/// What each key does in the map currently being edited, so the board itself
/// is the overview: colour says what kind of thing it is, a corner dot says it
/// also has a double-tap action.
///
/// `editingLayer` is -1 for the base map, otherwise an index into `layers`.
function mappedKeys() {
  const marks = new Map();
  const p = editedProfile();
  if (!p) return marks;

  const rules = editingLayer === -1 ? p.remaps : (p.layers[editingLayer]?.remaps ?? []);
  for (const r of rules) {
    marks.set(r.from, {
      kind: r.to.kind === "text" ? "macro" : r.to.kind === "block" ? "blocked" : "remap",
      dbl: !!r.on_double,
      off: r.enabled === false,
    });
  }

  // Layer keys live on the base map, so that is the only place they show.
  if (editingLayer === -1) {
    for (const l of p.layers) {
      if (!marks.has(l.trigger)) {
        marks.set(l.trigger, { kind: "trigger", dbl: false, off: l.enabled === false });
      }
    }
  }
  return marks;
}

function findRemap(keyName) {
  const p = editedProfile();
  if (!p) return null;
  const base = p.remaps.find((r) => r.from === keyName);
  if (base) return { remap: base, where: "Remap Key", owner: p.remaps };
  for (const l of p.layers) {
    const r = l.remaps.find((x) => x.from === keyName);
    if (r) return { remap: r, where: `Layer: ${l.name}`, owner: l.remaps };
  }
  return null;
}

function describeAction(a) {
  if (!a) return "—";
  if (a.kind === "block") return "Blocked";
  if (a.kind === "text") return a.text ? `"${a.text}"` : "(empty text)";
  const parts = [];
  if (a.ctrl) parts.push("Ctrl");
  if (a.shift) parts.push("Shift");
  if (a.alt) parts.push("Alt");
  if (a.win) parts.push("Win");
  parts.push(a.key);
  return parts.join(" + ");
}

function keyCap(spec, mapped) {
  const [label, keyName, , shifted] = spec;
  const k = h("button", "key");
  k.style.flexGrow = String(spec[2]);

  if (shifted) {
    const d = h("span", "legend");
    d.append(h("span", "shifted", shifted), h("span", "base", label));
    k.append(d);
  } else {
    // Basic is a wide face, and the nav column is only 1u across, so legends
    // step down by length. Measured against the real key widths, not guessed.
    if (label.length > 8) k.classList.add("tiny");
    else if (label.length > 3) k.classList.add("small");
    k.append(h("span", "cap", label));
  }

  if (!keyName) {
    // Physically present, but the firmware swallows it before Windows sees it.
    k.classList.add("dead");
    k.disabled = true;
    k.title = "Fn is handled by the keyboard itself and never reaches Windows";
    return k;
  }
  const mark = mapped.get ? mapped.get(keyName) : null;
  if (mark) {
    k.classList.add("mapped", mark.kind);
    if (mark.off) k.classList.add("off");
    // A dot rather than a second colour: the key already carries one.
    if (mark.dbl) k.append(h("span", "dbl-dot"));
  }
  if (keyName === S.selectedKey) k.classList.add("selected");
  if (pressedKeys.has(keyName)) k.classList.add("pressed");
  k.dataset.key = keyName;
  k.title = keyName;
  k.addEventListener("click", () => {
    S.selectedKey = keyName;
    render();
  });
  return k;
}

function keyGroup(specs, mapped) {
  const g = h("div", "kb-group");
  g.style.flexGrow = String(specs.reduce((a, k) => a + k[2], 0));
  for (const spec of specs) g.append(keyCap(spec, mapped));
  return g;
}

/// One row: a 15u main block, then the 3u navigation column. Rows with no nav
/// keys still reserve the column so every row stays the same width.
function kbRow(mainGroups, navKeys, mapped) {
  const row = h("div", "kb-row");

  const main = h("div", "kb-main");
  for (const g of mainGroups) main.append(keyGroup(g, mapped));
  row.append(main);

  const nav = h("div", "kb-nav");
  for (const spec of navKeys) {
    if (!spec) {
      const blank = h("div", "key blank");
      blank.style.flexGrow = "1";
      nav.append(blank);
    } else {
      nav.append(keyCap(spec, mapped));
    }
  }
  row.append(nav);
  return row;
}

/// The board is laid out at KB_DESIGN_WIDTH and then scaled to whatever space
/// it is given. Sizing keys off the container instead means legends like
/// "PrtSc" and "Right Ctrl" get clipped on a narrow panel; scaling keeps every
/// key readable and correctly proportioned at any width.
const KB_DESIGN_WIDTH = 820;

/// The same board with the numpad beside it: eighteen units become twenty-two,
/// plus the gap between them.
const KB_DESIGN_WIDTH_PAD = 1020;

/// The numpad, as a grid rather than four more keys on the end of each row.
///
/// Add and Enter are two rows tall, and a row of flex boxes has no way to say
/// so — the alternative is a fixed pixel height on those two keys, which stops
/// matching the moment anything else about the board changes. A grid spans
/// rows by asking, and the empty first row is what keeps the pad aligned with
/// the number row rather than the function keys, as on a real keyboard.
function numpadGrid(mapped) {
  const pad = h("div", "kb-pad");
  for (const spec of U.pad) {
    const key = keyCap(spec, mapped);
    // Grid sizes its own children; the flex growth a key carries for a row
    // would only fight it.
    key.style.flex = "none";
    if (spec[2] > 1) key.style.gridColumn = `span ${spec[2]}`;
    if (spec[4] > 1) key.style.gridRow = `span ${spec[4]}`;
    // The unmappable one here is numpad Enter, not Fn, and being told about
    // the wrong key is worse than being told nothing.
    if (!spec[1]) {
      key.title = "Windows reports this as ordinary Enter, so it cannot be mapped on its own";
    }
    pad.append(key);
  }
  return pad;
}

/// `numpad` is for the page that exists to edit the whole keyboard. The
/// dashboard shows the same board without it: there it is a summary sitting
/// beside four other panels, and the narrower it is the more of it survives
/// being scaled down to fit.
function keyboardBoard(numpad = false) {
  const mapped = mappedKeys();
  const kb = h("div", `kb${numpad ? " wide" : ""}`);
  // Read back when scaling: the two boards are laid out at different widths
  // and each has to be measured against its own.
  kb.dataset.design = numpad ? String(KB_DESIGN_WIDTH_PAD) : String(KB_DESIGN_WIDTH);

  const rows = h("div", "kb-rows");
  rows.append(kbRow(U.fnRow, U.fnNav, mapped));
  rows.append(kbRow([U.numbers], U.numbersNav, mapped));
  rows.append(kbRow([U.top], U.topNav, mapped));
  rows.append(kbRow([U.home], [null, null, null], mapped));
  rows.append(kbRow([U.bottom], [null, ["↑", "Up", 1], null], mapped));
  rows.append(kbRow([U.mods], [["←", "Left", 1], ["↓", "Down", 1], ["→", "Right", 1]], mapped));

  if (numpad) {
    const board = h("div", "kb-board");
    board.append(rows);
    board.append(numpadGrid(mapped));
    kb.append(board);
  } else {
    kb.append(rows);
  }

  const fit = h("div", "kb-fit");
  fit.append(kb);
  return fit;
}

/// Measure every board on screen and scale it into its container. Called after
/// each render, and on window resize.
function fitBoards() {
  for (const fit of document.querySelectorAll(".kb-fit")) {
    const kb = fit.firstElementChild;
    if (!kb) continue;
    const avail = fit.clientWidth;
    // Layout may not have settled on the first pass; try again next frame
    // rather than scaling to zero.
    if (!avail) {
      requestAnimationFrame(fitBoards);
      return;
    }
    const design = Number(kb.dataset.design) || KB_DESIGN_WIDTH;
    const scale = Math.min(1, avail / design);
    kb.style.transform = `scale(${scale})`;
    // The scaled board no longer contributes its real height to layout, so
    // the wrapper has to carry it or the panel collapses around it.
    fit.style.height = `${kb.offsetHeight * scale}px`;
  }
}

function keyDetail() {
  const found = findRemap(S.selectedKey);
  const wrap = h("div", "kb-detail");

  const sel = h("div");
  sel.append(h("div", "k", "Selected Key"));
  const v1 = h("div", "v");
  const cap = h("span", "keycap", S.selectedKey);
  v1.append(cap);
  v1.append(
    h("span", null, /^F\d+$/.test(S.selectedKey) ? "Function Key" : "Key"),
  );
  sel.append(v1);
  wrap.append(sel);

  const act = h("div");
  act.append(h("div", "k", "Action"));
  act.append(h("div", "v", found ? found.where : "Not mapped"));
  wrap.append(act);

  const to = h("div");
  to.append(h("div", "k", "To"));
  to.append(
    h("div", "v accent", found ? describeAction(found.remap.to) : "—"),
  );
  wrap.append(to);

  const st = h("div");
  st.append(h("div", "k", "Status"));
  const row = h("div", "v");
  row.style.display = "flex";
  row.style.alignItems = "center";
  row.style.justifyContent = "space-between";
  const left = h("span");
  left.style.display = "inline-flex";
  left.style.alignItems = "center";
  left.style.gap = "7px";
  const on = !!found && found.remap.enabled !== false;
  left.append(h("span", `dot ${on ? "green" : "grey"}`), h("span", null, on ? "Active" : "Inactive"));
  row.append(left);
  const sw = h("button", `switch${on ? " on" : ""}`);
  sw.disabled = !found;
  if (!found) sw.style.opacity = "0.4";
  sw.addEventListener("click", () => {
    if (!found) return;
    found.remap.enabled = found.remap.enabled === false;
    scheduleKeysSave();
    render();
  });
  row.append(sw);
  st.append(row);
  wrap.append(st);

  return wrap;
}

/* ================================================================ views */

function viewDashboard() {
  const v = document.createDocumentFragment();

  // The one launch that follows an update says so, once, dismissibly. The
  // notes themselves live on the About page, which already knows how to
  // fetch and show them.
  if (S.updatedFrom) {
    const bar = h("div", "msg ok whats-new");
    bar.append(h("span", null,
      `Updated: ${S.updatedFrom} → ${S.stats.version || "this version"}.`));
    bar.append(btn("btn sm", "What changed", () => {
      S.updatedFrom = null;
      S.view = "about";
      checkUpdates(true);
      render();
    }, "cloud", 13));
    bar.append(btn("btn sm", "Dismiss", () => {
      S.updatedFrom = null;
      render();
    }));
    v.append(bar);
  }

  const head = h("div", "page-head");
  head.append(h("h1", null, "Dashboard"));
  head.append(h("p", null, "Monitor and control your audio routing and keyboard mappings"));
  v.append(head);

  // ---- top strip
  const strip = h("div", "top-strip");

  const pbox = h("div", "profile-box");
  pbox.append(h("div", "label", "Active Profile"));
  const prow = h("div", "profile-row");
  const sel = h("button", "select");
  sel.append(icon("gamepad", 16));
  sel.append(h("span", "grow", activeProfile()?.name || "No profile"));
  sel.append(icon("arrowRight", 14));
  sel.addEventListener("click", () => {
    S.view = "profiles";
    render();
  });
  prow.append(sel);
  prow.append(
    btn("btn", "Manage Profiles", () => {
      S.view = "profiles";
      render();
    }, "profiles", 15),
  );
  pbox.append(prow);
  strip.append(pbox);

  strip.append(statCard("blue", "Audio Outputs", S.audio.levels.length, "Active", "speaker"));
  strip.append(statCard("green", "Keyboard Mappings", countMappings(), "Active", "keyboard"));
  strip.append(statCard("purple", "Macros", countMacros(), "Active", "macro"));
  strip.append(statCard("amber", "Layers", countLayers(), "Active", "layers"));
  v.append(strip);

  // ---- middle: routing + mapper
  const mid = h("div", "grid-2");
  mid.append(routingPanel());
  mid.append(mapperPanel());
  v.append(mid);

  // ---- bottom row
  const bottom = h("div", "grid-bottom");
  bottom.append(profilesPanel());
  bottom.append(activityPanel());
  bottom.append(systemPanel());
  bottom.append(quickPanel());
  v.append(bottom);

  v.append(controlsPanel());
  return v;
}

function routingPanel() {
  const body = h("div", "panel-body");

  if (!S.audio.running) {
    body.append(h("div", "empty", "Audio routing is stopped."));
    const start = btn("btn primary", "Start routing", startAudio, "speaker", 15);
    start.style.marginTop = "8px";
    body.append(start);
  } else {
    const route = h("div", "route");

    // source
    const left = h("div");
    left.append(h("div", "route-label", "SOURCE"));
    const src = h("div", "source-card");
    src.append(h("div", "name", S.audio.source_name || "—"));
    src.append(h("div", "sub", S.audio.source_detail || ""));
    const pill = h("div", "pill-select");
    pill.append(h("span", "grow", "Loopback"));
    pill.append(icon("arrowRight", 13));
    src.append(pill);
    const cap = h("div", "capturing");
    cap.append(h("span", "dot green"), h("span", null, "Capturing"));
    src.append(cap);
    src.append(h("div", "source-meta", S.audio.source_detail || ""));
    left.append(src);

    const spec = h("div", "spec-table");
    for (const [k, val] of [
      ["Format", S.audio.source_detail || "—"],
      ["Buffer", `${S.audio.latency_ms ?? S.latency} ms`],
      ["Engine", "WASAPI Loopback"],
    ]) {
      const r = h("div", "spec-row");
      r.append(h("span", "k", k), h("span", "v", val));
      spec.append(r);
    }
    left.append(spec);
    route.append(left);

    // dashed connectors
    const conn = h("div", "connectors");
    const n = S.audio.levels.length;
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("preserveAspectRatio", "none");
    let paths = "";
    for (let i = 0; i < n; i++) {
      const y = ((i + 0.5) / n) * 100;
      paths +=
        `<path d="M0 50 C 50 50, 50 ${y}, 100 ${y}" fill="none" ` +
        `stroke="#2b5f8f" stroke-width="1.4" stroke-dasharray="3 3" ` +
        `vector-effect="non-scaling-stroke"/>`;
    }
    svg.innerHTML = paths;
    svg.setAttribute("viewBox", "0 0 100 100");
    conn.append(svg);
    route.append(conn);

    // targets
    const right = h("div");
    right.append(h("div", "route-label", `TARGET OUTPUTS (${n})`));
    const list = h("div", "target-list");
    for (const lvl of S.audio.levels) {
      const t = h("div", "target");
      const ic = h("div", "ico");
      ic.append(icon(deviceIcon(lvl.name), 16));
      t.append(ic);
      const b = h("div", "body");
      b.append(h("div", "name", lvl.name));
      b.append(h("div", "sub", lvl.detail || ""));
      const state = h("div", "state");
      state.append(h("span", "dot green"), h("span", null, "Active"));
      b.append(state);
      t.append(b);
      const rate = h("div", "rate");
      const hz = lvl.detail ? `${(Number(lvl.detail.split(" ")[0]) / 1000).toFixed(1)} kHz` : "";
      rate.append(h("div", null, hz));
      rate.append(h("div", "b", lvl.rate_converted ? "converted" : "native"));
      t.append(rate);
      const vol = h("div", "vol");
      vol.append(icon("speaker", 14));
      vol.append(h("span", null, `${Math.round((lvl.gain ?? 1) * 100)}%`));
      t.append(vol);
      list.append(t);
    }
    right.append(list);
    route.append(right);
    body.append(route);
  }

  const p = panel("AUDIO ROUTING", "activity", [
    btn("btn sm", "Settings", () => {
      S.view = "audio";
      render();
    }),
    btn("icon-btn", null, () => {
      S.view = "audio";
      render();
    }, "more", 16),
  ], body);

  // metric strip
  const m = h("div", "metrics");
  const health =
    S.audio.levels.reduce((a, l) => a + l.underruns, 0) === 0 ? "Good" : "Rebuffering";
  const items = [
    ["resample", "Engine", S.audio.running ? "Running" : "Stopped", "green"],
    ["cpu", "CPU Usage", LIVE.cpu(), "blue", "cpu"],
    ["gauge", "Latency", `${S.audio.latency_ms ?? S.latency}.0 ms`, "purple"],
    ["drop", "Dropouts", LIVE.dropped(), "amber", "dropped"],
    ["resample", "Resamplers", LIVE.resamplers(), "blue", "resamplers"],
    ["health", "Buffer Health", health, "green", "health"],
  ];
  for (const [ic, k, val, tone, live] of items) {
    const cell = h("div", "metric");
    const i = icon(ic, 17, "ico");
    i.style.color = `var(--${tone}-bright)`;
    cell.append(i);
    const t = h("div");
    t.append(h("div", "k", k));
    const v = h("div", "v", val);
    if (live) v.dataset.live = live;
    t.append(v);
    cell.append(t);
    m.append(cell);
  }
  p.append(m);
  return p;
}

function deviceIcon(name) {
  const n = name.toLowerCase();
  if (n.includes("headphone") || n.includes("headset")) return "headphones";
  if (n.includes("nvidia") || n.includes("hdmi") || n.includes("display")) return "monitor";
  if (n.includes("usb") || n.includes("dac")) return "chip";
  return "speaker";
}

function mapperPanel() {
  const body = h("div", "panel-body");
  body.append(keyboardBoard());
  body.append(keyDetail());

  const p = panel("KEYBOARD MAPPER", "keyboard", [
    btn("btn primary sm", "Open Mapper", () => {
      S.view = "keyboard";
      render();
    }),
    btn("icon-btn", null, () => {
      S.view = "keyboard";
      render();
    }, "more", 16),
  ], body);

  const tiles = h("div", "mini-tiles");
  const info = [
    ["blue", "keyboard", "Mappings", `${countMappings()} Active`, "mapper"],
    ["purple", "macro", "Macros", `${countMacros()} Active`, "macros"],
    ["amber", "layers", "Layers", `${countLayers()} Active`, "layers"],
    ["green", "taphold", "Tap & Hold", `${countTapHold()} Active`, "taphold"],
  ];
  for (const [tone, ic, k, v, target] of info) {
    const t = h("button", `mini ${tone}`);
    const box = h("div", "ico");
    box.append(icon(ic, 15));
    t.append(box);
    const txt = h("div");
    txt.append(h("div", "k", k));
    txt.append(h("div", "v", v));
    t.append(txt);
    t.style.border = "none";
    t.style.textAlign = "left";
    t.addEventListener("click", () => {
      S.view = target;
      render();
    });
    tiles.append(t);
  }
  p.append(tiles);
  return p;
}

const PROFILE_ICONS = ["gamepad", "briefcase", "video", "film", "profiles"];

function profilesPanel() {
  const body = h("div", "panel-body");
  if (!S.keys.profiles.length) {
    body.append(h("div", "empty", "No profiles yet."));
  }
  S.keys.profiles.slice(0, 4).forEach((p, i) => {
    const live = p.name === S.keysStatus.profile;
    const row = h("button", `profile-item${live ? " active" : ""}`);
    const ic = h("div", "ico");
    ic.append(icon(PROFILE_ICONS[i % PROFILE_ICONS.length], 15));
    row.append(ic);
    const b = h("div", "body");
    b.append(h("div", "name", p.name));
    b.append(
      h("div", "sub", p.apps.length ? p.apps.join(", ") : "Applies everywhere"),
    );
    row.append(b);
    if (live) row.append(h("span", "badge", "Active"));
    row.style.width = "100%";
    row.addEventListener("click", () => {
      S.profileIndex = i;
      S.view = "profiles";
      render();
    });
    body.append(row);
  });
  const linkRow = h("div", "link-row");
  linkRow.append(
    btn("link", "View All Profiles", () => {
      S.view = "profiles";
      render();
    }, "arrowRight", 13),
  );
  body.append(linkRow);

  return panel("PROFILES", "profiles", [
    btn("btn sm", "Import", () => say("Import is not implemented yet.")),
    btn("btn sm", "New Profile", addProfile, "plus", 13),
  ], body);
}

function activityPanel() {
  const body = h("div", "panel-body");
  const list = h("div", "log-list");
  if (!S.log.length) list.append(h("div", "empty", "Nothing yet."));
  for (const e of S.log.slice(0, 8)) {
    const row = h("div", "log-row");
    const ic = h("div", `ico ${e.kind}`);
    ic.append(icon(e.kind === "audio" ? "speaker" : e.kind === "keys" ? "keyboard" : "power", 12));
    row.append(ic);
    row.append(h("div", "text", e.text));
    row.append(h("div", "at", e.at));
    list.append(row);
  }
  body.append(list);
  return panel("ACTIVITY LOG", null, [
    btn("btn sm", "View Full Log", () => {
      S.view = "activity";
      render();
    }),
  ], body);
}

function systemPanel() {
  const body = h("div", "panel-body");
  const rows = [
    ["resample", "Audio Engine", S.audio.running ? "Running" : "Stopped", S.audio.running],
    ["keyboard", "Keyboard Engine", S.keysStatus.running ? "Running" : "Stopped", S.keysStatus.running],
    ["power", "App Mode", "Background", null],
    ["clock", "Uptime", LIVE.uptime(), null, "uptime"],
    ["memory", "Memory Usage", LIVE.memory(), null, "memory"],
    ["windows", "Windows Startup", S.settings.start_with_windows ? "Enabled" : "Disabled", S.settings.start_with_windows],
  ];
  for (const [ic, k, v, good, live] of rows) {
    const r = h("div", "status-row");
    r.append(icon(ic, 15, "ico"));
    r.append(h("div", "k", k));
    const val = h("div", `v ${good === true ? "good" : good === false ? "dim" : "dim"}`, v);
    if (live) val.dataset.live = live;
    r.append(val);
    body.append(r);
  }
  return panel("SYSTEM STATUS", null, [], body);
}

function quickPanel() {
  const body = h("div", "panel-body");
  const grid = h("div", "action-grid");
  const actions = [
    ["speaker", "Add Output", () => (S.view = "audio")],
    ["sliders", "Open Mixer", () => (S.view = "audio")],
    ["key", "Map Key", () => (S.view = "keyboard")],
    ["macro", "Create Macro", () => (S.view = "keyboard")],
    ["switchIcon", "Switch Profile", () => (S.view = "profiles")],
    ["gear", "App Settings", () => (S.view = "settings")],
  ];
  for (const [ic, label, go] of actions) {
    grid.append(
      btn("action", label, () => {
        go();
        render();
      }, ic, 15),
    );
  }
  body.append(grid);
  return panel("QUICK ACTIONS", null, [], body);
}

function controlsPanel() {
  const body = h("div", "panel-body");
  const row = h("div", "control-row");
  row.append(btn("btn", "Restart Engines", restartEngines, "restart", 15));
  row.append(
    btn("btn", S.audio.running ? "Pause Routing" : "Resume Routing", () => {
      if (S.audio.running) stopAudio();
      else startAudio();
    }, "pause", 15),
  );
  row.append(btn("btn danger", "Stop All Outputs", stopAudio, "stop", 15));
  body.append(row);
  const p = panel("APP CONTROLS", null, [], body);
  p.style.marginTop = "16px";
  return p;
}

/* ----------------------------------------------------------- audio view */
//
// One page for the whole signal path: where audio is captured, what happens
// to it, and which devices hear the result. Laid out in that order, because
// that is the order it actually travels in.

/// Meter elements by device name, so the fast tick can update levels without
/// re-rendering the page and stealing focus from the controls.
let meterRefs = new Map();
/// The same, for the small bars in the signal strip at the top of the page.
/// Kept apart from `meterRefs` because a device appears in both and each has
/// its own element to paint.
let heroMeters = new Map();
/// Live source level, refreshed by the same tick.
let sourceMeter = null;

function viewAudio() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Audio", "Route one device's audio to as many outputs as you like"));

  // Every block on this page is spaced by the page itself, so a panel added
  // later cannot end up flush against its neighbour — which is exactly what
  // happened when the virtual input block arrived.
  const page = h("div", "audio-page");
  page.append(flowHero());

  const grid = h("div", "audio-grid");
  grid.append(sourcePanel());
  grid.append(outputsPanel());
  page.append(grid);

  page.append(eqLinkPanel());
  page.append(healthPanel());
  v.append(page);
  return v;
}

function currentSourceName() {
  return (
    S.sourceName ||
    S.audio.source_name ||
    S.devices.find((d) => d.is_default)?.name ||
    ""
  );
}

/* ------------------------------------------------------------ flow hero -- */

/// The signal path as three stages. Answers "where is this coming from and
/// where is it going" at a glance — the question the outputs list alone never
/// answered, because the source keeps playing to its own device regardless.
/// The signal path, as three stages with the audio visibly moving between
/// them.
///
/// The point of the strip is to answer "is this working" without reading a
/// word, so everything that moves here is driven by something real: the dashes
/// march only while audio is flowing, the bars are live levels, and the
/// equaliser motif animates only when the equaliser is actually doing
/// something. Nothing on it is decoration that would keep moving if the audio
/// stopped.
function flowHero() {
  const running = S.audio.running;
  const names = S.audio.levels.map((l) => l.name);
  const eq = ensureEq();
  heroMeters = new Map();

  const wrap = h("div", "flow-hero");

  // --- capture
  const from = h("div", `flow-card${running ? " live" : ""}`);
  from.append(flowHead("activity", "Capturing from"));
  from.append(h("div", "flow-title", currentSourceName() || "—"));
  from.append(h("div", "flow-meta", S.audio.source_detail || "not running"));

  const sig = h("div", "flow-sig");
  const sigBar = h("div", "bar");
  const sigFill = h("span");
  sigBar.append(sigFill);
  const sigText = h("span", "db", running ? "—" : "stopped");
  sig.append(sigBar, sigText);
  from.append(sig);
  sourceMeter = running ? { fill: sigFill, db: sigText } : null;
  wrap.append(from);

  wrap.append(flowLink(running));

  // --- processing
  const active = [];
  if (eq.enabled) {
    if (eq.gains_db.some((g) => Math.abs(g) > 0.01)) active.push("EQ");
    for (const [key, label] of EQ_EFFECTS) {
      if (eq[key] > 0) active.push(`${label.split(" ")[0]} ${Math.round(eq[key])}`);
    }
  }
  const proc = h("div", `flow-card${active.length ? " live accent" : ""}`);
  proc.append(flowHead("sliders", "Processing"));
  proc.append(h("div", "flow-title", active.length ? "Enhanced" : "Bypassed"));
  // Five bars that only move while something is being done to the audio: the
  // difference between "enhanced" and "bypassed" said without reading.
  const motif = h("div", `flow-eq${active.length && running ? " on" : ""}`);
  for (let i = 0; i < 5; i++) motif.append(h("i"));
  proc.append(motif);

  const chips = h("div", "flow-chips");
  if (active.length) {
    for (const a of active.slice(0, 5)) chips.append(h("span", "flow-chip", a));
  } else {
    chips.append(h("span", "flow-meta", "audio passes through untouched"));
  }
  proc.append(chips);
  wrap.append(proc);

  wrap.append(flowLink(running && names.length > 0));

  // --- outputs
  const to = h("div", `flow-card${names.length ? " live" : ""}`);
  to.append(flowHead("speaker", `Sending to ${names.length}`));
  to.append(
    h("div", "flow-title", names.length ? `${names.length} device${names.length === 1 ? "" : "s"}` : "Nothing"),
  );
  const list = h("div", "flow-outs");
  if (names.length) {
    for (const n of names) {
      const row = h("div", "flow-out");
      row.append(h("span", "dot green"), h("span", "flow-out-name", n));
      // A bar rather than a second number: the outputs panel below carries the
      // decibels, and this only has to show that something is arriving.
      const mini = h("div", "flow-mini");
      const fill = h("span");
      mini.append(fill);
      row.append(mini);
      heroMeters.set(n, fill);
      list.append(row);
    }
  } else {
    list.append(h("div", "flow-meta", "tick an output below"));
  }
  to.append(list);
  wrap.append(to);

  const box = h("div", "flow-wrap");
  box.append(wrap);
  // The one caveat worth knowing, and only worth reading once.
  const note = h("div", "flow-note");
  note.append(hintBtn("flow"));
  note.append(h("span", null, running
    ? "The captured device still plays to its own speakers as well."
    : "Nothing is being captured yet."));
  box.append(note);
  hintBody(box, "flow",
    "Outputs are extra copies, not a replacement: loopback capture reads what " +
    "a device is playing and cannot take it away. To silence the original, " +
    "send Windows to a device you do not listen to — or turn on Everything " +
    "through this app below, which does exactly that with a virtual cable.");
  return box;
}

function flowHead(iconName, label) {
  const head = h("div", "flow-card-head");
  head.append(icon(iconName, 14));
  head.append(h("span", null, label));
  return head;
}

/// The animated dashes between stages; they stop when nothing is flowing.
/// The line between two stages.
///
/// Its dashes march while audio is moving and stop dead when it is not, which
/// is the whole of what somebody wants to know at a glance. The animation is
/// CSS on a dash offset — no timer, no repaint of the page, and it costs
/// nothing while it is standing still.
function flowLink(active) {
  const link = h("div", `flow-link${active ? " active" : ""}`);
  link.innerHTML =
    '<svg viewBox="0 0 60 8" preserveAspectRatio="none" aria-hidden="true">' +
    '<path d="M0 4 H60" stroke="currentColor" stroke-width="1.5" ' +
    'stroke-dasharray="5 5" fill="none" vector-effect="non-scaling-stroke"/>' +
    "</svg>";
  return link;
}

/* --------------------------------------------------------------- source -- */

/// Whether everything on this machine is currently going through the app.
///
/// True when Windows is pointed at a cable and the engine is capturing that
/// same cable — both halves, because either on its own is a state somebody is
/// halfway through rather than one that plays any audio.
function chainLive() {
  const vin = S.vin;
  if (!vin || !vin.cable_is_default) return false;
  return S.audio.running && vin.cables.includes(S.audio.source_name);
}

/// The one control the virtual input block existed for.
///
/// It used to be a panel of its own carrying two paragraphs, a diagram and
/// four buttons, sitting above the very panel it was talking about. It is one
/// switch: everything through this app, or straight at the hardware. What it
/// means is a sentence, and the rest is behind the question mark.
function throughAppRow() {
  const vin = S.vin;
  const row = h("div", "input-mode");

  if (!vin) {
    // Asked for once per visit, not once per poll.
    if (!S.vinLoading && !S.vinTried) {
      S.vinTried = true;
      refreshVin(true).then(render);
    }
    row.append(h("div", "empty", "Looking at this machine's outputs…"));
    return row;
  }

  const cable = vin.cables[0];
  const live = chainLive();
  const busy = S.busy.has("vin");

  const head = h("div", "input-mode-head");
  const sw = h("button", `switch${live ? " on" : ""}`);
  sw.disabled = busy || !cable;
  sw.title = cable
    ? "Send every program through this app"
    : "Needs a virtual cable — install one below";
  sw.addEventListener("click", () => {
    if (!cable) return;
    if (live) restoreDirectOutput(vin.physical[0]);
    else routeThroughCable(cable);
  });
  head.append(sw);

  const words = h("div", "input-mode-words");
  words.append(h("div", "input-mode-title", "Everything through this app"));
  words.append(h("div", "empty",
    live
      ? "Every program plays into the app, so the equaliser is in the path."
      : cable
        ? "Programs play straight at the hardware; the equaliser is not in the path."
        : "Needs a virtual cable: Windows only lets a driver create one."));
  head.append(words);
  head.append(h("div", "grow"));
  head.append(hintBtn("through-app"));
  row.append(head);

  hintBody(row, "through-app",
    "Loopback capture taps an output, so on its own the app can only copy what " +
    "a device is already playing — it cannot stand in front of it. A virtual " +
    "cable is a driver that looks like an output to Windows and like an input " +
    "here, which is what puts the equaliser between your programs and your " +
    "speakers. Turning this off points Windows back at the hardware.");

  if (live) {
    row.append(vinChain(S.audio.source_name, S.audio.levels.map((l) => l.name)));
  } else if (!cable) {
    const act = h("div", "act-row");
    const go = btn("btn primary sm", busy ? "Installing…" : "Install the virtual cable",
      installCable, "install", 13);
    go.disabled = busy;
    act.append(go);
    row.append(act);
  }

  if (busy && S.cableStage) {
    const line = h("div", "vin-progress");
    line.append(icon("globe", 13));
    line.append(h("span", null, CABLE_STAGE[S.cableStage] || "Working…"));
    row.append(line);
  }
  return row;
}

function sourcePanel() {
  const body = h("div", "panel-body");
  const running = S.audio.running;

  body.append(throughAppRow());

  const f = h("div", "field");
  f.append(h("label", null, "Capture from"));
  f.append(
    dropdown(
      S.devices.map((d) => ({
        value: d.name,
        label: d.is_default ? `${d.name}  (default)` : d.name,
        detail: d.detail,
      })),
      currentSourceName(),
      (val) => {
        S.sourceName = val;
        // Mirroring the source onto itself would double it.
        S.selectedDevices.delete(val);
        render();
      },
      { disabled: running, wide: true },
    ),
  );
  body.append(f);

  if (S.roomHints.has("input-detail")) {
    const spec = h("div", "spec-table");
    for (const [k, val] of [
      ["Format", S.audio.source_detail || "—"],
      ["Engine", "WASAPI Loopback"],
      ["Outputs", `${S.audio.levels.length} active`],
    ]) {
      const r = h("div", "spec-row");
      r.append(h("span", "k", k), h("span", "v", val));
      spec.append(r);
    }
    body.append(spec);
  }

  const sub = h("div", "sub-head");
  sub.append(h("span", null, "Buffer"));
  sub.append(
    stepper({
      value: S.latency,
      min: 20,
      max: 300,
      step: 10,
      format: (v) => `${v} ms`,
      disabled: running,
      title: running ? "Stop routing to change the buffer" : "Buffer size",
      onChange: (v) => {
        S.latency = v;
        latencyTouched = true;
      },
    }),
  );
  body.append(sub);
  if (running) {
    body.append(h("div", "hint", "Stop routing to change the buffer."));
  }
  hintBody(body, "input-detail",
    "Lower is tighter sync between devices; higher is safer against dropouts. " +
    "The format above is what the captured device is actually running at.");

  const actions = h("div", "transport");
  if (running) {
    actions.append(btn("btn danger", "Stop", stopAudio, "stop", 15));
    actions.append(btn("btn", "Restart", restartEngines, "restart", 15));
  } else {
    actions.append(btn("btn primary", "Start routing", startAudio, "speaker", 15));
  }
  actions.append(btn("btn", "Rescan", async () => {
    await refresh();
    render();
  }, "refresh", 15));
  body.append(actions);

  // The panel says what it is doing rather than what it is called: "source"
  // is a word for whoever wrote it, not for whoever is reading it.
  return panel("INPUT", "activity", [
    h("span", "count", chainLive() ? "through this app" : "straight from a device"),
    hintBtn("input-detail"),
  ], body);
}

/* -------------------------------------------------------------- outputs -- */

function outputsPanel() {
  const body = h("div", "panel-body");
  meterRefs = new Map();

  const src = currentSourceName();
  const targets = S.devices.filter((d) => d.name !== src);
  const grid = h("div", "out-grid");

  // The source is the one card nobody can tick, so it goes last instead of
  // sitting greyed out in the middle of the run of real choices. Ticked and
  // unticked keep device order between them: re-sorting on every toggle would
  // slide a card out from under the pointer that just clicked it.
  for (const d of targets) grid.append(outputCard(d, false));
  const source = S.devices.find((d) => d.name === src);
  if (source) grid.append(outputCard(source, true));

  body.append(grid);
  if (!targets.length) {
    body.append(h("div", "empty", "No other output devices are available."));
  }

  const count = `${S.selectedDevices.size} of ${targets.length}`;
  return panel("OUTPUTS", "speaker", [h("span", "count", count)], body);
}

function outputCard(d, isSource) {
  const on = S.selectedDevices.has(d.name);
  const lvl = S.audio.levels.find((l) => l.name === d.name);
  const live = Boolean(lvl);

  const card = h(
    "div",
    `out-card${on ? " on" : ""}${live ? " live" : ""}${isSource ? " is-source" : ""}`,
  );

  const top = h("label", "out-card-top");
  const box = document.createElement("input");
  box.type = "checkbox";
  box.checked = on;
  box.disabled = isSource || S.busy.has(d.name);
  box.addEventListener("change", () => toggleTarget(d.name, box.checked));
  top.append(box);

  const ic = h("div", "out-ico");
  ic.append(icon(isSource ? "activity" : deviceIcon(d.name), 16));
  top.append(ic);

  const text = h("div", "out-text");
  const nameRow = h("div", "out-top");
  const name = h("span", "out-name", d.name);
  // Device names run long enough that the card always clips one, and the
  // clipped half is usually the half that says which device it is.
  name.title = d.name;
  nameRow.append(name);
  text.append(nameRow);
  text.append(h("div", "out-sub", lvl?.detail || d.detail));
  top.append(text);

  // Tags and the on/off word share the right edge rather than trailing the
  // name, so the name keeps every pixel of width the card can spare.
  const marks = h("div", "out-marks");
  if (isSource) marks.append(h("span", "tag", "source"));
  else if (lvl?.rate_converted) marks.append(h("span", "tag", "converted"));
  // A cable is a destination nobody listens to: sending audio there is how you
  // feed another program, not how you hear anything. Saying so beats leaving
  // someone to tick it and wonder where the sound went.
  if (!isSource && S.vin?.cables.includes(d.name)) {
    marks.append(h("span", "tag", "cable"));
  }
  if (!live && !isSource) {
    marks.append(h("span", `out-state${on ? " wait" : ""}`, on ? "waiting" : "off"));
  }
  if (marks.childElementCount) top.append(marks);
  card.append(top);

  // A meter and its controls only mean anything once audio is actually going
  // there, so a quiet card is one line tall and the panel packs the quiet ones
  // together instead of standing three empty rectangles beside the busy one.
  if (live) {
    const meter = h("div", "out-meter");
    const bar = h("div", "bar");
    const fill = h("span");
    bar.append(fill);
    const db = h("span", "db", "—");
    meter.append(bar, db);
    card.append(meter);

    meterRefs.set(d.name, { fill, db });
    card.append(deviceControls(d.name, lvl));
  }
  return card;
}

/// Volume, mute and delay for one live output.
///
/// Delay exists for Bluetooth: a wireless headset runs well behind a wired
/// device, and holding the wired one back is the only way to line them up.
function deviceControls(name, lvl) {
  const wrap = h("div", "dev-ctl");
  wrap.addEventListener("click", (e) => e.preventDefault());

  const mute = h("button", `dev-mute${lvl.muted ? " on" : ""}`);
  mute.append(icon(lvl.muted ? "speakerOff" : "speaker", 14));
  mute.title = lvl.muted ? "Unmute" : "Mute";
  mute.addEventListener("click", () => setTarget(name, { muted: !lvl.muted }));
  wrap.append(devField("Mute", mute));

  wrap.append(devField("Volume", stepper({
    value: lvl.gain_pct,
    min: 0,
    max: 150,
    step: 5,
    format: (v) => `${v}%`,
    disabled: lvl.muted,
    title: "Volume",
    onChange: (v) => setTarget(name, { gain: v / 100 }, true),
  })));

  wrap.append(devField("Delay", stepper({
    value: lvl.delay_ms,
    min: 0,
    max: 300,
    step: 5,
    format: (v) => `${v} ms`,
    title: "Hold this device back, to line it up with a slower one",
    onChange: (v) => setTarget(name, { delay_ms: v }, true),
  })));

  return wrap;
}

/// One control with its name over it. Both numbers on a card are a value in a
/// box, and the word that told them apart used to be wedged between the two.
function devField(label, control) {
  const f = h("div", "dev-field");
  f.append(h("span", "dev-field-label", label));
  f.append(control);
  return f;
}

let targetTimer = null;

/// Send one device's settings. Dragging is debounced; a click is not.
async function setTarget(name, change, debounce = false) {
  const send = async () => {
    try {
      await invoke("set_target_config", {
        name,
        gain: change.gain ?? null,
        muted: change.muted ?? null,
        delayMs: change.delay_ms ?? null,
      });
      S.message = null;
    } catch (e) {
      S.message = String(e);
    }
    await refresh();
    render();
  };
  clearTimeout(targetTimer);
  if (debounce) targetTimer = setTimeout(send, 150);
  else await send();
}

/* ------------------------------------------------------------ equaliser -- */

// Centre frequencies, matching multiout_engine::dsp::BANDS_HZ.
const EQ_BANDS = [31.25, 62.5, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
const EQ_MAX_DB = 12;

// The stock library. Each entry is a *whole chain* — bands, effects and
// preamp together — because that is what somebody means by "the sound I like".
// A preset that recalled the ten band gains and left whatever ambience and
// compression happened to be dialled in would hand back a sound nobody chose.
//
// Anything a preset does not mention is zero, so switching between two of them
// can never leave a stray effect running from the one before.
const EQ_LIBRARY = {
  Flat:         { why: "The chain doing nothing at all.",
                  gains: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
  Music:        { why: "A gentle smile: warmth underneath, air on top.",
                  gains: [3, 2, 0, 0, 1, 1, 2, 3, 3, 2], clarity: 3, dynamic_boost: 2 },
  "Bass Heavy": { why: "Everything under 250 Hz, lifted and shelved.",
                  gains: [8, 7, 5, 2, 0, 0, 0, 0, 1, 1], bass_boost: 6 },
  Vocal:        { why: "Clears the low mids so a voice sits in front.",
                  gains: [-3, -2, 0, 2, 4, 4, 3, 1, 0, 0], clarity: 5 },
  Movie:        { why: "Wide and weighty, with the quiet lines brought up.",
                  gains: [5, 4, 1, 0, 1, 1, 2, 3, 4, 3],
                  surround: 6, dynamic_boost: 4, bass_boost: 3 },
  Gaming:       { why: "Footsteps and positional cues, pushed forward.",
                  gains: [4, 3, 0, -1, 0, 2, 4, 5, 5, 3], surround: 7, clarity: 4 },
  Podcast:      { why: "Speech only: rumble gone, presence up, level even.",
                  gains: [-6, -4, 0, 3, 4, 3, 2, 0, -1, -2], clarity: 6, dynamic_boost: 5 },
  Night:        { why: "Quiet listening — the loud parts pulled toward the soft.",
                  gains: [-2, -2, -1, 0, 1, 2, 2, 1, 0, -1],
                  clarity: 3, dynamic_boost: 8, preamp_db: -2 },
  Classical:    { why: "Barely touched, with a small hall around it.",
                  gains: [3, 2, 1, 0, 0, 0, 1, 2, 3, 3], ambience: 3 },
  Rock:         { why: "Drums and cymbals, with the mids stepped back.",
                  gains: [5, 4, 2, 0, -1, 0, 2, 4, 4, 3], dynamic_boost: 3 },
  "8D":         { why: "The music circles around your head. Use headphones.",
                  gains: [3, 2, 0, 0, 0, 0, 1, 2, 2, 1],
                  rotation: 8, ambience: 4, surround: 3 },
};

/// Turn a library entry into a complete `EqSettings`, so nothing is inherited
/// from whatever was set before it.
function libraryChain(entry) {
  const eq = {
    enabled: true,
    preamp_db: entry.preamp_db ?? 0,
    gains_db: [...entry.gains],
    auto_headroom: entry.auto_headroom ?? true,
  };
  for (const [key] of EQ_EFFECTS) eq[key] = entry[key] ?? 0;
  return eq;
}

/// Whether the live chain is the same sound as `chain`, within the resolution
/// of the controls that set it.
function sameChain(a, b) {
  if (!a || !b) return false;
  const near = (x, y) => Math.abs((x ?? 0) - (y ?? 0)) < 0.01;
  if (!near(a.preamp_db, b.preamp_db)) return false;
  if (!EQ_BANDS.every((_, i) => near(a.gains_db?.[i], b.gains_db?.[i]))) return false;
  return EQ_EFFECTS.every(([key]) => near(a[key], b[key]));
}

// The five voicing effects, dialled 0..10 like the sliders people already
// know from FxSound.
const EQ_EFFECTS = [
  ["clarity", "Clarity", "Lifts presence so detail cuts through."],
  ["ambience", "Ambience", "A small room around the sound."],
  ["surround", "Surround Sound", "Widens the stereo image. Needs stereo material — centred or mono audio has nothing to widen."],
  ["dynamic_boost", "Dynamic Boost", "Brings quiet passages up toward the loud."],
  ["bass_boost", "Bass Boost", "A shelf under the low end."],
  ["rotation", "8D Audio", "Circles the sound slowly around your head. Best on headphones."],
];

/* ============================================ the Equaliser page ========= */

/// Name typed into the save box, kept out of `S` so a keystroke does not
/// redraw the page underneath the cursor.
let presetName = "";

function viewEqualizer() {
  const v = document.createDocumentFragment();
  v.append(pageHead(
    "Equaliser",
    "Ten bands, five effects and a preamp — applied once to the captured stream, so every output hears the same sound",
  ));

  const page = h("div", "audio-page");
  page.append(eqChainPicker());
  page.append(eqHero());
  page.append(eqPresetPanel());
  page.append(eqPanel());
  page.append(eqAdvancedPanel());
  v.append(page);
  return v;
}

/// Which chain the page edits: the master chain every output shares, or one
/// device's own voicing layered on top of it. The devices offered are the
/// outputs currently routed plus any that already carry a saved voicing —
/// a curve for a headset that is unplugged today is still somebody's work.
function eqChainPicker() {
  const body = h("div", "panel-body");
  const row = h("div", "eq-presets");

  const names = new Set();
  for (const lvl of S.audio.levels) names.add(lvl.name);
  for (const [name, t] of Object.entries(S.settings.target_settings || {})) {
    if (t && t.eq) names.add(name);
  }

  row.append(btn(`chip${S.eqTarget ? "" : " active"}`, "Master — every output", () => {
    S.eqTarget = null;
    render();
  }, null, 0, "The chain everything hears: outputs and network rooms alike."));
  for (const name of names) {
    const voiced = Boolean(S.settings.target_settings?.[name]?.eq?.enabled);
    row.append(btn(`chip${S.eqTarget === name ? " active" : ""}`, voiced ? `${name} ●` : name, () => {
      S.eqTarget = name;
      render();
    }, null, 0, `A voicing for ${name} alone, on top of the master chain.`));
  }
  body.append(row);
  if (S.eqTarget) {
    body.append(h("p", "hint",
      `Editing ${S.eqTarget}'s own voicing. It is applied after the master chain, `
      + "in this device's output alone — network rooms and other outputs are untouched."));
  }
  return panel("WHICH CHAIN", "resample", [], body);
}

/// The three things somebody wants to know before touching a slider: is the
/// chain on, is it actually processing anything, and is any of it audible yet.
function eqHero() {
  const eq = ensureEq();
  const strip = h("div", "eq-strip");

  const flat = isChainFlat(eq);
  strip.append(statCard(
    eq.enabled ? "green" : "grey",
    "Chain",
    eq.enabled ? (flat ? "Bypassed" : "Active") : "Off",
    eq.enabled && flat ? "nothing dialled in" : "",
    "sliders",
  ));

  const boost = Math.max(0, ...eq.gains_db.map((g) => g || 0));
  strip.append(statCard(
    "blue",
    "Headroom",
    eq.auto_headroom ? `${boost > 0 ? "-" : ""}${boost.toFixed(0)}` : "0",
    "dB",
    "gauge",
  ));

  const on = EQ_EFFECTS.filter(([key]) => (eq[key] || 0) > 0).length;
  strip.append(statCard("amber", "Effects", on, "in use", "wave"));

  strip.append(statCard(
    S.audio.running ? "green" : "grey",
    "Audio",
    S.audio.running ? "Routing" : "Idle",
    S.audio.running ? "" : "start it on the Audio page",
    "speaker",
  ));
  return strip;
}

/// True when the chain would leave the audio untouched — the same question
/// `EqSettings::is_flat` answers in the engine, asked here so the page can say
/// so before somebody wonders why the switch is on and nothing changed.
function isChainFlat(eq) {
  if (Math.abs(eq.preamp_db || 0) >= 0.01) return false;
  if (eq.gains_db.some((g) => Math.abs(g || 0) >= 0.01)) return false;
  return EQ_EFFECTS.every(([key]) => (eq[key] || 0) < 0.01);
}

function eqPresetPanel() {
  const eq = ensureEq();
  const body = h("div", "panel-body");

  body.append(h("p", "hint",
    "A preset carries the whole chain — the ten bands, the five effects and the preamp — "
    + "so recalling one gives back the sound that was saved, not just its curve."));

  // ---- the stock library
  body.append(h("div", "eq-preset-head", "Library"));
  const stock = h("div", "eq-presets");
  for (const [name, entry] of Object.entries(EQ_LIBRARY)) {
    const chain = libraryChain(entry);
    const active = eq.enabled && sameChain(eq, chain);
    stock.append(btn(`chip${active ? " active" : ""}`, name, () => {
      applyChain(chain);
    }, null, 0, entry.why));
  }
  body.append(stock);

  // ---- what this machine has saved
  const saved = S.settings.eq_presets || {};
  const names = Object.keys(saved);
  body.append(h("div", "eq-preset-head", "Saved on this PC"));
  if (names.length === 0) {
    body.append(h("p", "hint", "Nothing saved yet. Dial a sound in below, then name it here."));
  } else {
    const mine = h("div", "eq-presets");
    for (const name of names) {
      const chain = saved[name];
      const active = eq.enabled && sameChain(eq, chain);
      const wrap = h("div", `chip-pair${active ? " active" : ""}`);
      wrap.append(btn("chip", name, async () => {
        if (S.eqTarget) {
          // Into the device's own chain, through the same route its sliders
          // take. The master chain is not touched.
          applyChain({ ...chain });
          return;
        }
        try {
          const applied = await invoke("apply_eq_preset", { name });
          S.settings.eq = applied;
          S.message = null;
        } catch (e) {
          S.message = String(e);
        }
        render();
      }));
      wrap.append(btn("chip x", "", async () => {
        try {
          S.settings.eq_presets = namesToMap(
            await invoke("delete_eq_preset", { name }), saved);
          S.message = `Deleted "${name}"`;
          S.messageOk = true;
        } catch (e) {
          S.message = String(e);
          S.messageOk = false;
        }
        render();
      }, "trash", 12, `Delete "${name}"`));
      mine.append(wrap);
    }
    body.append(mine);
  }

  // ---- saving the current sound
  if (S.eqTarget) {
    body.append(h("p", "hint",
      "Named presets are saved from the master chain. Switch to it to save this as one."));
    return panel("PRESETS", "layers", [], body);
  }
  const row = h("div", "row-wrap");
  const nameF = h("div", "field grow");
  nameF.append(h("label", null, "Save the current chain as"));
  const input = document.createElement("input");
  input.type = "text";
  input.placeholder = "My headphones";
  input.value = presetName;
  input.maxLength = 40;
  input.addEventListener("input", () => { presetName = input.value; });
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") savePreset(); });
  nameF.append(input);
  row.append(nameF);
  row.append(btn("btn primary", "Save preset", savePreset, "plus", 14));
  body.append(row);

  return panel("PRESETS", "layers", [], body);
}

/// Rebuild the preset map from the names the backend now holds.
///
/// The command answers with names rather than the presets themselves — they
/// are already here — so the page keeps the bodies it has and drops whatever
/// is no longer listed.
function namesToMap(names, previous) {
  const out = {};
  for (const n of names) if (previous[n]) out[n] = previous[n];
  return out;
}

async function savePreset() {
  const name = presetName.trim();
  if (!name) {
    S.message = "Give the preset a name first";
    S.messageOk = false;
    return render();
  }
  try {
    const names = await invoke("save_eq_preset", { name });
    const saved = { ...(S.settings.eq_presets || {}) };
    saved[name] = JSON.parse(JSON.stringify(ensureEq()));
    S.settings.eq_presets = namesToMap(names, saved);
    presetName = "";
    S.message = `Saved "${name}"`;
    S.messageOk = true;
  } catch (e) {
    S.message = String(e);
    S.messageOk = false;
  }
  render();
}

/// Put a whole chain in force, live — into whichever chain the page is
/// editing.
function applyChain(chain) {
  if (S.eqTarget) {
    if (!S.settings.target_settings) S.settings.target_settings = {};
    if (!S.settings.target_settings[S.eqTarget]) {
      S.settings.target_settings[S.eqTarget] = { gain: 1, muted: false, delay_ms: 0 };
    }
    S.settings.target_settings[S.eqTarget].eq = { ...chain };
  } else {
    S.settings.eq = { ...chain };
  }
  saveEq();
  render();
}

/// The two settings that are about how the chain behaves rather than what it
/// sounds like, kept apart from the sliders so the page above stays about
/// sound.
function eqAdvancedPanel() {
  const eq = ensureEq();
  const body = h("div", "panel-body");

  const row = h("div", "row-wrap");
  row.style.padding = "8px 0";
  const sw = h("button", `switch${eq.auto_headroom ? " on" : ""}`);
  sw.addEventListener("click", () => {
    const live = ensureEq();
    live.auto_headroom = !live.auto_headroom;
    saveEq();
    render();
  });
  row.append(sw);
  const lbl = h("div");
  lbl.append(h("div", null, "Automatic headroom"));
  lbl.append(h("div", "hint",
    "Pulls the whole chain down by its largest band boost, so raising a band changes the "
    + "tone rather than the volume. With it off, a boost on material that is already loud "
    + "has nowhere to go and the limiter has to catch it, which is audible."));
  row.append(lbl);
  body.append(row);

  body.append(h("p", "hint",
    "Bass Boost and Clarity are deliberately left out of that trim: they are asking for "
    + "more of something, and quietening everything else is not what the control says."));

  const foot = h("div", "eq-foot");
  foot.append(btn("btn sm", "Reset everything", () => {
    applyChain(libraryChain(EQ_LIBRARY.Flat));
  }, "restart", 13));
  body.append(foot);

  return panel("HOW IT BEHAVES", "gauge", [], body);
}

function eqLabel(hz) {
  return hz >= 1000 ? `${hz / 1000}k` : String(Math.round(hz));
}

/// Send the whole curve. The backend applies it to a running engine straight
/// away, so dragging a slider is audible immediately.
function saveEq() {
  eqDirty = true;
  clearTimeout(saveTimer);
  // Which chain to send is decided when the timer fires, from the page's
  // state at that moment — the same rule every slider already follows.
  saveTimer = setTimeout(async () => {
    try {
      if (S.eqTarget) {
        await invoke("set_target_eq", { name: S.eqTarget, eq: ensureEq() });
      } else {
        await invoke("set_eq", { eq: S.settings.eq });
      }
      S.message = null;
    } catch (e) {
      S.message = String(e);
    }
    eqDirty = false;
    drawEqCurve();
  }, 120);
}

/// The chain the Equaliser page is editing: the master chain, or one
/// device's own voicing when a device chip is active.
function ensureEq() {
  if (S.eqTarget) {
    if (!S.settings.target_settings) S.settings.target_settings = {};
    const ts = S.settings.target_settings;
    if (!ts[S.eqTarget]) ts[S.eqTarget] = { gain: 1, muted: false, delay_ms: 0 };
    if (!ts[S.eqTarget].eq) {
      ts[S.eqTarget].eq = { enabled: false, preamp_db: 0, gains_db: EQ_BANDS.map(() => 0) };
    }
    return normalizeChain(ts[S.eqTarget].eq);
  }
  return ensureMasterEq();
}

/// The master chain alone — what the Audio page summarises, whatever chip the
/// Equaliser page happens to have active.
function ensureMasterEq() {
  if (!S.settings.eq) {
    S.settings.eq = { enabled: false, preamp_db: 0, gains_db: EQ_BANDS.map(() => 0) };
  }
  return normalizeChain(S.settings.eq);
}

function normalizeChain(eq) {
  // Absent in a settings file written before the switch existed, and absent
  // means on: that is what the engine's own default says, and a chain that
  // quietly stopped making room for its boosts would start clipping.
  if (typeof eq.auto_headroom !== "boolean") eq.auto_headroom = true;
  if (!Array.isArray(eq.gains_db) || eq.gains_db.length !== EQ_BANDS.length) {
    eq.gains_db = EQ_BANDS.map(() => 0);
  }
  for (const [key] of EQ_EFFECTS) {
    if (typeof eq[key] !== "number") eq[key] = 0;
  }
  return eq;
}

/// Ask the engine for the real magnitude response and draw it.
///
/// The curve comes from the same code that filters the audio, so it shows the
/// shelves and the automatic headroom rather than just echoing slider
/// positions back.
async function drawEqCurve() {
  const svg = document.getElementById("eq-curve");
  if (!svg) return;
  let points;
  try {
    points = await invoke("eq_response", { device: S.eqTarget, points: 160 });
  } catch {
    return;
  }

  const W = 1000;
  const H = 260;
  const RANGE = 15; // dB shown above and below the centre line
  const lo = Math.log10(20);
  const hi = Math.log10(20000);
  const x = (hz) => ((Math.log10(hz) - lo) / (hi - lo)) * W;
  const y = (db) => H / 2 - (Math.max(-RANGE, Math.min(RANGE, db)) / RANGE) * (H / 2 - 10);

  const line = points.map(([hz, db], i) => `${i ? "L" : "M"}${x(hz).toFixed(1)} ${y(db).toFixed(1)}`).join(" ");
  const area = `${line} L${W} ${H / 2} L0 ${H / 2} Z`;

  // Octave gridlines, so the curve can be read rather than admired.
  let grid = "";
  for (const hz of [31.25, 62.5, 125, 250, 500, 1000, 2000, 4000, 8000, 16000]) {
    grid += `<line x1="${x(hz).toFixed(1)}" y1="0" x2="${x(hz).toFixed(1)}" y2="${H}" class="eq-grid"/>`;
  }
  for (const db of [-12, -6, 6, 12]) {
    grid += `<line x1="0" y1="${y(db).toFixed(1)}" x2="${W}" y2="${y(db).toFixed(1)}" class="eq-grid faint"/>`;
  }

  svg.innerHTML =
    `<defs><linearGradient id="eqfill" x1="0" y1="0" x2="0" y2="1">` +
    `<stop offset="0%" stop-color="#3b82f6" stop-opacity="0.42"/>` +
    `<stop offset="100%" stop-color="#3b82f6" stop-opacity="0.02"/>` +
    `</linearGradient></defs>` +
    grid +
    `<line x1="0" y1="${H / 2}" x2="${W}" y2="${H / 2}" class="eq-zero"/>` +
    `<path d="${area}" fill="url(#eqfill)"/>` +
    `<path d="${line}" class="eq-line"/>`;
}

function eqPanel() {
  const eq = ensureEq();
  const body = h("div", "panel-body");

  const head = h("div", "eq-top");
  const sw = h("button", `switch${eq.enabled ? " on" : ""}`);
  // `ensureEq()` again inside the handler, not the `eq` above: the poll swaps
  // `S.settings` for a fresh object every second, and a handler that kept the
  // old one would write the change somewhere nothing ever saves. That is what
  // made the effects look dead — the number moved, the audio never did.
  sw.addEventListener("click", () => {
    const live = ensureEq();
    live.enabled = !live.enabled;
    saveEq();
    render();
  });
  head.append(sw);
  const lbl = h("div");
  lbl.append(h("div", null, "Equaliser"));
  lbl.append(h("div", "hint", "Applied to everything captured, before it reaches any output."));
  head.append(lbl);

  body.append(head);

  // The response curve, drawn from the running filters.
  const curveWrap = h("div", `eq-curve-wrap${eq.enabled ? "" : " off"}`);
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.id = "eq-curve";
  svg.setAttribute("viewBox", "0 0 1000 260");
  svg.setAttribute("preserveAspectRatio", "none");
  curveWrap.append(svg);
  const scale = h("div", "eq-scale");
  for (const hz of EQ_BANDS) scale.append(h("span", null, eqLabel(hz)));
  curveWrap.append(scale);
  body.append(curveWrap);

  const stack = h("div", `eq-stack${eq.enabled ? "" : " off"}`);

  const fxCol = h("div", "eq-fx");
  for (const [key, label, why] of EQ_EFFECTS) {
    const row = h("div", "fx-row");
    const top = h("div", "fx-top");
    top.append(h("span", "fx-name", label));
    row.append(top);

    // The stepper prints the value itself, so the row needs no readout.
    row.append(
      stepper({
        value: eq[key],
        min: 0,
        max: 10,
        // 5% of the full range, in the engine's 0..10 units.
        step: 0.5,
        format: (v) => `${Math.round(v * 10)}%`,
        disabled: !eq.enabled,
        title: why,
        // Resolved at press time, never captured: the poll replaces
        // `S.settings` wholesale, and a handler holding the old object would
        // write the change into a copy nothing ever saves.
        onChange: (v) => {
          ensureEq()[key] = v;
          saveEq();
        },
      }),
    );
    fxCol.append(row);
  }
  stack.append(fxCol);

  const sliders = h("div", "eq-bands");
  EQ_BANDS.forEach((hz, i) => {
    const col = h("div", "eq-band");
    col.append(
      stepper({
        value: eq.gains_db[i] ?? 0,
        min: -EQ_MAX_DB,
        max: EQ_MAX_DB,
        step: 1,
        // Decibels, not percent: this is the one place the unit is the point.
        format: (v) => `${v > 0 ? "+" : ""}${v}`,
        disabled: !eq.enabled,
        vertical: true,
        title: `${eqLabel(hz)} band`,
        onChange: (v) => {
          const live = ensureEq();
          live.gains_db[i] = v;
          saveEq();
        },
      }),
      h("div", "eq-hz", eqLabel(hz)),
    );
    sliders.append(col);
  });
  stack.append(sliders);
  body.append(stack);

  const foot = h("div", "eq-foot");
  const pre = h("div", "field");
  pre.append(h("label", null, "Preamp"));
  pre.append(
    stepper({
      value: eq.preamp_db,
      min: -EQ_MAX_DB,
      max: EQ_MAX_DB,
      step: 1,
      format: (v) => `${v > 0 ? "+" : ""}${v} dB`,
      disabled: !eq.enabled,
      title: "Headroom before the bands, for when boosting clips",
      onChange: (v) => {
        ensureEq().preamp_db = v;
        saveEq();
      },
    }),
  );
  foot.append(pre);
  foot.append(btn("btn sm", "Reset", () => {
    const live = ensureEq();
    live.gains_db = EQ_BANDS.map(() => 0);
    live.preamp_db = 0;
    for (const [key] of EQ_EFFECTS) live[key] = 0;
    saveEq();
    render();
  }, "restart", 13));
  body.append(foot);

  return panel("EQUALISER & EFFECTS", "sliders", [], body);
}

/// What the Audio page says about the equaliser now that it lives elsewhere.
///
/// A summary rather than a link alone: somebody on this page wants to know
/// whether the sound is being shaped before they go looking for why it is.
function eqLinkPanel() {
  const eq = ensureMasterEq();
  const body = h("div", "panel-body");

  const row = h("div", "row-wrap");
  const lbl = h("div");
  const flat = isChainFlat(eq);
  const state = !eq.enabled
    ? "Off — everything is passed through untouched."
    : flat
      ? "On, but nothing is dialled in, so the chain is bypassed."
      : eqSummary(eq);
  lbl.append(h("div", null, "Equaliser & effects"));
  lbl.append(h("div", "hint", state));
  row.append(lbl);
  row.append(h("div", "grow"));
  row.append(btn("btn primary", "Open the Equaliser", () => {
    S.view = "equalizer";
    render();
  }, "sliders", 15));
  body.append(row);

  return panel("SOUND", "sliders", [], body);
}

/// One line describing what the chain is currently doing.
function eqSummary(eq) {
  const bits = [];
  const boost = Math.max(0, ...eq.gains_db.map((g) => g || 0));
  const cut = Math.min(0, ...eq.gains_db.map((g) => g || 0));
  if (boost > 0 || cut < 0) {
    bits.push(`bands ${cut < 0 ? `${cut.toFixed(0)}` : "0"} to +${boost.toFixed(0)} dB`);
  }
  if (Math.abs(eq.preamp_db || 0) >= 0.01) {
    bits.push(`preamp ${eq.preamp_db > 0 ? "+" : ""}${eq.preamp_db.toFixed(0)} dB`);
  }
  const on = EQ_EFFECTS.filter(([key]) => (eq[key] || 0) > 0).map(([, label]) => label);
  if (on.length) bits.push(on.join(", ").toLowerCase());
  return bits.length ? `On — ${bits.join(" · ")}.` : "On.";
}

/* --------------------------------------------------------------- health -- */

function healthPanel() {
  const rebuf = S.audio.levels.reduce((a, l) => a + l.underruns, 0);
  const p = panel("HEALTH", null, [], null);
  const m = h("div", "metrics");
  const items = [
    ["resample", "Engine", S.audio.running ? "Running" : "Stopped", "green"],
    ["gauge", "Latency", `${S.audio.latency_ms ?? S.latency} ms`, "purple"],
    ["drop", "Dropouts", LIVE.dropped(), "amber", "dropped"],
    ["activity", "Source gaps", LIVE.gaps(), "blue", "gaps"],
    ["resample", "Rebuffers", String(rebuf), "blue"],
    ["health", "Buffer", rebuf === 0 ? "Good" : "Rebuffering", "green", "health"],
  ];
  for (const [ic, k, val, tone, live] of items) {
    const cell = h("div", "metric");
    const i = icon(ic, 17, "ico");
    i.style.color = `var(--${tone}-bright)`;
    cell.append(i);
    const t = h("div");
    t.append(h("div", "k", k));
    const v = h("div", "v", val);
    if (live) v.dataset.live = live;
    t.append(v);
    cell.append(t);
    m.append(cell);
  }
  p.append(m);
  p.style.marginTop = "16px";
  return p;
}

/// Update just the level bars. Runs far more often than a full render, and
/// touches nothing the user might be interacting with.
async function tickMeters() {
  // The rooms page borrows this tick for its microphone: a level meter that
  // only moved once a second would look broken, and it is not worth a timer
  // of its own. Nothing is read at all until a microphone is chosen.
  if (S.view === "rooms") return tickRoomMic();
  if (S.view !== "audio") return;

  let st;
  try {
    st = await invoke("status");
  } catch {
    return;
  }
  if (!st.running) return;

  if (sourceMeter) {
    if (st.source_db === null) {
      sourceMeter.fill.style.width = "0%";
      sourceMeter.fill.className = "";
      sourceMeter.db.textContent = "no signal";
    } else {
      const pct = Math.max(0, Math.min(100, ((st.source_db + 60) / 60) * 100));
      sourceMeter.fill.style.width = `${pct}%`;
      sourceMeter.fill.className = st.source_db > -1 ? "clip" : st.source_db > -8 ? "hot" : "";
      sourceMeter.db.textContent = `${st.source_db.toFixed(1)} dB`;
    }
  }

  // The strip at the top shows the same levels in miniature: no numbers, just
  // whether each device is actually receiving anything.
  for (const lvl of st.levels) {
    const mini = heroMeters.get(lvl.name);
    if (mini) {
      const pct = lvl.db === null
        ? 0
        : Math.max(0, Math.min(100, ((lvl.db + 60) / 60) * 100));
      mini.style.width = `${pct}%`;
    }
  }

  for (const lvl of st.levels) {
    const ref = meterRefs.get(lvl.name);
    if (!ref) continue;
    if (lvl.db === null) {
      ref.fill.style.width = "0%";
      ref.db.textContent = "silent";
      ref.fill.className = "";
      continue;
    }
    const pct = Math.max(0, Math.min(100, ((lvl.db + 60) / 60) * 100));
    ref.fill.style.width = `${pct}%`;
    ref.fill.className = lvl.db > -1 ? "clip" : lvl.db > -8 ? "hot" : "";
    ref.db.textContent = `${lvl.db.toFixed(1)} dB`;
  }
}

/// Counts meter ticks so the microphone can take every other one.
let micTick = 0;

/// The room microphone's level, asked for directly rather than taken from the
/// state object: a number that changes every frame would put the whole page
/// into a permanent redraw if it lived in `S`.
///
/// Every other tick, because reading the room state also walks the machine's
/// capture endpoints — far too much work to do six times a second for one
/// bar. Three times a second is enough to watch your own voice move it.
async function tickRoomMic() {
  if (!roomMicMeter) return;
  if (micTick++ % 2) return;
  let st;
  try {
    st = await invoke("rooms_state");
  } catch {
    return;
  }
  const mic = st.hosting && st.hosting.mic;
  if (mic && mic.device) paintMicLevel(mic.level);
}


/* ------------------------------------------------------- keyboard views */

function pageHead(title, sub) {
  const head = h("div", "page-head");
  head.append(h("h1", null, title));
  head.append(h("p", null, sub));
  return head;
}

function keySelect(value, onChange) {
  const names = [...S.keyNames];
  // A key the table does not name (VK_xx) still has to be selectable.
  if (value && !names.includes(value)) names.push(value);
  return dropdown(
    names.map((n) => ({ value: n, label: n })),
    value,
    onChange,
  );
}

function actionEditor(action, onChange) {
  const frag = document.createDocumentFragment();
  frag.append(
    dropdown(
      [
        { value: "key", label: "Key", detail: "press another key" },
        { value: "text", label: "Text", detail: "type a string" },
        { value: "block", label: "Block", detail: "do nothing" },
      ],
      action.kind,
      (v) => {
        // Start each kind from a clean default rather than carrying stale
        // fields across.
        if (v === "key") {
          onChange({ kind: "key", key: S.keyNames[0], ctrl: false, shift: false, alt: false, win: false });
        } else if (v === "text") {
          onChange({ kind: "text", text: "" });
        } else {
          onChange({ kind: "block" });
        }
      },
    ),
  );

  if (action.kind === "key") {
    frag.append(keySelect(action.key, (v) => onChange({ ...action, key: v })));
    const mods = h("span", "mods");
    for (const m of ["ctrl", "shift", "alt", "win"]) {
      const l = h("label");
      const c = document.createElement("input");
      c.type = "checkbox";
      c.checked = !!action[m];
      c.addEventListener("change", () => onChange({ ...action, [m]: c.checked }));
      l.append(c, h("span", null, m));
      mods.append(l);
    }
    frag.append(mods);
  } else if (action.kind === "text") {
    const i = document.createElement("input");
    i.type = "text";
    i.value = action.text ?? "";
    i.placeholder = "text to type";
    i.style.flex = "1";
    // Mutate in place and save without re-rendering, or focus would be lost
    // on every keystroke.
    i.addEventListener("input", () => {
      action.text = i.value;
      scheduleKeysSave();
    });
    frag.append(i);
  } else {
    frag.append(h("span", "empty", "key does nothing"));
  }
  return frag;
}

/* ================================================================ keyboard ==
 *
 * Mapper, Macros, Layers and Tap & Hold were four pages editing one config.
 * They are one page now, built around the board: pick a map, click a key,
 * edit it. The board does the explaining — colour for what a key does, a dot
 * for a double tap, and a live glow for whatever is being held right now.
 */

/// Which map is on screen: -1 is the base map, otherwise a layer index.
let editingLayer = -1;
/// Keys physically held, mirrored from the hook so the board lights up.
let pressedKeys = new Set();

function viewKeyboard() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Keyboard", "Remap keys, hold a layer, type text from a single key"));
  v.append(masterSwitch());

  const p = editedProfile();
  if (!p) {
    const body = h("div", "panel-body");
    body.append(h("div", "empty", "No profiles yet."));
    body.append(btn("btn primary", "New profile", addProfile, "plus", 14));
    v.append(panel("PROFILES", "profiles", [], body));
    return v;
  }

  // A layer index can outlive the layer it pointed at.
  if (editingLayer >= p.layers.length) editingLayer = -1;

  v.append(boardPanel(p));
  v.append(keyEditor(p));
  v.append(layersPanel(p));
  return v;
}

/* ---------------------------------------------------------------- board -- */

function boardPanel(p) {
  const body = h("div", "panel-body");
  body.append(profileChips());
  body.append(mapBar(p));

  if (editingLayer >= 0) {
    const l = p.layers[editingLayer];
    body.append(h("div", "map-hint",
      `This is what the keyboard becomes while ${l.trigger} is held. ` +
      `Keys left alone here keep doing whatever the base map says.`));
  }

  body.append(keyboardBoard(true));
  body.append(legend());
  return panel("KEYBOARD", "keyboard", [], body);
}

/// Base map and every layer as one row of tabs. Switching re-skins the board
/// underneath, which is the whole point of putting them here.
function mapBar(p) {
  const bar = h("div", "map-bar");

  const tab = (active, iconName, name, badge, count, onClick, off) => {
    const c = h("button", `map-tab${active ? " active" : ""}${off ? " off" : ""}`);
    c.append(icon(iconName, 13));
    c.append(h("span", null, name));
    if (badge) c.append(h("span", "map-key", badge));
    c.append(h("span", "map-count", String(count)));
    c.addEventListener("click", onClick);
    return c;
  };

  bar.append(tab(editingLayer === -1, "keyboard", "Base map", null, p.remaps.length, () => {
    editingLayer = -1;
    render();
  }));

  p.layers.forEach((l, i) => {
    bar.append(tab(editingLayer === i, "layers", l.name, l.trigger, l.remaps.length, () => {
      editingLayer = i;
      render();
    }, l.enabled === false));
  });

  bar.append(btn("map-tab ghost", "Add layer", () => addLayer(p), "plus", 13));
  return bar;
}

function legend() {
  const row = h("div", "kb-legend");
  for (const [cls, label] of [
    ["remap", "Sends another key"],
    ["macro", "Types text"],
    ["blocked", "Blocked"],
    ["trigger", "Opens a layer"],
    ["dbl", "Has a double tap"],
    ["pressed", "Held right now"],
  ]) {
    const item = h("span", "legend-item");
    item.append(h("span", `legend-dot ${cls}`));
    item.append(h("span", null, label));
    row.append(item);
  }
  return row;
}

/* ----------------------------------------------------------- key editor -- */

const rulesOf = (p) => (editingLayer === -1 ? p.remaps : p.layers[editingLayer].remaps);

function blankAction() {
  return { kind: "key", key: S.keyNames[0], ctrl: false, shift: false, alt: false, win: false };
}

function keyEditor(p) {
  const key = S.selectedKey;
  const body = h("div", "panel-body");

  if (!key) {
    body.append(h("div", "empty", "Click any key on the board above to map it."));
    return panel("SELECTED KEY", "key", [], body);
  }

  const rule = rulesOf(p).find((r) => r.from === key) ?? null;
  const trigger = editingLayer === -1 ? p.layers.find((l) => l.trigger === key) : null;

  const head = h("div", "key-head");
  const cap = h("span", "keycap big", key);
  if (pressedKeys.has(key)) cap.classList.add("lit");
  head.append(cap);

  const what = h("div", "key-what");
  what.append(h("div", "t",
    trigger ? `Opens the "${trigger.name}" layer while held`
      : rule ? describeAction(rule.to)
      : "Does whatever it normally does"));
  what.append(h("div", "empty",
    editingLayer === -1 ? "On the base map" : `Inside the "${p.layers[editingLayer].name}" layer`));
  head.append(what);
  head.append(h("div", "grow"));

  if (!rule) {
    head.append(btn("btn primary sm", "Map this key", () => {
      rulesOf(p).push({ from: key, to: blankAction(), on_double: null, enabled: true });
      scheduleKeysSave();
      render();
    }, "plus", 13));
  }
  body.append(head);

  if (!rule) {
    if (trigger) {
      body.append(h("div", "empty",
        "Layer keys are edited on their own card below, where the layer lives."));
    }
    return panel("SELECTED KEY", "key", [], body);
  }

  const tap = h("div", "rule");
  tap.append(h("span", "rule-tag", "tap"));
  tap.append(h("span", "arrow", "→"));
  tap.append(actionEditor(rule.to, (a) => {
    rule.to = a;
    scheduleKeysSave();
    render();
  }));
  body.append(tap);

  if (rule.on_double) {
    const dbl = h("div", "rule double");
    dbl.append(h("span", "rule-tag amber", "double tap"));
    dbl.append(h("span", "arrow", "→"));
    dbl.append(actionEditor(rule.on_double, (a) => {
      rule.on_double = a;
      scheduleKeysSave();
      render();
    }));
    dbl.append(btn("btn sm", "Remove", () => {
      rule.on_double = null;
      scheduleKeysSave();
      render();
    }));
    body.append(dbl);
    body.append(h("div", "empty",
      "A double tap makes the single tap wait for the double-tap window to " +
      "close — until it does, there is no way to tell which one you meant."));
  }

  const actions = h("div", "row-wrap key-actions");
  if (!rule.on_double) {
    actions.append(btn("btn sm", "Add a double tap", () => {
      rule.on_double = blankAction();
      scheduleKeysSave();
      render();
    }, "plus", 13));
  }
  actions.append(checkbox(rule.enabled !== false, "Enabled", (val) => {
    rule.enabled = val;
    scheduleKeysSave();
    render();
  }));
  actions.append(h("div", "grow"));
  actions.append(btn("btn sm", "Delete mapping", () => {
    const list = rulesOf(p);
    list.splice(list.indexOf(rule), 1);
    scheduleKeysSave();
    render();
  }));
  body.append(actions);

  return panel("SELECTED KEY", "key", [], body);
}

/* --------------------------------------------------------------- layers -- */

function addLayer(p) {
  p.layers.push({
    name: `Layer ${p.layers.length + 1}`,
    trigger: "CapsLock",
    tap_sends_original: false,
    tap_action: null,
    remaps: [],
    enabled: true,
  });
  editingLayer = p.layers.length - 1;
  scheduleKeysSave();
  render();
}

function layersPanel(p) {
  const body = h("div", "panel-body");

  if (!p.layers.length) {
    body.append(h("div", "empty",
      "No layers yet. A layer turns the whole keyboard into something else " +
      "while one key is held — arrows on HJKL, media keys on the number " +
      "row, whatever you reach for most."));
    body.append(btn("btn primary", "Add a layer", () => addLayer(p), "plus", 14));
    return panel("LAYERS & TAP–HOLD", "layers", [], body);
  }

  p.layers.forEach((l, li) => {
    const card = h("div", `layer-card${editingLayer === li ? " editing" : ""}`);

    const top = h("div", "row-wrap");
    const nameF = h("div", "field");
    nameF.append(h("label", null, "Name"));
    const ni = document.createElement("input");
    ni.type = "text";
    ni.value = l.name;
    ni.addEventListener("input", () => {
      l.name = ni.value;
      scheduleKeysSave();
    });
    nameF.append(ni);
    top.append(nameF);

    const trigF = h("div", "field");
    trigF.append(h("label", null, "Hold this key"));
    trigF.append(keySelect(l.trigger, (val) => {
      l.trigger = val;
      scheduleKeysSave();
      render();
    }));
    top.append(trigF);
    top.append(h("div", "grow"));
    top.append(btn(`btn sm${editingLayer === li ? " primary" : ""}`,
      editingLayer === li ? "Editing this layer" : "Edit its keys",
      () => {
        editingLayer = li;
        render();
      }, "keyboard", 13));
    card.append(top);

    const opts = h("div", "row-wrap layer-opts");
    opts.append(checkbox(l.enabled !== false, "Enabled", (val) => {
      l.enabled = val;
      scheduleKeysSave();
      render();
    }));
    // Tap & Hold was a page of its own; it is one property of a layer key.
    opts.append(checkbox(l.tap_sends_original, "Tapping it instead sends", (val) => {
      l.tap_sends_original = val;
      scheduleKeysSave();
      render();
    }));
    if (l.tap_sends_original) {
      opts.append(keySelect(l.tap_action?.key ?? l.trigger, (val) => {
        l.tap_action = { kind: "key", key: val, ctrl: false, shift: false, alt: false, win: false };
        scheduleKeysSave();
      }));
    }
    opts.append(h("div", "grow"));
    opts.append(btn("btn sm", "Delete layer", () => {
      p.layers.splice(li, 1);
      if (editingLayer === li) editingLayer = -1;
      else if (editingLayer > li) editingLayer -= 1;
      scheduleKeysSave();
      render();
    }));
    card.append(opts);

    const texts = l.remaps.filter((r) => r.to.kind === "text").length;
    const bits = [`${l.remaps.length} key${l.remaps.length === 1 ? "" : "s"} mapped`];
    if (texts) bits.push(`${texts} typing text`);
    if (l.tap_sends_original) bits.push(`tap sends ${l.tap_action?.key ?? l.trigger}`);
    card.append(h("div", "empty", bits.join(" · ")));

    body.append(card);
  });

  return panel("LAYERS & TAP–HOLD", "layers", [
    btn("btn sm", "Add layer", () => addLayer(p), "plus", 13),
  ], body);
}

/* ------------------------------------------------------------ live keys -- */

/// Mirror the physical keyboard onto the board and keep the status line
/// current. Runs on the fast tick and only touches classes and text, so it
/// never disturbs an open menu or a field being typed into.
async function tickKeys() {
  if (S.view !== "keyboard") return;

  let st;
  try {
    st = await invoke("keys_status");
  } catch {
    return;
  }

  const now = new Set(st.pressed || []);
  const changed =
    now.size !== pressedKeys.size || [...now].some((k) => !pressedKeys.has(k));
  if (changed) {
    pressedKeys = now;
    for (const k of document.querySelectorAll(".key[data-key]")) {
      k.classList.toggle("pressed", pressedKeys.has(k.dataset.key));
    }
    const cap = document.querySelector(".keycap.big");
    if (cap) cap.classList.toggle("lit", pressedKeys.has(S.selectedKey));
  }

  const line = document.getElementById("keys-live");
  if (line) line.textContent = liveLine(st);
}

/// One sentence describing what the hook is doing, from a status snapshot.
function liveLine(st) {
  if (!st || !st.running) return "Not running.";
  const bits = [];
  if (st.profile) bits.push(`profile ${st.profile}`);
  if (st.foreground) bits.push(st.foreground);
  if (st.layers?.length) bits.push(`holding ${st.layers.join(" + ")}`);
  bits.push(`${st.remapped} of ${st.seen} key events remapped`);
  return bits.join(" · ");
}

function masterSwitch() {
  const body = h("div", "panel-body");
  const row = h("div", "row-wrap");
  const sw = h("button", `switch${S.keys.enabled ? " on" : ""}`);
  sw.addEventListener("click", async () => {
    S.keys.enabled = !S.keys.enabled;
    clearTimeout(saveTimer);
    await saveKeys();
    await refresh();
    render();
  });
  row.append(sw);
  const t = h("div");
  t.append(h("div", null, "Enable keyboard mapping"));
  t.append(h("div", "empty",
    "The tray menu has the same switch, in case a mapping ever gets in your way."));
  row.append(t);
  body.append(row);

  const live = h("div", "empty");
  live.id = "keys-live";
  live.textContent = liveLine(S.keysStatus);
  body.append(live);
  return panel("KEYBOARD MAPPER", "power", [], body);
}

function profileChips() {
  const chips = h("div", "chips");
  S.keys.profiles.forEach((p, i) => {
    const c = h("button", `chip${i === S.profileIndex ? " active" : ""}${p.enabled ? "" : " off"}`);
    c.textContent = p.apps.length ? p.name : `${p.name} (fallback)`;
    c.addEventListener("click", () => {
      S.profileIndex = i;
      editingLayer = -1;
      render();
    });
    chips.append(c);
  });
  chips.append(btn("chip ghost", "New profile", addProfile, "plus", 12));
  return chips;
}

function checkbox(checked, label, onChange) {
  const l = h("label");
  l.style.display = "inline-flex";
  l.style.alignItems = "center";
  l.style.gap = "7px";
  const c = document.createElement("input");
  c.type = "checkbox";
  c.checked = !!checked;
  c.addEventListener("change", () => onChange(c.checked));
  l.append(c, h("span", null, label));
  return l;
}

function addProfile() {
  S.keys.profiles.push({
    name: `Profile ${S.keys.profiles.length + 1}`,
    apps: [],
    remaps: [],
    layers: [],
    enabled: true,
  });
  S.profileIndex = S.keys.profiles.length - 1;
  scheduleKeysSave();
  render();
}

function viewProfiles() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Profiles", "Different mappings depending on which app is in front"));
  const body = h("div", "panel-body");
  body.append(profileChips());

  const p = editedProfile();
  if (!p) {
    body.append(h("div", "empty", "No profiles yet."));
  } else {
    const row = h("div", "row-wrap");
    const nameF = h("div", "field");
    nameF.append(h("label", null, "Name"));
    const ni = document.createElement("input");
    ni.type = "text";
    ni.value = p.name;
    ni.addEventListener("input", () => {
      p.name = ni.value;
      scheduleKeysSave();
    });
    nameF.append(ni);
    row.append(nameF);

    const appsF = h("div", "field");
    appsF.append(h("label", null, "Apps (comma separated, blank = fallback)"));
    const ai = document.createElement("input");
    ai.type = "text";
    ai.value = p.apps.join(", ");
    ai.placeholder = "code.exe, chrome.exe";
    ai.style.minWidth = "260px";
    ai.addEventListener("input", () => {
      p.apps = ai.value.split(",").map((a) => a.trim()).filter(Boolean);
      scheduleKeysSave();
    });
    appsF.append(ai);
    row.append(appsF);
    body.append(row);

    const opts = h("div", "row-wrap");
    opts.style.marginTop = "12px";
    opts.append(checkbox(p.enabled, "Profile enabled", (val) => {
      p.enabled = val;
      scheduleKeysSave();
      render();
    }));
    opts.append(btn("btn sm", "Delete profile", () => {
      S.keys.profiles.splice(S.profileIndex, 1);
      S.profileIndex = Math.max(0, S.profileIndex - 1);
      scheduleKeysSave();
      render();
    }));
    body.append(opts);

    body.append(h("div", "empty",
      `${p.remaps.length} remaps · ${p.layers.length} layers`));
  }

  v.append(panel("PROFILES", "profiles", [
    btn("btn sm", "New profile", addProfile, "plus", 13),
  ], body));
  return v;
}

function viewActivity() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Activity Log", "What the app has been doing"));
  const body = h("div", "panel-body");
  const list = h("div", "log-list");
  if (!S.log.length) list.append(h("div", "empty", "Nothing yet."));
  for (const e of S.log) {
    const row = h("div", "log-row");
    const ic = h("div", `ico ${e.kind}`);
    ic.append(icon(e.kind === "audio" ? "speaker" : e.kind === "keys" ? "keyboard" : "power", 12));
    row.append(ic);
    row.append(h("div", "text", e.text));
    row.append(h("div", "at", e.at));
    list.append(row);
  }
  body.append(list);
  v.append(panel("ACTIVITY", "log", [], body));
  return v;
}

/// Global shortcuts: the window toggle and one per page, each with a
/// recorder rather than a text field — nobody should have to know that this
/// app spells Control "Ctrl". Click, press the combination, done. Esc
/// cancels, Backspace turns one off.
const SHORTCUT_TARGETS = [
  ["toggle", "Show or hide the window", "Works from anywhere, even with the window in the tray."],
  ["volume-up", "Outputs louder", "Every routed output up 5%, keeping their balance."],
  ["volume-down", "Outputs quieter", null],
  ["mute", "Mute or unmute all outputs", null],
  ["dashboard", "Open Dashboard", null],
  ["audio", "Open Audio", null],
  ["equalizer", "Open Equaliser", null],
  ["apps", "Open Apps", null],
  ["rooms", "Open Network Rooms", null],
  ["keyboard", "Open Keyboard", null],
  ["cursors", "Open Cursors", null],
  ["profiles", "Open Profiles", null],
  ["activity", "Open Activity Log", null],
  ["settings", "Open Settings", null],
];

function shortcutPanel() {
  const body = h("div", "panel-body");
  body.append(h("p", "hint",
    "Click a button, press a combination. A page shortcut brings the window "
    + "up and lands on that page. Backspace while recording turns one off; "
    + "a combination another program already holds is refused with its name."));

  for (const [what, label, note] of SHORTCUT_TARGETS) {
    const row = h("div", "row-wrap");
    row.style.padding = "6px 0";
    const current = what === "toggle"
      ? (S.settings.toggle_hotkey || "")
      : ((S.settings.page_hotkeys || {})[what] || "");
    row.append(shortcutRecorder(current, (combo) => applyShortcut(what, combo)));
    const t = h("div");
    t.append(h("div", null, label));
    if (note) t.append(h("div", "empty", note));
    row.append(t);
    body.append(row);
  }
  return panel("SHORTCUTS", "keyboard", [], body);
}

/// The capture button itself: idle it reads as the shortcut it holds, armed
/// it reads as a prompt. Shared by every row so they can never drift apart.
function shortcutRecorder(current, onSet) {
  const rec = h("button", "btn shortcut-rec", current || "None");
  let recording = false;

  rec.addEventListener("click", () => {
    if (recording) return;
    recording = true;
    rec.textContent = "Press the new shortcut…";
    rec.classList.add("recording");
    rec.focus();
  });
  rec.addEventListener("blur", () => {
    if (!recording) return;
    recording = false;
    render();
  });
  rec.addEventListener("keydown", (e) => {
    if (!recording) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") { recording = false; render(); return; }
    if (e.key === "Backspace" || e.key === "Delete") {
      recording = false;
      onSet("");
      return;
    }
    const main = shortcutKeyName(e);
    if (!main) return; // a modifier alone: keep waiting for the main key
    const parts = [];
    if (e.ctrlKey) parts.push("Ctrl");
    if (e.altKey) parts.push("Alt");
    if (e.shiftKey) parts.push("Shift");
    if (e.metaKey) parts.push("Win");
    if (parts.length === 0) {
      rec.textContent = "Add Ctrl, Alt, Shift or Win…";
      return; // a bare key would eat that key system-wide
    }
    parts.push(main);
    recording = false;
    onSet(parts.join("+"));
  });
  return rec;
}

/// Ask the backend to hold the combination. It registers with Windows first
/// and keeps what was there if the new one is refused, so this only ever
/// shows the refusal.
async function applyShortcut(what, combo) {
  try {
    S.settings = await invoke("set_shortcut", { what, combo });
    say(combo ? `Shortcut set to ${combo}.` : "Shortcut turned off.", true);
  } catch (e) {
    say(String(e));
  }
  render();
}

/// The pressed key in the names the backend parses, or null for a bare
/// modifier. Letters, digits, and function keys are the sensible pool for a
/// global shortcut; the exotic keys stay for the remapper.
function shortcutKeyName(e) {
  const c = e.code || "";
  if (/^Key[A-Z]$/.test(c)) return c.slice(3);
  if (/^Digit[0-9]$/.test(c)) return c.slice(5);
  if (/^F([1-9]|1[0-9]|2[0-4])$/.test(c)) return c;
  const extras = {
    Space: "Space", Home: "Home", End: "End", PageUp: "PageUp",
    PageDown: "PageDown", Insert: "Insert", Backquote: "Backtick",
  };
  return extras[c] || null;
}

function viewSettings() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Settings", "Appearance, startup and background behaviour"));
  v.append(themePanel());
  const body = h("div", "panel-body");

  const opts = [
    ["start_with_windows", "Start with Windows", "Launch automatically when you sign in."],
    ["auto_mirror", "Resume mirroring on launch", "Reconnect the saved outputs as soon as the app starts."],
    ["start_hidden", "Start hidden in the tray", "Launch without opening this window."],
  ];
  for (const [key, label, note] of opts) {
    const row = h("div", "row-wrap");
    row.style.padding = "8px 0";
    const sw = h("button", `switch${S.settings[key] ? " on" : ""}`);
    sw.addEventListener("click", () => saveSettings(key, !S.settings[key]));
    row.append(sw);
    const t = h("div");
    t.append(h("div", null, label));
    t.append(h("div", "empty", note));
    row.append(t);
    body.append(row);
  }
  v.append(panel("STARTUP", "power", [], body));

  // --- what routing does on its own, without the window open
  const routing = h("div", "panel-body");
  {
    const row = h("div", "row-wrap");
    row.style.padding = "8px 0";
    const sw = h("button", `switch${S.settings.auto_attach ? " on" : ""}`);
    sw.addEventListener("click", () => saveSettings("auto_attach", !S.settings.auto_attach));
    row.append(sw);
    const t = h("div");
    t.append(h("div", null, "Attach new devices automatically"));
    t.append(h("div", "empty",
      "A device that appears while audio is routing joins the outputs by itself, "
      + "at its remembered volume, and is remembered for next time. Devices already "
      + "present when routing starts are picked on the Audio page as before."));
    row.append(t);
    routing.append(row);
  }
  v.append(panel("ROUTING", "speaker", [], routing));
  v.append(shortcutPanel());

  // --- first run, and everything the app registers with Windows
  const setup = h("div", "panel-body");
  setup.append(
    h("div", null, "The walkthrough that runs on a fresh install."),
    h("div", "empty", "It picks a source and outputs, and offers the startup and shortcut steps."),
  );
  const row = h("div", "act-row");
  row.append(
    btn("btn primary", "Run the walkthrough", openOnboarding, "arrowRight"),
    btn("btn", "Setup page", () => { S.view = "setup"; render(); }, "install"),
    btn("btn danger", "Uninstall", () => { S.view = "uninstall"; render(); }, "trash"),
  );
  setup.append(row);
  v.append(panel("SETUP", "install", [], setup));
  return v;
}

/* ------------------------------------------------------------------ about
 *
 * Who made it, what build this is, and whether there is a newer one.
 *
 * The page used to be five rows of a spec table, which answered none of those
 * questions: a version number on its own does not tell you whether it is the
 * current version, and nothing on it said who to talk to when something broke.
 */

/// Everything the page says about who made this, in one place rather than
/// scattered through the markup. The addresses themselves are not here: the
/// backend owns those, so the page asks for a link by name and never gets to
/// decide what a name points at.
const MAKER = {
  app: "Audio MultiOut",
  author: "Golden Salman",
  company: "GS Minds",
  repo: "github.com/Salman23lol/audio-multiout",
  year: "2026",
};

/// What the app does, said once, in the order the sidebar puts the pages in.
/// Every line here is a claim the README stands behind — this panel is a
/// summary of the app, not a pitch for it.
const CAPABILITIES = [
  ["speaker", "Mirrored outputs", "One device's audio to as many outputs as you like. Devices join and leave while audio is playing, without interrupting the others."],
  ["sliders", "Equaliser and effects", "Ten ISO bands with a preamp, plus bass boost, clarity, widening, dynamics and ambience. The filters are IIR, so nothing but ambience adds latency."],
  ["install", "Virtual input", "For a machine with one output, it installs VB-Audio's cable on request and puts the equaliser in front of everything Windows plays."],
  ["keyboard", "Keyboard remapping", "Any key to any key, text, or nothing — with hold-to-switch layers, double taps, and a different map per application."],
  ["apps", "Per-app audio", "Every program holding an audio stream, with a live indicator for what is actually making sound."],
  ["globe", "Network rooms", "One machine hosts; others on the network play what it plays, each through an output of its own. Encrypted, and found without typing an address."],
];

/// Third-party work this is built on. Naming it is the least that is owed, and
/// it is also the honest answer to "what is actually running on my machine".
const CREDITS = [
  ["Tauri + WebView2", "The desktop shell: a Rust backend and the browser engine Windows already ships."],
  ["cpal", "Cross-platform audio device access, over WASAPI on Windows."],
  ["snow + BLAKE2", "The Noise handshake and key derivation behind an encrypted room."],
  ["VB-Audio CABLE", "The virtual audio driver, fetched from VB-Audio on request. Theirs, not ours — free for personal use."],
  ["Space Grotesk", "The interface typeface, shipped as local files under the SIL Open Font License."],
];

function viewAbout() {
  const v = document.createDocumentFragment();
  v.append(pageHead("About", `${MAKER.app} — built by ${MAKER.author} at ${MAKER.company}`));

  // The setup page reads the machine for its paths; this page shows a few of
  // the same facts, so it asks for the same read rather than duplicating it.
  if (!S.setup && !S.setupLoading && !S.setupTried) refreshSetup().then(render);

  const page = h("div", "about-page");
  page.append(aboutHero());
  page.append(updatePanel());

  const grid = h("div", "about-grid");
  grid.append(makerPanel());
  grid.append(buildPanel());
  page.append(grid);

  page.append(capabilityPanel());
  page.append(creditsPanel());
  page.append(h("div", "about-foot", `© ${MAKER.year} ${MAKER.company}. Made by ${MAKER.author}.`));
  v.append(page);
  return v;
}

/// The identity block: what this is, which version of it, and the three links
/// somebody actually wants from an About page.
function aboutHero() {
  const box = h("div", "about-hero");

  const mark = h("div", "about-mark");
  const img = document.createElement("img");
  img.src = "assets/multiout-mark.svg";
  img.alt = "";
  mark.append(img);
  box.append(mark);

  const words = h("div", "about-words");

  const title = h("div", "about-title");
  title.append(h("h2", null, MAKER.app));
  title.append(h("span", "about-ver", `v${S.stats.version}`));
  // The one thing an About page can tell you that the title bar cannot.
  if (S.update?.newer && S.update.latest) {
    const pill = h("span", "about-ver new", `v${S.update.latest.version} available`);
    pill.title = "Shown by the update panel below";
    title.append(pill);
  }
  words.append(title);

  words.append(h("div", "about-tagline",
    "Windows plays to one output device at a time, and remaps nothing. " +
    "This does both."));

  const by = h("div", "about-by");
  by.append(h("span", "about-by-k", "Built by"));
  by.append(h("span", "about-by-v", MAKER.author));
  by.append(h("span", "about-by-dot", "·"));
  by.append(h("span", "about-by-v", MAKER.company));
  words.append(by);

  const links = h("div", "act-row");
  links.append(btn("btn", "Source on GitHub", () => openLink("github"), "github", 15));
  links.append(btn("btn", "Releases", () => openLink("releases"), "cloud", 15));
  links.append(btn("btn", "Report a problem", () => openLink("report"), "alert", 15));
  words.append(links);

  box.append(words);
  return box;
}

/* ----------------------------------------------------------- the updates -- */

/// Whether there is a newer release, and the plainest possible account of what
/// is known and when it was learned.
///
/// Every state this panel can be in says something different: never asked, in
/// the middle of asking, up to date as of a time, out of date with the release
/// to hand, or unable to reach GitHub and why. "Check for updates" that
/// silently does nothing is the failure this is written against.
function updatePanel() {
  const body = h("div", "panel-body");
  const u = S.update;
  const busy = S.updateBusy;

  // Five states, each with its own colour, its own icon and its own sentence.
  // "No releases published yet" is one of them and is deliberately not an
  // error: there is genuinely no newer version, which is a different thing
  // from being unable to find out.
  const mood = busy
    ? "busy"
    : S.updateError
      ? "bad"
      : u?.newer
        ? "new"
        : u?.latest
          ? "ok"
          : "";
  const state = h("div", `update-state${mood ? ` ${mood}` : ""}`);

  const ico = h("div", "update-ico");
  ico.append(icon(
    { busy: "refresh", bad: "alert", new: "cloud", ok: "check" }[mood] || "info",
    18,
  ));
  state.append(ico);

  const words = h("div", "update-words");
  if (busy) {
    words.append(h("div", "update-line", "Asking GitHub for the newest release…"));
    words.append(h("div", "empty", "It gives up after fifteen seconds rather than hanging here."));
  } else if (S.updateError) {
    words.append(h("div", "update-line", "Could not check for updates"));
    words.append(h("div", "empty", S.updateError));
  } else if (u?.newer && u.latest) {
    words.append(h("div", "update-line", `Version ${u.latest.version} is out — you are running ${u.current}`));
    words.append(h("div", "empty", `Published ${u.latest.published || "recently"}. Checked at ${u.at}.`));
  } else if (u?.latest) {
    words.append(h("div", "update-line", `You are on the newest release, ${u.current}`));
    words.append(h("div", "empty", `${u.latest.tag} is the newest published. Checked at ${u.at}.`));
  } else if (u) {
    words.append(h("div", "update-line", "No releases have been published yet"));
    words.append(h("div", "empty",
      `You are running ${u.current}, built from source. Checked at ${u.at}.`));
  } else {
    words.append(h("div", "update-line", "Not checked yet"));
    words.append(h("div", "empty", `Releases are published at ${MAKER.repo}.`));
  }
  state.append(words);

  state.append(h("div", "grow"));
  const go = btn("btn primary sm", busy ? "Checking…" : "Check now", () => checkUpdates(), "refresh", 14);
  go.disabled = busy;
  state.append(go);
  body.append(state);

  // The release itself, when there is one worth showing. Notes are the release
  // body verbatim: rewriting somebody's changelog into prose here would be a
  // second version of it that can disagree with the first.
  if (u?.newer && u.latest) {
    const rel = h("div", "release");
    const head = h("div", "release-head");
    head.append(h("span", "release-tag", u.latest.tag));
    head.append(h("span", "release-name", u.latest.name));
    if (u.latest.prerelease) head.append(h("span", "tag", "pre-release"));
    rel.append(head);

    if (u.latest.notes) {
      const notes = h("pre", "release-notes", u.latest.notes + (u.latest.notes_clipped ? "\n…" : ""));
      rel.append(notes);
    } else {
      rel.append(h("div", "empty", "This release was published without notes."));
    }

    const act = h("div", "act-row");
    // Installing is the thing somebody came here to do, so it leads. Only
    // offered when there is actually a newer release with something attached
    // to install -- a release without an installer can still be read.
    if (u.newer && u.latest.download) {
      act.append(btn(
        `btn primary${S.installStage ? " busy" : ""}`,
        S.installStage ? INSTALL_STAGES[S.installStage] : `Install ${u.latest.tag}`,
        installUpdate,
        "install",
        15,
      ));
    }
    act.append(btn("btn", "Open the release page", openRelease, "arrowRight", 15));
    act.append(btn("btn", "All releases", () => openLink("releases"), "cloud", 15));
    rel.append(act);

    if (u.latest.download) {
      rel.append(h("div", "release-asset",
        `${u.latest.download.name} (${u.latest.download.size_mb.toFixed(1)} MB).`));
    }
    rel.append(h("div", "hint",
      u.newer && u.latest.download
        ? "Install downloads that file and runs it. This app closes once the "
          + "installer is up, because the file being replaced is this one -- "
          + "the installer reopens it when it is done."
        : "Installing is a download and a run: replacing a running program is "
          + "the installer's job."));
    body.append(rel);
  }

  // The one preference this panel owns. Phrased as what it does rather than
  // what it is called, and honest that turning it off means no traffic at all.
  const pref = h("label", "update-pref");
  const sw = h("button", `switch${S.settings.check_updates ? " on" : ""}`);
  sw.addEventListener("click", () => saveSettings("check_updates", !S.settings.check_updates));
  pref.append(sw);
  const pw = h("div", "update-pref-words");
  pw.append(h("div", null, "Look for updates when the app starts"));
  pw.append(h("div", "empty",
    S.settings.check_updates
      ? "One request to GitHub's release list at launch. Nothing is sent about you or this machine."
      : "Off — nothing here reaches the network unless you press Check now."));
  pref.append(pw);
  body.append(pref);

  return panel("UPDATES", "cloud", [
    h("span", "count",
      !u ? "not checked" : u.newer ? "update available" : u.latest ? "up to date" : "no releases yet"),
  ], body);
}

/* -------------------------------------------------------------- the maker -- */

function makerPanel() {
  const body = h("div", "panel-body");

  const rows = [
    ["Developer", MAKER.author, "author", "Golden Salman's GitHub"],
    ["Company", MAKER.company, null, null],
    ["Source", MAKER.repo, "github", "The repository"],
    ["Issues and requests", "GitHub Issues", "issues", "Open the issue tracker"],
  ];

  const list = h("div", "maker-list");
  for (const [k, val, link, title] of rows) {
    const row = h("div", "maker-row");
    row.append(h("span", "k", k));
    if (link) {
      const a = h("button", "linkish", val);
      a.title = title;
      a.addEventListener("click", () => openLink(link));
      row.append(a);
    } else {
      row.append(h("span", "v", val));
    }
    list.append(row);
  }
  body.append(list);

  body.append(h("div", "hint",
    `${MAKER.app} is a ${MAKER.company} project. It is written in Rust with a ` +
    "web interface, ships as one executable with no service and no driver of " +
    "its own, and keeps its settings in a single JSON file you can read."));

  const act = h("div", "act-row");
  act.append(btn("btn", "Read the manual", () => openLink("readme"), "info", 15));
  act.append(btn("btn", "Community", () => openLink("discord"), "discord", 15));
  body.append(act);

  return panel("WHO MADE THIS", "info", [], body);
}

/* -------------------------------------------------------------- the build -- */

/// The facts about this particular copy, including where it keeps its things.
/// A path shown without a way to open it is a path somebody has to retype.
function buildPanel() {
  const body = h("div", "panel-body");
  const setup = S.setup;

  const spec = h("div", "spec-table");
  for (const [k, val, live] of [
    ["Version", S.stats.version],
    ["Build", setup ? (setup.install_kind === "installed" ? "Installed" : "Portable — a loose executable") : "…"],
    ["Audio engine", "WASAPI loopback capture, per-device ring buffers"],
    ["Keyboard engine", "WH_KEYBOARD_LL hook, layers and per-app profiles"],
    ["Uptime", LIVE.uptime(), "uptime"],
    ["Memory", LIVE.memory(), "memory"],
    ["CPU", LIVE.cpu(), "cpu"],
  ]) {
    const r = h("div", "spec-row");
    const cell = h("span", "v", val);
    if (live) cell.dataset.live = live;
    r.append(h("span", "k", k), cell);
    spec.append(r);
  }
  body.append(spec);

  if (setup) {
    for (const [label, path] of [["Program", setup.exe], ["Settings", setup.config_dir]]) {
      if (!path) continue;
      const row = h("div", "path-row");
      const words = h("div", "path-words");
      words.append(h("div", "k", label));
      const p = h("div", "path", path);
      p.title = path;
      words.append(p);
      row.append(words);
      row.append(btn("btn sm", "Open", () => reveal(path), "folder", 13));
      body.append(row);
    }
  }

  return panel("THIS BUILD", "chip", [], body);
}

/* ------------------------------------------------------------ what it does -- */

function capabilityPanel() {
  const body = h("div", "panel-body");
  const grid = h("div", "cap-grid");
  for (const [ico, title, text] of CAPABILITIES) {
    const card = h("div", "cap-card");
    const head = h("div", "cap-head");
    const box = h("div", "cap-ico");
    box.append(icon(ico, 15));
    head.append(box);
    head.append(h("span", "cap-title", title));
    card.append(head);
    card.append(h("div", "cap-text", text));
    grid.append(card);
  }
  body.append(grid);
  return panel("WHAT IT DOES", "wave", [], body);
}

function creditsPanel() {
  const body = h("div", "panel-body");
  const list = h("div", "credit-list");
  for (const [name, what] of CREDITS) {
    const row = h("div", "credit");
    row.append(h("div", "credit-name", name));
    row.append(h("div", "credit-what", what));
    list.append(row);
  }
  body.append(list);
  body.append(h("div", "hint",
    "Windows itself supplies the rest: WASAPI for audio, the low-level " +
    "keyboard hook for remapping, and the curl that fetches an update check."));
  return panel("BUILT ON", "layers", [], body);
}

/* ---------------------------------------------------------- update checks --
 *
 * The check is one call to the backend, which is one request to GitHub's
 * release list. It is written to be safe to call from anywhere — the chrome
 * calls it on launch and from the status bar, the About page calls it from a
 * button — so it holds its own busy flag and never runs twice at once.
 */

/// Ask what the newest release is.
///
/// `quiet` is for the check that runs by itself at launch: a machine with no
/// network on it must not be told so by a toast nobody asked for. A check
/// somebody pressed a button for always says how it went.
async function checkUpdates(quiet = false) {
  if (S.updateBusy) return S.update;
  S.updateBusy = true;
  S.updateError = null;
  render();
  try {
    S.update = await invoke("check_update");
    S.updateError = null;
    if (!quiet) {
      say(
        S.update.newer
          ? `Version ${S.update.latest.version} is available — see About.`
          : S.update.latest
            ? `You are on the newest release, ${S.update.current}.`
            : "No releases have been published yet.",
        !S.update.newer,
      );
    }
  } catch (e) {
    S.updateError = String(e);
    if (!quiet) say(`Could not check for updates: ${S.updateError}`);
  } finally {
    S.updateBusy = false;
    render();
  }
  return S.update;
}

/// What each stage of an install is called on the button while it runs.
const INSTALL_STAGES = {
  downloading: "Downloading…",
  verifying: "Checking the download…",
  starting: "Starting the installer…",
};

/// Download the newest release and run it.
///
/// Which release, and which file within it, is entirely the backend's
/// business: it downloads from its own record of its own repository, so there
/// is no path from this page to "fetch and run that". All this does is ask.
async function installUpdate() {
  if (S.installStage) return;
  S.installStage = "downloading";
  render();
  try {
    await invoke("install_update");
    // The window goes shortly after this returns -- the app closes so the
    // installer can replace it -- so there is nothing to redraw into.
    say("The installer is starting. This app will close.", true);
  } catch (e) {
    S.installStage = null;
    say(`Could not install the update: ${e}`);
  }
  render();
}

/// Open the release page for what the last check found. The address lives in
/// the backend, so nothing here can point it somewhere else.
async function openRelease() {
  try {
    await invoke("open_release");
  } catch (e) {
    say(String(e));
  }
}

/// Open one of the app's own links, by name rather than by address.
async function openLink(what) {
  try {
    await invoke("open_link", { what });
  } catch (e) {
    // "no community invite has been published yet" is an answer, not a fault,
    // and the backend is the one place that knows which links exist.
    say(String(e));
  }
}

/* ---------------------------------------------------------------- cursors
 *
 * Every pointer pack Windows has, and which one is in use.
 *
 * Windows can only show you one cursor at a time and only tells you what a
 * pack looks like by making you wear it. This page draws every role of every
 * pack without touching the system, lets you feel one by hovering it, and puts
 * the old settings back on demand — so trying a pack is not a decision.
 */

/// Rendered cursor art, keyed by file path. A `.cur` has to go to the backend
/// and through Windows to become something a page can draw, so the answer is
/// kept: the same arrow is on a card, in the playground and under the pointer,
/// and a re-render must not fetch it three more times.
const cursorArt = new Map();
/// Paths already asked for, so a card redrawn while its art is still in flight
/// does not start a second request for it.
const cursorPending = new Set();

/// Ask the backend to draw one cursor file, then paint it wherever it belongs.
///
/// A failure is cached as null rather than retried: a file Windows cannot load
/// will not load on the third attempt either, and the tile says so instead.
async function loadCursorArt(path, size) {
  const key = `${path}|${size}`;
  if (cursorArt.has(key) || cursorPending.has(key)) return;
  cursorPending.add(key);
  try {
    cursorArt.set(key, await invoke("cursor_preview", { path, size }));
  } catch {
    cursorArt.set(key, null);
  } finally {
    cursorPending.delete(key);
    paintCursorArt(document);
  }
}

/// Fill in the art for anything on screen that is waiting for it.
///
/// The same shape as `paintIcons`: elements arrive from a render carrying the
/// path they want, and this replaces the marker once the picture exists. Doing
/// it this way means a slow draw never holds up the page.
function paintCursorArt(root) {
  for (const node of root.querySelectorAll("[data-cursor]")) {
    const path = node.dataset.cursor;
    const size = Number(node.dataset.cursorSize || 64);
    const key = `${path}|${size}`;
    if (!cursorArt.has(key)) {
      loadCursorArt(path, size);
      continue;
    }
    const src = cursorArt.get(key);
    delete node.dataset.cursor;
    if (!src) {
      node.classList.add("cur-blank");
      node.title = "Windows could not draw this file";
      continue;
    }
    const img = document.createElement("img");
    img.src = src;
    img.alt = "";
    node.append(img);
    // The point of the playground: hovering a tile puts that cursor under the
    // pointer, without any of it reaching the system settings.
    if (node.dataset.wear) node.style.cursor = `url(${src}) 4 4, auto`;
  }
}

/* ----------------------------------------------------------------- page -- */

function viewCursors() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Cursors", "Every pointer pack Windows has, and which one is wearing"));

  if (!S.cursors && !S.cursorsLoading && !S.cursorsTried) {
    refreshCursors().then(render);
  }

  const page = h("div", "cursor-page");

  if (!S.cursors) {
    const box = h("div", "panel");
    const body = h("div", "panel-body");
    body.append(h("div", "empty",
      S.cursorsTried
        ? S.cursorError || "The cursor schemes on this machine could not be read."
        : "Reading the cursor schemes Windows has…"));
    if (S.cursorsTried) {
      const row = h("div", "act-row");
      row.append(btn("btn", "Try again", () => {
        S.cursorsTried = false;
        render();
      }, "refresh"));
      body.append(row);
    }
    box.append(body);
    page.append(box);
    v.append(page);
    return v;
  }

  page.append(cursorCurrentPanel());
  // The playground takes the page over rather than sitting under a list of
  // twenty-five packs: it is a thing you are doing, not a thing you are
  // glancing at, and scrolling back up to it every time is its own annoyance.
  page.append(S.cursorPreview ? cursorPlayground() : cursorLibraryPanel());
  v.append(page);
  return v;
}

/// What is on the pointer now, and the two ways back.
function cursorCurrentPanel() {
  const lib = S.cursors;
  const busy = S.cursorBusy;
  const active = lib.schemes.find((s) => s.active);

  const box = h("div", "cursor-now");

  const art = h("div", "cursor-now-art");
  const arrow = active?.roles.find((r) => r.key === "Arrow");
  if (arrow?.available) {
    art.dataset.cursor = arrow.path;
    art.dataset.cursorSize = "64";
  } else {
    art.append(icon("pointer", 26));
  }
  box.append(art);

  const words = h("div", "cursor-now-words");
  words.append(h("div", "cursor-now-k", "Currently wearing"));
  // An empty name is not a missing answer: it is what Windows records when
  // somebody has set cursors one at a time and no scheme describes the result.
  words.append(h("div", "cursor-now-name", lib.active || "A mixture, with no name"));
  words.append(h("div", "empty",
    active
      ? `${active.available} of the 17 roles are set from this pack.`
      : lib.active
        ? "That scheme is no longer in the list, so its files may have been removed."
        : "Windows is using cursors that were set individually rather than as a pack."));
  box.append(words);

  box.append(h("div", "grow"));

  const acts = h("div", "cursor-now-acts");
  const reset = btn("btn", "Windows default", () => runCursorOp(
    () => invoke("cursor_reset"),
  ), "windows", 14);
  reset.disabled = busy;
  reset.title = "Go back to the Windows Aero scheme";
  acts.append(reset);

  const undo = btn("btn", "Undo last change", () => runCursorOp(
    () => invoke("cursor_restore"),
  ), "arrowLeft", 14);
  // Nothing to undo is a disabled button that says why, not a button that
  // fails when pressed.
  undo.disabled = busy || lib.snapshots === 0;
  undo.title = lib.snapshots
    ? `Put back what was there before the last change (${lib.snapshots} saved)`
    : "Nothing has been changed yet";
  acts.append(undo);

  const rescan = btn("btn", "Rescan", () => {
    S.cursorsTried = false;
    render();
  }, "refresh", 14);
  rescan.disabled = busy;
  acts.append(rescan);
  box.append(acts);

  return box;
}

/* -------------------------------------------------------------- library -- */

function cursorLibraryPanel() {
  const lib = S.cursors;
  const body = h("div", "panel-body");

  const matching = () => {
    const query = S.cursorSearch.trim().toLowerCase();
    return lib.schemes.filter(
      (s) =>
        (S.cursorFilter === "all" || s.source === S.cursorFilter) &&
        (!query || s.name.toLowerCase().includes(query)),
    );
  };

  const count = h("span", "count");
  const grid = h("div", "cursor-grid");
  const none = h("div", "empty", "No pack here matches that.");

  /// Repaint only the list.
  ///
  /// A full render would rebuild the search box the keystroke came from and
  /// take the caret with it, which is the same reason the dropdown filters
  /// this way rather than re-rendering its page.
  const paintGrid = () => {
    grid.innerHTML = "";
    const shown = matching();
    none.style.display = shown.length ? "none" : "";
    for (const s of shown) grid.append(cursorCard(s));
    const ready = lib.schemes.filter((s) => s.healthy).length;
    count.textContent = `${shown.length} of ${lib.schemes.length} · ${ready} ready`;
    paintIcons(grid);
    paintCursorArt(grid);
  };

  const bar = h("div", "cursor-bar");
  const search = document.createElement("input");
  search.type = "text";
  search.className = "cursor-search";
  search.placeholder = "Search packs…";
  search.value = S.cursorSearch;
  search.addEventListener("input", () => {
    S.cursorSearch = search.value;
    paintGrid();
  });
  bar.append(search);

  const chips = h("div", "chips");
  for (const [id, label] of [["all", "All"], ["user", "Installed"], ["windows", "Windows"]]) {
    const c = h("button", `chip${S.cursorFilter === id ? " active" : ""}`, label);
    c.addEventListener("click", () => {
      S.cursorFilter = id;
      for (const other of chips.children) {
        other.classList.toggle("active", other === c);
      }
      paintGrid();
    });
    chips.append(c);
  }
  bar.append(chips);
  body.append(bar);
  body.append(none);
  body.append(grid);
  paintGrid();

  return panel("CURSOR PACKS", "pointer", [count], body);
}

function cursorCard(s) {
  const card = h("div", `cursor-card${s.active ? " on" : ""}${s.healthy ? "" : " broken"}`);

  const top = h("div", "cursor-card-top");
  const art = h("div", "cursor-art");
  const arrow = s.roles.find((r) => r.key === "Arrow");
  if (arrow?.available) {
    art.dataset.cursor = arrow.path;
    art.dataset.cursorSize = "64";
  } else {
    art.classList.add("cur-blank");
  }
  top.append(art);

  const words = h("div", "cursor-words");
  const nameRow = h("div", "cursor-name-row");
  const name = h("span", "cursor-name", s.name);
  name.title = s.name;
  nameRow.append(name);
  words.append(nameRow);

  const marks = h("div", "cursor-marks");
  marks.append(h("span", "tag", s.source === "user" ? "installed" : "windows"));
  if (s.active) marks.append(h("span", "tag live", "wearing"));
  words.append(marks);

  words.append(h("div", "cursor-health",
    s.healthy
      ? `${s.available} of 17 roles ready`
      // Which files, not just how many: the name of the missing one is what
      // tells you whether the pack half-installed or you moved a folder.
      : `${s.missing.length} file${s.missing.length === 1 ? "" : "s"} missing — ${s.missing.slice(0, 2).join(", ")}${s.missing.length > 2 ? "…" : ""}`));
  top.append(words);
  card.append(top);

  const acts = h("div", "cursor-card-acts");
  const wear = btn("btn primary sm", s.active ? "Wearing" : "Wear this", () => runCursorOp(
    () => invoke("cursor_activate", { name: s.name }),
  ), s.active ? "check" : "pointer", 13);
  wear.disabled = S.cursorBusy || s.active || !s.healthy;
  if (!s.healthy) wear.title = "Some of this pack's cursor files are not on the machine";
  acts.append(wear);

  const look = btn("btn sm", "Try it", () => {
    S.cursorPreview = s.name;
    render();
  }, "activity", 13);
  look.title = "See and feel all 17 cursors without changing anything";
  acts.append(look);
  card.append(acts);

  return card;
}

/* ----------------------------------------------------------- playground -- */

/// All seventeen roles of one pack, drawn, and wearable by hovering.
///
/// This is the part Windows has no answer for: its own settings list shows you
/// the files and makes you apply the scheme to find out what they look like.
function cursorPlayground() {
  const s = S.cursors.schemes.find((x) => x.name === S.cursorPreview);
  const body = h("div", "panel-body");

  if (!s) {
    body.append(h("div", "empty", "That pack is no longer in the list."));
    const row = h("div", "act-row");
    row.append(btn("btn", "Back to the library", () => {
      S.cursorPreview = null;
      render();
    }, "arrowLeft"));
    body.append(row);
    return panel("TRYING IT ON", "activity", [], body);
  }

  body.append(h("div", "hint",
    "Hover a tile and the pointer becomes that cursor for as long as you are " +
    "over it. Nothing here touches Windows — the system scheme only changes " +
    "if you press Wear this."));

  const grid = h("div", "role-grid");
  for (const r of s.roles) {
    const tile = h("div", `role${r.available ? "" : " off"}`);

    const art = h("div", "role-art");
    if (r.available) {
      art.dataset.cursor = r.path;
      art.dataset.cursorSize = "64";
      // Read by paintCursorArt once the picture exists.
      art.dataset.wear = "1";
    } else {
      art.classList.add("cur-blank");
    }
    tile.append(art);

    tile.append(h("div", "role-name", r.name));
    tile.append(h("div", "role-detail", r.detail));
    tile.append(h("div", "role-file",
      r.available
        ? (r.file.split(".").pop() || "").toUpperCase()
        : r.path
          ? "missing"
          : "left to Windows"));
    if (r.path) tile.title = r.path;
    grid.append(tile);
  }
  body.append(grid);

  const acts = h("div", "act-row");
  const wear = btn("btn primary", `Wear ${s.name}`, () => runCursorOp(
    () => invoke("cursor_activate", { name: s.name }),
  ), "pointer", 15);
  wear.disabled = S.cursorBusy || s.active || !s.healthy;
  acts.append(wear);
  acts.append(btn("btn", "Back to the library", () => {
    S.cursorPreview = null;
    render();
  }, "arrowLeft", 15));
  body.append(acts);

  return panel("TRYING IT ON", "activity", [
    h("span", "count", `${s.name} · ${s.available} of 17`),
  ], body);
}

/* ------------------------------------------------------------- plumbing -- */

async function refreshCursors() {
  S.cursorsLoading = true;
  try {
    S.cursors = await invoke("cursor_schemes");
    S.cursorError = null;
  } catch (e) {
    S.cursors = null;
    S.cursorError = String(e);
  }
  S.cursorsLoading = false;
  S.cursorsTried = true;
}

/// Run one cursor change, then re-read the machine.
///
/// Nothing here trusts what it just did: the backend is asked again afterwards,
/// so what the page shows is what Windows actually ended up with rather than
/// what was requested.
async function runCursorOp(op) {
  if (S.cursorBusy) return;
  S.cursorBusy = true;
  render();
  try {
    const message = await op();
    // The art of a pack that is now live has not changed, but which pack is
    // live has, so the library is re-read rather than patched.
    await refreshCursors();
    say(message, true);
  } catch (e) {
    await refreshCursors();
    say(String(e));
  } finally {
    S.cursorBusy = false;
    render();
  }
}

/* ----------------------------------------------------- setup & uninstall
 *
 * Nothing here trusts its own bookkeeping: every action asks the backend to
 * re-read the machine afterwards, so a shortcut deleted in Explorer or a
 * startup entry switched off in Task Manager shows up as gone.
 */

async function refreshSetup() {
  // Guarded because the one-second poll re-renders any screen that asks for
  // this on sight; without it a failing read would be retried every frame.
  S.setupLoading = true;
  try {
    S.setup = await invoke("setup_status");
  } catch (e) {
    S.setup = null;
    S.message = String(e);
    S.messageOk = false;
  }
  S.setupLoading = false;
  S.setupTried = true;
}

async function applyStep(step, enable) {
  S.setupBusy = step;
  render();
  try {
    S.setup = await invoke("setup_apply", { step, enable });
    S.message = null;
  } catch (e) {
    S.message = String(e);
    S.messageOk = false;
    await refreshSetup();
  }
  S.setupBusy = null;
  // Startup registration is also a setting, so the switches elsewhere in the
  // app must not be left showing the old answer.
  await refresh();
  render();
}

/// Do every step a fresh install wants, skipping the ones already done.
async function runRecommended() {
  if (!S.setup) await refreshSetup();
  const todo = (S.setup?.checks || []).filter(
    (c) => c.actionable && c.recommended && c.state !== "done",
  );
  if (!todo.length) return say("Everything recommended is already set up.", true);
  for (const c of todo) await applyStep(c.id, true);
  const left = (S.setup?.checks || []).filter(
    (c) => c.actionable && c.recommended && c.state !== "done",
  );
  say(
    left.length ? `${left.length} step(s) could not be completed.` : "Setup complete.",
    !left.length,
  );
}

async function reveal(path) {
  try {
    await invoke("reveal_path", { path });
  } catch (e) {
    say(String(e));
  }
}

const STEP_ICON = {
  config_dir: "folder", autostart: "power", start_menu: "windows",
  desktop: "monitor", devices: "speaker", keys: "keyboard",
};

function setupRow(c) {
  const row = h("div", `setup-row ${c.state}`);

  const mark = h("div", `setup-mark ${c.state}`);
  mark.append(icon(c.state === "done" ? "check" : c.state === "info" ? "info" : "circle", 13));
  row.append(mark);

  const lead = h("div", "setup-lead");
  lead.append(icon(STEP_ICON[c.id] || "wrench", 15));
  row.append(lead);

  const body = h("div", "setup-body");
  body.append(h("div", "setup-label", c.label));
  body.append(h("div", "setup-detail", c.detail));
  row.append(body);

  const acts = h("div", "setup-acts");
  // Anything that names a real path gets a way to go and look at it.
  if (c.state === "done" && ["config_dir", "start_menu", "desktop"].includes(c.id)) {
    acts.append(btn("btn sm", "Show", () => reveal(c.detail), "folder", 13));
  }
  const done = c.state === "done";
  // The settings folder is created here but only ever deleted from Uninstall,
  // where the consequence is spelled out and confirmed.
  if (c.actionable && !(done && c.id === "config_dir")) {
    const busy = S.setupBusy === c.id;
    const b = btn(
      `btn sm${done ? "" : " primary"}`,
      busy ? "Working…" : done ? "Remove" : "Install",
      () => applyStep(c.id, !done),
      busy ? null : done ? "close" : "plus",
      13,
    );
    b.disabled = busy || !!S.setupBusy;
    acts.append(b);
  } else if (c.id === "keys") {
    acts.append(btn("btn sm", "Keyboard", () => { S.view = "keyboard"; render(); }, "arrowRight", 13));
  }
  row.append(acts);
  return row;
}

function viewSetup() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Setup", "What this app has put on the machine, and what it has not"));

  if (!S.setup) {
    // Asked for once, not once per poll: a failed read waits for the button.
    if (!S.setupLoading && !S.setupTried) refreshSetup().then(render);
    const body = h("div", "panel-body");
    body.append(h("div", "empty", S.setupTried ? "Could not read the machine." : "Reading the machine…"));
    if (S.setupTried) body.append(btn("btn", "Try again", () => refreshSetup().then(render), "refresh"));
    v.append(panel("SETUP", "install", [], body));
    return v;
  }

  // --- where the program is, and how it got here
  const head = h("div", "panel-body");
  const grid = h("div", "install-grid");
  const portable = S.setup.install_kind === "portable";
  for (const [k, val] of [
    ["Version", `v${S.setup.version}`],
    ["Install", portable ? "Portable executable" : "Installed program"],
    ["Program", S.setup.exe],
    ["Settings", S.setup.config_dir || "—"],
  ]) {
    const cell = h("div", "install-cell");
    cell.append(h("div", "k", k));
    const value = h("div", "v");
    value.textContent = val;
    value.title = val;
    cell.append(value);
    grid.append(cell);
  }
  head.append(grid);
  head.append(
    h(
      "div",
      "hint",
      portable
        ? "This copy was not installed by Windows: it runs from wherever it sits, and the " +
          "steps below are the only marks it leaves. Each one can be undone from Uninstall."
        : "This copy is registered with Windows, so it also appears in Apps & features.",
    ),
  );

  const actions = h("div", "act-row");
  actions.append(
    btn("btn primary", "Run all recommended steps", runRecommended, "install"),
    btn("btn", "Re-check", () => refreshSetup().then(render), "refresh"),
    btn("btn", "Open settings folder", () => reveal(S.setup.config_dir), "folder"),
    btn("btn", "Walkthrough", () => openOnboarding(), "arrowRight"),
  );
  head.append(actions);

  const ready = S.setup.ready;
  v.append(
    panel(
      "INSTALLATION",
      "install",
      [
        el(
          "span",
          "count",
          h("span", `dot ${ready ? "green" : "amber"}`),
          h("span", null, ready ? "Fully set up" : "Steps remaining"),
        ),
      ],
      head,
    ),
  );

  // --- the checklist itself
  const list = h("div", "panel-body");
  for (const c of S.setup.checks) list.append(setupRow(c));
  v.append(panel("STEPS", "check", [], list));
  return v;
}

/* ------------------------------------------------------------- uninstall */

const REMOVE_ITEMS = [
  ["startup", "Windows startup entry", "The registry value that launches the app when you sign in."],
  ["shortcuts", "Shortcuts", "The Start menu entry and the desktop shortcut, if they exist."],
  ["config", "Settings, profiles and log", "Devices, EQ, key mappings — everything under the settings folder. This cannot be undone."],
];

async function runUninstall() {
  const pick = S.removePick;
  S.removeConfirm = false;
  S.removeResults = null;
  render();
  try {
    S.removeResults = await invoke("uninstall", {
      startup: pick.startup,
      shortcuts: pick.shortcuts,
      config: pick.config,
    });
    const failed = S.removeResults.filter((r) => !r.ok).length;
    S.message = failed ? `${failed} step(s) failed.` : "Removed.";
    S.messageOk = !failed;
  } catch (e) {
    S.message = String(e);
    S.messageOk = false;
  }
  await refresh();
  await refreshSetup();
  render();
}

function viewUninstall() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Uninstall", "Take the app back off this machine"));

  // --- what to remove
  const body = h("div", "panel-body");
  for (const [key, label, note] of REMOVE_ITEMS) {
    const row = h("label", `remove-row${S.removePick[key] ? " on" : ""}`);
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = S.removePick[key];
    box.addEventListener("change", () => {
      S.removePick[key] = box.checked;
      // A changed selection invalidates a confirmation given for the old one.
      S.removeConfirm = false;
      render();
    });
    row.append(box);
    const text = h("div", "remove-body");
    text.append(h("div", "remove-label", label));
    text.append(h("div", "remove-note", note));
    row.append(text);
    body.append(row);
  }

  const picked = REMOVE_ITEMS.filter(([k]) => S.removePick[k]).length;
  const acts = h("div", "act-row");
  if (!S.removeConfirm) {
    const go = btn("btn danger", "Remove selected", () => {
      S.removeConfirm = true;
      render();
    }, "trash");
    go.disabled = !picked;
    acts.append(go);
  } else {
    // Deleting settings is not recoverable, so the second click is the one
    // that acts, and it says exactly what it is about to take.
    acts.append(
      btn("btn danger", `Yes, remove ${picked} item(s)`, runUninstall, "alert"),
      btn("btn", "Cancel", () => {
        S.removeConfirm = false;
        render();
      }, "close"),
    );
  }
  body.append(acts);

  if (S.removeResults) {
    const list = h("div", "result-list");
    for (const r of S.removeResults) {
      const row = h("div", `result-row${r.ok ? "" : " bad"}`);
      row.append(icon(r.ok ? "check" : "alert", 13));
      row.append(h("span", "k", r.step));
      row.append(h("span", "v", r.detail));
      list.append(row);
    }
    body.append(list);
  }
  v.append(panel("WHAT TO REMOVE", "trash", [], body));

  // --- the program file itself
  const prog = h("div", "panel-body");
  // Whether Windows owns the removal is a fact about the machine, so this page
  // waits for the same read the Setup page uses rather than guessing.
  if (!S.setup) {
    if (!S.setupLoading && !S.setupTried) refreshSetup().then(render);
    prog.append(h("div", "empty", S.setupTried ? "Could not read the machine." : "Reading the machine…"));
    if (S.setupTried) prog.append(btn("btn", "Try again", () => refreshSetup().then(render), "refresh"));
    v.append(panel("PROGRAM FILES", "folder", [], prog));
    return v;
  }
  const entry = S.setup.uninstaller;
  if (entry) {
    prog.append(
      h("div", null, `Windows lists this app as "${entry.display_name}".`),
      h(
        "div",
        "hint",
        "Its own uninstaller removes the program files. The app has to close for that, " +
          "so it will quit as soon as the uninstaller starts.",
      ),
    );
    const row = h("div", "act-row");
    row.append(
      btn("btn danger", "Run the Windows uninstaller", async () => {
        try {
          await invoke("run_windows_uninstaller");
        } catch (e) {
          say(String(e));
        }
      }, "windows"),
    );
    prog.append(row);
  } else {
    prog.append(
      h("div", null, "This copy is a portable executable, so there is nothing for Windows to uninstall."),
      h(
        "div",
        "hint",
        "Once the items above are removed, quit the app and delete the file itself. " +
          "A running program cannot delete its own executable, which is why this screen " +
          "will not do it for you.",
      ),
    );
    const row = h("div", "act-row");
    if (S.setup.exe) {
      row.append(btn("btn", "Show the program file", () => reveal(S.setup.exe), "folder"));
    }
    row.append(btn("btn danger", "Quit the app", () => invoke("quit"), "power"));
    prog.append(row);
  }
  v.append(panel("PROGRAM FILES", "folder", [], prog));
  return v;
}

/* ------------------------------------------------------------ onboarding
 *
 * Shown once, over the top of the app, the first time it starts with no saved
 * settings. It drives the same controls the normal pages use rather than a
 * parallel set, so finishing it leaves the app in a state the rest of the UI
 * already understands.
 */

const ONBOARD = [
  { id: "welcome", title: "Welcome", sub: "What this app does" },
  { id: "audio", title: "Pick your audio", sub: "One source, as many outputs as you like" },
  { id: "keyboard", title: "Keyboard mapper", sub: "Optional, and off until you say otherwise" },
  { id: "system", title: "Make it convenient", sub: "Startup and shortcuts" },
  { id: "finish", title: "Ready", sub: "Here is what will happen" },
];

function openOnboarding() {
  S.onboard = 0;
  S.message = null;
  refreshSetup().then(render);
  render();
}

async function finishOnboarding(startNow) {
  try {
    S.settings = await invoke("set_onboarded", { done: true });
  } catch (e) {
    // Not being able to record it is no reason to trap someone in the wizard;
    // it will simply appear again next launch.
    S.message = String(e);
    S.messageOk = false;
  }
  S.onboard = null;
  if (startNow) await startAudio();
  S.view = "dashboard";
  await refresh();
  render();
}

function obWelcome() {
  const c = h("div", "ob-copy");
  c.append(
    h("p", null,
      "Windows plays to one output device at a time. This app captures one device and " +
      "mirrors it to as many others as you tick — speakers and a headset together, or " +
      "every room at once."),
    h("p", null,
      "It also remaps your keyboard, with layers and per-app profiles. The two halves are " +
      "independent: use one, the other, or both."),
  );
  const note = h("div", "ob-note");
  note.append(icon("info", 15));
  note.append(
    h("span", null,
      "The one rule worth knowing: the source device keeps playing to its own speakers. " +
      "Ticking outputs adds destinations — it cannot take audio away from the device " +
      "Windows is already feeding."),
  );
  c.append(note);
  return c;
}

function obAudio() {
  const c = h("div", "ob-copy");
  const f = h("div", "field");
  f.append(h("label", null, "Capture from"));
  f.append(
    dropdown(
      S.devices.map((d) => ({
        value: d.name,
        label: d.is_default ? `${d.name}  (default)` : d.name,
        detail: d.detail,
      })),
      currentSourceName(),
      (v) => {
        S.sourceName = v;
        S.selectedDevices.delete(v);
        render();
      },
      { wide: true },
    ),
  );
  c.append(f);

  const src = currentSourceName();
  const others = S.devices.filter((d) => d.name !== src);
  c.append(h("div", "ob-sub", `Send it to${others.length ? "" : " — no other output devices found"}`));

  const list = h("div", "ob-list");
  for (const d of others) {
    const on = S.selectedDevices.has(d.name);
    const row = h("label", `device${on ? " checked" : ""}`);
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = on;
    box.addEventListener("change", () => toggleTarget(d.name, box.checked));
    row.append(box);
    const b = h("div", "body");
    b.append(h("div", "name", d.name));
    b.append(h("div", "sub", d.detail));
    row.append(b);
    if (d.is_default) row.append(h("span", "tag", "default"));
    list.append(row);
  }
  if (others.length) c.append(list);
  c.append(h("div", "hint", "Nothing starts yet — you can change all of this later on the Audio page."));
  return c;
}

function obKeyboard() {
  const c = h("div", "ob-copy");
  const row = h("div", "row-wrap");
  const sw = h("button", `switch${S.keys.enabled ? " on" : ""}`);
  sw.addEventListener("click", async () => {
    S.keys.enabled = !S.keys.enabled;
    clearTimeout(saveTimer);
    await saveKeys();
    await refresh();
    render();
  });
  row.append(sw);
  const t = h("div");
  t.append(h("div", null, "Enable keyboard mapping"));
  t.append(h("div", "empty", `${countMappings()} mapping(s) in ${S.keys.profiles.length} profile(s) to start from.`));
  row.append(t);
  c.append(row);
  c.append(
    h("div", "hint",
      "A low-level hook watches key presses and rewrites them. If a mapping ever gets in " +
      "your way, the tray menu turns it off without needing the keyboard."),
  );
  return c;
}

/// One switch row in the walkthrough: a live toggle with its own note.
function obToggle(label, note, on, onClick, disabled = false) {
  const row = h("div", "row-wrap");
  row.style.padding = "6px 0";
  const sw = h("button", `switch${on ? " on" : ""}`);
  sw.disabled = disabled;
  sw.addEventListener("click", onClick);
  row.append(sw);
  const t = h("div");
  t.append(h("div", null, label));
  t.append(h("div", "empty", note));
  row.append(t);
  return row;
}

function obSystem() {
  const c = h("div", "ob-copy");
  if (!S.setup) {
    c.append(h("div", "empty", "Reading the machine…"));
    return c;
  }
  for (const check of S.setup.checks.filter((k) => k.actionable && k.id !== "config_dir")) {
    const on = check.state === "done";
    c.append(obToggle(check.label, check.detail, on, () => applyStep(check.id, !on), !!S.setupBusy));
  }
  c.append(
    obToggle(
      "Start hidden in the tray",
      "Launch without opening this window. Closing the window never stops the audio.",
      S.settings.start_hidden,
      () => saveSettings("start_hidden", !S.settings.start_hidden),
    ),
  );
  c.append(
    obToggle(
      "Resume mirroring on launch",
      "Reconnect the outputs you picked as soon as the app starts.",
      S.settings.auto_mirror,
      () => saveSettings("auto_mirror", !S.settings.auto_mirror),
    ),
  );
  return c;
}

function obFinish() {
  const c = h("div", "ob-copy");
  const src = currentSourceName();
  const outs = [...S.selectedDevices].filter((n) => n !== src);
  const spec = h("div", "spec-table");
  for (const [k, val] of [
    ["Source", src || "none picked"],
    ["Outputs", outs.length ? outs.join(", ") : "none picked yet"],
    ["Keyboard mapper", S.keys.enabled ? "on" : "off"],
    ["Start with Windows", S.settings.start_with_windows ? "yes" : "no"],
    ["Resume on launch", S.settings.auto_mirror ? "yes" : "no"],
  ]) {
    const r = h("div", "spec-row");
    r.append(h("span", "k", k), h("span", "v", val));
    spec.append(r);
  }
  c.append(spec);
  c.append(
    h("div", "hint",
      "You can re-run this walkthrough at any time from Settings, and the Setup page " +
      "shows everything the app has put on the machine."),
  );
  return c;
}

const OB_BODY = {
  welcome: obWelcome,
  audio: obAudio,
  keyboard: obKeyboard,
  system: obSystem,
  finish: obFinish,
};

function renderOverlay() {
  const root = document.getElementById("overlay");
  root.innerHTML = "";
  root.classList.toggle("on", S.onboard !== null);
  if (S.onboard === null) return;

  const step = ONBOARD[S.onboard];
  const card = h("div", "ob-card");

  const head = h("div", "ob-head");
  const mark = h("div", "ob-mark");
  mark.append(icon("wave", 20));
  head.append(mark);
  const titles = h("div");
  titles.append(h("div", "ob-title", step.title));
  titles.append(h("div", "ob-sub-title", step.sub));
  head.append(titles);
  head.append(h("div", "grow"));
  head.append(h("div", "ob-count", `${S.onboard + 1} of ${ONBOARD.length}`));
  card.append(head);

  const dots = h("div", "ob-steps");
  ONBOARD.forEach((s, i) => {
    const d = h("span", `ob-dot${i === S.onboard ? " active" : i < S.onboard ? " done" : ""}`);
    d.title = s.title;
    dots.append(d);
  });
  card.append(dots);

  card.append(el("div", "ob-body", OB_BODY[step.id]()));

  const foot = h("div", "ob-foot");
  if (S.onboard > 0) {
    foot.append(btn("btn", "Back", () => {
      S.onboard -= 1;
      render();
    }, "arrowLeft"));
  }
  foot.append(h("div", "grow"));
  foot.append(btn("btn", "Skip setup", () => finishOnboarding(false)));
  if (S.onboard < ONBOARD.length - 1) {
    foot.append(btn("btn primary", "Continue", () => {
      S.onboard += 1;
      if (ONBOARD[S.onboard].id === "system" && !S.setup) refreshSetup().then(render);
      render();
    }, "arrowRight"));
  } else {
    const src = currentSourceName();
    const outs = [...S.selectedDevices].filter((n) => n !== src);
    foot.append(btn("btn", "Finish", () => finishOnboarding(false), "check"));
    const go = btn("btn primary", "Finish & start mirroring", () => finishOnboarding(true), "power");
    go.disabled = !outs.length;
    foot.append(go);
  }
  card.append(foot);

  root.append(card);
  paintIcons(root);
}

/* --------------------------------------------------------------- actions */

async function startAudio() {
  const srcName = S.sourceName || S.audio.source_name ||
    S.devices.find((d) => d.is_default)?.name;
  const source = S.devices.find((d) => d.name === srcName);
  if (!source) return say("No source device selected.");
  // By name: the backend resolves against its own fresh enumeration, because
  // a position taken here can mean a different device by the time it lands.
  const targets = [...S.selectedDevices]
    .filter((n) => n !== source.name)
    .map((n) => ({ name: n, gain: 1.0 }));
  if (!targets.length) return say("Tick at least one output device first.");

  try {
    S.routing = await invoke("start", {
      req: { source: source.name, targets, latency_ms: S.latency },
    });
    // Starting writes the buffer to disk, so the saved value is ours again.
    latencyTouched = false;
    await refresh();
    say(`Mirroring to ${S.routing.targets.length} device(s).`, true);
  } catch (e) {
    say(String(e));
  }
}

async function stopAudio() {
  try {
    await invoke("stop");
    S.routing = null;
  } catch (e) {
    say(String(e));
  }
  await refresh();
  render();
}

async function restartEngines() {
  if (S.audio.running) {
    await invoke("stop").catch(() => {});
    await startAudio();
  }
  clearTimeout(saveTimer);
  await saveKeys();
  await refresh();
  say("Engines restarted.", true);
}

async function toggleTarget(name, on) {
  if (!S.audio.running) {
    if (on) S.selectedDevices.add(name);
    else S.selectedDevices.delete(name);
    return render();
  }
  S.busy.add(name);
  render();
  try {
    if (on) {
      await invoke("add_target", { name });
      S.selectedDevices.add(name);
    } else {
      await invoke("remove_target", { name });
      S.selectedDevices.delete(name);
    }
    S.message = null;
  } catch (e) {
    S.message = String(e);
  } finally {
    S.busy.delete(name);
    await refresh();
    render();
  }
}

async function saveSettings(key, value) {
  const next = { ...S.settings, [key]: value };
  try {
    S.settings = await invoke("set_settings", {
      startWithWindows: next.start_with_windows,
      autoMirror: next.auto_mirror,
      startHidden: next.start_hidden,
      checkUpdates: next.check_updates,
      autoAttach: next.auto_attach,
    });
    S.message = null;
  } catch (e) {
    // Registering with Windows can fail; never leave a switch that lies.
    S.settings = await invoke("get_settings").catch(() => S.settings);
    S.message = String(e);
  }
  render();
}

/* ------------------------------------------------------------------ apps */
//
// Windows identifies audio by process, so this page lists processes. It says
// so plainly, because the obvious thing to want is per-tab, and per-tab does
// not exist anywhere in the audio stack for anything to act on.

function viewApps() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Apps", "What is making sound, and how to send it elsewhere"));
  v.append(appListPanel());
  v.append(tabsNotePanel());
  return v;
}

function appListPanel() {
  const body = h("div", "panel-body");
  const list = S.appSessions || [];

  if (!list.length) {
    body.append(h("div", "empty",
      "Nothing has an audio stream open right now. Start playing something and " +
      "it will appear here."));
  }

  for (const a of list) {
    const row = h("div", "app-row");

    const ico = h("div", `app-ico${a.active ? " live" : ""}`);
    ico.append(icon(a.active ? "speaker" : "chip", 16));
    row.append(ico);

    const who = h("div", "app-who");
    who.append(h("div", "app-name", a.exe));
    who.append(h("div", "empty", a.active ? "playing now" : "idle · stream open"));
    row.append(who);

    row.append(h("div", "grow"));
    row.append(h("span", "tag", `pid ${a.pid}`));
    body.append(row);
  }

  return panel("PROGRAMS WITH AUDIO", "apps", [
    btn("btn sm", "Refresh", () => refreshApps(true).then(render), "refresh", 13),
  ], body);
}

function tabsNotePanel() {
  const body = h("div", "panel-body");

  body.append(h("div", "note-strong", "Sending a program to its own output"));
  body.append(h("div", "empty",
    "Moving a program to another device is done by Windows itself, and this app " +
    "does not try to do it from here: the interface behind that setting is " +
    "undocumented, its shape differs between Windows builds, and getting it " +
    "wrong means crashing inside your own process. Windows' own page does it " +
    "safely, and the list above tells you which program to look for."));
  const open = btn("btn primary", "Open Windows sound settings", async () => {
    try {
      await invoke("open_sound_settings");
    } catch (e) {
      say(String(e), false);
    }
  }, "speaker", 15);
  open.style.margin = "12px 0 22px";
  body.append(open);

  body.append(h("div", "note-strong", "Why tabs are not listed"));
  body.append(h("div", "empty",
    "A browser mixes every tab together before Windows ever sees it — one " +
    "browser is one stream, however many tabs are playing. There is no tab " +
    "anywhere in the audio stack, so no application can separate them, this " +
    "one included."));
  body.append(h("div", "empty",
    "Two browser windows running under separate profiles are two processes, and " +
    "those can go to different outputs. It is one command line away:"));

  const pre = h("div", "cmd");
  // A raw string, so the backslashes survive being source code.
  pre.textContent = String.raw`"%LOCALAPPDATA%\Programs\Opera GX\opera.exe" --user-data-dir="%LOCALAPPDATA%\OperaSecond"`;
  body.append(pre);
  body.append(h("div", "empty",
    "Start that once, play the second song or video in it, and it appears above " +
    "as its own entry — ready to be sent somewhere else."));

  return panel("HOW TO ROUTE ONE PROGRAM", "info", [], body);
}

/// Read the process list. Kept out of the ordinary poll: enumerating sessions
/// is only interesting while this page is open.
async function refreshApps(force) {
  if (!force && S.view !== "apps") return;
  S.appSessions = await invoke("app_sessions").catch(() => []);
}

/* ----------------------------------------------------------- virtual input --
 *
 * The app can only sit between an app and the speakers if something plays into
 * it. Loopback capture taps an output; it cannot become one. On a machine with
 * a single output — most laptops — that leaves the mirror with nothing to add,
 * and this panel is what says so and offers the way round it: a virtual cable
 * as the default output, captured here, processed, and pushed to the speakers.
 */

async function refreshVin(force) {
  if (!force && S.view !== "audio") return;
  S.vin = await invoke("virtual_input").catch(() => null);
}

/// What the backend is doing right now, while it installs the driver.
const CABLE_STAGE = {
  downloading: "Downloading the driver…",
  extracting: "Unpacking…",
  installing: "Installing — answer the Windows prompt…",
  waiting: "Waiting for Windows to publish the device…",
  removing: "Removing the driver…",
  done: "Done.",
};

/// Fetch and install the cable, then set the whole chain up in one go.
///
/// One button and one Windows prompt: nobody should have to go and find a
/// driver on a website to make an equaliser work.
async function installCable() {
  S.cableStage = "downloading";
  S.busy.add("vin");
  render();
  try {
    const name = await invoke("install_cable");
    await refreshVin(true);
    S.cableStage = null;
    S.busy.delete("vin");
    // It exists; there is no reason to make them press a second button.
    await routeThroughCable(name);
    return;
  } catch (e) {
    say(String(e));
  }
  S.cableStage = null;
  S.busy.delete("vin");
  await refreshVin(true);
  render();
}

/// Take the driver back off, for someone who tried it and wants it gone.
async function removeCable() {
  S.cableStage = "removing";
  S.busy.add("vin");
  render();
  try {
    if (S.audio.running) await stopAudio();
    await invoke("uninstall_cable");
    say("The virtual cable has been removed.", true);
  } catch (e) {
    say(String(e));
  }
  S.cableStage = null;
  S.busy.delete("vin");
  await refreshVin(true);
  await refresh();
  render();
}

/// Which real devices the chain should feed.
///
/// Not "all of them": taking over the default output must not turn every
/// speaker in the house on. The device you were already listening to is the
/// one you meant, so that is the default — and anything ticked by hand wins
/// over it, because that is a decision already made.
function cableTargets(vin) {
  const physical = vin?.physical || [];
  const only = (list) => list.filter((n) => physical.includes(n));

  const ticked = only([...S.selectedDevices]);
  if (ticked.length) return ticked;

  // What Windows was feeding before the cable took over.
  const current = only(vin?.default_output ? [vin.default_output] : []);
  if (current.length) return current;

  // Restarting with the cable already default: the remembered pair is the
  // best evidence of what this was set up to do.
  const remembered = only(S.vinPrevious ? [S.vinPrevious] : []);
  if (remembered.length) return remembered;
  const saved = only(S.settings.targets || []);
  if (saved.length) return saved;

  return physical.slice(0, 1);
}

/// Point Windows at the cable, then run the chain into the real outputs.
async function routeThroughCable(cable) {
  S.busy.add("vin");
  render();
  try {
    // Worked out before the switch: afterwards the default *is* the cable.
    const outs = cableTargets(S.vin);
    // The device to hand back to when the chain is taken down again.
    const back = S.vin?.default_output;
    if (back && !S.vin.cables.includes(back)) S.vinPrevious = back;

    await invoke("set_default_output", { name: cable });
    // Switching the default output reshuffles Windows' device list, so read it
    // again before starting: the page's copy is one moment out of date.
    S.devices = await invoke("list_devices").catch(() => S.devices);
    // Capture the cable, play out to hardware. Cables are excluded from the
    // physical list, so this can never send the cable back into itself.
    S.sourceName = cable;
    S.selectedDevices = new Set(outs);
    await startAudio();
    await refreshVin(true);
    if (S.audio.running) say("Everything now plays through this app.", true);
  } catch (e) {
    say(String(e));
  }
  S.busy.delete("vin");
  await refresh();
  render();
}

/// Put Windows back the way it was: speakers as the default, chain stopped.
async function restoreDirectOutput(device) {
  S.busy.add("vin");
  render();
  try {
    await stopAudio();
    await invoke("set_default_output", { name: device });
    S.sourceName = device;
    await refreshVin(true);
    say(`Windows plays straight to ${device} again.`, true);
  } catch (e) {
    say(String(e));
  }
  S.busy.delete("vin");
  await refresh();
  render();
}

/// The chain, drawn as text so it reads the same everywhere it appears.
function vinChain(cable, outs) {
  const line = h("div", "vin-chain");
  const step = (label, kind) => {
    const box = h("span", `vin-step ${kind || ""}`);
    box.textContent = label;
    return box;
  };
  line.append(step("every app", "soft"));
  line.append(icon("arrowRight", 13));
  line.append(step(cable, "cable"));
  line.append(icon("arrowRight", 13));
  line.append(step("equaliser", "fx"));
  line.append(icon("arrowRight", 13));
  line.append(step(outs.length ? outs.join(" + ") : "no output", "out"));
  return line;
}

/* ----------------------------------------------------------------- rooms */
//
// The page is two halves that are mutually exclusive by design — a machine
// that hosts is already playing the audio, so joining its own room would play
// it twice, slightly out of step. The interface says so rather than letting
// somebody find out.
//
// It also says as little as it can get away with. This page used to explain
// itself in full on every visit to somebody who needed the explanation once:
// four paragraphs, two competing sets of statistics, and a sixty-character
// key across the middle. None of it was wrong, so all of it is still here —
// behind the `?` beside each panel, spent only when it is asked for.

/// Which half is showing. Not on `S`, because it is a preference about this
/// page rather than anything the backend knows or the poll should overwrite.
let roomTab = "host";

/// The microphone meter, while one is on screen. Painted by the meter tick
/// rather than by a render, the way the output meters are: a level that moved
/// the state object would redraw the whole page several times a second.
let roomMicMeter = null;

/// Everything the panels used to say unprompted, kept and shown on request.
const ROOM_HINTS = {
  host:
    "Other computers running Audio MultiOut on this network can play what " +
    "this one is playing. They find the room on their own; the key is what " +
    "decides who gets in. Opening a room makes one, and whoever has it can " +
    "join while nobody else can — there is no account and no server in the " +
    "middle, so the key is the whole of it. It is never broadcast: the " +
    "announcement says a room exists, not how to get in.",
  keyLan:
    "Send this to whoever is joining on this network. Copy puts the whole " +
    "thing on the clipboard; Show spells it out for reading aloud. Anyone " +
    "who has it can hear this room.",
  keyRemote:
    "Send this to whoever is joining, wherever they are. They paste it into " +
    "one box and press Join — it carries both the key and where to be " +
    "introduced, so there is only ever one thing to pass on. Anyone who has " +
    "it can hear this room.",
  live:
    "Each listener says how it is getting on. Playing is what you want. " +
    "Sound is breaking up means packets are arriving late or not at all, " +
    "usually a busy network. Catching up means that machine ran out of audio " +
    "and is refilling. Gone quiet means it has not been heard from at all. " +
    "Hover a listener for its address and the figures underneath.",
  mic:
    "A microphone mixed into what the room is already playing, so you can " +
    "say something over it without stopping anything. The meter moves as " +
    "soon as a microphone is chosen, which is the only way to know it is the " +
    "right one before you speak.",
  remote:
    "A rendezvous server lets machines beyond this network find the room. " +
    "Audio still goes machine to machine whenever it can; the server makes " +
    "the introduction, and carries the stream only when no direct path " +
    "opens.",
  server:
    "There is no public server for this yet — it is a small program you run " +
    "somewhere with a fixed address, one UDP port, nothing stored. The " +
    "repository has it under rendezvous/, with a Dockerfile and a systemd " +
    "unit. Until one is running, a room stays on this network.",
  join:
    "A room on this network appears in the list within a second or two of " +
    "being opened, and pressing it fills in everything but the key. A room " +
    "somewhere else never appears — paste the invite its host sent you. " +
    "Whatever is pasted is read by the backend, which decides what it is.",
  listen:
    "Volume and mute here affect this computer only — the host and every " +
    "other listener are untouched. The figures are how far ahead of the " +
    "speaker the audio is buffered, and what has been lost, arrived late or " +
    "run dry on the way.",
};

/// The `?` that opens one panel's explanation.
function hintBtn(id) {
  const on = S.roomHints.has(id);
  const b = h("button", `hint-btn${on ? " on" : ""}`, "?");
  b.title = on ? "Hide the explanation" : "What is this?";
  b.addEventListener("click", () => {
    if (on) S.roomHints.delete(id);
    else S.roomHints.add(id);
    render();
  });
  return b;
}

/// The paragraph behind a `?`, added only while it is open.
function hintBody(box, id, text) {
  if (S.roomHints.has(id)) box.append(h("div", "hint", text));
}

function viewRooms() {
  const v = document.createDocumentFragment();
  roomMicMeter = null;
  v.append(pageHead("Network Rooms", "Play this machine's audio on other computers"));

  const r = S.rooms;
  // Which half to show is decided by what is actually happening, not by what
  // was clicked last: coming back to a page mid-session should show the thing
  // that is running.
  const tab = r.hosting ? "host" : r.listening ? "join" : roomTab;

  v.append(roomTabs(tab));
  v.append(tab === "host" ? hostPanel(r) : joinPanel(r));
  return v;
}

function roomTabs(active) {
  const bar = h("div", "map-bar");
  for (const [id, label, icon_] of [
    ["host", "Host a room", "speaker"],
    ["join", "Join a room", "monitor"],
  ]) {
    const busy =
      (id === "host" && S.rooms.listening) || (id === "join" && S.rooms.hosting);
    const b = h("button", `map-tab${active === id ? " active" : ""}${busy ? " off" : ""}`);
    b.append(icon(icon_, 13), h("span", null, label));
    b.disabled = !!busy;
    // Why the tab is dead, for the one person who tries it.
    if (busy) {
      b.title = id === "host"
        ? "This machine is listening to somebody else's room"
        : "This machine is hosting; joining its own room would play everything twice";
    }
    b.addEventListener("click", () => {
      roomTab = id;
      render();
    });
    bar.append(b);
  }
  return bar;
}

/* ----------------------------------------------------------------- host -- */

function hostPanel(r) {
  const body = h("div", "panel-body");

  if (r.hosting) {
    const rx = r.hosting.receivers;
    const mood = roomMood(rx);
    body.append(liveRoom(r.hosting));
    body.append(remoteAccess(r.hosting.remote));
    // The room's whole summary is a count and a word, and both fit in the
    // header — which is where somebody looks first and where a strip of tiles
    // at the foot was competing with the per-listener list for the same job.
    return panel("HOSTING", "speaker", [
      el("span", "room-pill", h("span", "dot green"), h("span", null, "room active")),
      h("span", "count", `${rx.length} listening`),
      h("span", `health ${mood.cls}`, mood.word),
      hintBtn("live"),
      btn("btn danger", "Close room", async () => {
        await invoke("stop_hosting");
        await refreshRooms();
        render();
      }, "power", 14),
    ], body);
  }

  if (!r.can_host) {
    body.append(h("div", "empty",
      "A room sends what the engine is capturing, so mirroring has to be " +
      "running first."));
    body.append(btn("btn primary", "Open the Audio page", () => {
      S.view = "audio";
      render();
    }, "speaker", 14));
    return panel("HOST A ROOM", "speaker", [], body);
  }

  body.append(h("div", "empty",
    "Other computers on this network can play what this one is playing."));
  hintBody(body, "host", ROOM_HINTS.host);

  const row = h("div", "row-wrap room-form");
  const nameF = h("div", "field");
  nameF.append(h("label", null, "Room name"));
  const ni = document.createElement("input");
  ni.type = "text";
  ni.value = S.roomForm.name;
  ni.placeholder = "Living room";
  ni.addEventListener("input", () => (S.roomForm.name = ni.value));
  nameF.append(ni);
  row.append(nameF);

  row.append(btn("btn primary", "Open the room", async () => {
    try {
      await invoke("host_room", {
        room: S.roomForm.name,
        key: "",
        port: 0,
      });
      say("The room is open.", true);
    } catch (e) {
      say(String(e), false);
    }
    await refreshRooms();
    render();
  }, "power", 15));
  body.append(row);

  return panel("HOST A ROOM", "speaker", [hintBtn("host")], body);
}

function liveRoom(hosting) {
  const wrap = h("div");
  const remote = hosting.remote && hosting.remote.enabled;

  const head = h("div", "room-head");
  const what = h("div");
  what.append(h("div", "room-name", hosting.room));
  const where = h("div", "empty",
    remote ? "Open to the internet" : "Open on this network");
  // The engineering is not hidden, only moved out of the way of somebody who
  // only wants to know the room is up.
  where.title =
    `${hosting.sample_rate} Hz · ${hosting.channels} ch · port ${hosting.port}` +
    (hosting.kbps ? ` · ${hosting.kbps} kbit/s` : "");
  what.append(where);
  head.append(what);
  head.append(h("div", "grow"));
  wrap.append(head);

  wrap.append(keyBox(hosting, remote));

  const mic = micPanel(hosting);
  if (mic) wrap.append(mic);

  const sub = h("div", "sub-head");
  sub.append(h("span", null, "Listening"));
  wrap.append(sub);
  // The explanation sits above the list it explains, not under it.
  hintBody(wrap, "live", ROOM_HINTS.live);

  if (!hosting.receivers.length) {
    wrap.append(h("div", "empty",
      "Nobody yet. On another computer, open Network Rooms and this room " +
      "should be in the list."));
    return wrap;
  }

  for (const rx of hosting.receivers) {
    const row = h("div", "app-row room-rx");
    // Everything the row used to print sits here instead: available to
    // anybody who wants it, in the way of nobody who does not.
    row.title =
      `${rx.address} · ${rx.buffered_ms} ms buffered · ${rx.lost} lost · ` +
      `${rx.late} late · ${rx.underruns} dropouts`;
    const dot = h("div", `app-ico ${rx.health === "good" ? "live" : ""}`);
    dot.append(icon(rx.health === "silent" ? "drop" : "monitor", 16));
    row.append(dot);

    const who = h("div", "app-who");
    who.append(h("div", "app-name", rx.name));
    who.append(h("div", `rx-state ${rx.health}`, rxState(rx.health)));
    row.append(who);

    row.append(h("div", "grow"));
    row.append(btn("btn sm", "Remove", async () => {
      try {
        await invoke("remove_receiver", { id: rx.id });
      } catch (e) {
        say(String(e), false);
      }
      await refreshRooms();
      render();
    }));
    wrap.append(row);
  }
  return wrap;
}

/// The one thing to send, out of the way until it is wanted.
///
/// While the room is only on this network the invite is the key alone, and
/// the person joining picks the room off their own screen. Once it is open to
/// the internet the invite carries the rendezvous too, because otherwise they
/// would need two things from two places and no way to tell which of them
/// they had got wrong.
///
/// Either way it is sixty characters nobody reads, so it shows elided: Copy
/// does the real work, and Show is for reading it out loud.
function keyBox(hosting, remote) {
  const full = hosting.invite || hosting.key;
  const box = h("div", "room-key");

  const kl = h("div", "k");
  kl.append(h("span", null, remote ? "INVITE" : "ROOM KEY"));
  kl.append(h("div", "grow"));
  kl.append(hintBtn("key"));
  kl.append(btn("btn sm", S.roomKeyShown ? "Hide" : "Show", () => {
    S.roomKeyShown = !S.roomKeyShown;
    render();
  }));
  kl.append(btn("btn sm", "Copy", async () => {
    try {
      await navigator.clipboard.writeText(full);
      say(remote ? "Invite copied — send it to whoever is joining." : "Key copied.", true);
    } catch {
      say("Could not reach the clipboard; press Show, then select it and copy it.", false);
    }
  }, "copy", 13));
  box.append(kl);

  const v = h("div", `v${S.roomKeyShown ? "" : " short"}`,
    S.roomKeyShown ? full : elideKey(full));
  if (!S.roomKeyShown) v.title = "Press Show to read the whole of it";
  box.append(v);

  hintBody(box, "key", remote ? ROOM_HINTS.keyRemote : ROOM_HINTS.keyLan);
  return box;
}

/// A key short enough to check at a glance against the one in somebody's
/// hand: the first two groups and the last two. An invite keeps its server,
/// which is the half of it a person can actually recognise.
function elideKey(text) {
  const at = (text || "").lastIndexOf("@");
  const key = at > 0 ? text.slice(0, at) : text || "";
  const tail = at > 0 ? text.slice(at) : "";
  const groups = key.split("-");
  if (groups.length < 6) return text || "";
  return `${groups.slice(0, 2).join("-")}…${groups.slice(-2).join("-")}${tail}`;
}

/// Talking into the room.
///
/// The dropdown is offered before anybody speaks, and the meter answers the
/// only question worth asking of a list of microphones: which of these is the
/// one in front of me.
function micPanel(hosting) {
  const mics = S.rooms.microphones;
  // The backend sends this once it has looked for capture devices. Until it
  // does there is nothing truthful to draw, so nothing is drawn.
  if (!Array.isArray(mics)) return null;

  const mic = hosting.mic || { device: null, level: 0 };
  const box = h("div", "room-mic");

  const head = h("div", "k");
  head.append(icon("activity", 13));
  head.append(h("span", null, "TALK INTO THE ROOM"));
  head.append(h("div", "grow"));
  if (mic.device) head.append(h("span", "health good", "live"));
  head.append(hintBtn("mic"));
  box.append(head);

  const options = [{ value: "", label: "Off", detail: "the room hears no microphone" }];
  for (const m of mics) {
    options.push({
      value: m.name,
      label: m.name,
      detail: m.is_default ? "system default" : "",
    });
  }
  const row = h("div", "row-wrap");
  row.append(dropdown(
    mics.length ? options : [{ value: "", label: "No microphones found" }],
    mic.device || "",
    (v) => setRoomMic(v),
    { wide: true, disabled: !mics.length },
  ));
  box.append(row);

  if (mic.device) {
    const meter = h("div", "out-meter");
    const bar = h("div", "bar");
    const fill = h("span");
    bar.append(fill);
    const word = h("span", "db", "…");
    meter.append(bar, word);
    box.append(meter);
    // Handed to the meter tick, which is the only thing that paints it.
    roomMicMeter = { fill, word };
    paintMicLevel(mic.level);
  }

  hintBody(box, "mic", ROOM_HINTS.mic);
  return box;
}

/// Choose the microphone the room hears, or none of them.
async function setRoomMic(device) {
  try {
    await invoke("set_room_mic", { device: device || null });
  } catch (e) {
    say(String(e), false);
  }
  await refreshRooms();
  render();
}

/// The level as a bar and a word. A word, because somebody about to speak
/// wants to know they can be heard, not by how many decibels.
function paintMicLevel(level) {
  if (!roomMicMeter) return;
  const v = Math.max(0, Math.min(1, level || 0));
  // Square-rooted: speech spends most of its life near the bottom of a linear
  // scale, and a bar that never leaves the left looks broken.
  roomMicMeter.fill.style.width = `${Math.round(Math.sqrt(v) * 100)}%`;
  roomMicMeter.fill.className = v > 0.9 ? "clip" : v > 0.6 ? "hot" : "";
  roomMicMeter.word.textContent =
    v < 0.02 ? "silent" : v > 0.9 ? "too loud" : "hearing you";
}

/// What the backend's word for a receiver means to the person reading it.
///
/// The judgement is the backend's: it has the four numbers and already turns
/// them into a word. Forming a second opinion here is how two halves of one
/// interface end up disagreeing about the same machine.
const RX_STATE = {
  good: "Playing",
  lossy: "Sound is breaking up",
  struggling: "Catching up",
  silent: "Gone quiet",
  starting: "Starting up",
};

const rxState = (word) => RX_STATE[word] || word;

/// One word for the room, which is the worst word among its listeners: a room
/// is only as well as the machine having the worst time of it.
function roomMood(receivers) {
  if (!receivers.length) return { word: "nobody yet", cls: "starting" };
  for (const [health, word] of [
    ["silent", "one gone quiet"],
    ["struggling", "one catching up"],
    ["lossy", "breaking up"],
    ["starting", "starting up"],
  ]) {
    if (receivers.some((r) => r.health === health)) return { word, cls: health };
  }
  return { word: "all well", cls: "good" };
}

/// The room's reach beyond this network.
///
/// One line until it is either working or being set up: until a rendezvous
/// server exists this is a third of the page spent describing something
/// nobody can use yet.
///
/// State words arrive from the backend untranslated — registering, waiting,
/// punching, connected — so the page can never disagree with it about what a
/// state is called; the job here is colouring them, and printing the public
/// address once the server has said what it is.
function remoteAccess(remote = { enabled: false, state: "off", relaying: false }) {
  const box = h("div", "room-remote");
  const head = h("div", "k");
  head.append(icon("globe", 13));
  head.append(h("span", null, "INTERNET ACCESS"));
  head.append(h("div", "grow"));
  if (remote.relaying) head.append(h("span", "tag relay", "relayed"));
  // Anything beyond the expected words is the server's refusal, spelled out.
  // A sentence belongs in the body; the pill is reduced to the one word.
  const known = ["off", "registering", "waiting", "punching", "connected"];
  const refused = remote.enabled && !known.includes(remote.state);
  head.append(h("span", `health ${refused ? "stopped" : remote.state}`,
    refused ? "refused" : remote.state));
  head.append(hintBtn("remote"));

  if (remote.enabled) {
    head.append(btn("btn danger sm", "Close", async () => {
      try {
        await invoke("close_room_remote");
      } catch (e) {
        say(String(e), false);
      }
      await refreshRooms();
      render();
    }, "power", 13));
    box.append(head);

    const bits = [];
    if (refused) bits.push(remote.state);
    if (remote.public) bits.push(`reachable at ${remote.public}`);
    if (remote.peer) bits.push(`connected to ${remote.peer}`);
    box.append(h("div", "empty",
      bits.length
        ? bits.join(" · ")
        : "Registered; waiting to hear what this machine looks like from outside."));
    hintBody(box, "remote", ROOM_HINTS.remote);
    return box;
  }

  head.append(btn("btn sm", S.roomSetup ? "Hide" : "Set up", () => {
    S.roomSetup = !S.roomSetup;
    render();
  }));
  box.append(head);
  hintBody(box, "remote", ROOM_HINTS.remote);

  if (!S.roomSetup) return box;

  const row = h("div", "row-wrap");
  row.append(serverField());
  // Disabled while the box is empty rather than refusing after the press:
  // pressing a button should not be how somebody discovers they had nothing
  // to press it with.
  const ready = !!serverValue();
  const go = btn("btn sm", "Open to the internet", async () => {
    try {
      await invoke("open_room_remote", { server: serverValue() });
    } catch (e) {
      say(String(e), false);
    }
    await refreshRooms();
    render();
  }, "globe", 13);
  go.disabled = !ready;
  go.title = ready
    ? "Register this room with that server"
    : "Type the address of a rendezvous server first";
  row.append(go);
  box.append(row);

  // What the box wants, said where it can be read before anything is pressed.
  if (!ready) box.append(h("div", "hint", ROOM_HINTS.server));
  return box;
}

/// What the rendezvous box currently holds, falling back to the saved one.
function serverValue() {
  return (S.roomForm.server || S.settings.rendezvous_server || "").trim();
}

/// The rendezvous server input, shared by both halves of the page.
///
/// Saved on change rather than per keystroke: the address is worth
/// remembering once somebody has finished typing it, not letter by letter.
function serverField() {
  const f = h("div", "field");
  // "for example" in the label, because a placeholder that looks like an
  // address reads as one already filled in — which is exactly how somebody
  // ends up pressing the button and being told to set the thing they can see.
  f.append(h("label", null, "Rendezvous server (for example rooms.example.org)"));
  const i = document.createElement("input");
  i.type = "text";
  i.value = S.roomForm.server || S.settings.rendezvous_server || "";
  i.placeholder = "type an address…";
  i.style.minWidth = "220px";
  i.addEventListener("input", () => (S.roomForm.server = i.value));
  i.addEventListener("change", () => {
    const server = i.value.trim();
    S.settings.rendezvous_server = server;
    // Failure here costs retyping the address next launch, nothing more.
    invoke("set_rendezvous_server", { server }).catch(() => {});
  });
  f.append(i);
  return f;
}

function orDivider(text) {
  const d = h("div", "or-div");
  d.append(h("span", null, text));
  return d;
}

/* ----------------------------------------------------------------- join -- */

function joinPanel(r) {
  if (r.listening) {
    const l = r.listening;
    return panel("LISTENING", "monitor", [
      h("span", "count", l.remote ? "over the internet" : "on this network"),
      h("span", `health ${l.state === "playing" ? "good" : l.state}`,
        listenState(l.state)),
      hintBtn("listen"),
      btn("btn danger", "Leave", async () => {
        await invoke("leave_room");
        await refreshRooms();
        render();
      }, "power", 14),
    ], listeningBody(l));
  }

  const body = h("div", "panel-body");

  if (r.discovery_error) {
    body.append(h("div", "empty", `Cannot listen for rooms: ${r.discovery_error}`));
  }
  hintBody(body, "join", ROOM_HINTS.join);

  const sub = h("div", "sub-head");
  sub.append(h("span", null, "Rooms on this network"));
  sub.append(btn("btn sm", "Rescan", async () => {
    await refreshRooms();
    render();
  }, "refresh", 13));
  body.append(sub);

  if (!r.discovered.length) body.append(h("div", "empty", "None found yet."));

  for (const room of r.discovered) {
    // The whole row is the control: press it and the form below is filled
    // in, leaving only the key to paste.
    const row = h("button", "app-row room-found");
    row.title = `${room.address} · ${room.sample_rate} Hz · ${room.channels} ch`;
    const ico = h("div", "app-ico live");
    ico.append(icon("speaker", 16));
    row.append(ico);

    const who = h("div", "app-who");
    who.append(h("div", "app-name", room.room));
    who.append(h("div", "rx-state good",
      room.receivers
        ? `${room.receivers} already listening`
        : "nobody listening yet"));
    row.append(who);
    row.append(h("div", "grow"));
    row.append(h("span", "tag", "needs key"));
    row.addEventListener("click", () => {
      S.roomForm.address = room.address;
      render();
      say(`Paste ${room.room}'s key below, then Join.`, true);
    });
    body.append(row);
  }

  body.append(orDivider("or paste an invite"));
  body.append(joinForm());
  return panel("JOIN A ROOM", "monitor", [hintBtn("join")], body);
}

function joinForm() {
  const wrap = h("div");

  // One box, one button.
  //
  // Joining used to ask three questions: which kind of room, the address or
  // the rendezvous server, and the key. Two of those are things the person
  // joining cannot know and should never have been asked — so the host hands
  // over a single invite that carries both, and whatever is pasted here is
  // read by the backend, which alone decides what it means.
  const row = h("div", "row-wrap");

  const inviteF = h("div", "field");
  inviteF.append(h("label", null, "Invite"));
  const ii = document.createElement("input");
  ii.type = "text";
  ii.value = S.roomForm.invite || "";
  ii.placeholder = "7K3QM-9XF2P-…@rooms.example.org";
  ii.style.minWidth = "420px";
  ii.addEventListener("input", () => {
    S.roomForm.invite = ii.value;
    // The hint under the box changes as it is typed, and the poll leaves a
    // focused input alone, so it is redrawn here by hand.
    const hint = wrap.querySelector(".invite-hint");
    if (hint) hint.textContent = inviteHint(ii.value);
  });
  inviteF.append(ii);
  row.append(inviteF);

  const devF = h("div", "field");
  devF.append(h("label", null, "Play on"));
  const options = S.devices.map((d) => ({
    value: d.name,
    label: d.name,
    detail: d.is_cable
      ? "a cable — nobody hears this one"
      : d.is_default
        ? "system default"
        : d.detail,
  }));
  devF.append(dropdown(
    options.length ? options : [{ value: "", label: "no outputs found" }],
    joinDevice(),
    (v) => {
      S.roomForm.device = v;
    },
  ));
  row.append(devF);
  wrap.append(row);

  wrap.append(h("div", "invite-hint", inviteHint(S.roomForm.invite || "")));

  if (S.roomBusy) {
    const line = h("div", "room-progress");
    line.append(icon("globe", 13));
    line.append(h("span", null, S.roomBusy));
    wrap.append(line);
  }

  const actions = h("div", "row-wrap");
  actions.style.marginTop = "12px";
  const go = btn("btn primary", "Join", joinFromInvite, "power", 15);
  go.disabled = !!S.roomBusy;
  actions.append(go);

  // Reading the clipboard is one gesture instead of a paste that misses the
  // box; it is offered rather than done automatically, because silently
  // filling a field from whatever somebody copied last would be worse.
  actions.append(btn("btn", "Paste invite", async () => {
    try {
      const text = await navigator.clipboard.readText();
      if (!text.trim()) return say("There is nothing on the clipboard.");
      S.roomForm.invite = text.trim();
      render();
    } catch {
      say("This machine will not let the app read the clipboard — paste into the box instead.");
    }
  }, "copy", 15));
  wrap.append(actions);
  return wrap;
}

/// The device to play a room on: whatever was chosen, else the system default
/// — but never a virtual cable, which is an input to something else and would
/// send the room somewhere nobody can hear it. That the default output *is* a
/// cable is the normal state of a machine using one, so this cannot simply
/// take what Windows says.
function joinDevice() {
  if (S.roomForm.device) return S.roomForm.device;
  const real = S.devices.filter((d) => !d.is_cable);
  const pick = real.find((d) => d.is_default) || real[0] || S.devices[0];
  return pick ? pick.name : "";
}

/// What the box currently looks like it contains. Said in words, because the
/// difference between a room down the hall and one across the internet is the
/// difference between working instantly and waiting fifteen seconds.
function inviteHint(text) {
  const t = (text || "").trim();
  if (!t) {
    return S.roomForm.address
      ? `Paste the key for the room at ${S.roomForm.address}, or a whole invite.`
      : "Paste the invite the host sent you, or pick a room from the list above.";
  }
  const at = t.lastIndexOf("@");
  if (at > 0) {
    const where = t.slice(at + 1).trim();
    return where
      ? `A room reached through ${where}.`
      : "That invite ends with an @ and nothing after it.";
  }
  if (S.roomForm.address) return `The key for the room at ${S.roomForm.address}.`;
  return "A room key on its own. It says who may join, not where the room is — " +
    "pick a room above, or paste the whole invite.";
}

async function joinFromInvite() {
  if (S.roomBusy) return;
  const invite = (S.roomForm.invite || "").trim();
  if (!invite) return say("Paste the invite the host sent you.");

  // A room reached through a rendezvous can take fifteen seconds, and the call
  // blocks the whole way: there is nothing on the backend to poll until it
  // returns, so this side narrates.
  if (invite.includes("@")) {
    S.roomBusy = "Reaching the room — registering, punching through, falling " +
      "back to the relay if it must…";
    render();
  }
  try {
    await invoke("join_room_invite", {
      invite,
      picked: S.roomForm.address || "",
      name: S.roomForm.myName,
      device: joinDevice(),
    });
    say("Joined.", true);
  } catch (e) {
    say(String(e), false);
  }
  S.roomBusy = null;
  await refreshRooms();
  render();
}

/// The states a listener can be in, which the backend already names.
const LISTEN_STATE = {
  playing: "Playing",
  connecting: "Connecting",
  reconnecting: "Sound dropped — reconnecting",
  stopped: "Stopped",
};

const listenState = (word) => LISTEN_STATE[word] || word;

function listeningBody(l) {
  const body = h("div", "panel-body");

  const head = h("div", "room-head");
  const what = h("div");
  what.append(h("div", "room-name", l.room || "Room"));
  const where = h("div", "empty", `Playing on ${l.device}`);
  where.title =
    `from ${l.host} · ${l.sample_rate} Hz · ${l.buffered_ms} ms buffered · ` +
    `${l.lost} lost · ${l.late} late · ${l.underruns} dropouts · ` +
    `${l.reconnects} reconnects` +
    (l.rate_converted ? " · rate converted" : "");
  what.append(where);
  head.append(what);
  head.append(h("div", "grow"));
  body.append(head);

  // The backend fills this in only when something has gone wrong, so it is
  // never noise.
  if (l.detail) body.append(h("div", "empty", l.detail));

  // Volume here is local: it changes what this machine plays, not what the
  // host sends, so it cannot disturb anybody else in the room.
  const vol = h("div", "row-wrap");
  vol.style.marginTop = "14px";
  const sw = h("button", `switch${l.muted ? "" : " on"}`);
  sw.title = l.muted ? "Play this room here" : "Silence this room here";
  sw.addEventListener("click", async () => {
    await invoke("set_room_volume", { gain: null, muted: !l.muted });
    await refreshRooms();
    render();
  });
  vol.append(sw);
  vol.append(h("span", null, l.muted ? "Muted here" : "Playing here"));
  vol.append(h("div", "grow"));
  vol.append(stepper({
    value: Math.round(l.gain * 100),
    min: 0,
    max: 200,
    step: 5,
    format: (v) => `${v}%`,
    title: "Volume on this machine only",
    onChange: async (pct) => {
      await invoke("set_room_volume", { gain: pct / 100, muted: null });
    },
  }));
  body.append(vol);

  // The figures live behind the same `?` as the explanation, and are polled
  // live only while it is open.
  if (S.roomHints.has("listen")) {
    body.append(h("div", "hint", ROOM_HINTS.listen));
    const m = h("div", "metrics");
    for (const [ic, k, val, tone] of [
      ["gauge", "Buffered", `${l.buffered_ms} ms`, "blue"],
      ["drop", "Lost", String(l.lost), "amber"],
      ["activity", "Late", String(l.late), "purple"],
      ["health", "Dropouts", String(l.underruns), "green"],
      ["refresh", "Reconnects", String(l.reconnects), "blue"],
    ]) {
      const cell = h("div", "metric");
      const i = icon(ic, 17, "ico");
      i.style.color = `var(--${tone}-bright)`;
      cell.append(i);
      const t = h("div");
      t.append(h("div", "k", k));
      t.append(h("div", "v", val));
      cell.append(t);
      m.append(cell);
    }
    body.append(m);
  }
  return body;
}

/* --------------------------------------------------------------- helpers -- */

async function refreshRooms(force) {
  if (!force && S.view !== "rooms") return;
  try {
    S.rooms = await invoke("rooms_state");
  } catch (e) {
    S.rooms = { can_host: false, hosting: null, listening: null, discovered: [], discovery_error: String(e) };
  }
}

/// What the rooms page actually shows, which is much less than the backend
/// sends.
///
/// Buffer depths, packet counts and a microphone level move every poll, and
/// putting them in the render signature redrew the page — restarting every
/// animation on it — once a second for figures nobody had asked to see. They
/// are live again the moment somebody opens a `?`, which is the only place
/// they are printed.
function roomsSignature() {
  const r = S.rooms;
  if (S.roomHints.size) return r;
  const host = r.hosting;
  const listen = r.listening;
  return [
    r.can_host,
    r.discovery_error,
    r.discovered.map((d) => [d.room, d.address, d.receivers]),
    (r.microphones || []).map((m) => [m.name, m.is_default]),
    host && [
      host.room, host.invite, host.key, host.remote,
      host.mic && host.mic.device,
      host.receivers.map((x) => [x.id, x.name, x.health]),
    ],
    listen && [
      listen.room, listen.state, listen.detail, listen.device,
      listen.muted, listen.gain, listen.remote,
    ],
  ];
}

/* ---------------------------------------------------------------- render */

const VIEWS = {
  dashboard: viewDashboard,
  audio: viewAudio,
  equalizer: viewEqualizer,
  // British and American spellings both reach the page, because both are
  // typed and neither is wrong.
  equaliser: viewEqualizer,
  eq: viewEqualizer,
  // Kept so older links (quick actions, the dashboard's routing panel) still
  // land somewhere sensible now the three pages are one.
  outputs: viewAudio,
  mixer: viewAudio,
  device: viewAudio,
  apps: viewApps,
  keyboard: viewKeyboard,
  // Mapper, Macros, Layers and Tap & Hold are one page now; old links still
  // land on it rather than falling through to the dashboard.
  mapper: viewKeyboard,
  macros: viewKeyboard,
  layers: viewKeyboard,
  taphold: viewKeyboard,
  settings: viewSettings,
  setup: viewSetup,
  uninstall: viewUninstall,
  cursors: viewCursors,
  about: viewAbout,
};

function render() {
  renderNav();

  const view = document.getElementById("view");
  // The entrance animation belongs to arriving at a page, not to every
  // refresh of the one you are already looking at.
  view.classList.toggle("entering", view.dataset.shown !== S.view);
  view.dataset.shown = S.view;
  view.innerHTML = "";
  if (S.message) {
    view.append(h("div", `msg${S.messageOk ? " ok" : ""}`, S.message));
  }
  // A page that throws leaves an empty panel and no clue, which is how a
  // blank Network Rooms page cost an evening. Whatever went wrong is said
  // here, in front of somebody, rather than only in a console nobody opened.
  try {
    view.append((VIEWS[S.view] || viewDashboard)());
  } catch (e) {
    const what = e && e.stack ? e.stack : String(e);
    view.append(h("div", "msg", `This page could not be drawn: ${what}`));
    console.error("view failed", e);
  }
  paintIcons(view);
  paintCursorArt(view);
  fitBoards();
  renderOverlay();
  if (S.view === "equalizer") drawEqCurve();

  // chrome that reflects state
  const running = S.audio.running || S.keysStatus.running;
  document.getElementById("health-dot").className = `dot ${running ? "green" : "grey"}`;
  document.getElementById("health-label").textContent = running ? "Running" : "Idle";
  document.getElementById("health-sub").textContent = running
    ? "All systems operational"
    : "No engines active";
  const modeDot = document.getElementById("mode-dot");
  const modeLabel = document.getElementById("mode-label");
  const modeNote = document.getElementById("mode-note");
  if (modeDot) {
    modeDot.className = `dot ${running ? "green" : "grey"}`;
    modeLabel.textContent = running ? "Live" : "Idle";
    modeNote.textContent = running
      ? "Closing the window keeps it running."
      : "No engines are running right now.";
  }

  document.getElementById("sb-version").textContent =
    `${MAKER.app} v${S.stats.version || "?"} · ${MAKER.company}`;

  // The status bar carries the news too, because the sidebar dot is only news
  // to somebody already looking at the sidebar.
  const upd = document.getElementById("sb-updates");
  upd.textContent = "";
  upd.append(icon("cloud", 15));
  upd.append(h("span", null,
    S.updateBusy
      ? "Checking…"
      : S.update?.newer
        ? `Update to v${S.update.latest.version}`
        : "Check for Updates"));
  upd.classList.toggle("has-news", Boolean(S.update?.newer));
  paintIcons(upd);

  document.getElementById("sw-startup").className =
    `switch${S.settings.start_with_windows ? " on" : ""}`;
  document.getElementById("sw-tray").className =
    `switch${S.settings.start_hidden ? " on" : ""}`;

  // Whatever we just drew is now what the state says; the poll compares
  // against this to decide whether there is anything to redraw at all.
  lastSignature = stateSignature();
}

/* ------------------------------------------------------------------ boot */

function wireChrome() {
  window.addEventListener("resize", fitBoards);
  document.getElementById("btn-min").addEventListener("click", () => invoke("win_minimize"));
  document.getElementById("btn-max").addEventListener("click", () => invoke("win_toggle_maximize"));
  // A hide that fails must say so: silently ignoring the rejection is how a
  // button that does nothing looks like a window that will not close.
  document.getElementById("btn-close").addEventListener("click", () =>
    invoke("win_hide").catch((e) => say(`Could not hide the window: ${e}`)));
  const themeBtn = document.getElementById("btn-theme");
  themeBtn.title = "Next theme";
  themeBtn.addEventListener("click", cycleTheme);
  // Hiding to the tray is the only real mode change available from here: if
  // you can read this, the window is already in front.
  document.getElementById("seg-tray").addEventListener("click", () =>
    invoke("win_hide").catch((e) => say(`Could not hide the window: ${e}`)));
  // Both update buttons run the same real check and then show the page that
  // has the answer on it, rather than each inventing a reply of its own.
  document.getElementById("sb-updates").addEventListener("click", () => {
    S.view = "about";
    // A check has already found something: this button is offering to install
    // it, so pressing it should install it rather than ask GitHub the same
    // question again and make somebody find the button a second time.
    if (S.update?.newer && S.update.latest?.download) {
      render();
      installUpdate();
      return;
    }
    checkUpdates();
  });
  document.getElementById("sw-startup").addEventListener("click", () =>
    saveSettings("start_with_windows", !S.settings.start_with_windows));
  document.getElementById("sw-tray").addEventListener("click", () =>
    saveSettings("start_hidden", !S.settings.start_hidden));
  for (const b of document.querySelectorAll("[data-link]")) {
    b.addEventListener("click", () => {
      const what = b.dataset.link;
      if (what === "updates") {
        S.view = "about";
        checkUpdates();
        return;
      }
      openLink(what);
    });
  }
  paintIcons(document);
}

/// Start the timers that keep the interface current. Only ever runs while the
/// window is actually on screen.
function startTicking() {
  clearInterval(meterTimer);
  meterTimer = setInterval(() => {
    tickMeters();
    tickKeys();
  }, 150);

  clearInterval(pollTimer);
  pollTimer = setInterval(async () => {
    // A re-render replaces the DOM, which would close an open menu or steal
    // focus mid-edit. Wait until the user is done.
    const tag = document.activeElement?.tagName;
    if (ddOpen || stepperHeld || tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;
    await refresh(false);
    // Numbers that tick over are written straight into their elements. A full
    // redraw only happens when something else actually changed.
    tickLive();
    if (stateSignature() !== lastSignature) render();
  }, 1000);
}

function stopTicking() {
  clearInterval(meterTimer);
  clearInterval(pollTimer);
  meterTimer = pollTimer = null;
}

/// Follow the window in and out of the tray.
///
/// A hidden window still runs its page: without this the interface kept
/// polling the backend and redrawing for something nobody could see.
/// Nothing is lost by stopping — the audio and the keyboard hook live in the
/// backend, and everything on screen is rebuilt from scratch on the way back.
let windowVisible = true;

async function setWindowVisible(visible) {
  // Hides and shows are announced, but focus changes are announced too and
  // arrive far more often; only a real transition is worth acting on.
  if (visible === windowVisible) return;
  windowVisible = visible;

  if (!visible) {
    stopTicking();
    startWatchdog();
    return;
  }
  clearInterval(watchdogTimer);
  watchdogTimer = null;
  startTicking();
  await refresh();
  render();
}

/// While the interface is asleep, check every couple of seconds that it still
/// should be.
///
/// The event is the fast path; this is the safety net. A window can come back
/// by a route that never reaches us — the task bar, another program, a missed
/// event — and an interface that stayed frozen in front of somebody would be a
/// far worse bug than the idling all of this exists to avoid. One tiny call
/// every two seconds is a cheap price for never being able to get stuck.
function startWatchdog() {
  clearInterval(watchdogTimer);
  watchdogTimer = setInterval(async () => {
    const visible = await invoke("win_visible").catch(() => true);
    if (visible) setWindowVisible(true);
  }, 2000);
}

async function boot() {
  wireChrome();
  S.keyNames = await invoke("keys_available").catch(() => []);
  await refresh();

  // A settings file that has never recorded an answer means a first run — the
  // flag is absent from older files too, so an existing user sees it once.
  if (!S.settings.onboarded) {
    S.onboard = 0;
    refreshSetup().then(render);
  }
  // Whatever an earlier check found this session, so opening About does not
  // mean asking GitHub again — and so the sidebar can carry the news.
  S.update = await invoke("last_update_check").catch(() => null);

  render();
  startTicking();

  // The launch check is deliberately silent and deliberately last: it is one
  // request, it must not delay the window, and a machine with no network on it
  // has nothing to be told.
  if (S.settings.check_updates && !S.update) {
    checkUpdates(true).catch(() => {});
  }

  // First launch since an update: the dashboard offers "what changed" once.
  invoke("updated_from").then((v) => {
    if (v) { S.updatedFrom = `v${v}`; render(); }
  }).catch(() => {});

  const ev = window.__TAURI__ && window.__TAURI__.event;
  if (ev) {
    await ev.listen("window-visible", (e) => setWindowVisible(!!e.payload));
    // The floating panel is a window of its own with nothing to navigate;
    // when it sends somebody back here it says which page they were after.
    await ev.listen("show-view", (e) => {
      const view = String(e.payload || "");
      if (!VIEWS[view]) return;
      S.view = view;
      render();
    });
    // Installing the driver is minutes of work in the backend; this is how it
    // says which minute it is on.
    await ev.listen("cable-stage", (e) => {
      S.cableStage = e.payload;
      render();
    });
    // Downloading an installer is tens of seconds on a slow line, and a
    // button that says nothing for that long reads as a button that failed.
    await ev.listen("update-stage", (e) => {
      S.installStage = String(e.payload || "") || null;
      render();
    });
    // The backend checks on a timer for the copy that lives in the tray;
    // when it finds one and this window happens to be open, the sidebar dot
    // and status bar should not wait for the next manual check to agree.
    await ev.listen("update-found", (e) => {
      if (e.payload && typeof e.payload === "object") {
        S.update = e.payload;
        render();
      }
    });
  }
}

boot();
