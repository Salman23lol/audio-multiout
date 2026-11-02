import { AnimatePresence, motion } from "motion/react";
import { Ban, Keyboard as KeyboardIcon, Plus, Trash2, Type } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { errText, type Action, type KeyConfig, type KeysStatus, type Profile, type Remap } from "../lib/api";
import { call, toast as hostToast } from "./bridge";

const api = {
  keysConfig: () => call<KeyConfig>("config"),
  keysAvailable: () => call<string[]>("available"),
  keysStatus: () => call<KeysStatus>("status"),
  keysSave: (config: KeyConfig) => call<void>("save", { config }),
};
const useStore = () => ({ toast: hostToast });
import { Button, Card, Empty, PageHead, Pill, Segmented, Select, Switch, cx } from "../ui/kit";

/* A full-size (100%) board, laid out in key units: x, y, width, height.
 * 15 units of main block, the navigation cluster, then the numpad: 23 wide. */
type K = { k: string; x: number; y: number; w?: number; h?: number; id?: string };
const BOARD_W = 23, BOARD_H = 6.25;
const run = (keys: string[], x: number, y: number, w = 1): K[] => keys.map((k, i) => ({ k, x: x + i * w, y, w }));
const BOARD: K[] = [
  { k: "Escape", x: 0, y: 0 },
  ...run(["F1", "F2", "F3", "F4"], 2, 0), ...run(["F5", "F6", "F7", "F8"], 6.5, 0), ...run(["F9", "F10", "F11", "F12"], 11, 0),
  ...run(["PrintScreen", "ScrollLock", "Pause"], 15.5, 0),

  ...run(["Backtick", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "Minus", "Equals"], 0, 1.25), { k: "Backspace", x: 13, y: 1.25, w: 2 },
  ...run(["Insert", "Home", "PageUp"], 15.5, 1.25),
  ...run(["NumLock", "NumpadDivide", "NumpadMultiply", "NumpadSubtract"], 19, 1.25),

  { k: "Tab", x: 0, y: 2.25, w: 1.5 }, ...run(["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P", "LeftBracket", "RightBracket"], 1.5, 2.25),
  { k: "Backslash", x: 13.5, y: 2.25, w: 1.5 },
  ...run(["Delete", "End", "PageDown"], 15.5, 2.25),
  ...run(["Numpad7", "Numpad8", "Numpad9"], 19, 2.25), { k: "NumpadAdd", x: 22, y: 2.25, h: 2 },

  { k: "CapsLock", x: 0, y: 3.25, w: 1.75 }, ...run(["A", "S", "D", "F", "G", "H", "J", "K", "L", "Semicolon", "Quote"], 1.75, 3.25),
  { k: "Enter", x: 12.75, y: 3.25, w: 2.25 },
  ...run(["Numpad4", "Numpad5", "Numpad6"], 19, 3.25),

  { k: "LeftShift", x: 0, y: 4.25, w: 2.25 }, ...run(["Z", "X", "C", "V", "B", "N", "M", "Comma", "Period", "Slash"], 2.25, 4.25),
  { k: "RightShift", x: 12.25, y: 4.25, w: 2.75 },
  { k: "Up", x: 16.5, y: 4.25 },
  ...run(["Numpad1", "Numpad2", "Numpad3"], 19, 4.25), { k: "Enter", id: "NumpadEnter", x: 22, y: 4.25, h: 2 },

  { k: "LeftCtrl", x: 0, y: 5.25, w: 1.25 }, { k: "LeftWin", x: 1.25, y: 5.25, w: 1.25 }, { k: "LeftAlt", x: 2.5, y: 5.25, w: 1.25 },
  { k: "Space", x: 3.75, y: 5.25, w: 6.25 },
  { k: "RightAlt", x: 10, y: 5.25, w: 1.25 }, { k: "RightWin", x: 11.25, y: 5.25, w: 1.25 }, { k: "Menu", x: 12.5, y: 5.25, w: 1.25 },
  { k: "RightCtrl", x: 13.75, y: 5.25, w: 1.25 },
  ...run(["Left", "Down", "Right"], 15.5, 5.25),
  { k: "Numpad0", x: 19, y: 5.25, w: 2 }, { k: "NumpadDecimal", x: 21, y: 5.25 },
];

