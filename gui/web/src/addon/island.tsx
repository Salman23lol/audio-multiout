/* The floating island: a pill at the top of the screen that grows on hover. */
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { AnimatePresence, motion } from "motion/react";
import { invoke } from "@tauri-apps/api/core";
import "../styles.css";
import { Art, Bars, Controls, type Media } from "./nowplaying-shared";

// The island is its own window, so it talks to the host directly.
const call = <T,>(method: string, params?: unknown) => invoke<T>("overlay_call", { method, params: params ?? null });

function readLook() {
  try {
    const p = JSON.parse(localStorage.getItem("amo.prefs") || "{}");
    const dark = p.mode === "dark" || (p.mode !== "light" && matchMedia("(prefers-color-scheme: dark)").matches);
    document.documentElement.dataset.mode = dark ? "dark" : "light";
    document.documentElement.dataset.font = p.font ?? "metrophobic";
  } catch { document.documentElement.dataset.mode = "dark"; }
}

function Island() {
  const [m, setM] = useState<Media | null>(null);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    readLook();
    const t = () => { if (document.hidden) return; call<Media>("state").then(setM).catch(() => {}); };
    t();
    const i = setInterval(t, 1000);
    document.addEventListener("visibilitychange", t);
    return () => { clearInterval(i); document.removeEventListener("visibilitychange", t); };
  }, []);
  const act = (a: string) => call("control", { action: a }).then(() => call<Media>("state").then(setM)).catch(() => {});
  const has = Boolean(m?.title);
  return (
    <div className="h-full w-full flex justify-center pt-1" onMouseEnter={() => setOpen(true)} onMouseLeave={() => setOpen(false)}>
      <AnimatePresence>
        {has && (
          <motion.div
            layout
            initial={{ opacity: 0, y: -20, scale: 0.8 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: -20, scale: 0.8 }}
            transition={{ type: "spring", stiffness: 420, damping: 32 }}
            data-tauri-drag-region
            className="bg-ink text-paper shadow-lift flex items-center gap-3 overflow-hidden"
            style={{ borderRadius: open ? 26 : 22, padding: open ? "10px 12px" : "6px 14px 6px 6px", height: open ? 84 : 44, width: open ? 372 : 260 }}
          >
            <Art src={m!.art} size={open ? 64 : 32} playing={m!.playing} />
            <div className="min-w-0 flex-1" data-tauri-drag-region>
              <div className="text-[13px] font-medium truncate">{m!.title}</div>
              {open && <div className="text-xs opacity-70 truncate">{m!.artist || m!.app}</div>}
            </div>
            {open ? <div className="[&_button]:text-paper [&_button:hover]:bg-paper/15"><Controls playing={m!.playing} act={act} size={14} /></div> : <Bars playing={m!.playing} />}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

document.body.style.background = "transparent";
createRoot(document.getElementById("root")!).render(<StrictMode><Island /></StrictMode>);
