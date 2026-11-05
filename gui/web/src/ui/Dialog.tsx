/* The app's own confirm dialog, replacing window.confirm. Call ask() from anywhere. */
import { AnimatePresence, motion } from "motion/react";
import { AlertTriangle, HelpCircle } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button, spring } from "./kit";

export type Ask = { title: string; body?: string; ok?: string; cancel?: string; danger?: boolean };
type Pending = Ask & { resolve: (v: boolean) => void; opener?: HTMLElement | null };

let push: ((p: Pending) => void) | null = null;

/** Ask the user something; resolves true for the confirm button. */
export function ask(q: Ask): Promise<boolean> {
  return new Promise((resolve) => (push ? push({ ...q, resolve, opener: document.activeElement as HTMLElement | null }) : resolve(window.confirm(q.title))));
}

export function DialogHost() {
  const [p, setP] = useState<Pending | null>(null);
  useEffect(() => { push = setP; return () => { push = null; }; }, []);
  const box = useRef<HTMLDivElement>(null);
  const done = (v: boolean) => { p?.resolve(v); setP(null); };
  useEffect(() => {
    if (!p) return;
    const prev = p.opener;
    const k = (e: KeyboardEvent) => {
      if (e.key === "Escape") { e.stopImmediatePropagation(); done(false); }
      else if (e.key === "Enter" && !(e.target instanceof HTMLButtonElement)) done(true);
      else if (e.key === "Tab" && box.current) {
        const f = Array.from(box.current.querySelectorAll<HTMLElement>("button:not([disabled])"));
        if (!f.length) return;
        const i = f.indexOf(document.activeElement as HTMLElement);
        if (e.shiftKey && i <= 0) { e.preventDefault(); f[f.length - 1].focus(); }
        else if (!e.shiftKey && (i === -1 || i === f.length - 1)) { e.preventDefault(); f[0].focus(); }
      }
    };
    window.addEventListener("keydown", k);
    return () => { window.removeEventListener("keydown", k); if (prev?.isConnected) prev.focus(); };
  }, [p]);
  return (
    <AnimatePresence>
      {p && (
        <motion.div className="fixed inset-0 z-50 grid place-items-center bg-ink/45 backdrop-blur-sm p-6" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} onClick={() => done(false)}>
          <motion.div ref={box} role="alertdialog" aria-modal="true" aria-label={p.title}
            initial={{ scale: 0.9, y: 16, opacity: 0 }} animate={{ scale: 1, y: 0, opacity: 1 }} exit={{ scale: 0.95, opacity: 0 }} transition={spring}
            onClick={(e) => e.stopPropagation()} className="w-full max-w-[420px] rounded-[26px] bg-card shadow-lift p-7">
            <span className={"size-12 rounded-[16px] grid place-items-center " + (p.danger ? "bg-bad-soft text-bad" : "bg-accent-soft text-accent")}>
              {p.danger ? <AlertTriangle className="size-6" /> : <HelpCircle className="size-6" />}
            </span>
            <h2 className="text-2xl mt-4">{p.title}</h2>
            {p.body && <p className="text-sm text-ink-2 mt-2">{p.body}</p>}
            <div className="flex justify-end gap-2 mt-7">
              <Button tone="ghost" onClick={() => done(false)}>{p.cancel ?? "Cancel"}</Button>
              <Button tone={p.danger ? "danger" : "primary"} autoFocus onClick={() => done(true)}>{p.ok ?? "OK"}</Button>
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  );
}