const SHORT: Record<string, string> = {
  Escape: "Esc", Backtick: "`", Minus: "-", Equals: "=", Backspace: "⌫", LeftBracket: "[", RightBracket: "]", Backslash: "\\",
  CapsLock: "Caps", Semicolon: ";", Quote: "'", Enter: "Enter", LeftShift: "Shift", RightShift: "Shift", Comma: ",", Period: ".",
  Slash: "/", LeftCtrl: "Ctrl", RightCtrl: "Ctrl", LeftWin: "Win", LeftAlt: "Alt", RightAlt: "Alt", Menu: "☰", Space: "",
  Up: "↑", Down: "↓", Left: "←", Right: "→", PageUp: "PgUp", PageDown: "PgDn", Delete: "Del", Insert: "Ins",
  RightWin: "Win", PrintScreen: "PrtSc", ScrollLock: "ScrLk", Pause: "Pause", NumLock: "Num",
  NumpadDivide: "/", NumpadMultiply: "*", NumpadSubtract: "−", NumpadAdd: "+", NumpadDecimal: ".",
  Numpad0: "0", Numpad1: "1", Numpad2: "2", Numpad3: "3", Numpad4: "4", Numpad5: "5", Numpad6: "6", Numpad7: "7", Numpad8: "8", Numpad9: "9",
  MediaPlayPause: "Play/Pause", MediaNext: "Next track", MediaPrev: "Previous track", MediaStop: "Stop", VolumeUp: "Volume up",
  VolumeDown: "Volume down", VolumeMute: "Mute",
};
export const keyLabel = (k: string) => SHORT[k] ?? k;

/* One clear label per keycap, short enough to fit a single key. */
const CAP: Record<string, string> = {
  PrintScreen: "PrtSc", ScrollLock: "ScrLk", Pause: "Pause", Insert: "Ins", Delete: "Del", Home: "Home", End: "End",
  PageUp: "PgUp", PageDown: "PgDn", NumLock: "Num", Backspace: "Backspace", CapsLock: "Caps", Space: "",
  Escape: "Esc", Menu: "Menu", LeftWin: "Win", RightWin: "Win",
};
const cap = (k: string) => CAP[k] ?? keyLabel(k);

export function describe(a: Action | null | undefined) {
  if (!a) return "—";
  if (a.kind === "block") return "Does nothing";
  if (a.kind === "text") return `Types “${a.text}”`;
  const mods = [a.ctrl && "Ctrl", a.alt && "Alt", a.shift && "Shift", a.win && "Win"].filter(Boolean);
  return [...mods, keyLabel(a.key)].join(" + ");
}

