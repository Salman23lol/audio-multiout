import { AnimatePresence, motion } from "motion/react";
import { Download, Loader2, RotateCw, ShieldCheck, X } from "lucide-react";
import { useEffect, useState } from "react";
import { api, errText, on, type UpdateProgress } from "../lib/api";
import { useStore } from "../lib/store";
import { useAddons } from "../lib/addons";
import { Button } from "./kit";

/** Live update state, shared by the bar and the About page. */
export function useUpdateProgress() {
  const [p, setP] = useState<UpdateProgress | null>(null);
  useEffect(() => {
    api.updateProgress().then(setP).catch(() => {});
    return on<UpdateProgress>("update-progress", setP);
  }, []);
  return p;
}

const mb = (b: number) => (b / 1048576).toFixed(1);

/** A slim bar at the top of the window while an update downloads, and a
 * "Restart to update" prompt once it is verified. The app keeps working. */
export function UpdateBar() {
  const p = useUpdateProgress();
  const { update, toast } = useStore();
  const { updateRun, progress } = useAddons();
  const [hidden, setHidden] = useState(false);
  const failed = !hidden && p?.stage === "error";
  const show = !hidden && p && (p.stage !== "error" || failed);
  const pct = p && p.total ? Math.min(100, (p.received / p.total) * 100) : 0;
  if (updateRun) {
    const cur = Object.values(progress).find((x) => x.stage === "downloading" && x.total);
    const pc = cur ? Math.min(100, (cur.received / cur.total) * 100) : 0;
    return (
      <div className="px-3">
        <div className="relative overflow-hidden rounded-[18px] bg-accent-soft flex items-center gap-3 px-4 py-2.5 mb-2">
          <motion.div className="absolute inset-y-0 left-0 bg-accent/15" animate={{ width: `${pc}%` }} transition={{ duration: 0.25 }} />
          <span className="relative grid place-items-center size-8 rounded-pill bg-accent text-accent-ink"><Loader2 className="size-4 animate-spin" /></span>
          <div className="relative flex-1 min-w-0 text-sm" role="status" aria-live="polite">Updating {updateRun.name} {updateRun.index}/{updateRun.total}</div>
        </div>
      </div>
    );
  }
  return (
    <AnimatePresence>
      {show && (
        <motion.div initial={{ height: 0, opacity: 0 }} animate={{ height: "auto", opacity: 1 }} exit={{ height: 0, opacity: 0 }} className="px-3 overflow-hidden">
          <div className="relative overflow-hidden rounded-[18px] bg-accent-soft flex items-center gap-3 px-4 py-2.5 mb-2">
            {p!.stage === "downloading" && <motion.div className="absolute inset-y-0 left-0 bg-accent/15" animate={{ width: `${pct}%` }} transition={{ duration: 0.25 }} />}
            <span className="relative grid place-items-center size-8 rounded-pill bg-accent text-accent-ink">
              {p!.stage === "ready" ? <RotateCw className="size-4" /> : p!.stage === "verifying" ? <ShieldCheck className="size-4" /> : p!.stage === "installing" ? <Loader2 className="size-4 animate-spin" /> : <Download className="size-4" />}
            </span>
            <div className="relative flex-1 min-w-0 text-sm" role="status" aria-live="polite">
              {p!.stage === "downloading" && <>Downloading version {p!.version} · <span className="font-mono tnum">{mb(p!.received)} / {mb(p!.total)} MB</span> — keep using the app</>}
              {p!.stage === "verifying" && <>Checking the download is genuine…</>}
              {p!.stage === "ready" && <><b className="font-medium">Version {p!.version} is ready.</b> Restart to finish — it takes a few seconds and your audio comes right back.</>}
              {p!.stage === "error" && <><b className="font-medium">The update didn't finish.</b> {p!.error ?? "Something went wrong."}</>}
              {p!.stage === "installing" && <>Installing version {p!.version}… Audio Chill will reopen by itself.</>}
            </div>
            {p!.stage === "ready" && (
              <Button size="sm" tone="primary" onClick={() => api.applyUpdate().catch((e) => toast(errText(e), "bad"))}>Restart now</Button>
            )}
            {p!.stage === "error" && (
              <Button size="sm" tone="primary" onClick={() => api.installUpdate().catch((e) => toast(errText(e), "bad"))}>Retry</Button>
            )}
            {(p!.stage === "ready" || p!.stage === "error") && (
              <button aria-label="Later" title="Later — it installs next time you quit" onClick={() => setHidden(true)} className="relative size-8 grid place-items-center rounded-pill hover:bg-card text-ink-3"><X className="size-4" /></button>
            )}
          </div>
        </motion.div>
      )}
      {!show && !hidden && update?.newer && !p && null}
    </AnimatePresence>
  );
}
