/* Look preferences that only the interface cares about: light/dark/system and
 * the typeface. Kept in localStorage — the backend's settings file has no
 * reason to know which font the window draws with. */
import { useEffect, useSyncExternalStore } from "react";

export type Mode = "system" | "light" | "dark";
export type Font = "metrophobic" | "redhat";

const KEY = "amo.prefs";
type Prefs = { mode: Mode; font: Font };
const read = (): Prefs => {
  try { return { mode: "system", font: "metrophobic", ...JSON.parse(localStorage.getItem(KEY) || "{}") }; }
  catch { return { mode: "system", font: "metrophobic" }; }
};
let prefs = read();
const subs = new Set<() => void>();
const media = window.matchMedia("(prefers-color-scheme: dark)");

function paint() {
  const dark = prefs.mode === "dark" || (prefs.mode === "system" && media.matches);
  document.documentElement.dataset.mode = dark ? "dark" : "light";
  document.documentElement.dataset.font = prefs.font;
}
paint();
media.addEventListener("change", () => { paint(); subs.forEach((f) => f()); });
window.addEventListener("storage", (e) => { if (e.key === KEY) { prefs = read(); paint(); subs.forEach((f) => f()); } });

export function setPrefs(p: Partial<Prefs>) {
  prefs = { ...prefs, ...p };
  localStorage.setItem(KEY, JSON.stringify(prefs));
  paint();
  subs.forEach((f) => f());
}

export function usePrefs() {
  const p = useSyncExternalStore((f) => (subs.add(f), () => subs.delete(f)), () => prefs);
  const dark = p.mode === "dark" || (p.mode === "system" && media.matches);
  return { ...p, dark };
}

export function usePaintPrefs() { useEffect(paint, []); }