export function Keys() {
  const { toast } = useStore();
  const [cfg, setCfg] = useState<KeyConfig | null>(null);
  const [st, setSt] = useState<KeysStatus | null>(null);
  const [names, setNames] = useState<string[]>([]);
  const [pi, setPi] = useState(0);
  const [sel, setSel] = useState<string | null>(null);
  const saveTimer = useRef<number | undefined>(undefined);

  useEffect(() => {
    api.keysConfig().then(setCfg).catch(() => {});
    api.keysAvailable().then(setNames).catch(() => {});
    const t = setInterval(() => api.keysStatus().then(setSt).catch(() => {}), 120);
    return () => clearInterval(t);
  }, []);

  const save = (next: KeyConfig) => {
    setCfg(next);
    clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => api.keysSave(next).catch((e) => toast(errText(e), "bad")), 250);
  };

  if (!cfg) return null;
  const profile = cfg.profiles[pi] ?? cfg.profiles[0] ?? null;
  const mapped = new Map((profile?.remaps ?? []).filter((r) => r.enabled).map((r) => [r.from, r]));
  const pressed = new Set(st?.pressed ?? []);

  // The first remap on a machine with no profile creates the default one, and
  // turns remapping on — choosing what a key does is asking for it to happen.
  const setProfile = (fn: (p: Profile) => Profile) => {
    const base: Profile = profile ?? { name: "Default", apps: [], remaps: [], layers: [], enabled: true };
    const idx = profile ? cfg.profiles.indexOf(profile) : 0;
    const profiles = [...cfg.profiles];
    profiles[idx] = fn(base);
    const wasOff = !cfg.enabled;
    save({ ...cfg, enabled: true, profiles });
    if (wasOff) toast("Keyboard remapping turned on", "good");
  };
  const setRemap = (from: string, to: Action | null) =>
    setProfile((p) => ({
      ...p,
      remaps: to
        ? [...p.remaps.filter((r) => r.from !== from), { from, to, on_double: p.remaps.find((r) => r.from === from)?.on_double ?? null, enabled: true }]
        : p.remaps.filter((r) => r.from !== from),
    }));

  return (
    <div>
      <PageHead
        title="Keyboard"
        sub="Make any key do something else. Click a key, then choose what it should do."
        right={
          <>
            <Pill tone={st?.running ? "good" : "neutral"} dot live={st?.running}>{st?.running ? "Listening" : "Off"}</Pill>
            <Switch label="Keyboard remapping" on={cfg.enabled} onChange={(v) => {
              const next = { ...cfg, enabled: v, profiles: cfg.profiles.length ? cfg.profiles : [{ name: "Default", apps: [], remaps: [], layers: [], enabled: true }] };
              setCfg(next);
              api.keysSave(next).then(() => toast(v ? "Keyboard remapping on" : "Keyboard remapping off", "good")).catch((e) => toast(errText(e), "bad"));
            }} />
          </>
        }
      />

      {cfg.profiles.length > 1 && (
        <div className="mb-5 flex flex-wrap items-center gap-3">
          <Segmented value={String(pi)} onChange={(v) => { setPi(Number(v)); setSel(null); }}
            options={cfg.profiles.map((p, i) => ({ value: String(i), label: p.name }))} />
          <span className="text-sm text-ink-3">
            {profile?.apps.length ? <>Only in {profile.apps.join(", ")}</> : "Everywhere else"}
            {st?.profile && <> · now using <b className="font-medium text-ink-2">{st.profile}</b></>}
          </span>
        </div>
      )}

      <Card className="p-6">
        {/* Sized by the card, never wider than it: labels scale with the keys. */}
        <div className="relative w-full" style={{ aspectRatio: `${BOARD_W} / ${BOARD_H}`, containerType: "inline-size" }}>
          {BOARD.map(({ k, x, y, w = 1, h = 1, id }) => {
            const m = mapped.get(k);
            const down = pressed.has(k);
            const isSel = sel === k;
            return (
              <div
                key={id ?? k}
                className="absolute p-[3px]"
                style={{ left: `${(x / BOARD_W) * 100}%`, top: `${(y / BOARD_H) * 100}%`, width: `${(w / BOARD_W) * 100}%`, height: `${(h / BOARD_H) * 100}%` }}
              >
                <button
                  onClick={() => setSel(isSel ? null : k)}
                  title={m ? `${keyLabel(k)} → ${describe(m.to)}` : keyLabel(k)}
                  aria-label={keyLabel(k)}
                  aria-pressed={isSel}
                  className={cx(
                    "size-full rounded-[8px] grid place-items-center text-[clamp(8px,1.12cqw,11px)] font-semibold tracking-[-0.01em] whitespace-nowrap overflow-hidden",
                    "transition-colors duration-100 active:scale-[0.97]",
                    isSel ? "bg-ink text-paper"
                      : m ? "bg-accent text-accent-ink"
                      : down ? "bg-accent-2 text-accent-ink"
                      : "bg-paper-2 text-ink hover:bg-sunk",
                  )}
                >
                  {id === "NumpadEnter" ? "Enter" : cap(k)}
                </button>
              </div>
            );
          })}
        </div>
        <div className="flex flex-wrap gap-4 mt-4 text-[13px] text-ink-3">
          <span className="flex items-center gap-2"><span className="size-3 rounded-[4px] bg-ink" />Selected</span>
          <span className="flex items-center gap-2"><span className="size-3 rounded-[4px] bg-accent" />Remapped</span>
          <span className="flex items-center gap-2"><span className="size-3 rounded-[4px] bg-accent-2" />Pressed right now</span>
          {st?.running && <span className="ml-auto tnum">{st.remapped.toLocaleString()} keys changed{st.foreground ? ` · in ${st.foreground}` : ""}</span>}
        </div>
      </Card>

      <AnimatePresence mode="wait">
        {sel && (
          <motion.div key={sel} initial={{ opacity: 0, y: 12 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: 8 }} transition={{ duration: 0.2 }}>
            <Editor keyName={sel} remap={profile?.remaps.find((r) => r.from === sel)} names={names}
              onChange={(a) => setRemap(sel, a)} onClose={() => setSel(null)} />
          </motion.div>
        )}
      </AnimatePresence>

      {profile && profile.layers.length > 0 && (
        <Card className="p-6 mt-5">
          <h2 className="text-xl mb-1">Layers</h2>
          <p className="text-sm text-ink-3 mb-3">Hold the trigger key and these keys change until you let go.</p>
          <ul>
            {profile.layers.map((l, li) => (
              <li key={l.name + li} className="flex items-center gap-4 py-3 border-t border-rule first:border-t-0">
                <kbd className="min-w-12 h-9 px-3 grid place-items-center rounded-[10px] bg-paper-2 font-medium">{keyLabel(l.trigger)}</kbd>
                <div className="min-w-0 flex-1">
                  <div className={cx("font-medium", !l.enabled && "text-ink-3 line-through")}>{l.name}</div>
                  <div className="text-[13px] text-ink-3 truncate">
                    {l.remaps.length ? l.remaps.map((r) => `${keyLabel(r.from)} → ${describe(r.to)}`).join(" · ") : "No keys yet"}
                  </div>
                </div>
                {st?.layers.includes(l.name) && <Pill tone="accent" dot live>Held</Pill>}
                <Switch label={`${l.name} layer on`} on={l.enabled}
                  onChange={(v) => setProfile((p) => ({ ...p, layers: p.layers.map((x, i) => (i === li ? { ...x, enabled: v } : x)) }))} />
              </li>
            ))}
          </ul>
        </Card>
      )}

      <Card className="p-6 mt-5">
        <h2 className="text-xl mb-2">Your remaps</h2>
        {!profile || profile.remaps.length === 0 ? (
          <Empty icon={<KeyboardIcon />} title="Nothing remapped yet">Click a key above to give it a new job — media controls, a shortcut, a word you type a lot, or nothing at all.</Empty>
        ) : (
          <ul>
            {profile.remaps.map((r) => <RemapRow key={r.from} r={r}
              onToggle={(v) => setProfile((p) => ({ ...p, remaps: p.remaps.map((x) => x.from === r.from ? { ...x, enabled: v } : x) }))}
              onDelete={() => setRemap(r.from, null)} onEdit={() => setSel(r.from)} />)}
          </ul>
        )}
      </Card>
    </div>
  );
}

