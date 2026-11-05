/* Installed add-ons, shared by the sidebar, Home and the store page. */
import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { Keyboard, Mic, MousePointer2, Music2, Puzzle, Radio, SlidersVertical, type LucideIcon } from "lucide-react";
import { api, errText, on, type AddonView } from "./api";
import { useStore } from "./store";

export const ADDON_ICON: Record<string, LucideIcon> = { keyboard: Keyboard, cursors: MousePointer2, nowplaying: Music2, mictools: Mic, appvolume: SlidersVertical, rooms: Radio };
export const iconFor = (a: { icon: string; id: string }) => ADDON_ICON[a.icon] ?? ADDON_ICON[a.id] ?? Puzzle;

type Ctx = {
  addons: AddonView[];
  loading: boolean;
  storeError: string | null;
  busy: string[];
  progress: Record<string, { stage: string; received: number; total: number }>;
  refresh: () => Promise<void>;
  /** Resolves to null on success, "cancelled" if stopped, else the failure reason. */
  install: (id: string) => Promise<string | null>;
  cancel: (id: string) => Promise<void>;
  /** Set while "Update all" runs: which add-on, and how far through. */
  updateRun: { name: string; index: number; total: number } | null;
  updateAll: () => Promise<void>;
  remove: (id: string) => Promise<void>;
  setEnabled: (id: string, on: boolean) => Promise<void>;
};
const C = createContext<Ctx | null>(null);
export const useAddons = () => {
  const c = useContext(C);
  if (!c) throw new Error("addons missing");
  return c;
};

export function AddonsProvider({ children }: { children: ReactNode }) {
  const { toast } = useStore();
  const [addons, setAddons] = useState<AddonView[]>([]);
  const [loading, setLoading] = useState(false);
  const [storeError, setStoreError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string[]>([]);
  const [updateRun, setUpdateRun] = useState<Ctx["updateRun"]>(null);
  const [progress, setProgress] = useState<Ctx["progress"]>({});
  useEffect(() => on<{ id: string; stage: string; received: number; total: number }>("addon-progress", (p) =>
    setProgress((x) => ({ ...x, [p.id]: p }))), []);

  const refresh = useCallback(async () => {
    setLoading(true);
    try { setAddons(await api.addonsRefresh()); setStoreError(null); }
    catch (e) { setStoreError(errText(e)); api.addonsList().then(setAddons).catch((e2) => setStoreError(errText(e2))); }
    setLoading(false);
  }, []);

  useEffect(() => { api.addonsList().then(setAddons).catch(() => {}); refresh(); }, [refresh]);
  // The app checks the store by itself and may update add-ons in the background.
  useEffect(() => on<AddonView[]>("addons-changed", setAddons), []);
  // Look again whenever the window comes back.
  useEffect(() => {
    const f = () => { if (document.visibilityState === "visible") refresh(); };
    document.addEventListener("visibilitychange", f);
    const off = on<boolean>("window-visible", (v) => v && refresh());
    return () => { document.removeEventListener("visibilitychange", f); off(); };
  }, [refresh]);

  const act = useCallback(async (id: string, p: () => Promise<AddonView[]>, ok: string): Promise<string | null> => {
    setProgress((x) => { const { [id]: _, ...rest } = x; return rest; });
    setBusy((b) => [...b, id]);
    let result: string | null = null;
    try { setAddons(await p()); toast(ok, "good"); }
    catch (e) {
      const m = errText(e);
      result = /^cancelled$/i.test(m.trim()) ? "cancelled" : m;
      if (result !== "cancelled") toast(m, "bad");
    }
    setBusy((b) => b.filter((x) => x !== id));
    return result;
  }, [toast]);

  const value = useMemo<Ctx>(() => ({
    addons, loading, storeError, busy, progress, refresh, updateRun,
    cancel: (id) => api.addonsCancel(id).catch(() => {}),
    install: (id) => act(id, () => api.addonsInstall(id), addons.find((a) => a.id === id)?.installed ? "Updated" : "Installed"),
    updateAll: async () => {
      const todo = addons.filter((x) => x.update && !busy.includes(x.id));
      for (let i = 0; i < todo.length; i++) {
        setUpdateRun({ name: todo[i].name, index: i + 1, total: todo.length });
        const r = await act(todo[i].id, () => api.addonsInstall(todo[i].id), `${todo[i].name} updated`);
        if (r === "cancelled") break;
      }
      setUpdateRun(null);
    },
    remove: async (id) => { await act(id, () => api.addonsRemove(id), "Removed"); },
    setEnabled: async (id, on) => { await act(id, () => api.addonsSetEnabled(id, on), on ? "Switched on" : "Switched off"); },
  }), [addons, loading, storeError, busy, progress, refresh, updateRun, act]);
  return <C.Provider value={value}>{children}</C.Provider>;
}
