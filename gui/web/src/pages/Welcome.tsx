import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { ArrowRight } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Logo, type View } from "../App";
import { api } from "../lib/api";
import { useStore } from "../lib/store";
import { Button } from "../ui/kit";

const STEPS = [
  { title: "Welcome to Audio Chill.", body: "Windows plays to one device at a time. Audio Chill copies it to as many as you like — headphones and speakers together, in sync." },
  { title: "Shape it on the way.", body: "An equaliser and a handful of effects sit between the source and your outputs. Turn them on when you want them." },
  { title: "One free helper: a virtual cable.", body: "To capture what your PC plays, Audio Chill uses a free virtual audio cable (VB-CABLE). You can install it in one click from the install card at the top of the Audio page.", cable: true },
  { title: "Add only what you want.", body: "Keyboard Mapper, Cursor Manager and more are add-ons. Get them from the Add-ons page, switch them off, or remove them any time." },
];

export function Welcome({ go }: { go: (v: View) => void }) {
  const { run } = useStore();
  const [i, setI] = useState(0);
  const last = i === STEPS.length - 1;
  const reduce = useReducedMotion();
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    const h = (e: KeyboardEvent) => {
      if (e.key === "Escape") { run(api.setOnboarded(true)); return; }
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
  }, [run]);
  return (
    <motion.div ref={box} role="dialog" aria-modal="true" aria-label="Welcome to Audio Chill" className="fixed inset-0 z-40 grid place-items-center bg-ink/40 backdrop-blur-sm p-6" initial={{ opacity: 0 }} animate={{ opacity: 1 }} transition={reduce ? { duration: 0 } : undefined}>
      <motion.div initial={reduce ? false : { scale: 0.92, y: 20 }} animate={{ scale: 1, y: 0 }} transition={reduce ? { duration: 0 } : { type: "spring", stiffness: 300, damping: 26 }}
        className="relative overflow-hidden w-full max-w-[520px] rounded-[30px] bg-card shadow-lift p-9">
        <div className="blob size-60 -top-24 -right-16 bg-accent" />
        <div className="relative">
          <Logo playing size={48} />
          <AnimatePresence mode="wait">
            <motion.div key={i} initial={{ opacity: 0, x: reduce ? 0 : 20 }} animate={{ opacity: 1, x: 0 }} exit={{ opacity: 0, x: reduce ? 0 : -20 }} transition={{ duration: reduce ? 0.01 : 0.22 }}>
              <h2 className="text-[34px] leading-tight mt-6">{STEPS[i].title}</h2>
              <p className="text-ink-2 mt-3">{STEPS[i].body}</p>
            </motion.div>
          </AnimatePresence>
          <div className="flex items-center gap-2 mt-8">
            {STEPS.map((_, k) => <motion.span key={k} animate={{ width: k === i ? 24 : 8 }} transition={reduce ? { duration: 0 } : undefined} className="h-2 rounded-pill bg-accent" style={{ opacity: k === i ? 1 : 0.3 }} />)}
            <span className="flex-1" />
            <Button tone="ghost" onClick={() => run(api.setOnboarded(true))}>Skip</Button>
            {"cable" in STEPS[i] && <Button tone="ghost" onClick={() => { run(api.setOnboarded(true)); go("audio"); }}>Open Audio page</Button>}
            <Button tone="primary" autoFocus onClick={() => (last ? run(api.setOnboarded(true)) : setI(i + 1))}>
              {last ? "Let's go" : "Next"} <ArrowRight className="size-4" />
            </Button>
          </div>
        </div>
      </motion.div>
    </motion.div>
  );
}
