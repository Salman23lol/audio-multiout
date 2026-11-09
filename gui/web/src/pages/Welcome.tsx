import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { AlertCircle, Check, CheckCircle2, Loader2, RotateCcw, Sparkles } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Logo, type View } from "../App";
import { api, errText, on, type QuickSetupProgress, type QuickSetupResult } from "../lib/api";
import { prettyName } from "../lib/audio";
import { preselect, STEP_LABELS } from "../lib/quicksetup";
import { meter, useStore } from "../lib/store";
import { DeviceIcon } from "../ui/DeviceIcon";
import { Button, Meter, cx } from "../ui/kit";

type Phase = "pick" | "running" | "result";

const CABLE_STAGE: Record<string, string> = {
  downloading: "Downloading VB-CABLE…",
  extracting: "Unpacking…",
  installing: "Installing — choose Yes when Windows asks",
  waiting: "Waiting for Windows to show the cable…",
  done: "Cable installed",
};

/** First run: pick outputs, one button, done. */
export function Welcome({ go }: { go: (v: View) => void }) {
  const { run, devices, status, settings, refresh } = useStore();
  const reduce = useReducedMotion();
  const box = useRef<HTMLDivElement>(null);
  const real = devices.filter((d) => !d.is_cable);
  const [chosen, setChosen] = useState<string[] | null>(null);
  const [phase, setPhase] = useState<Phase>("pick");
  const [steps, setSteps] = useState<Record<string, string>>({});
  const [current, setCurrent] = useState<string | null>(null);
  const [result, setResult] = useState<QuickSetupResult | null>(null);
  const resumed = useRef(false);

  // Pre-tick every real output once the list has arrived.
  useEffect(() => { if (chosen === null && devices.length) setChosen(preselect(devices)); }, [devices, chosen]);

  useEffect(() => {
    const a = on<QuickSetupProgress>("quick-setup", (p) => {
      if (p.step === "done") { setCurrent(null); return; }
      setCurrent(p.step);
      if (p.detail) setSteps((s) => ({ ...s, [p.step]: p.detail }));
    });
    const b = on<string>("cable-stage", (stage) => setSteps((s) => ({ ...s, cable: CABLE_STAGE[stage] ?? s.cable })));
    return () => { a(); b(); };
  }, []);

  const setUp = async (targets: string[]) => {
    setPhase("running"); setSteps({}); setCurrent(null); setResult(null);
    try {
      setResult(await api.quickSetup(targets, settings?.latency_ms ?? 0));
    } catch (e) {
      setResult({ outcome: "failed", message: errText(e), cable: null, targets: [], default_note: null, single_output: false });
    }
    setPhase("result");
    refresh();
  };

  // After the restart Windows needed: carry on by ourselves.
  useEffect(() => {
    if (settings?.setup_pending && !resumed.current) { resumed.current = true; setUp(settings.targets); }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settings?.setup_pending]);

  const close = () => run(api.setOnboarded(true));

  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    const h = (e: KeyboardEvent) => {
      if (e.key === "Escape" && phase !== "running") { close(); return; }
      if (e.key !== "Tab" || !box.current) return;
      const f = [...box.current.querySelectorAll<HTMLElement>("button:not([disabled]),[href],input,select,textarea")];
      if (!f.length) return;
      const a = document.activeElement as HTMLElement | null;
      if (!a || !box.current.contains(a)) { e.preventDefault(); f[0].focus(); }
      else if (e.shiftKey && a === f[0]) { e.preventDefault(); f[f.length - 1].focus(); }
      else if (!e.shiftKey && a === f[f.length - 1]) { e.preventDefault(); f[0].focus(); }
    };
    window.addEventListener("keydown", h);
    return () => { window.removeEventListener("keydown", h); before?.focus?.(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [phase]);

  const picked = chosen ?? [];
  const toggle = (n: string) => setChosen(picked.includes(n) ? picked.filter((x) => x !== n) : [...picked, n]);
  const ok = result?.outcome === "done";
  const anim = {
    initial: { opacity: 0, x: reduce ? 0 : 20 }, animate: { opacity: 1, x: 0 }, exit: { opacity: 0, x: reduce ? 0 : -20 },
    transition: { duration: reduce ? 0.01 : 0.22 },
  };
  const cur = STEP_LABELS.findIndex((x) => x.id === current);

  return (
    <motion.div ref={box} role="dialog" aria-modal="true" aria-label="Quick setup" className="fixed inset-0 z-40 grid place-items-center bg-ink/40 backdrop-blur-sm p-6 overflow-y-auto" initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={reduce ? { duration: 0 } : undefined}>
      <motion.div initial={reduce ? false : { scale: 0.92, y: 20 }} animate={{ scale: 1, y: 0 }} transition={reduce ? { duration: 0 } : { type: "spring", stiffness: 300, damping: 26 }}
        className="relative overflow-hidden w-full max-w-[600px] rounded-[30px] bg-card shadow-lift p-9">
        <div className="blob size-60 -top-24 -right-16 bg-accent" />
        <div className="relative">
          <div className="flex items-center gap-3">
            <Logo playing={ok} size={44} />
            <p className="text-xs text-ink-3 leading-snug">Audio Chill plays your PC's sound on several outputs at once, with an equaliser on the way. Add-ons live on the Add-ons page.</p>
          </div>
          <AnimatePresence mode="wait">
            {phase === "pick" && (
              <motion.div key="pick" {...anim}>
                <h2 className="text-[32px] leading-tight mt-6">Let's set up your sound</h2>
                <p className="text-ink-2 mt-2">Pick where you want to hear your PC. We'll handle the rest.</p>
                <div role="group" aria-label="Outputs" className="grid sm:grid-cols-2 gap-3 mt-5 max-h-[300px] overflow-y-auto p-0.5">
                  {real.length === 0 && <p className="text-sm text-ink-3">Looking for your outputs…</p>}
                  {real.map((d) => {
                    const sel = picked.includes(d.name);
                    const p = prettyName(d.name);
                    return (
                      <button key={d.name} type="button" role="checkbox" aria-checked={sel} onClick={() => toggle(d.name)}
                        className={cx("text-left rounded-[18px] border p-3.5 flex items-center gap-3 transition-colors outline-none focus-visible:ring-2 focus-visible:ring-focus",
                          sel ? "border-accent bg-accent-soft" : "border-rule bg-paper-2 hover:bg-sunk")}>
                        <span className={cx("size-10 shrink-0 rounded-[12px] grid place-items-center", sel ? "bg-accent text-accent-ink" : "bg-sunk text-ink-2")}><DeviceIcon name={d.name} /></span>
                        <span className="min-w-0 flex-1">
                          <span className="block text-sm text-ink truncate">{p.title}</span>
                          <span className="block text-xs text-ink-3 truncate">{p.kind || d.detail}</span>
                        </span>
                        <span className={cx("size-5 shrink-0 rounded-full grid place-items-center border", sel ? "bg-accent border-accent text-accent-ink" : "border-rule")}>{sel && <Check className="size-3.5" />}</span>
                      </button>
                    );
                  })}
                </div>
                {picked.length === 1 && <p className="text-xs text-ink-3 mt-3">With one output you still get the equaliser. Playing on several at once needs two or more.</p>}
                <div className="flex items-center gap-2 mt-7">
                  <Button tone="ghost" onClick={() => { close(); go("audio"); }}>I'll do it myself</Button>
                  <span className="flex-1" />
                  <Button tone="primary" size="lg" autoFocus disabled={!picked.length} onClick={() => setUp(picked)} icon={<Sparkles className="size-4" />}>Set it up for me</Button>
                </div>
              </motion.div>
            )}

            {phase === "running" && (
              <motion.div key="run" {...anim} aria-live="polite">
                <h2 className="text-[32px] leading-tight mt-6">Setting things up…</h2>
                <p className="text-ink-2 mt-2">This usually takes under a minute. If Windows asks for permission, choose Yes.</p>
                <ul className="mt-5 space-y-2.5">
                  {STEP_LABELS.filter((s) => s.id !== "cable" || steps.cable || current === "cable").map((s, _i) => {
                    const idx = STEP_LABELS.findIndex((x) => x.id === s.id);
                    const done = cur >= 0 && idx < cur;
                    const now = s.id === current;
                    return (
                      <li key={s.id} className="flex items-start gap-3">
                        <span className={cx("size-6 shrink-0 rounded-full grid place-items-center", done ? "bg-good-soft text-good" : now ? "bg-accent-soft text-accent" : "bg-sunk text-ink-3")}>
                          {done ? <Check className="size-3.5" /> : now ? <Loader2 className={cx("size-3.5", !reduce && "animate-spin")} /> : <span className="size-1.5 rounded-full bg-current" />}
                        </span>
                        <span className="text-sm">
                          <span className={now ? "text-ink" : "text-ink-2"}>{s.label}</span>
                          {steps[s.id] && <span className="block text-xs text-ink-3">{steps[s.id]}</span>}
                        </span>
                      </li>
                    );
                  })}
                </ul>
              </motion.div>
            )}

            {phase === "result" && result && ok && (
              <motion.div key="ok" {...anim}>
                <h2 className="text-[32px] leading-tight mt-6 flex items-center gap-3"><CheckCircle2 className="size-8 text-good" />You're all set</h2>
                <p className="text-ink-2 mt-2">Play something to test — each output's meter should move.</p>
                <ul className="mt-5 space-y-3">
                  {result.targets.map((n) => {
                    const lv = status?.levels.find((l) => l.name === n);
                    return (
                      <li key={n} className="flex items-center gap-3">
                        <span className="size-9 shrink-0 rounded-[12px] grid place-items-center bg-sunk text-ink-2"><DeviceIcon name={n} /></span>
                        <span className="min-w-0 flex-1">
                          <span className="block text-sm text-ink truncate">{prettyName(n).title}</span>
                          <Meter value={meter(lv?.peak ?? 0)} muted={lv?.muted} className="mt-1.5" />
                        </span>
                      </li>
                    );
                  })}
                </ul>
                {result.single_output && <p className="text-xs text-ink-3 mt-3">You have one output, so for now you get the equaliser. Connect a second one (Bluetooth headphones, a TV…) to hear both at once.</p>}
                {result.default_note && (
                  <div className="mt-4 rounded-[16px] bg-warn-soft text-ink p-3 text-sm flex items-center gap-3">
                    <AlertCircle className="size-5 shrink-0 text-warn" /><span className="flex-1">{result.default_note.split(" (")[0]}</span>
                    <Button size="sm" tone="soft" onClick={() => run(api.openOutputSettings())}>Open Sound settings</Button>
                  </div>
                )}
                <div className="flex items-center mt-7"><span className="flex-1" /><Button tone="primary" size="lg" autoFocus onClick={close}>Done</Button></div>
              </motion.div>
            )}

            {phase === "result" && result && !ok && (
              <motion.div key="bad" {...anim}>
                <h2 className="text-[32px] leading-tight mt-6">{result.outcome === "restart" ? "One restart needed" : result.outcome === "declined" ? "Permission needed" : "That didn't work"}</h2>
                <p className="text-ink-2 mt-3">{result.message}</p>
                <div className="flex items-center gap-2 mt-7">
                  <Button tone="ghost" onClick={close}>{result.outcome === "restart" ? "OK, I'll restart" : "Skip for now"}</Button>
                  <span className="flex-1" />
                  {result.outcome !== "restart" && <Button tone="primary" autoFocus icon={<RotateCcw className="size-4" />} onClick={() => setPhase("pick")}>Try again</Button>}
                </div>
              </motion.div>
            )}
          </AnimatePresence>
        </div>
      </motion.div>
    </motion.div>
  );
}
