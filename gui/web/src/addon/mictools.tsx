import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { AnimatePresence, motion } from "motion/react";
import {
  Activity, AlertTriangle, ArrowRight, AudioWaveform, Cable, CheckCircle2, CircleDot, Ear, ExternalLink, Headphones,
  Mic, MicOff, Play, ShieldCheck, Sparkles, Star, Wand2, Wrench,
} from "lucide-react";
import { call, toast } from "./bridge";
import { mount } from "./shell";
import { Onboarding } from "./Onboarding";
import { Button, Card, Pill, Segmented, Select, Slider, Switch, cx, spring } from "../ui/kit";
import { meter } from "../lib/store";

type Cfg = {
  enabled: boolean; mic: string | null; output: string | null;
  denoise: boolean; denoise_mix: number; hp_hz: number; warmth_db: number; presence_db: number;
  comp: number; gain_db: number; gate_db: number; limiter: boolean;
  monitor: boolean; monitor_output: string | null; monitor_db: number; preset: string | null;
};
type St = { running: boolean; in: number; out: number; removed_db: number; squash_db: number; gate_open: boolean; error: string | null };
type Hw = { name: string; kind: "mute" | "level"; muted: boolean | null; db: number | null; min_db: number | null; max_db: number | null; index: number };
type MicH = { id: string; name: string; state: string; is_default: boolean; is_comm_default: boolean; muted: boolean | null; volume: number | null; hardware: Hw[]; exclusive_allowed: boolean | null };
type Health = { privacy: { system: boolean; desktop_apps: boolean; machine: boolean }; mics: MicH[] };

/** One-tap voices. Anything not listed keeps its current value. */
const PRESETS: Record<string, { why: string; set: Partial<Cfg> }> = {
  Natural: { why: "Light clean-up, sounds like you.", set: { denoise: true, denoise_mix: 0.7, hp_hz: 80, warmth_db: 0, presence_db: 1, comp: 2, gate_db: -100 } },
  Broadcast: { why: "Full, close and even â€” radio voice.", set: { denoise: true, denoise_mix: 1, hp_hz: 90, warmth_db: 3, presence_db: 3, comp: 6, gate_db: -55 } },
  Gaming: { why: "Cuts keyboards and fans, stays clear in loud games.", set: { denoise: true, denoise_mix: 1, hp_hz: 120, warmth_db: 0, presence_db: 4, comp: 5, gate_db: -50 } },
  Calls: { why: "Clear speech for meetings, quiet in between.", set: { denoise: true, denoise_mix: 1, hp_hz: 140, warmth_db: -1, presence_db: 3, comp: 4, gate_db: -48 } },
  Raw: { why: "Nothing added.", set: { denoise: false, denoise_mix: 1, hp_hz: 0, warmth_db: 0, presence_db: 0, comp: 0, gate_db: -100 } },
};

type Tab = "voice" | "health" | "setup";

/* Live status lives outside React state so a poll tick re-renders only the meters that read it. */
let statusNow: St | null = null;
const statusSubs = new Set<() => void>();
const setStatus = (s: St) => { statusNow = s; statusSubs.forEach((f) => f()); };
const subStatus = (f: () => void) => { statusSubs.add(f); return () => { statusSubs.delete(f); }; };
const useStatus = () => useSyncExternalStore(subStatus, () => statusNow);

