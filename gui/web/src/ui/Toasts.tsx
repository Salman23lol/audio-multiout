import { AnimatePresence, motion } from "motion/react";
import { CheckCircle2, AlertCircle, Info } from "lucide-react";
import { useStore } from "../lib/store";
import { cx } from "./kit";

export function Toasts() {
  const { toasts } = useStore();
  return (
    <div className="fixed bottom-5 left-1/2 -translate-x-1/2 z-50 flex flex-col items-center gap-2 pointer-events-none" aria-live="polite">
      <AnimatePresence>
        {toasts.map((t) => {
          const Icon = t.tone === "good" ? CheckCircle2 : t.tone === "bad" ? AlertCircle : Info;
          return (
            <motion.div
              key={t.id}
              layout
              initial={{ opacity: 0, y: 24, scale: 0.9 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={{ opacity: 0, y: 10, scale: 0.95 }}
              transition={{ type: "spring", stiffness: 380, damping: 28 }}
              className="pointer-events-auto flex items-center gap-2.5 max-w-[560px] rounded-pill bg-ink text-paper pl-3 pr-5 py-2.5 shadow-lift text-sm"
            >
              <Icon className={cx("size-[18px] shrink-0", t.tone === "good" && "text-good", t.tone === "bad" && "text-bad")} />
              <span>{t.text}</span>
            </motion.div>
          );
        })}
      </AnimatePresence>
    </div>
  );
}
