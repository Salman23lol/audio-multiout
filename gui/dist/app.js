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
  // UI-only
  view: "dashboard",
  profileIndex: 0,
  selectedKey: "F5",
  selectedDevices: new Set(),
  latency: 80,
  message: null,
  messageOk: false,
  busy: new Set(),
};

let saveTimer = null;
let pollTimer = null;
let meterTimer = null;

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

function btn(cls, label, onClick, iconName, iconSize = 15) {
  const b = h("button", cls);
  if (iconName) b.append(icon(iconName, iconSize));
  if (label) b.append(h("span", null, label));
  if (onClick) b.addEventListener("click", onClick);
  return b;
}

function say(text, ok = false) {
  S.message = text || null;
  S.messageOk = ok;
  render();
}

/* --------------------------------------------------------------- backend */

async function refresh() {
  const [devices, audio, keys, keysStatus, stats, log, settings] = await Promise.all([
    invoke("list_devices").catch(() => S.devices),
    invoke("status").catch(() => S.audio),
    invoke("keys_config").catch(() => S.keys),
    invoke("keys_status").catch(() => S.keysStatus),
    invoke("app_stats").catch(() => S.stats),
    invoke("activity_log").catch(() => S.log),
    invoke("get_settings").catch(() => S.settings),
  ]);
  S.devices = devices;
  S.audio = audio;
  S.keys = keys;
  S.keysStatus = keysStatus;
  S.stats = stats;
  S.log = log;
  S.settings = settings;
  if (settings.latency_ms) S.latency = settings.latency_ms;

  // Adopt whatever the engine is actually feeding.
  if (audio.running) S.selectedDevices = new Set(audio.levels.map((l) => l.name));
}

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

const NAV = [
  { id: "dashboard", label: "Dashboard", icon: "home" },
  { id: "audio", label: "Audio", icon: "speaker" },
  { group: "KEYBOARD" },
  { id: "mapper", label: "Mapper", icon: "keyboard" },
  { id: "macros", label: "Macros", icon: "macro" },
  { id: "layers", label: "Layers", icon: "layers" },
  { id: "taphold", label: "Tap & Hold", icon: "taphold" },
  { sep: true },
  { id: "profiles", label: "Profiles", icon: "profiles" },
  { id: "activity", label: "Activity Log", icon: "log" },
  { sep: true },
  { id: "settings", label: "Settings", icon: "gear" },
  { id: "about", label: "About", icon: "info" },
];

function renderNav() {
  const nav = document.getElementById("nav");
  nav.innerHTML = "";
  for (const item of NAV) {
    if (item.group) {
      nav.append(h("div", "nav-group", item.group));
    } else if (item.sep) {
      nav.append(h("div", "nav-sep"));
    } else {
      const b = h("button", `nav-item${S.view === item.id ? " active" : ""}`);
      b.append(icon(item.icon, 17), h("span", null, item.label));
      b.addEventListener("click", () => {
        S.view = item.id;
        S.message = null;
        render();
      });
      nav.append(b);
    }
  }
  paintIcons(nav);
}

/* --------------------------------------------------------------- panels */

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

// A tenkeyless board, laid out in keyboard units so rows line up the way a
// real keyboard does: the main block is 15u wide, the nav column 3u.
//
// Each key is [label, keyName, width, shiftedLegend]. keyName === null means
// the key exists physically but cannot be mapped (Fn never reaches Windows).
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
    ["Caps Lock", "CapsLock", 1.75], ["A", "A", 1], ["S", "S", 1],
    ["D", "D", 1], ["F", "F", 1], ["G", "G", 1], ["H", "H", 1], ["J", "J", 1],
    ["K", "K", 1], ["L", "L", 1], [";", "Semicolon", 1, ":"],
    ["'", "Quote", 1, '"'], ["Enter", "Enter", 2.25],
  ],

  bottom: [
    ["Left Shift", "LeftShift", 2.25], ["Z", "Z", 1], ["X", "X", 1],
    ["C", "C", 1], ["V", "V", 1], ["B", "B", 1], ["N", "N", 1], ["M", "M", 1],
    [",", "Comma", 1, "<"], [".", "Period", 1, ">"], ["/", "Slash", 1, "?"],
    ["Right Shift", "RightShift", 2.75],
  ],

  mods: [
    ["Left Ctrl", "LeftCtrl", 1.25], ["Left Win", "LeftWin", 1.25],
    ["Left Alt", "LeftAlt", 1.25], ["Space", "Space", 6.25],
    ["Right Alt", "RightAlt", 1.25], ["Fn", null, 1.25],
    ["▤", "Menu", 1.25], ["Right Ctrl", "RightCtrl", 1.25],
  ],
};