function MicTools() {
  const [cfg, setCfg] = useState<Cfg | null>(null);
  const [dev, setDev] = useState<{ mics: string[]; outputs: string[] }>({ mics: [], outputs: [] });
  const [tab, setTab] = useState<Tab>("voice");
  const t = useRef<number | undefined>(undefined);
  const fast = useRef(true);
  fast.current = tab === "voice";
  useEffect(() => {
    call<Cfg>("config").then(setCfg).catch((e) => toast(String(e), "bad"));
    call<{ mics: string[]; outputs: string[] }>("devices").then(setDev).catch((e) => toast(String(e), "bad"));
    // adaptive poll: ~120ms while live meters are visible, 1.2s otherwise, idle while the window is hidden
    let stop = false; let timer: number | undefined;
    const tick = () => {
      const next = () => { if (!stop) timer = window.setTimeout(tick, document.hidden ? 1500 : fast.current ? 120 : 1200); };
      if (document.hidden) return next();
      call<St>("status").then(setStatus).catch(() => {}).finally(next);
    };
    tick();
    const vis = () => { if (!document.hidden) { window.clearTimeout(timer); tick(); } };
    document.addEventListener("visibilitychange", vis);
    return () => { stop = true; window.clearTimeout(timer); document.removeEventListener("visibilitychange", vis); };
  }, []);
  if (!cfg) return <div className="p-6 text-sm text-ink-3" role="status">Loading Mic Tools...</div>;
  const save = (next: Cfg, now = false) => {
    setCfg(next);
    clearTimeout(t.current);
    t.current = window.setTimeout(() => call("save", { config: next }).catch((e) => toast(String(e), "bad")), now ? 0 : 120);
  };
  return (
    <div>
      <Onboarding id="mictools" title="Mic Tools" bullets={["Clean up your microphone: less background noise, a fuller and steadier voice.","Pick a one-tap voice like Natural or Calls, or fine-tune it yourself.","Use Health to spot a muted or blocked mic, and Test to hear yourself back."]} />
      <Hero cfg={cfg} toggle={(v) => save({ ...cfg, enabled: v }, true)} />
      <div className="flex items-center gap-3 my-5">
        <Segmented value={tab} onChange={setTab} options={[
          { value: "voice", label: <><Wand2 className="size-4" />Voice</> },
          { value: "health", label: <><ShieldCheck className="size-4" />Health</> },
          { value: "setup", label: <><Cable className="size-4" />Setup</> },
        ]} />
      </div>
      <AnimatePresence mode="wait">
        <motion.div key={tab} initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, y: -6 }} transition={{ duration: 0.18 }}>
          {tab === "voice" && <Voice cfg={cfg} save={save} />}
          {tab === "health" && <HealthPanel />}
          {tab === "setup" && <Setup cfg={cfg} dev={dev} save={save} />}
        </motion.div>
      </AnimatePresence>
    </div>
  );
}

/* ------------------------------------------------------------- hero --- */

function Hero({ cfg, toggle }: { cfg: Cfg; toggle: (v: boolean) => void }) {
  const st = useStatus();
  const on = Boolean(st?.running);
  const short = (n: string | null) => (n ? n.replace(/\s*\(.*\)\s*$/, "") : "Windows default");
  return (
    <Card className="relative overflow-hidden p-7">
      <div className="blob size-64 -top-24 -right-16 bg-accent" />
      <div className="relative flex flex-wrap items-start gap-5">
        <motion.span animate={{ scale: on ? [1, 1.06, 1] : 1 }} transition={on ? { duration: 2.4, repeat: Infinity } : {}}
          className={cx("size-16 rounded-[20px] grid place-items-center shadow-card", on ? "bg-accent text-accent-ink" : "bg-paper-2 text-ink-3")}>
          {on ? <Mic className="size-8" /> : <MicOff className="size-8" />}
        </motion.span>
        <div className="flex-1 min-w-[240px]">
          <div className="flex items-center gap-2"><h1 className="text-[32px] leading-tight">Mic Tools</h1>
            <Pill tone={on ? "good" : "neutral"} dot live={on}>{on ? "Cleaning your voice" : "Off"}</Pill></div>
          <p className="text-ink-2 mt-1">{on ? <>Your voice goes through the chain below and out as <b className="font-medium text-ink">{(cfg.output ?? "").replace(/input/i, "Output")}</b> â€” pick that as the mic in Discord, Zoom or games.</> : "Switch on to clean up your microphone before anyone hears it."}</p>
        </div>
        <Switch label="Mic Tools on" on={cfg.enabled} onChange={toggle} />
      </div>
      {st?.error && <div className="relative mt-4 rounded-[16px] bg-bad-soft text-bad text-sm p-3 flex gap-2"><AlertTriangle className="size-4 shrink-0 mt-0.5" />{st.error}</div>}
      {/* the signal path, live */}
      <div className="relative mt-6 grid grid-cols-[1fr_auto_1fr_auto_1fr] items-center gap-3">
        <Node icon={<Mic className="size-4" />} label="Microphone" sub={short(cfg.mic)} level={on ? st?.in ?? 0 : 0} />
        <ArrowRight className="size-5 text-ink-3" />
        <div className="rounded-[18px] bg-paper-2 p-3 text-center">
          <div className="text-xs text-ink-3 flex items-center justify-center gap-1.5"><Sparkles className="size-3.5" />Voice chain</div>
          <div className="flex justify-center gap-4 mt-1.5 text-sm">
            <Stat label="Noise cut" value={on && cfg.denoise ? `${(st?.removed_db ?? 0).toFixed(0)} dB` : "â€”"} />
            <Stat label="Levelling" value={on && cfg.comp > 0 ? `${(st?.squash_db ?? 0).toFixed(0)} dB` : "â€”"} />
            <Stat label="Gate" value={cfg.gate_db <= -99 ? "Off" : on ? (st?.gate_open ? "Open" : "Closed") : "â€”"} tone={on && cfg.gate_db > -99 ? (st?.gate_open ? "good" : "bad") : undefined} />
          </div>
        </div>
        <ArrowRight className="size-5 text-ink-3" />
        <Node icon={<Cable className="size-4" />} label="Other apps hear" sub={short(cfg.output)} level={on ? st?.out ?? 0 : 0} />
      </div>
    </Card>
  );
}

