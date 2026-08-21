const invoke = window.__TAURI__.core.invoke;

const el = {
  source: document.getElementById("source"),
  targets: document.getElementById("targets"),
  targetCount: document.getElementById("target-count"),
  latency: document.getElementById("latency"),
  latencyValue: document.getElementById("latency-value"),
  start: document.getElementById("start"),
  stop: document.getElementById("stop"),
  refresh: document.getElementById("refresh"),
  message: document.getElementById("message"),
  metersPanel: document.getElementById("meters-panel"),
  meters: document.getElementById("meters"),
  counters: document.getElementById("counters"),
};

let devices = [];
// Selection is tracked by device NAME, not index: indices shift whenever a
// headset is plugged in or unplugged.
let selected = new Set();
let running = false;
let pollTimer = null;
let meterRows = new Map();
let busy = new Set();

function say(text, ok = false) {
  el.message.textContent = text;
  el.message.classList.toggle("ok", ok);
  el.message.hidden = !text;
}

function sourceName() {
  const idx = Number(el.source.value);
  return devices.find((d) => d.index === idx)?.name ?? "";
}

async function loadDevices() {
  try {
    devices = await invoke("list_devices");
  } catch (e) {
    say(String(e));
    return;
  }

  if (!el.source.dataset.touched) {
    const def = devices.find((d) => d.is_default);
    if (def) el.source.dataset.pickName = def.name;
  }

  el.source.innerHTML = "";
  for (const d of devices) {
    const opt = document.createElement("option");
    opt.value = String(d.index);
    opt.textContent = d.is_default ? `${d.name}  (default)` : d.name;
    el.source.append(opt);
  }
  // Re-find the chosen source by name, since its index may have moved.
  const pick = devices.find((d) => d.name === el.source.dataset.pickName);
  if (pick) el.source.value = String(pick.index);

  // Drop selections for devices that have disappeared.
  const live = new Set(devices.map((d) => d.name));
  for (const n of [...selected]) if (!live.has(n)) selected.delete(n);

  renderTargets();
}

function renderTargets() {
  const src = sourceName();
  el.targets.innerHTML = "";

  for (const d of devices) {
    const isSource = d.name === src;
    if (isSource) selected.delete(d.name);

    const row = document.createElement("label");
    row.className = "device";
    if (isSource) row.classList.add("is-source");
    if (selected.has(d.name)) row.classList.add("checked");
    if (busy.has(d.name)) row.classList.add("busy");

    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = selected.has(d.name);
    // While running, toggling is live — only the source stays locked.
    box.disabled = isSource || busy.has(d.name);
    box.addEventListener("change", () => toggle(d.name, box.checked));

    const body = document.createElement("span");
    body.className = "body";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = d.name;
    const detail = document.createElement("span");
    detail.className = "detail";
    detail.textContent = isSource ? "this is the source" : d.detail;
    body.append(name, detail);

    row.append(box, body);
    if (d.is_default) {
      const tag = document.createElement("span");
      tag.className = "tag";
      tag.textContent = "default";
      row.append(tag);
    }
    el.targets.append(row);
  }

  el.targetCount.textContent = selected.size
    ? `${selected.size} selected`
    : "none selected";
  el.start.disabled = running || selected.size === 0;
}

/// Tick or untick one device. While running this adds or removes it live,
/// without interrupting the others.
async function toggle(name, on) {
  if (!running) {
    if (on) selected.add(name);
    else selected.delete(name);
    renderTargets();
    return;
  }

  busy.add(name);
  renderTargets();
  try {
    if (on) {
      await invoke("add_target", { name });
      selected.add(name);
    } else {
      await invoke("remove_target", { name });
      selected.delete(name);
    }
    say("");
  } catch (e) {
    // Leave the selection as it was; the checkbox is redrawn from it.
    say(String(e));
  } finally {
    busy.delete(name);
    renderTargets();
  }
}