/// Every key that has a mapping anywhere in the edited profile, so the board
/// can show at a glance what is configured.
function mappedKeys() {
  const set = new Set();
  const p = editedProfile();
  if (!p) return set;
  for (const r of p.remaps) set.add(r.from);
  for (const l of p.layers) {
    set.add(l.trigger);
    for (const r of l.remaps) set.add(r.from);
  }
  return set;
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
  if (mapped.has(keyName)) k.classList.add("mapped");
  if (keyName === S.selectedKey) k.classList.add("selected");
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

function keyboardBoard() {
  const mapped = mappedKeys();
  const kb = h("div", "kb");

  kb.append(kbRow(U.fnRow, U.fnNav, mapped));
  kb.append(kbRow([U.numbers], U.numbersNav, mapped));
  kb.append(kbRow([U.top], U.topNav, mapped));
  kb.append(kbRow([U.home], [null, null, null], mapped));
  kb.append(kbRow([U.bottom], [null, ["↑", "Up", 1], null], mapped));
  kb.append(kbRow([U.mods], [["←", "Left", 1], ["↓", "Down", 1], ["→", "Right", 1]], mapped));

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
    const scale = Math.min(1, avail / KB_DESIGN_WIDTH);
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
    ["cpu", "CPU Usage", `${S.stats.cpu_percent.toFixed(1)}%`, "blue"],
    ["gauge", "Latency", `${S.audio.latency_ms ?? S.latency}.0 ms`, "purple"],
    ["drop", "Dropouts", String(S.audio.dropped), "amber"],
    ["resample", "Resamplers", String(S.audio.levels.filter((l) => l.rate_converted).length), "blue"],
    ["health", "Buffer Health", health, "green"],
  ];
  for (const [ic, k, val, tone] of items) {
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
      S.view = "mapper";
      render();
    }),
    btn("icon-btn", null, () => {
      S.view = "mapper";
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
    ["clock", "Uptime", S.stats.uptime, null],
    ["memory", "Memory Usage", `${S.stats.memory_mb.toFixed(1)} MB`, null],
    ["windows", "Windows Startup", S.settings.start_with_windows ? "Enabled" : "Disabled", S.settings.start_with_windows],
  ];
  for (const [ic, k, v, good] of rows) {
    const r = h("div", "status-row");
    r.append(icon(ic, 15, "ico"));
    r.append(h("div", "k", k));
    r.append(h("div", `v ${good === true ? "good" : good === false ? "dim" : "dim"}`, v));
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
    ["key", "Map Key", () => (S.view = "mapper")],
    ["macro", "Create Macro", () => (S.view = "macros")],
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
// Outputs, mixer and engine settings used to be three pages, which meant
// ticking a device on one screen and walking to another to see whether it was
// actually producing sound. They are one job, so they are one page: the level
// meter now lives on the device row it belongs to.

/// Meter elements by device name, so the fast tick can update levels without
/// re-rendering the page and stealing focus from the controls.
let meterRefs = new Map();

function viewAudio() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Audio", "Route one device's audio to as many outputs as you like"));

  v.append(flowStrip());

  const grid = h("div", "audio-grid");
  grid.append(sourcePanel());
  grid.append(outputsPanel());
  v.append(grid);

  v.append(eqPanel());
  v.append(healthPanel());
  return v;
}

// Centre frequencies, matching multiout_engine::dsp::BANDS_HZ.
const EQ_BANDS = [31.25, 62.5, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
const EQ_MAX_DB = 12;

const EQ_PRESETS = {
  Flat:      [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
  Bass:      [7, 6, 4, 2, 0, 0, 0, 0, 0, 0],
  Vocal:     [-3, -2, 0, 2, 4, 4, 3, 1, 0, 0],
  Treble:    [0, 0, 0, 0, 0, 1, 3, 5, 6, 6],
  "V-shape": [6, 5, 2, 0, -2, -2, 0, 3, 5, 6],
  Podcast:   [-6, -4, 0, 3, 4, 3, 2, 0, -1, -2],
};

function eqLabel(hz) {
  return hz >= 1000 ? `${hz / 1000}k` : String(Math.round(hz));
}

/// Send the whole curve. The backend applies it to a running engine straight
/// away, so dragging a slider is audible immediately.
function saveEq() {
  clearTimeout(saveTimer);
  saveTimer = setTimeout(async () => {
    try {
      await invoke("set_eq", { eq: S.settings.eq });
      S.message = null;
    } catch (e) {
      S.message = String(e);
    }
  }, 120);
}

// The five voicing effects, dialled 0..10 like the sliders people already
// know from FxSound.
const EQ_EFFECTS = [
  ["clarity", "Clarity", "Lifts presence so detail cuts through."],
  ["ambience", "Ambience", "A small room around the sound."],
  ["surround", "Surround Sound", "Widens the stereo image."],
  ["dynamic_boost", "Dynamic Boost", "Brings quiet passages up toward the loud."],
  ["bass_boost", "Bass Boost", "A shelf under the low end."],
];

function ensureEq() {
  if (!S.settings.eq) {
    S.settings.eq = { enabled: false, preamp_db: 0, gains_db: EQ_BANDS.map(() => 0) };
  }
  for (const [key] of EQ_EFFECTS) {
    if (typeof S.settings.eq[key] !== "number") S.settings.eq[key] = 0;
  }
  if (!Array.isArray(S.settings.eq.gains_db) || S.settings.eq.gains_db.length !== EQ_BANDS.length) {
    S.settings.eq.gains_db = EQ_BANDS.map(() => 0);
  }
  return S.settings.eq;
}

function eqPanel() {
  const eq = ensureEq();
  const body = h("div", "panel-body");

  const head = h("div", "eq-top");
  const sw = h("button", `switch${eq.enabled ? " on" : ""}`);
  sw.addEventListener("click", () => {
    eq.enabled = !eq.enabled;
    saveEq();
    render();
  });
  head.append(sw);
  const lbl = h("div");
  lbl.append(h("div", null, "Equaliser"));
  lbl.append(h("div", "hint", "Applied to everything captured, before it reaches any output."));
  head.append(lbl);

  const presets = h("div", "eq-presets");
  for (const [name, gains] of Object.entries(EQ_PRESETS)) {
    const active = gains.every((g, i) => Math.abs((eq.gains_db[i] ?? 0) - g) < 0.01);
    presets.append(
      btn(`chip${active ? " active" : ""}`, name, () => {
        eq.gains_db = [...gains];
        eq.enabled = true;
        saveEq();
        render();
      }),
    );
  }
  head.append(presets);
  body.append(head);

  // Effects on the left, bands on the right, the way a voicing panel reads.
  const stack = h("div", `eq-stack${eq.enabled ? "" : " off"}`);

  const fxCol = h("div", "eq-fx");
  for (const [key, label, why] of EQ_EFFECTS) {
    const row = h("div", "fx-row");
    const top = h("div", "fx-top");
    top.append(h("span", "fx-name", label));
    const num = h("span", "fx-num", String(Math.round(eq[key])));
    top.append(num);
    row.append(top);

    const r = document.createElement("input");
    r.type = "range";
    r.className = "fx-slider";
    r.min = "0";
    r.max = "10";
    r.step = "1";
    r.value = String(eq[key]);
    r.disabled = !eq.enabled;
    r.title = why;
    // Live, without a re-render: a re-render would drop the slider mid-drag.
    r.addEventListener("input", () => {
      eq[key] = Number(r.value);
      num.textContent = String(eq[key]);
      saveEq();
    });
    row.append(r);
    fxCol.append(row);
  }
  stack.append(fxCol);

  const sliders = h("div", "eq-bands");
  EQ_BANDS.forEach((hz, i) => {
    const col = h("div", "eq-band");
    const readout = h("div", "eq-db", `${(eq.gains_db[i] ?? 0) > 0 ? "+" : ""}${(eq.gains_db[i] ?? 0).toFixed(0)}`);
    const r = document.createElement("input");
    r.type = "range";
    r.className = "eq-slider";
    r.min = String(-EQ_MAX_DB);
    r.max = String(EQ_MAX_DB);
    r.step = "1";
    r.value = String(eq.gains_db[i] ?? 0);
    r.disabled = !eq.enabled;
    // Update the number and the audio live, but do not re-render: that would
    // drop the slider mid-drag.
    r.addEventListener("input", () => {
      eq.gains_db[i] = Number(r.value);
      readout.textContent = `${eq.gains_db[i] > 0 ? "+" : ""}${eq.gains_db[i]}`;
      saveEq();
    });
    col.append(readout, r, h("div", "eq-hz", eqLabel(hz)));
    sliders.append(col);
  });
  stack.append(sliders);
  body.append(stack);

  const foot = h("div", "eq-foot");
  const pre = h("div", "field");
  pre.append(h("label", null, `Preamp ${eq.preamp_db > 0 ? "+" : ""}${eq.preamp_db.toFixed(0)} dB`));
  const pr = document.createElement("input");
  pr.type = "range";
  pr.min = String(-EQ_MAX_DB);
  pr.max = String(EQ_MAX_DB);
  pr.step = "1";
  pr.value = String(eq.preamp_db);
  pr.disabled = !eq.enabled;
  pr.addEventListener("input", () => {
    eq.preamp_db = Number(pr.value);
    const l = pre.querySelector("label");
    if (l) l.textContent = `Preamp ${eq.preamp_db > 0 ? "+" : ""}${eq.preamp_db} dB`;
    saveEq();
  });
  pre.append(pr);
  foot.append(pre);
  foot.append(btn("btn sm", "Reset", () => {
    eq.gains_db = EQ_BANDS.map(() => 0);
    eq.preamp_db = 0;
    saveEq();
    render();
  }, "restart", 13));
  body.append(foot);

  return panel("EQUALISER & EFFECTS", "sliders", [], body);
}

/// A one-line answer to "where is the audio coming from, and where is it
/// going?" — the question the outputs list alone does not answer, because the
/// source keeps playing to its own device whatever is ticked here.
function flowStrip() {
  const running = S.audio.running;
  const names = S.audio.levels.map((l) => l.name);

  const wrap = h("div", "flow");

  const from = h("div", "flow-node");
  from.append(icon("activity", 16, "flow-ico"));
  const fromText = h("div");
  fromText.append(h("div", "flow-label", "Capturing from"));
  fromText.append(h("div", "flow-name", currentSourceName() || "—"));
  from.append(fromText);
  // Live input level, so "no sound" and "nothing being sent here" are
  // distinguishable at a glance.
  const sig = h("div", "flow-sig");
  const sigBar = h("div", "bar");
  const sigFill = h("span");
  sigBar.append(sigFill);
  const sigText = h("span", "db", running ? "—" : "stopped");
  sig.append(sigBar, sigText);
  fromText.append(sig);
  sourceMeter = running ? { fill: sigFill, db: sigText } : null;
  wrap.append(from);

  const arrow = h("div", "flow-arrow");
  arrow.append(icon("arrowRight", 18));
  wrap.append(arrow);

  const to = h("div", "flow-node");
  to.append(icon("speaker", 16, "flow-ico"));
  const toText = h("div");
  toText.append(
    h("div", "flow-label", `Sending to ${names.length} device${names.length === 1 ? "" : "s"}`),
  );
  toText.append(h("div", "flow-name", names.length ? names.join(" · ") : "nothing ticked"));
  to.append(toText);
  wrap.append(to);

  const note = h("div", "flow-note");
  note.append(
    h("span", null,
      "The captured device keeps playing to its own speakers or headphones as " +
      "well. Outputs above are extra copies, not a replacement — to silence the " +
      "original, send the app or Windows to a device you do not listen to."),
  );

  const box = h("div", "flow-wrap");
  box.append(wrap, note);
  return box;
}

/// Live source level, refreshed by the same fast tick as the output meters.
let sourceMeter = null;

function currentSourceName() {
  return (
    S.sourceName ||
    S.audio.source_name ||
    S.devices.find((d) => d.is_default)?.name ||
    ""
  );
}

function sourcePanel() {
  const body = h("div", "panel-body");
  const running = S.audio.running;

  // --- source picker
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
        // Picking the source as its own target would double it.
        S.selectedDevices.delete(v);
        render();
      },
      { disabled: running, wide: true },
    ),
  );
  body.append(f);

  const state = h("div", "capturing");
  state.style.marginTop = "10px";
  state.append(
    h("span", `dot ${running ? "green" : "grey"}`),
    h("span", null, running ? "Capturing" : "Idle"),
  );
  if (!running) state.style.color = "var(--text-faint)";
  body.append(state);

  // --- engine facts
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

  // --- buffer
  const sub = h("div", "sub-head");
  sub.append(h("span", null, "Buffer"));
  sub.append(h("span", "buf-value", `${S.latency} ms`));
  body.append(sub);

  const range = document.createElement("input");
  range.type = "range";
  range.min = "20";
  range.max = "300";
  range.step = "10";
  range.value = String(S.latency);
  range.className = "buf-range";
  range.disabled = running;
  range.addEventListener("input", () => {
    S.latency = Number(range.value);
    const out = body.querySelector(".buf-value");
    if (out) out.textContent = `${S.latency} ms`;
  });
  body.append(range);
  body.append(
    h("div", "hint",
      running
        ? "Stop routing to change the buffer."
        : "Lower is tighter sync between devices; higher is safer against dropouts."),
  );

  // --- transport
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

  return panel("SOURCE", "activity", [], body);
}

