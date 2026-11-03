import { useEffect, useRef, useState } from "react";
import { motion } from "motion/react";
import { AppWindow, Volume2, VolumeX, Zap } from "lucide-react";
import { call, toast } from "./bridge";
import { mount } from "./shell";
import { Card, Empty, PageHead, Pill, Slider, cx } from "../ui/kit";

type App = { pid: number; exe: string; active: boolean; volume: number; muted: boolean; boosted: boolean };
const pretty = (exe: string) => { const b = exe.replace(/\.exe$/i, ""); return b.charAt(0).toUpperCase() + b.slice(1); };

function AppVolume() {
  const [apps, setApps] = useState<App[]>([]);
  const [local, setLocal] = useState<Record<number, number>>({});
  const timers = useRef<Record<number, number>>({});
  useEffect(() => {
    const t = () => call<App[]>("list").then(setApps).catch(() => {});
    t();
    const i = setInterval(t, 1500);
    return () => clearInterval(i);
  }, []);
  const set = (a: App, v: number) => {
    setLocal((l) => ({ ...l, [a.pid]: v }));
    clearTimeout(timers.current[a.pid]);
    timers.current[a.pid] = window.setTimeout(() => {
      call("set", { pid: a.pid, volume: v })
        .then(() => setLocal((l) => { const n = { ...l }; delete n[a.pid]; return n; }))
        .catch((e) => { toast(String(e), "bad"); setLocal((l) => { const n = { ...l }; delete n[a.pid]; return n; }); });
    }, 120);
  };
  return (
    <div>
      <PageHead title="App Volume" sub="A slider for every app making sound. Drag past 100% to boost a quiet one." />
      {apps.length === 0 ? (
        <Card><Empty icon={<AppWindow />} title="No apps are playing">Start some music, a video or a game and it will appear here.</Empty></Card>
      ) : (
        <div className="grid gap-3">
          {apps.map((a, i) => {
            const v = local[a.pid] ?? a.volume;
            const boost = v > 1.001;
            return (
              <motion.div key={a.pid} initial={{ opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: i * 0.03 }}>
                <Card className="p-4 pl-5 flex items-center gap-4">
                  <span className={cx("size-11 shrink-0 rounded-[14px] grid place-items-center font-display text-lg", a.active ? "bg-accent text-accent-ink" : "bg-paper-2 text-ink-3")}>
                    {pretty(a.exe).charAt(0)}
                  </span>
                  <div className="w-44 min-w-0">
                    <div className="font-medium truncate">{pretty(a.exe)}</div>
                    <div className="text-xs text-ink-3">{a.active ? "Playing" : "Quiet"}</div>
                  </div>
                  <div className="flex-1 min-w-0 relative">
                    <Slider label={`${a.exe} volume`} value={v} min={0} max={3} step={0.01} accent={boost ? "accent-2" : "accent"} onChange={(x) => set(a, x)} />
                    <span className="absolute -top-1 h-1.5 w-px bg-ink-3/50 pointer-events-none" style={{ left: "33.3%" }} />
                  </div>
                  <span className="w-20 text-right font-mono text-sm tnum">{Math.round(v * 100)}%</span>
                  {boost && <Pill tone="accent"><Zap className="size-3" />Boost</Pill>}
                  <button aria-label={a.muted ? "Unmute" : "Mute"} onClick={() => call("mute", { pid: a.pid, muted: !a.muted }).catch((e) => toast(String(e), "bad"))}
                    className={cx("size-9 rounded-pill grid place-items-center", a.muted ? "bg-bad-soft text-bad" : "text-ink-3 hover:bg-paper-2")}>
                    {a.muted ? <VolumeX className="size-[18px]" /> : <Volume2 className="size-[18px]" />}
                  </button>
                </Card>
              </motion.div>
            );
          })}
        </div>
      )}
    </div>
  );
}
mount(<AppVolume />);
