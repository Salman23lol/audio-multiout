import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { LogOut, Monitor, Power, Volume2, VolumeX } from "lucide-react";
import "./styles.css";
import "./lib/prefs";
import { api, type RoomsState } from "./lib/api";
import { cx } from "./ui/kit";

/* The floating room pill: exists only while the window is hidden and a room is live. */
function Mini() {
  const [r, setR] = useState<RoomsState | null>(null);
  useEffect(() => {
    const tick = () => api.roomsState().then(setR).catch(() => {});
    tick();
    const t = setInterval(tick, 1000);
    let timer: number | undefined;
    const win = getCurrentWindow();
    const un = win.onMoved(() => {
      clearTimeout(timer);
      timer = window.setTimeout(async () => {
        const [pos, scale] = await Promise.all([win.outerPosition(), win.scaleFactor()]);
        api.setMiniPosition(pos.x / scale, pos.y / scale).catch(() => {});
      }, 500);
    });
    return () => { clearInterval(t); un.then((f) => f()); };
  }, []);
  const host = r?.hosting, listen = r?.listening;
  if (!host && !listen) return null;
  const name = host ? host.room : listen!.room || "Room";
  const sub = host ? (host.receivers.length ? `${host.receivers.length} listening` : "nobody listening yet") : listen!.muted ? "muted here" : listen!.device;
  const tone = host || listen?.state === "playing" ? "bg-good" : listen?.state === "reconnecting" ? "bg-warn" : "bg-ink-3";
  const btn = "size-8 rounded-pill grid place-items-center hover:bg-paper-2 transition-colors";
  return (
    <div data-tauri-drag-region className="m-2 h-[76px] rounded-[24px] bg-card shadow-lift border border-rule flex items-center gap-3 px-4">
      <span className={cx("relative size-2.5 rounded-pill ping text-good", tone)} />
      <button className="min-w-0 flex-1 text-left" onClick={() => api.openMainWindow("rooms")}>
        <div className="font-medium truncate">{name}</div>
        <div className="text-xs text-ink-3 truncate">{sub}</div>
      </button>
      <button className={btn} title="Open the app" onClick={() => api.openMainWindow(null)}><Monitor className="size-4" /></button>
      {listen && (
        <button className={btn} title={listen.muted ? "Unmute" : "Mute"} onClick={() => api.setRoomVolume(null, !listen.muted)}>
          {listen.muted ? <VolumeX className="size-4" /> : <Volume2 className="size-4" />}
        </button>
      )}
      <button className={cx(btn, "text-bad hover:bg-bad-soft")} title={host ? "Close room" : "Leave"} onClick={() => (host ? api.stopHosting() : api.leaveRoom())}>
        {host ? <Power className="size-4" /> : <LogOut className="size-4" />}
      </button>
    </div>
  );
}

createRoot(document.getElementById("root")!).render(<StrictMode><Mini /></StrictMode>);