function outputsPanel() {
  const body = h("div", "panel-body");
  meterRefs = new Map();

  const src = currentSourceName();
  const targets = S.devices.filter((d) => d.name !== src);

  if (!targets.length) {
    body.append(h("div", "empty", "No other output devices are available."));
  }

  for (const d of S.devices) {
    const isSource = d.name === src;
    const on = S.selectedDevices.has(d.name);
    const lvl = S.audio.levels.find((l) => l.name === d.name);

    const row = h("label", `out-row${on ? " on" : ""}${isSource ? " is-source" : ""}`);

    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = on;
    box.disabled = isSource || S.busy.has(d.name);
    box.addEventListener("change", () => toggleTarget(d.name, box.checked));
    row.append(box);

    const ic = h("div", "out-ico");
    ic.append(icon(isSource ? "activity" : deviceIcon(d.name), 15));
    row.append(ic);

    const bodyCol = h("div", "out-body");
    const top = h("div", "out-top");
    top.append(h("span", "out-name", d.name));
    if (isSource) top.append(h("span", "tag", "source"));
    else if (lvl?.rate_converted) top.append(h("span", "tag", "converted"));
    bodyCol.append(top);
    bodyCol.append(h("div", "out-sub", lvl?.detail || d.detail));

    // The meter lives on the row, so ticking a device and confirming it makes
    // sound is one glance instead of two pages.
    const meter = h("div", "out-meter");
    const bar = h("div", "bar");
    const fill = h("span");
    bar.append(fill);
    const db = h("span", "db", "—");
    meter.append(bar, db);
    bodyCol.append(meter);

    if (lvl) meterRefs.set(d.name, { fill, db });
    else {
      meter.classList.add("idle");
      db.textContent = isSource ? "" : on ? "waiting" : "off";
    }

    row.append(bodyCol);
    body.append(row);
  }

  const count = `${S.selectedDevices.size} of ${targets.length}`;
  return panel("OUTPUTS", "speaker", [h("span", "count", count)], body);
}

