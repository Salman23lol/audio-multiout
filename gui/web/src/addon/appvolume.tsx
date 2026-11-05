import { useEffect, useRef, useState } from "react";
import { AnimatePresence, motion } from "motion/react";
import { AppWindow, RotateCcw, Volume1, Volume2, VolumeX, Zap } from "lucide-react";
import { call, toast } from "./bridge";
import { mount } from "./shell";
import { Onboarding } from "./Onboarding";
import { Card, Empty, PageHead, Pill, Segmented, cx } from "../ui/kit";
import { meter } from "../lib/store";

type App = { pid: number; exe: string; title: string; path: string; active: boolean; peak: number; volume: number; muted: boolean; boosted: boolean };

const icons = new Map<string, Promise<string>>();
const iconOf = (path: string) => {
  if (!icons.has(path)) icons.set(path, call<string>("icon", { path }).catch(() => ""));
  return icons.get(path)!;
};

function AppVolume() {
  const [apps, setApps] = useState<App[] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [q, setQ] = useState("");
  const [show, setShowRaw] = useState<"playing" | "all">(() => { try { return localStorage.getItem("appvolume.show") === "playing" ? "playing" : "all"; } catch { return "all"; } });
  const setShow = (v: "playing" | "all") => { setShowRaw(v); try { localStorage.setItem("appvolume.show", v); } catch { /* ignore */ } };
  const anyActive = useRef(true);
  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    const t = async () => {
      if (!document.hidden) {
        try { const a = await call<App[]>("list"); if (alive && a) { setApps(a); setErr(null); anyActive.current = a.some((x) => x.active); } }
        catch (e) { if (alive) setErr(String(e)); }
      }
      if (alive) timer = window.setTimeout(t, anyActive.current ? 400 : 1000);
    };
    t();
    return () => { alive = false; clearTimeout(timer); };
  }, []);
  const needle = q.trim().toLowerCase();
  const list = (apps ?? []).filter((a) => (show === "all" || a.active) && (!needle || (a.title + " " + a.exe).toLowerCase().includes(needle)));
  const body = apps === null ? (
    <Card><Empty icon={<AppWindow />} title={err ? "Could not load apps" : "Loading apps..."}>{err ?? "Looking for apps that make sound."}</Empty></Card>
  ) : null;
  return (
    <div>
      <Onboarding id="appvolume" title="App Volume" bullets={["See every app that is making sound, each with its own volume fader.","Turn down a noisy app or mute it without touching the others.","Drag past the line to boost a quiet app above 100%."]} />
      <PageHead title="App Volume" sub="Every app that makes sound, side by side. Drag a fader past the line to boost it above 100%."
        right={<div className="flex items-center gap-2">{(apps?.length ?? 0) > 6 && <input aria-label="Filter apps" value={q} onChange={(e) => setQ(e.target.value)} placeholder="Filter apps" className="h-10 w-40 rounded-pill bg-paper-2 px-4 text-sm outline-none focus-visible:ring-2 ring-focus" />}<Segmented value={show} onChange={setShow} options={[{ value: "all", label: "All apps" }, { value: "playing", label: "Playing now" }]} /></div>} />
      {err && apps !== null && <div role="alert" className="mb-3 rounded-pill bg-paper-2 px-4 py-2 text-sm text-bad">Could not refresh the list: {err}</div>}
      {body ?? (list.length === 0 ? (
        <Card><Empty icon={<AppWindow />} title={show === "playing" ? "Nothing is playing" : "No apps with sound"}>{needle ? "No app matches your filter." : "Start some music, a video or a game and it appears here."}</Empty></Card>
      ) : (
        <Card className="p-6 overflow-x-auto">
          <div className="flex gap-4 min-h-[380px]">
            <AnimatePresence initial={false}>
              {list.map((a) => <Strip key={a.pid} a={a} />)}
            </AnimatePresence>
          </div>
        </Card>
      ))}
    </div>
  );
}

