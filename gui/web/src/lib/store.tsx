/* One place for what the backend says, polled while the window is visible. */
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api, errText, on, type Device, type Settings, type Status, type UpdateCheck } from "./api";

export type Toast = { id: number; text: string; tone: "good" | "bad" | "info" };

type Store = {
  devices: Device[];
  status: Status | null;
  settings: Settings | null;
  update: UpdateCheck | null;
  setUpdate: (u: UpdateCheck | null) => void;
  refresh: () => Promise<void>;
  setSettings: (s: Settings) => void;
  toast: (text: string, tone?: Toast["tone"]) => void;
  toasts: Toast[];
  run: <T>(p: Promise<T>, ok?: string) => Promise<T | undefined>;
  visible: boolean;
};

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

  const toast = useCallback((text: string, tone: Toast["tone"] = "info") => {
    const id = ++seq.current;
    setToasts((t) => [...t.slice(-2), { id, text, tone }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), tone === "bad" ? 6500 : 3200);
  }, []);

  const refresh = useCallback(async () => {
    const [d, s, st] = await Promise.allSettled([api.listDevices(), api.getSettings(), api.status()]);
    if (d.status === "fulfilled") setDevices(d.value);
    if (s.status === "fulfilled") setSettings(s.value);
    if (st.status === "fulfilled") setStatus(st.value);
  }, []);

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
    ];
    return () => offs.forEach((f) => f());
  }, [refresh]);

  // Status ten times a second (meters), devices and settings every few.
  useEffect(() => {
    if (!visible) return;
    let alive = true;
    const fast = setInterval(() => { api.status().then((s) => alive && setStatus(s)).catch(() => {}); }, 100);
    const slow = setInterval(() => {
      api.listDevices().then((d) => alive && setDevices(d)).catch(() => {});
      api.getSettings().then((s) => alive && setSettings(s)).catch(() => {});
    }, 3000);
    return () => { alive = false; clearInterval(fast); clearInterval(slow); };
  }, [visible]);

  const value = useMemo(
    () => ({ devices, status, settings, update, setUpdate, refresh, setSettings, toast, toasts, run, visible }),
    [devices, status, settings, update, refresh, toast, toasts, run, visible],
  );
  return <Ctx.Provider value={value}>{children}</Ctx.Provider>;
}

/** Peak (0..1) to a 0..1 meter position on a dB scale, -60 dB at the bottom. */
export function meter(peak: number) {
  if (peak <= 0) return 0;
  const db = 20 * Math.log10(peak);
  return Math.max(0, Math.min(1, (db + 60) / 60));
}