function healthPanel() {
  const rebuf = S.audio.levels.reduce((a, l) => a + l.underruns, 0);
  const p = panel("HEALTH", null, [], null);
  const m = h("div", "metrics");
  const items = [
    ["resample", "Engine", S.audio.running ? "Running" : "Stopped", "green"],
    ["gauge", "Latency", `${S.audio.latency_ms ?? S.latency} ms`, "purple"],
    ["drop", "Dropouts", String(S.audio.dropped), "amber"],
    ["activity", "Source gaps", String(S.audio.gaps), "blue"],
    ["resample", "Rebuffers", String(rebuf), "blue"],
    ["health", "Buffer", rebuf === 0 ? "Good" : "Rebuffering", "green"],
  ];
  for (const [ic, k, val, tone] of items) {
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
  p.append(m);
  p.style.marginTop = "16px";
  return p;
}

/// Update just the level bars. Runs far more often than a full render, and
/// touches nothing the user might be interacting with.
async function tickMeters() {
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

function remapRow(remap, onAction, onDelete) {
  const wrap = h("div", "rule-group");

  const row = h("div", "rule");
  row.append(keySelect(remap.from, (v) => {
    remap.from = v;
    scheduleKeysSave();
    render();
  }));
  row.append(h("span", "arrow", "→"));
  row.append(actionEditor(remap.to, onAction));
  if (!remap.on_double) {
    row.append(btn("btn sm", "Add double tap", () => {
      remap.on_double = { kind: "key", key: S.keyNames[0], ctrl: false, shift: false, alt: false, win: false };
      scheduleKeysSave();
      render();
    }, "plus", 13));
  }
  row.append(btn("btn sm", "Remove", onDelete));
  wrap.append(row);

  // Second line only when a double-tap action exists, so simple remaps stay
  // simple. Its presence is what delays the single tap.
  if (remap.on_double) {
    const dbl = h("div", "rule double");
    dbl.append(h("span", "dbl-tag", "double tap"));
    dbl.append(h("span", "arrow", "→"));
    dbl.append(actionEditor(remap.on_double, (a) => {
      remap.on_double = a;
      scheduleKeysSave();
      render();
    }));
    dbl.append(btn("btn sm", "Remove", () => {
      remap.on_double = null;
      scheduleKeysSave();
      render();
    }));
    wrap.append(dbl);
  }
  return wrap;
}

function newRemap() {
  return {
    from: S.keyNames[0],
    to: { kind: "key", key: S.keyNames[0], ctrl: false, shift: false, alt: false, win: false },
    on_double: null,
    enabled: true,
  };
}

function viewMapper() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Mapper", "Remap keys, on the whole keyboard or inside a layer"));

  v.append(masterSwitch());

  const body = h("div", "panel-body");
  body.append(keyboardBoard());
  body.append(keyDetail());
  v.append(panel("KEYBOARD", "keyboard", [], body));

  const p = editedProfile();
  if (p) {
    const b2 = h("div", "panel-body");
    b2.append(profileChips());
    const sub = h("div", "sub-head");
    sub.append(h("span", null, "Remaps"));
    sub.append(btn("btn sm", "Add remap", () => {
      p.remaps.push(newRemap());
      scheduleKeysSave();
      render();
    }, "plus", 13));
    b2.append(sub);
    if (!p.remaps.length) b2.append(h("div", "empty", "No remaps in this profile."));
    p.remaps.forEach((r, i) => {
      b2.append(remapRow(r, (a) => {
        r.to = a;
        scheduleKeysSave();
        render();
      }, () => {
        p.remaps.splice(i, 1);
        scheduleKeysSave();
        render();
      }));
    });
    v.append(panel("REMAPS", "key", [], b2));
  }
  return v;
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

  if (S.keysStatus.running) {
    const s = h("div", "empty");
    const bits = [];
    if (S.keysStatus.profile) bits.push(`profile ${S.keysStatus.profile}`);
    if (S.keysStatus.foreground) bits.push(S.keysStatus.foreground);
    if (S.keysStatus.layers?.length) bits.push(`holding ${S.keysStatus.layers.join(" + ")}`);
    bits.push(`${S.keysStatus.remapped} of ${S.keysStatus.seen} keys remapped`);
    s.textContent = bits.join(" · ");
    body.append(s);
  }
  return panel("KEYBOARD MAPPER", "power", [], body);
}

function profileChips() {
  const chips = h("div", "chips");
  S.keys.profiles.forEach((p, i) => {
    const c = h("button", `chip${i === S.profileIndex ? " active" : ""}${p.enabled ? "" : " off"}`);
    c.textContent = p.apps.length ? p.name : `${p.name} (fallback)`;
    c.addEventListener("click", () => {
      S.profileIndex = i;
      render();
    });
    chips.append(c);
  });
  return chips;
}

function viewLayers() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Layers", "Hold a key and the whole keyboard changes"));
  const p = editedProfile();
  const body = h("div", "panel-body");
  body.append(profileChips());
  if (!p) {
    body.append(h("div", "empty", "No profile selected."));
    v.append(panel("LAYERS", "layers", [], body));
    return v;
  }

  if (!p.layers.length) {
    body.append(h("div", "empty", "No layers yet. A layer remaps keys only while its trigger is held."));
  }

  p.layers.forEach((layer, li) => {
    const box = h("div", "layer-box");
    const row = h("div", "row-wrap");

    const nameF = h("div", "field");
    nameF.append(h("label", null, "Layer name"));
    const ni = document.createElement("input");
    ni.type = "text";
    ni.value = layer.name;
    ni.addEventListener("input", () => {
      layer.name = ni.value;
      scheduleKeysSave();
    });
    nameF.append(ni);
    row.append(nameF);

    const trigF = h("div", "field");
    trigF.append(h("label", null, "Hold this key"));
    trigF.append(keySelect(layer.trigger, (val) => {
      layer.trigger = val;
      scheduleKeysSave();
      render();
    }));
    row.append(trigF);
    box.append(row);

    const opts = h("div", "row-wrap");
    opts.append(checkbox(layer.enabled, "Enabled", (val) => {
      layer.enabled = val;
      scheduleKeysSave();
      render();
    }));
    opts.append(checkbox(layer.tap_sends_original, "Tapping it sends", (val) => {
      layer.tap_sends_original = val;
      scheduleKeysSave();
      render();
    }));
    if (layer.tap_sends_original) {
      opts.append(keySelect(layer.tap_action?.key ?? layer.trigger, (val) => {
        layer.tap_action = { kind: "key", key: val, ctrl: false, shift: false, alt: false, win: false };
        scheduleKeysSave();
      }));
    }
    opts.append(btn("btn sm", "Delete layer", () => {
      p.layers.splice(li, 1);
      scheduleKeysSave();
      render();
    }));
    box.append(opts);

    const sub = h("div", "sub-head");
    sub.append(h("span", null, `Keys while ${layer.trigger} is held`));
    sub.append(btn("btn sm", "Add key", () => {
      layer.remaps.push(newRemap());
      scheduleKeysSave();
      render();
    }, "plus", 13));
    box.append(sub);

    if (!layer.remaps.length) box.append(h("div", "empty", "No keys mapped in this layer yet."));
    layer.remaps.forEach((r, i) => {
      box.append(remapRow(r, (a) => {
        r.to = a;
        scheduleKeysSave();
        render();
      }, () => {
        layer.remaps.splice(i, 1);
        scheduleKeysSave();
        render();
      }));
    });

    body.append(box);
  });

  v.append(panel("LAYERS", "layers", [
    btn("btn sm", "Add layer", () => {
      p.layers.push({
        name: `Layer ${p.layers.length + 1}`,
        trigger: "CapsLock",
        tap_sends_original: false,
        tap_action: null,
        remaps: [],
        enabled: true,
      });
      scheduleKeysSave();
      render();
    }, "plus", 13),
  ], body));
  return v;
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

function viewMacros() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Macros", "A single key that types a whole string"));
  const p = editedProfile();
  const body = h("div", "panel-body");
  body.append(profileChips());

  const macros = [];
  if (p) {
    p.remaps.forEach((r, i) => {
      if (r.to.kind === "text") macros.push({ r, owner: p.remaps, i, where: "Base" });
    });
    p.layers.forEach((l) =>
      l.remaps.forEach((r, i) => {
        if (r.to.kind === "text") macros.push({ r, owner: l.remaps, i, where: `Layer: ${l.name}` });
      }),
    );
  }

  if (!macros.length) {
    body.append(h("div", "empty", "No macros yet. Add one and set its action to “text”."));
  }
  for (const m of macros) {
    const row = h("div", "rule");
    row.append(h("span", "keycap", m.r.from));
    row.append(h("span", "arrow", "→"));
    const i = document.createElement("input");
    i.type = "text";
    i.value = m.r.to.text;
    i.style.flex = "1";
    i.addEventListener("input", () => {
      m.r.to.text = i.value;
      scheduleKeysSave();
    });
    row.append(i);
    row.append(h("span", "tag", m.where));
    row.append(btn("btn sm", "Remove", () => {
      m.owner.splice(m.i, 1);
      scheduleKeysSave();
      render();
    }));
    body.append(row);
  }

  v.append(panel("MACROS", "macro", [
    btn("btn sm", "New macro", () => {
      if (!p) return;
      p.remaps.push({ from: S.keyNames[0], to: { kind: "text", text: "" }, enabled: true });
      scheduleKeysSave();
      render();
    }, "plus", 13),
  ], body));
  return v;
}