function Node({ icon, label, sub, level }: { icon: React.ReactNode; label: string; sub: string; level: number }) {
  return (
    <div className="rounded-[18px] bg-paper-2 p-3 min-w-0">
      <div className="flex items-center gap-2 text-sm"><span className="size-7 rounded-[10px] bg-card grid place-items-center text-accent">{icon}</span><span className="font-medium">{label}</span></div>
      <div className="text-xs text-ink-3 truncate mt-1" title={sub}>{sub}</div>
      <Bars level={level} />
    </div>
  );
}

/** A 16-segment meter, like a hardware strip. */
function Bars({ level }: { level: number }) {
  const n = 16;
  const lit = Math.round(meter(level) * n);
  return (
    <div className="flex gap-[3px] mt-2 h-3">
      {Array.from({ length: n }, (_, i) => (
        <span key={i} className={cx("flex-1 rounded-[2px] transition-colors duration-75",
          i < lit ? (i >= n - 2 ? "bg-bad" : i >= n - 5 ? "bg-warn" : "bg-good") : "bg-sunk")} />
      ))}
    </div>
  );
}

function Stat({ label, value, tone }: { label: string; value: string; tone?: "good" | "bad" }) {
  return <div><div className={cx("font-mono font-semibold tnum", tone === "good" && "text-good", tone === "bad" && "text-bad")}>{value}</div><div className="text-[11px] text-ink-3">{label}</div></div>;
}

/* ------------------------------------------------------------ voice --- */

function SquashMeter() {
  const st = useStatus();
  return st?.running ? <span className="text-xs font-mono text-ink-3">âˆ’{st.squash_db.toFixed(1)} dB</span> : null;
}
function GateMeter() {
  const st = useStatus();
  return st?.running ? <Pill tone={st.gate_open ? "good" : "neutral"} dot>{st.gate_open ? "Open" : "Closed"}</Pill> : null;
}

