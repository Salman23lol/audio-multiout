import { AnimatePresence, motion } from "motion/react";
import { Loader2, Trash2 } from "lucide-react";
import { useState } from "react";
import { api, errText } from "../lib/api";
import { useStore } from "../lib/store";
import { Button, Card, Switch, spring } from "./kit";

/** Remove Audio Chill from inside the app: no wizard, one confirmation. */
export function Uninstall() {
  const { toast } = useStore();
  const [open, setOpen] = useState(false);
  const [keep, setKeep] = useState(true);
  const [busy, setBusy] = useState(false);
  return (
    <Card className="p-6 lg:col-span-2">
      <div className="flex flex-wrap items-center gap-4">
        <div className="flex-1 min-w-[240px]">
          <h2 className="text-xl">Remove Audio Chill</h2>
          <p className="text-sm text-ink-3">Takes it off this PC: the app, its add-ons and the startup entry. Your audio goes back to normal.</p>
        </div>
        <Button tone="danger" icon={<Trash2 className="size-4" />} onClick={() => setOpen(true)}>Uninstall…</Button>
      </div>
      <AnimatePresence>
        {open && (
          <motion.div className="fixed inset-0 z-40 grid place-items-center bg-ink/40 backdrop-blur-sm p-6" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} onClick={() => !busy && setOpen(false)}>
            <motion.div initial={{ scale: 0.94 }} animate={{ scale: 1 }} exit={{ scale: 0.96 }} transition={spring} onClick={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-label="Uninstall Audio Chill" onKeyDown={(e) => { if (e.key === "Escape" && !busy) setOpen(false); }}
              className="w-full max-w-[440px] rounded-[26px] bg-card shadow-lift p-7">
              <h2 className="text-2xl">Uninstall Audio Chill?</h2>
              <p className="text-sm text-ink-2 mt-2">The app closes and is removed in the background. Nothing else on your PC is touched.</p>
              <label className="flex items-center justify-between gap-4 mt-5 rounded-[16px] bg-paper-2 p-4">
                <span><span className="font-medium block">Keep my settings</span><span className="text-xs text-ink-3">Devices, profiles, presets and key mappings come back if you reinstall.</span></span>
                <Switch label="Keep settings" on={keep} onChange={setKeep} />
              </label>
              <div className="flex justify-end gap-2 mt-6">
                <Button tone="ghost" autoFocus disabled={busy} onClick={() => setOpen(false)}>Cancel</Button>
                <Button tone="danger" disabled={busy} icon={busy ? <Loader2 className="size-4 animate-spin" /> : <Trash2 className="size-4" />}
                  onClick={async () => {
                    setBusy(true);
                    try { await api.uninstallSteps(keep); await api.runUninstaller(); }
                    catch (e) { toast(errText(e), "bad"); setBusy(false); }
                  }}>{busy ? "Removing…" : "Uninstall"}</Button>
              </div>
            </motion.div>
          </motion.div>
        )}
      </AnimatePresence>
    </Card>
  );
}
