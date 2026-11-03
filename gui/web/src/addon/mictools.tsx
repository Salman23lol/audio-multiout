import { useEffect, useRef, useState } from "react";
import { motion } from "motion/react";
import { AlertTriangle, CheckCircle2, ExternalLink, Info, Mic, MicOff, ShieldCheck, Star, Wrench } from "lucide-react";
import { call, toast } from "./bridge";
import { mount } from "./shell";
import { Button, Card, Meter, PageHead, Pill, Row, Select, Slider, Switch, cx } from "../ui/kit";
import { meter } from "../lib/store";

type Cfg = { enabled: boolean; mic: string | null; output: string | null; denoise: boolean; gain_db: number; gate_db: number };
type Hw = { name: string; kind: "mute" | "level"; muted: boolean | null; db: number | null; min_db: number | null; max_db: number | null; index: number };
type MicH = { id: string; name: string; state: string; is_default: boolean; is_comm_default: boolean; muted: boolean | null; volume: number | null; hardware: Hw[]; exclusive_allowed: boolean | null };
type Health = { privacy: { system: boolean; desktop_apps: boolean; machine: boolean }; mics: MicH[] };
type St = { running: boolean; in: number; out: number; error: string | null };

function MicTools() {
  const [cfg, setCfg] = useState<Cfg | null>(null);
  const [st, setSt] = useState<St | null>(null);
  const [dev, setDev] = useState<{ mics: string[]; outputs: string[] }>({ mics: [], outputs: [] });
  const t = useRef<number | undefined>(undefined);
  useEffect(() => {
    call<Cfg>("config").then(setCfg);
    call<{ mics: string[]; outputs: string[] }>("devices").then(setDev);
    const i = setInterval(() => call<St>("status").then(setSt).catch(() => {}), 120);
    return () => clearInterval(i);
  }, []);
  if (!cfg) return null;
  const save = (next: Cfg, now = false) => {
    setCfg(next);
    clearTimeout(t.current);
    t.current = window.setTimeout(() => call("save", { config: next }).catch((e) => toast(String(e), "bad")), now ? 0 : 150);
  };
  const cable = cfg.output?.replace(/input/i, "Output") ?? "your cable's output";
  return (
    <div>
      <PageHead title="Mic Tools" sub="Clean up your microphone before anyone hears it."
        right={<><Pill tone={st?.running ? "good" : "neutral"} dot live={st?.running}>{st?.running ? "On" : "Off"}</Pill>
          <Switch label="Mic Tools on" on={cfg.enabled} onChange={(v) => save({ ...cfg, enabled: v }, true)} /></>} />
      {st?.error && <Card className="p-4 mb-5 bg-bad-soft text-bad border-transparent text-sm">{st.error}</Card>}
      <HealthPanel />
      <div className="grid gap-5 lg:grid-cols-2 items-start">
        <Card className="p-6">
          <h2 className="text-xl mb-4">Levels</h2>
          <div className="text-sm text-ink-2 mb-1">Your microphone</div>
          <Meter value={meter(st?.in ?? 0)} />
          <div className="text-sm text-ink-2 mt-4 mb-1">What others hear</div>
          <Meter value={meter(st?.out ?? 0)} />
          <div className="mt-6">
            <Row title="Noise removal" sub="AI that keeps your voice and drops keyboards, fans and dogs.">
              <Switch label="Noise removal" on={cfg.denoise} onChange={(v) => save({ ...cfg, denoise: v })} />
            </Row>
          </div>
          <div className="mt-2">
            <div className="flex justify-between text-sm"><span className="text-ink-2">Boost</span><span className="font-mono text-xs">{cfg.gain_db > 0 ? "+" : ""}{cfg.gain_db.toFixed(0)} dB</span></div>
            <Slider label="Boost" value={cfg.gain_db} min={-12} max={24} step={1} onChange={(v) => save({ ...cfg, gain_db: v })} />
          </div>
          <div className="mt-4">
            <div className="flex justify-between text-sm"><span className="text-ink-2">Gate — silence below this level</span><span className="font-mono text-xs">{cfg.gate_db <= -99 ? "Off" : `${cfg.gate_db.toFixed(0)} dB`}</span></div>
            <Slider label="Gate" accent="accent-2" value={cfg.gate_db} min={-100} max={-20} step={1} onChange={(v) => save({ ...cfg, gate_db: v })} />
          </div>
        </Card>
        <Card className="p-6">
          <h2 className="text-xl mb-4">Where it goes</h2>
          <div className="text-sm text-ink-2 mb-1">Microphone</div>
          <Select className="w-full" label="Microphone" value={cfg.mic ?? ""} onChange={(v) => save({ ...cfg, mic: v || null }, true)}
            options={[{ value: "", label: "Windows default" }, ...dev.mics.map((m) => ({ value: m, label: m }))]} />
          <div className="text-sm text-ink-2 mt-4 mb-1">Send the clean voice to</div>
          <Select className="w-full" label="Output" value={cfg.output ?? ""} onChange={(v) => save({ ...cfg, output: v || null }, true)}
            options={[{ value: "", label: "Choose a virtual cable…" }, ...dev.outputs.map((m) => ({ value: m, label: m }))]} />
          <div className="mt-5 flex gap-3 rounded-[16px] bg-accent-soft p-4 text-sm">
            <Info className="size-5 shrink-0 text-accent" />
            <div>In Discord, Zoom or your game, choose <b className="font-medium">{cable}</b> as the microphone. <Mic className="inline size-3.5" /></div>
          </div>
        </Card>
      </div>
    </div>
  );
}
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
  useEffect(() => { load(); const i = setInterval(load, 3000); return () => clearInterval(i); }, []);
  if (!h) return null;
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
    <Card className="p-6 mb-5">
      <div className="flex flex-wrap items-center gap-3 mb-1">
        <ShieldCheck className="size-5 text-accent" />
        <h2 className="text-xl flex-1">Microphone health</h2>
        <Button size="sm" tone="ghost" icon={<ExternalLink className="size-4" />} onClick={() => call("open", { what: "panel" })}>Sound panel</Button>
        <Button size="sm" tone="ghost" icon={<ExternalLink className="size-4" />} onClick={() => call("open", { what: "privacy" })}>Privacy</Button>
      </div>
      <p className="text-sm text-ink-3 mb-4">Everything in Windows that can silence a microphone — including the driver mutes the Sound panel never shows.</p>
      <div className="flex flex-wrap gap-2 mb-5">
        <Layer ok={h.privacy.system} label="Microphone access" fix={() => run("p", call("allow_privacy"), "Microphone access allowed")} />
        <Layer ok={h.privacy.desktop_apps} label="Desktop apps allowed" fix={() => run("p", call("allow_privacy"), "Desktop apps allowed")} />
        <Layer ok={h.privacy.machine} label="Not blocked by policy" />
      </div>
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
                  <div className={cx("text-xs", issues.length ? "text-bad" : "text-good")}>{issues.length ? issues.join(" · ") : "Ready — nothing is silencing it"}</div>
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
                    <span className="text-sm text-ink-2 w-28 truncate" title="A control inside the driver">Driver · {x.name}</span>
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
          Not in use: {other.map((m) => `${m.name} (${m.state})`).join(" · ")}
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