function Voice({ cfg, save }: { cfg: Cfg; save: (c: Cfg, now?: boolean) => void }) {
  const set = (p: Partial<Cfg>) => save({ ...cfg, ...p, preset: null });
  return (
    <div className="grid gap-5">
      <Card className="p-6">
        <h2 className="text-xl mb-3">Voice presets</h2>
        <div className="grid gap-2 grid-cols-[repeat(auto-fill,minmax(170px,1fr))]">
          {Object.entries(PRESETS).map(([name, p]) => {
            const active = cfg.preset === name;
            return (
              <motion.button key={name} whileHover={{ y: -2 }} whileTap={{ scale: 0.97 }} transition={spring}
                onClick={() => save({ ...cfg, ...p.set, preset: name })}
                className={cx("text-left rounded-[16px] p-3 border-2 transition-colors", active ? "border-accent bg-accent-soft" : "border-transparent bg-paper-2 hover:border-rule")}>
                <div className="font-medium flex items-center gap-1.5">{name}{active && <CheckCircle2 className="size-4 text-accent" />}</div>
                <div className="text-xs text-ink-3 mt-0.5">{p.why}</div>
              </motion.button>
            );
          })}
        </div>
      </Card>
      <div className="grid gap-5 lg:grid-cols-2 items-start">
        <Card className="p-6">
          <Module icon={<Sparkles className="size-5" />} title="Noise removal" sub="AI that keeps your voice and drops keyboards, fans and rooms." on={cfg.denoise} toggle={(v) => set({ denoise: v })}>
            <Knob label="Strength" value={cfg.denoise_mix * 100} min={0} max={100} unit="%" onChange={(v) => set({ denoise_mix: v / 100 })} />
            <Knob label="Low cut â€” removes rumble and desk thumps" value={cfg.hp_hz} min={0} max={300} step={10} unit=" Hz" off={cfg.hp_hz < 20} onChange={(v) => set({ hp_hz: v })} />
          </Module>
          <div className="h-px bg-rule my-5" />
          <Module icon={<AudioWaveform className="size-5" />} title="Tone" sub="Shape how your voice sounds.">
            <Knob label="Warmth" value={cfg.warmth_db} min={-6} max={6} step={0.5} unit=" dB" center onChange={(v) => set({ warmth_db: v })} />
            <Knob label="Presence â€” clarity in busy chats" value={cfg.presence_db} min={-6} max={8} step={0.5} unit=" dB" center onChange={(v) => set({ presence_db: v })} />
          </Module>
        </Card>
        <Card className="p-6">
          <Module icon={<Activity className="size-5" />} title="Levelling" sub="Brings quiet words up and loud ones down, so you sound even." on={cfg.comp > 0} toggle={(v) => set({ comp: v ? 4 : 0 })}
            meter={cfg.comp > 0 ? <SquashMeter /> : null}>
            <Knob label="Amount" value={cfg.comp} min={0} max={10} step={0.5} onChange={(v) => set({ comp: v })} />
            <Knob label="Boost" value={cfg.gain_db} min={-12} max={24} step={1} unit=" dB" center onChange={(v) => set({ gain_db: v })} />
          </Module>
          <div className="h-px bg-rule my-5" />
          <Module icon={<CircleDot className="size-5" />} title="Gate" sub="Silence between words â€” no breathing or background." on={cfg.gate_db > -99} toggle={(v) => set({ gate_db: v ? -50 : -100 })}
            meter={cfg.gate_db > -99 ? <GateMeter /> : null}>
            <Knob label="Opens above" value={cfg.gate_db <= -99 ? -70 : cfg.gate_db} min={-80} max={-20} step={1} unit=" dB" off={cfg.gate_db <= -99} onChange={(v) => set({ gate_db: v })} />
          </Module>
          <div className="h-px bg-rule my-5" />
          <Module icon={<ShieldCheck className="size-5" />} title="Limiter" sub="Stops shouts and laughs from clipping." on={cfg.limiter} toggle={(v) => set({ limiter: v })} />
        </Card>
      </div>
      <TestCard />
    </div>
  );
}

function Module({ icon, title, sub, on, toggle, meter, children }: { icon: React.ReactNode; title: string; sub: string; on?: boolean; toggle?: (v: boolean) => void; meter?: React.ReactNode; children?: React.ReactNode }) {
  return (
    <div className={cx("transition-opacity", on === false && "opacity-60")}>
      <div className="flex items-start gap-3">
        <span className={cx("size-10 rounded-[12px] grid place-items-center shrink-0", on === false ? "bg-paper-2 text-ink-3" : "bg-accent-soft text-accent")}>{icon}</span>
        <div className="flex-1 min-w-0"><div className="font-medium flex items-center gap-2">{title}{meter}</div><div className="text-xs text-ink-3">{sub}</div></div>
        {toggle && <Switch label={title} on={Boolean(on)} onChange={toggle} />}
      </div>
      {children && <div className="grid gap-3 mt-4 pl-[52px]">{children}</div>}
    </div>
  );
}

function Knob({ label, value, min, max, step = 1, unit = "", center, off, onChange }: { label: string; value: number; min: number; max: number; step?: number; unit?: string; center?: boolean; off?: boolean; onChange: (v: number) => void }) {
  const shown = off ? "Off" : `${center && value > 0 ? "+" : ""}${Number.isInteger(step) ? Math.round(value) : value.toFixed(1)}${unit}`;
  return (
    <div>
      <div className="flex justify-between text-sm"><span className="text-ink-2">{label}</span><span className="font-mono text-xs tnum">{shown}</span></div>
      <Slider label={label} value={value} min={min} max={max} step={step} onChange={onChange} accent={center ? "accent-2" : "accent"} />
    </div>
  );
}