function viewTapHold() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Tap & Hold", "Layer keys that do one thing held, another tapped"));
  const body = h("div", "panel-body");
  let any = false;
  for (const p of S.keys.profiles) {
    for (const l of p.layers) {
      if (!l.tap_sends_original) continue;
      any = true;
      const row = h("div", "rule");
      row.append(h("span", "keycap", l.trigger));
      row.append(h("span", null, `hold → layer “${l.name}”`));
      row.append(h("span", "arrow", "·"));
      row.append(h("span", null, `tap → ${describeAction(l.tap_action) || l.trigger}`));
      row.append(h("span", "tag", p.name));
      body.append(row);
    }
  }
  if (!any) {
    body.append(h("div", "empty",
      "Nothing configured. Open Layers, tick “Tapping it sends”, and a layer key " +
      "becomes two keys: one when held, one when tapped."));
  }
  v.append(panel("TAP & HOLD", "taphold", [], body));
  return v;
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

function viewSettings() {
  const v = document.createDocumentFragment();
  v.append(pageHead("Settings", "Startup and background behaviour"));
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
  return v;
}

function viewAbout() {
  const v = document.createDocumentFragment();
  v.append(pageHead("About", "audio-multiout"));
  const body = h("div", "panel-body");
  const spec = h("div", "spec-table");
  for (const [k, val] of [
    ["Version", S.stats.version],
    ["Audio engine", "WASAPI loopback capture, per-device ring buffers"],
    ["Keyboard engine", "WH_KEYBOARD_LL hook with layers and per-app profiles"],
    ["Uptime", S.stats.uptime],
    ["Memory", `${S.stats.memory_mb.toFixed(1)} MB`],
  ]) {
    const r = h("div", "spec-row");
    r.append(h("span", "k", k), h("span", "v", val));
    spec.append(r);
  }
  body.append(spec);
  v.append(panel("ABOUT", "info", [], body));
  return v;
}