/** One mixer channel: icon, live meter, a tall fader with a 100% line, mute. */
function Strip({ a }: { a: App }) {
  const [icon, setIcon] = useState("");
  const [local, setLocal] = useState<number | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const track = useRef<HTMLDivElement>(null);
  useEffect(() => { iconOf(a.path).then(setIcon); }, [a.path]);
  const v = local ?? a.volume;
  const MAX = 2;
  const send = (x: number) => {
    setLocal(x);
    clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      call("set", { pid: a.pid, volume: x }).catch((e) => toast(String(e), "bad")).finally(() => setLocal(null));
    }, 90);
  };
  const fromPointer = (clientY: number) => {
    const r = track.current!.getBoundingClientRect();
    const f = 1 - (clientY - r.top) / r.height;
    let x = Math.max(0, Math.min(MAX, f * MAX));
    if (Math.abs(x - 1) < 0.04) x = 1; // snaps to 100%
    send(Math.round(x * 100) / 100);
  };
  const boost = v > 1.001;
  const lvl = a.muted ? 0 : meter(a.peak * Math.min(v, 1));
  return (
    <motion.div layout initial={{ opacity: 0, y: 10 }} animate={{ opacity: 1, y: 0 }} exit={{ opacity: 0, scale: 0.9 }}
      className={cx("w-[104px] shrink-0 rounded-[22px] p-3 flex flex-col items-center gap-3", a.active ? "bg-paper-2" : "bg-paper-2/50")}>
      <div className="relative">
        <span className="size-12 rounded-[14px] bg-card grid place-items-center overflow-hidden shadow-card">
          {icon ? <img src={icon} alt="" className="size-9" /> : <AppWindow className="size-6 text-ink-3" />}
        </span>
        {a.active && <span className="absolute -right-1 -top-1 size-3 rounded-pill bg-good border-2 border-paper-2" />}
      </div>
      <div className="text-xs font-medium text-center leading-tight h-8 line-clamp-2 w-full" title={a.title}>{a.title}</div>
      <div className="flex-1 w-full flex justify-center gap-2 min-h-[200px]">
        <div ref={track} className="relative w-10 rounded-pill bg-sunk cursor-ns-resize touch-none select-none"
          onPointerDown={(e) => { (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId); fromPointer(e.clientY); }}
          onPointerMove={(e) => { if (e.buttons) fromPointer(e.clientY); }}
          onPointerUp={(e) => { try { (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId); } catch { /* ignore */ } }}
          onPointerCancel={(e) => { try { (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId); } catch { /* ignore */ } }}
          onDoubleClick={() => send(1)}
          onKeyDown={(e) => {
            const k = e.key;
            const n = k === "ArrowUp" || k === "ArrowRight" ? v + 0.05 : k === "ArrowDown" || k === "ArrowLeft" ? v - 0.05 : k === "PageUp" ? v + 0.25 : k === "PageDown" ? v - 0.25 : k === "Home" ? 0 : k === "End" ? MAX : k === "Enter" ? 1 : null;
            if (n === null) return;
            e.preventDefault();
            send(Math.round(Math.max(0, Math.min(MAX, n)) * 100) / 100);
          }}
          role="slider" tabIndex={0} aria-label={`${a.title} volume`} aria-valuemin={0} aria-valuemax={200} aria-valuenow={Math.round(v * 100)} aria-valuetext={`${Math.round(v * 100)}%${a.muted ? ", muted" : ""}`} aria-orientation="vertical">
          <motion.div className={cx("absolute inset-x-0 bottom-0 rounded-pill", boost ? "bg-accent-2" : "bg-accent")}
            animate={{ height: `${(v / MAX) * 100}%` }} transition={{ type: "spring", stiffness: 500, damping: 40 }} />
          <div className="absolute inset-x-[-6px] h-[2px] bg-ink-3/60 rounded" style={{ bottom: "50%" }} title="100%" />
          <motion.div className="absolute left-1/2 -translate-x-1/2 size-8 rounded-pill bg-card shadow-lift border-2 border-accent"
            animate={{ bottom: `calc(${(v / MAX) * 100}% - 16px)` }} transition={{ type: "spring", stiffness: 500, damping: 40 }} />
        </div>
        <div className="w-2 rounded-pill bg-sunk overflow-hidden flex flex-col justify-end">
          <div className="w-full rounded-pill transition-[height] duration-100" style={{ height: `${lvl * 100}%`, background: "linear-gradient(0deg, var(--good), var(--good) 60%, var(--warn) 85%, var(--bad))" }} />
        </div>
      </div>
      <div className={cx("font-mono text-sm tnum", boost && "text-accent-2 font-semibold")}>{Math.round(v * 100)}%</div>
      {boost && <Pill tone="accent"><Zap className="size-3" />Boost</Pill>}
      <div className="flex gap-1">
        <button aria-label={`${a.muted ? "Unmute" : "Mute"} ${a.title}`} aria-pressed={a.muted} onClick={() => call("mute", { pid: a.pid, muted: !a.muted }).catch((e) => toast(String(e), "bad"))}
          className={cx("size-9 rounded-pill grid place-items-center", a.muted ? "bg-bad text-accent-ink" : "bg-card text-ink-2 hover:text-ink")}>
          {a.muted ? <VolumeX className="size-4" /> : v < 0.5 ? <Volume1 className="size-4" /> : <Volume2 className="size-4" />}
        </button>
        <button aria-label={`Reset ${a.title} to 100%`} title="Back to 100%" onClick={() => send(1)} className="size-9 rounded-pill grid place-items-center bg-card text-ink-3 hover:text-ink">
          <RotateCcw className="size-4" />
        </button>
      </div>
    </motion.div>
  );
}

mount(<AppVolume />);