function TestCard() {
  const on = Boolean(useStatus()?.running);
  const [s, setS] = useState<{ recording: boolean; progress: number; ready: boolean } | null>(null);
  useEffect(() => {
    if (!s?.recording) return;
    const i = setInterval(() => call<{ recording: boolean; progress: number; ready: boolean }>("test_status").then(setS), 150);
    return () => clearInterval(i);
  }, [s?.recording]);
  return (
    <Card className="p-6 flex flex-wrap items-center gap-4">
      <span className="size-12 rounded-[16px] bg-violet-soft text-accent-2 grid place-items-center"><Ear className="size-6" /></span>
      <div className="flex-1 min-w-[220px]">
        <h2 className="text-xl">Hear yourself</h2>
        <p className="text-sm text-ink-3">Record 5 seconds through the chain, then play it back â€” exactly what others will hear.</p>
        {s?.recording && <div className="h-1.5 rounded-pill bg-sunk overflow-hidden mt-3 max-w-[360px]"><motion.div className="h-full bg-bad rounded-pill" animate={{ width: `${s.progress * 100}%` }} /></div>}
      </div>
      <Button tone="danger" disabled={!on || s?.recording} icon={<CircleDot className="size-4" />}
        onClick={() => call("test_record", { seconds: 5 }).then(() => setS({ recording: true, progress: 0, ready: false })).catch((e) => toast(String(e), "bad"))}>
        {s?.recording ? "Recordingâ€¦" : "Record"}</Button>
      <Button tone="primary" disabled={!s?.ready} icon={<Play className="size-4" />} onClick={() => call("test_play").catch((e) => toast(String(e), "bad"))}>Play back</Button>
    </Card>
  );
}

/* ------------------------------------------------------------ setup --- */