/* --------------------------------------------------------------- actions */

async function startAudio() {
  const srcName = S.sourceName || S.audio.source_name ||
    S.devices.find((d) => d.is_default)?.name;
  const source = S.devices.find((d) => d.name === srcName);
  if (!source) return say("No source device selected.");
  const targets = [...S.selectedDevices]
    .map((n) => S.devices.find((d) => d.name === n))
    .filter((d) => d && d.index !== source.index)
    .map((d) => ({ index: d.index, gain: 1.0 }));
  if (!targets.length) return say("Tick at least one output device first.");

  try {
    S.routing = await invoke("start", {
      req: { source: source.index, targets, latency_ms: S.latency },
    });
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
    });
    S.message = null;
  } catch (e) {
    // Registering with Windows can fail; never leave a switch that lies.
    S.settings = await invoke("get_settings").catch(() => S.settings);
    S.message = String(e);
  }
  render();
}

/* ---------------------------------------------------------------- render */

const VIEWS = {
  dashboard: viewDashboard,
  audio: viewAudio,
  // Kept so older links (quick actions, the dashboard's routing panel) still
  // land somewhere sensible now the three pages are one.
  outputs: viewAudio,
  mixer: viewAudio,
  device: viewAudio,
  mapper: viewMapper,
  macros: viewMacros,
  layers: viewLayers,
  taphold: viewTapHold,
  profiles: viewProfiles,
  activity: viewActivity,
  settings: viewSettings,
  about: viewAbout,
};

