import { useEffect, useRef, useState } from "react";
import { Mic, Info } from "lucide-react";
import { call, toast } from "./bridge";
import { mount } from "./shell";
import { Card, Meter, PageHead, Pill, Row, Select, Slider, Switch } from "../ui/kit";
import { meter } from "../lib/store";

type Cfg = { enabled: boolean; mic: string | null; output: string | null; denoise: boolean; gain_db: number; gate_db: number };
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
mount(<MicTools />);