function Setup({ cfg, dev, save }: { cfg: Cfg; dev: { mics: string[]; outputs: string[] }; save: (c: Cfg, now?: boolean) => void }) {
  const cables = dev.outputs.filter((o) => /cable|voicemeeter|virtual/i.test(o));
  const speakers = dev.outputs.filter((o) => !/cable|voicemeeter|virtual/i.test(o));
  return (
    <div className="grid gap-5 lg:grid-cols-2 items-start">
      <Card className="p-6">
        <h2 className="text-xl mb-4">Route</h2>
        <div className="text-sm text-ink-2 mb-1">Microphone to clean</div>
        <Select className="w-full" label="Microphone" value={cfg.mic ?? ""} onChange={(v) => save({ ...cfg, mic: v || null }, true)}
          options={[{ value: "", label: "Windows default" }, ...dev.mics.filter((m) => !/cable output/i.test(m)).map((m) => ({ value: m, label: m }))]} />
        <div className="text-sm text-ink-2 mt-4 mb-1">Send the clean voice to</div>
        <Select className="w-full" label="Output" value={cfg.output ?? ""} onChange={(v) => save({ ...cfg, output: v || null }, true)}
          options={[{ value: "", label: "Choose a virtual cableâ€¦" }, ...cables.map((m) => ({ value: m, label: m })), ...speakers.map((m) => ({ value: m, label: `${m} (speakers â€” for testing)` }))]} />
        {cables.length === 0 && <div className="mt-3 text-sm text-warn">No virtual cable found. Install one from Audio Chill's Audio page, then come back.</div>}
        <div className="mt-5 rounded-[16px] bg-accent-soft p-4 text-sm">
          <div className="font-medium mb-1">In your apps, choose this microphone:</div>
          <div className="font-mono text-xs">{(cfg.output ?? "your cable").replace(/input/i, "Output")}</div>
          <div className="text-ink-3 text-xs mt-2">Discord: Settings â†’ Voice & Video â†’ Input device. Zoom: Settings â†’ Audio â†’ Microphone.</div>
        </div>
      </Card>
      <Card className="p-6">
        <div className="flex items-start gap-3">
          <span className="size-10 rounded-[12px] bg-accent-soft text-accent grid place-items-center"><Headphones className="size-5" /></span>
          <div className="flex-1"><h2 className="text-xl">Listen to yourself</h2><p className="text-xs text-ink-3">Hear the cleaned voice live, to dial it in. Use headphones, or it will echo.</p></div>
          <Switch label="Listen" on={cfg.monitor} onChange={(v) => save({ ...cfg, monitor: v }, true)} />
        </div>
        <div className={cx("grid gap-3 mt-4", !cfg.monitor && "opacity-50 pointer-events-none")}>
          <Select className="w-full" label="Listen on" value={cfg.monitor_output ?? ""} onChange={(v) => save({ ...cfg, monitor_output: v || null }, true)}
            options={[{ value: "", label: "Default speakers" }, ...speakers.map((m) => ({ value: m, label: m }))]} />
          <Knob label="Listening level" value={cfg.monitor_db} min={-40} max={6} step={1} unit=" dB" onChange={(v) => save({ ...cfg, monitor_db: v })} />
        </div>
      </Card>
    </div>
  );
}

/* ----------------------------------------------------------- health --- */

/** What can silence a microphone, layer by layer, and the switch for each. */
function problems(h: Health, m: MicH) {
  const out: string[] = [];
  if (!h.privacy.machine) out.push("Blocked for the whole PC by policy");
  if (!h.privacy.system) out.push("Microphone access is off in Privacy");
  if (!h.privacy.desktop_apps) out.push("Desktop apps may not use the mic");
  if (m.state !== "active") out.push(m.state === "disabled" ? "Disabled in Windows" : m.state === "unplugged" ? "Unplugged" : "Not available");
  if (m.muted) out.push("Muted in Windows");
  if ((m.volume ?? 1) < 0.05) out.push("Level is at 0");
  if (m.hardware.some((x) => x.kind === "mute" && x.muted)) out.push("Muted in the driver (hidden from the Sound panel)");
  return out;
}

function HealthPanel() {
  const [h, setH] = useState<Health | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const load = () => call<Health>("health").then(setH).catch(() => {});
  useEffect(() => { load(); const i = setInterval(() => { if (!document.hidden) load(); }, 3000); return () => clearInterval(i); }, []);
  if (!h) return <div className="p-6 text-sm text-ink-3" role="status">Checking microphones...</div>;
  const run = async (key: string, p: Promise<unknown>, ok?: string) => {
    setBusy(key);
    try { await p; if (ok) toast(ok, "good"); } catch (e) { toast(String(e), "bad"); }
    await load(); setBusy(null);
  };
  const fixAll = async (m: MicH) => {
    if (!h.privacy.system || !h.privacy.desktop_apps) await call("allow_privacy");
    if (m.muted) await call("set_endpoint", { id: m.id, muted: false });
    if ((m.volume ?? 1) < 0.05) await call("set_endpoint", { id: m.id, volume: 0.8 });
    for (const x of m.hardware) if (x.kind === "mute" && x.muted) await call("set_hardware", { id: m.id, index: x.index, muted: false });
  };
  const active = h.mics.filter((m) => m.state === "active");
  const other = h.mics.filter((m) => m.state !== "active");
  return (
    <Card className="p-6">
      <div className="flex flex-wrap items-center gap-3 mb-1">
        <ShieldCheck className="size-5 text-accent" />
        <h2 className="text-xl flex-1">Microphone health</h2>
        <Button size="sm" tone="ghost" icon={<ExternalLink className="size-4" />} onClick={() => call("open", { what: "panel" })}>Sound panel</Button>
        <Button size="sm" tone="ghost" icon={<ExternalLink className="size-4" />} onClick={() => call("open", { what: "privacy" })}>Privacy</Button>
      </div>
      <p className="text-sm text-ink-3 mb-4">Everything in Windows that can silence a microphone â€” including the driver mutes the Sound panel never shows.</p>
      <div className="flex flex-wrap gap-2 mb-5">
        <Layer ok={h.privacy.system} label="Microphone access" fix={() => run("p", call("allow_privacy"), "Microphone access allowed")} />
        <Layer ok={h.privacy.desktop_apps} label="Desktop apps allowed" fix={() => run("p", call("allow_privacy"), "Desktop apps allowed")} />
        <Layer ok={h.privacy.machine} label="Not blocked by policy" />
      </div>
      {active.length === 0 && (
        <div className="rounded-[18px] bg-paper-2 p-4 text-sm text-ink-2">No microphone found. Plug one in or enable it in the Sound panel; this list updates by itself.</div>
      )}
      <div className="grid gap-3">
        {active.map((m) => {
          const issues = problems(h, m);
          return (
            <motion.div key={m.id} layout className={cx("rounded-[18px] p-4 border-2", issues.length ? "border-bad/40 bg-bad-soft/40" : "border-transparent bg-paper-2")}>
              <div className="flex flex-wrap items-center gap-3">
                <span className={cx("size-10 rounded-[12px] grid place-items-center", issues.length ? "bg-bad text-accent-ink" : "bg-good text-accent-ink")}>
                  {issues.length ? <MicOff className="size-5" /> : <Mic className="size-5" />}
                </span>
                <div className="min-w-0 flex-1">
                  <div className="font-medium flex items-center gap-2 flex-wrap">{m.name}
                    {m.is_default && <Pill tone="accent">Default</Pill>}
                    {m.is_comm_default && <Pill>Calls default</Pill>}
                  </div>
                  <div className={cx("text-xs", issues.length ? "text-bad" : "text-good")}>{issues.length ? issues.join(" Â· ") : "Ready â€” nothing is silencing it"}</div>
                </div>
                {issues.length > 0 && <Button size="sm" tone="primary" icon={<Wrench className="size-4" />} busy={busy === m.id} onClick={() => run(m.id, fixAll(m), `${m.name} fixed`)}>Fix everything</Button>}
                {!m.is_default && <Button size="sm" tone="ghost" icon={<Star className="size-4" />} onClick={() => run("d" + m.id, call("set_default", { id: m.id }), "Now the default microphone")}>Make default</Button>}
              </div>
              <div className="grid sm:grid-cols-2 gap-x-6 gap-y-2 mt-4">
                <div className="flex items-center gap-3">
                  <span className="text-sm text-ink-2 w-28">Windows mute</span>
                  <Switch label="Muted in Windows" on={!m.muted} onChange={(v) => run("e" + m.id, call("set_endpoint", { id: m.id, muted: !v }))} />
                  <span className="text-xs text-ink-3">{m.muted ? "Muted" : "On"}</span>
                </div>
                <div className="flex items-center gap-3">
                  <span className="text-sm text-ink-2 w-16">Level</span>
                  <Slider label="Level" value={m.volume ?? 0} min={0} max={1} step={0.01} onChange={(v) => call("set_endpoint", { id: m.id, volume: v }).then(load)} />
                  <span className="font-mono text-xs w-10 text-right">{Math.round((m.volume ?? 0) * 100)}%</span>
                </div>
                {m.hardware.map((x) => (
                  <div key={x.index} className="flex items-center gap-3">
                    <span className="text-sm text-ink-2 w-28 truncate" title="A control inside the driver">Driver Â· {x.name}</span>
                    {x.kind === "mute" ? (
                      <><Switch label={`Driver ${x.name}`} on={!x.muted} onChange={(v) => run("h" + m.id + x.index, call("set_hardware", { id: m.id, index: x.index, muted: !v }))} />
                        <span className={cx("text-xs", x.muted ? "text-bad" : "text-ink-3")}>{x.muted ? "Muted" : "On"}</span></>
                    ) : (
                      <><Slider label={x.name} value={x.db ?? 0} min={x.min_db ?? -24} max={x.max_db ?? 30} step={0.5} accent="accent-2" onChange={(v) => call("set_hardware", { id: m.id, index: x.index, db: v }).then(load)} />
                        <span className="font-mono text-xs w-14 text-right">{(x.db ?? 0).toFixed(1)} dB</span></>
                    )}
                  </div>
                ))}
              </div>
            </motion.div>
          );
        })}
      </div>
      {other.length > 0 && (
        <div className="mt-4 text-sm text-ink-3">
          Not in use: {other.map((m) => `${m.name} (${m.state})`).join(" Â· ")}
          {other.some((m) => m.state === "disabled") && <button className="ml-2 underline" onClick={() => call("open", { what: "panel" })}>Enable in the Sound panel</button>}
        </div>
      )}
    </Card>
  );
}

function Layer({ ok, label, fix }: { ok: boolean; label: string; fix?: () => void }) {
  return (
    <span className={cx("inline-flex items-center gap-1.5 rounded-pill h-8 pl-2.5 pr-3 text-sm", ok ? "bg-good-soft text-good" : "bg-bad-soft text-bad")}>
      {ok ? <CheckCircle2 className="size-4" /> : <AlertTriangle className="size-4" />}{label}
      {!ok && fix && <button className="ml-1 underline font-medium" onClick={fix}>Fix</button>}
    </span>
  );
}


mount(<MicTools />);
