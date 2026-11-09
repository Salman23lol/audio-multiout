import { AnimatePresence, motion } from "motion/react";
import { AlertCircle, CheckCircle2, Info } from "lucide-react";
import { useStore } from "../lib/store";
import { cx } from "./kit";

export function Toasts() {
  const { toasts } = useStore();
  return (
    <div className="fixed bottom-5 right-5 z-50 flex flex-col items-end gap-2 pointer-events-none" role="status" aria-live="polite" aria-atomic="false">
      <AnimatePresence initial={false}>
        {toasts.map((t) => {
          const Icon = t.tone === "good" ? CheckCircle2 : t.tone === "bad" ? AlertCircle : Info;
          const tint = t.tone === "good" ? "bg-good-soft text-good" : t.tone === "bad" ? "bg-bad-soft text-bad" : "bg-accent-soft text-accent";
          return (
            <motion.div key={t.id} layout
              initial={{ opacity: 0, x: 40, scale: 0.95 }} animate={{ opacity: 1, x: 0, scale: 1 }} exit={{ opacity: 0, x: 40, scale: 0.95 }}
              transition={{ type: "spring", stiffness: 380, damping: 30 }}
              className="pointer-events-auto relative overflow-hidden w-[360px] max-w-[calc(100vw-40px)] rounded-[20px] bg-card border border-rule shadow-lift p-3 pr-4 flex items-start gap-3">
              <span className={cx("size-9 shrink-0 rounded-[12px] grid place-items-center", tint)}><Icon className="size-5" /></span>
              <span className="text-sm text-ink pt-2 leading-snug flex-1">{t.text}</span>
              {t.action && <button type="button" onClick={t.action.run} className="shrink-0 mt-0.5 h-8 px-3 rounded-pill bg-accent text-accent-ink text-[13px] font-medium focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus">{t.action.label}</button>}
              <motion.span className={cx("absolute left-0 bottom-0 h-[3px]", t.tone === "bad" ? "bg-bad" : t.tone === "good" ? "bg-good" : "bg-accent")}
                initial={{ width: "100%" }} animate={{ width: "0%" }} transition={{ duration: t.action ? 12 : t.tone === "bad" ? 6.5 : 3.2, ease: "linear" }} />
            </motion.div>
          );
        })}
      </AnimatePresence>
    </div>
  );
}