function render() {
  renderNav();

  const view = document.getElementById("view");
  view.innerHTML = "";
  if (S.message) {
    view.append(h("div", `msg${S.messageOk ? " ok" : ""}`, S.message));
  }
  view.append((VIEWS[S.view] || viewDashboard)());
  paintIcons(view);
  fitBoards();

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
    `Audio MultiOut v${S.stats.version || "?"}`;
  document.getElementById("sw-startup").className =
    `switch${S.settings.start_with_windows ? " on" : ""}`;
  document.getElementById("sw-tray").className =
    `switch${S.settings.start_hidden ? " on" : ""}`;
}

/* ------------------------------------------------------------------ boot */

function wireChrome() {
  window.addEventListener("resize", fitBoards);
  document.getElementById("btn-min").addEventListener("click", () => invoke("win_minimize"));
  document.getElementById("btn-max").addEventListener("click", () => invoke("win_toggle_maximize"));
  document.getElementById("btn-close").addEventListener("click", () => invoke("win_hide"));
  document.getElementById("btn-theme").addEventListener("click", () =>
    say("This app is designed for its dark palette only.", true));
  // Hiding to the tray is the only real mode change available from here: if
  // you can read this, the window is already in front.
  document.getElementById("seg-tray").addEventListener("click", () => invoke("win_hide"));
  document.getElementById("sb-updates").addEventListener("click", () =>
    say("You are running the latest local build.", true));
  document.getElementById("sw-startup").addEventListener("click", () =>
    saveSettings("start_with_windows", !S.settings.start_with_windows));
  document.getElementById("sw-tray").addEventListener("click", () =>
    saveSettings("start_hidden", !S.settings.start_hidden));
  for (const b of document.querySelectorAll("[data-link]")) {
    b.addEventListener("click", () => {
      const what = b.dataset.link;
      say(
        what === "updates"
          ? "You are running the latest local build."
          : `No ${what} link is configured for this build.`,
        what === "updates",
      );
    });
  }
  paintIcons(document);
}

async function boot() {
  wireChrome();
  S.keyNames = await invoke("keys_available").catch(() => []);
  await refresh();
  render();

  clearInterval(meterTimer);
  meterTimer = setInterval(tickMeters, 150);

  clearInterval(pollTimer);
  pollTimer = setInterval(async () => {
    // A re-render replaces the DOM, which would close an open menu or steal
    // focus mid-edit. Wait until the user is done.
    const tag = document.activeElement?.tagName;
    if (ddOpen || tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") return;
    await refresh();
    render();
  }, 1000);
}

boot();