function setRunning(on) {
  running = on;
  el.start.disabled = on || selected.size === 0;
  el.stop.disabled = !on;
  el.source.disabled = on;
  el.latency.disabled = on;
  el.metersPanel.hidden = !on;
  if (!on) {
    el.meters.innerHTML = "";
    meterRows.clear();
  }
  renderTargets();
}

/// Build a meter row on demand, so the meters always match the engine's
/// current target list even as devices are added and removed.
function meterFor(level) {
  let row = meterRows.get(level.name);
  if (row) return row;

  const wrap = document.createElement("div");
  wrap.className = "meter";

  const head = document.createElement("div");
  head.className = "row";
  const name = document.createElement("span");
  name.className = "name";
  name.textContent = level.rate_converted
    ? `${level.name}  (rate converted)`
    : level.name;
  const db = document.createElement("span");
  db.className = "db";
  db.textContent = "silent";
  head.append(name, db);

  const bar = document.createElement("div");
  bar.className = "bar";
  const fill = document.createElement("span");
  bar.append(fill);

  wrap.append(head, bar);
  el.meters.append(wrap);

  row = { wrap, db, fill };
  meterRows.set(level.name, row);
  return row;
}

async function poll() {
  let s;
  try {
    s = await invoke("status");
  } catch {
    return;
  }
  if (!s.running) return;

  const live = new Set(s.levels.map((l) => l.name));
  for (const [name, row] of meterRows) {
    if (!live.has(name)) {
      row.wrap.remove();
      meterRows.delete(name);
    }
  }

  for (const lvl of s.levels) {
    const row = meterFor(lvl);
    if (lvl.db === null) {
      row.db.textContent = "silent";
      row.fill.style.width = "0%";
      continue;
    }
    // -60 dBFS .. 0 dBFS across the bar.
    const pct = Math.max(0, Math.min(100, ((lvl.db + 60) / 60) * 100));
    row.db.textContent = `${lvl.db.toFixed(1)} dB`;
    row.fill.style.width = `${pct}%`;
    row.fill.className = lvl.db > -1 ? "clip" : lvl.db > -8 ? "hot" : "";
  }

  const rebuffers = s.levels.reduce((a, l) => a + l.underruns, 0);
  const bits = [`${s.levels.length} device${s.levels.length === 1 ? "" : "s"}`];
  if (s.dropped) bits.push(`${s.dropped} frames dropped`);
  if (rebuffers) bits.push(`${rebuffers} rebuffers`);
  bits.push(`${s.gaps} source gaps`);
  el.counters.textContent = bits.join(" · ");

  if (s.fault) say(s.fault);
}

el.source.addEventListener("change", () => {
  el.source.dataset.touched = "1";
  el.source.dataset.pickName = sourceName();
  renderTargets();
});

el.latency.addEventListener("input", () => {
  el.latencyValue.textContent = `${el.latency.value} ms`;
});

// A range input eats wheel events, so scrolling the page over the slider
// silently retunes the buffer. Let the wheel scroll the page instead.
el.latency.addEventListener("wheel", (e) => e.preventDefault(), {
  passive: false,
});

el.refresh.addEventListener("click", loadDevices);

el.start.addEventListener("click", async () => {
  say("");
  el.start.disabled = true;
  const chosen = devices.filter((d) => selected.has(d.name));
  try {
    const info = await invoke("start", {
      req: {
        source: Number(el.source.value),
        targets: chosen.map((d) => ({ index: d.index, gain: 1.0 })),
        latency_ms: Number(el.latency.value),
      },
    });
    setRunning(true);
    say(
      `Mirroring ${info.source_name} to ${info.targets.length} device${
        info.targets.length === 1 ? "" : "s"
      }. Tick or untick devices any time.`,
      true,
    );
    clearInterval(pollTimer);
    pollTimer = setInterval(poll, 100);
  } catch (e) {
    setRunning(false);
    say(String(e));
  }
});

el.stop.addEventListener("click", async () => {
  clearInterval(pollTimer);
  pollTimer = null;
  await invoke("stop");
  setRunning(false);
  say("");
});

el.latencyValue.textContent = `${el.latency.value} ms`;
loadDevices();