function RemapRow({ r, onToggle, onDelete, onEdit }: { r: Remap; onToggle: (v: boolean) => void; onDelete: () => void; onEdit: () => void }) {
  return (
    <li className="flex items-center gap-4 py-3 border-t border-rule first:border-t-0">
      <button onClick={onEdit} className="flex items-center gap-3 flex-1 min-w-0 text-left">
        <kbd className="min-w-12 h-9 px-3 grid place-items-center rounded-[10px] bg-paper-2 border-b-[3px] border-rule font-medium">{keyLabel(r.from)}</kbd>
        <span className="text-ink-3">→</span>
        <span className={cx("truncate", !r.enabled && "text-ink-3 line-through")}>{describe(r.to)}</span>
        {r.on_double && <Pill tone="accent">Double tap: {describe(r.on_double)}</Pill>}
      </button>
      <Switch label={`${r.from} remap on`} on={r.enabled} onChange={onToggle} />
      <button onClick={onDelete} aria-label="Remove" className="size-9 rounded-pill grid place-items-center text-ink-3 hover:bg-bad-soft hover:text-bad"><Trash2 className="size-4" /></button>
    </li>
  );
}

const QUICK = ["MediaPlayPause", "MediaNext", "MediaPrev", "VolumeUp", "VolumeDown", "VolumeMute"];

