/* One place for what the backend says, polled while the window is visible. */
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, errText, on, type Device, type Settings, type Status, type UpdateCheck } from "./api";

export type ToastAction = { label: string; run: () => void };
export type Toast = { id: number; text: string; tone: "good" | "bad" | "info"; action?: ToastAction };

type Store = {
  devices: Device[];
  status: Status | null;
  settings: Settings | null;
  update: UpdateCheck | null;
  setUpdate: (u: UpdateCheck | null) => void;
  refresh: () => Promise<void>;
  setSettings: (s: Settings) => void;
  toast: (text: string, tone?: Toast["tone"], action?: ToastAction) => void;
  toasts: Toast[];
  run: <T>(p: Promise<T>, ok?: string) => Promise<T | undefined>;
  visible: boolean;
  offline: boolean;
  loaded: boolean;
};

/** Keep the previous object when the new reading is identical. */
function same<T>(prev: T, next: T): T {
  return JSON.stringify(prev) === JSON.stringify(next) ? prev : next;
}

const Ctx = createContext<Store | null>(null);
export const useStore = () => {
  const s = useContext(Ctx);
  if (!s) throw new Error("store missing");
  return s;
};

export function StoreProvider({ children }: { children: ReactNode }) {
  const [devices, setDevices] = useState<Device[]>([]);
  const [status, setStatus] = useState<Status | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [update, setUpdate] = useState<UpdateCheck | null>(null);
  const [toasts, setToasts] = useState<Toast[]>([]);
  const [visible, setVisible] = useState(true);
  const seq = useRef(0);
  const [offline, setOffline] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const fails = useRef(0);
  const note = useCallback((ok: boolean) => {
    if (ok) { fails.current = 0; setOffline(false); } else if (++fails.current >= 3) setOffline(true);
  }, []);

  const toast = useCallback((text: string, tone: Toast["tone"] = "info", action?: ToastAction) => {
    const id = ++seq.current;
    setToasts((t) => [...t.slice(-2), { id, text, tone, action }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), action ? 12000 : tone === "bad" ? 6500 : 3200);
  }, []);

  const refresh = useCallback(async () => {
    const [d, s, st] = await Promise.allSettled([api.listDevices(), api.getSettings(), api.status()]);
    note(d.status === "fulfilled" || st.status === "fulfilled");
    setLoaded(true);
    if (d.status === "fulfilled") setDevices((p) => same(p, d.value));
    if (s.status === "fulfilled") setSettings((p) => same(p, s.value));
    if (st.status === "fulfilled") setStatus((p) => same(p, st.value));
  }, [note]);

  const run = useCallback(async <T,>(p: Promise<T>, ok?: string) => {
    try {
      const v = await p;
      if (ok) toast(ok, "good");
      await refresh();
      return v;
    } catch (e) {
      toast(errText(e), "bad");
      await refresh();
      return undefined;
    }
  }, [refresh, toast]);

  useEffect(() => {
    refresh();
    api.lastUpdateCheck().then(setUpdate).catch(() => {});
    const offs = [
      on<boolean>("window-visible", (v) => setVisible(v)),
      on<UpdateCheck>("update-found", (u) => setUpdate(u)),
      on("settings-changed", () => { refresh(); }),
      on("profile-applied", () => { refresh(); }),
    ];
    return () => offs.forEach((f) => f());
  }, [refresh]);

  // Status ten times a second (meters), devices and settings every few.
  // Meters need ten readings a second, but only while there is something to
  // meter. Idle, once a second is plenty to notice audio starting.
  const playing = Boolean(status?.running);
  useEffect(() => {
    document.documentElement.classList.toggle("paused", !visible);
    document.documentElement.classList.toggle("playing", playing && visible);
  }, [visible, playing]);
  useEffect(() => {
    if (!visible || document.hidden) return;
    let alive = true;
    // Only hand React a new object when something actually changed; an
    // identical reading would still re-render every page once a second.
    let last = "";
    const fast = setInterval(() => {
      api.status().then((s) => {
        const sig = JSON.stringify(s);
        note(true);
        if (alive && sig !== last) { last = sig; setStatus(s); }
      }).catch(() => note(false));
    }, playing ? 100 : 1000);
    const slow = setInterval(() => {
      api.listDevices().then((d) => alive && setDevices((p) => same(p, d))).catch(() => {});
      api.getSettings().then((s) => alive && setSettings((p) => same(p, s))).catch(() => {});
    }, 3000);
    const vis = () => { if (!document.hidden) setVisible((v) => v); };
    document.addEventListener("visibilitychange", vis);
    return () => { alive = false; clearInterval(fast); clearInterval(slow); document.removeEventListener("visibilitychange", vis); };
  }, [visible, playing, note]);

  const value = useMemo(
    () => ({ devices, status, settings, update, setUpdate, refresh, setSettings, toast, toasts, run, visible, offline, loaded }),
    [devices, status, settings, update, refresh, toast, toasts, run, visible, offline, loaded],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

/** Peak (0..1) to a 0..1 meter position on a dB scale, -60 dB at the bottom. */
export function meter(peak: number) {
  if (peak <= 0) return 0;
  const db = 20 * Math.log10(peak);
  return Math.max(0, Math.min(1, (db + 60) / 60));
}