function Editor({ keyName, remap, names, onChange, onClose }: {
  keyName: string; remap?: Remap; names: string[]; onChange: (a: Action | null) => void; onClose: () => void;
}) {
  const to = remap?.to;
  const kind = to?.kind ?? "key";
  const [text, setText] = useState(to?.kind === "text" ? to.text : "");
  const keyAction = to?.kind === "key" ? to : { kind: "key" as const, key: "MediaPlayPause", ctrl: false, shift: false, alt: false, win: false };
  return (
    <Card className="p-6 mt-5">
      <div className="flex items-center gap-3 mb-5">
        <kbd className="min-w-14 h-11 px-4 grid place-items-center rounded-[12px] bg-ink text-paper text-lg">{keyLabel(keyName)}</kbd>
        <div className="flex-1">
          <div className="font-display text-xl">should…</div>
          <div className="text-sm text-ink-3">{remap ? describe(remap.to) : "work as normal"}</div>
        </div>
        {remap && <Button tone="danger" size="sm" onClick={() => { onChange(null); onClose(); }}>Put it back</Button>}
        <Button tone="ghost" size="sm" onClick={onClose}>Done</Button>
      </div>
      <Segmented
        value={remap ? kind : "none"}
        onChange={(v) => {
          if (v === "none") onChange(null);
          else if (v === "block") onChange({ kind: "block" });
          else if (v === "text") onChange({ kind: "text", text: text || "Hello" });
          else onChange(keyAction);
        }}
        options={[
          { value: "none", label: "Normal" },
          { value: "key", label: <><KeyboardIcon className="size-4" />Press a key</> },
          { value: "text", label: <><Type className="size-4" />Type text</> },
          { value: "block", label: <><Ban className="size-4" />Nothing</> },
        ]}
      />
      {remap && kind === "key" && to?.kind === "key" && (
        <div className="mt-5 grid gap-4">
          <div className="flex flex-wrap gap-2">
            {QUICK.map((q) => (
              <Button key={q} size="sm" tone={to.key === q ? "primary" : "soft"} onClick={() => onChange({ ...to, key: q })}>{keyLabel(q)}</Button>
            ))}
          </div>
          <div className="flex flex-wrap items-center gap-3">
            {(["ctrl", "alt", "shift", "win"] as const).map((m) => (
              <Button key={m} size="sm" tone={to[m] ? "primary" : "soft"} onClick={() => onChange({ ...to, [m]: !to[m] })}>{m[0].toUpperCase() + m.slice(1)}</Button>
            ))}
            <span className="text-ink-3">+</span>
            <Select label="Key" value={to.key} onChange={(v) => onChange({ ...to, key: v })} options={names.map((n) => ({ value: n, label: keyLabel(n) === n ? n : `${keyLabel(n)} (${n})` }))} />
          </div>
        </div>
      )}
      {remap && kind === "text" && (
        <input value={text} onChange={(e) => { setText(e.target.value); onChange({ kind: "text", text: e.target.value }); }}
          placeholder="What it should type" className="mt-5 h-11 w-full max-w-md rounded-pill bg-paper-2 px-4 outline-none focus-visible:ring-2 ring-focus" />
      )}
      {!remap && <p className="mt-4 text-sm text-ink-3">Pick what {keyLabel(keyName)} should do instead.</p>}
    </Card>
  );
}

import { mount } from "./shell";
mount(<Keys />);

export { Plus };
