import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { Suspense, lazy, useEffect, useMemo, useState } from "react";
import {
  AudioLines, Cog, Info, LayoutDashboard, Minus, Moon, Puzzle, Square, SlidersHorizontal, Sun, X, Monitor, Search,
} from "lucide-react";
import { iconFor, useAddons } from "./lib/addons";
import { api, on } from "./lib/api";
import { setPrefs, usePrefs } from "./lib/prefs";
import { useStore } from "./lib/store";
import { cx, spring } from "./ui/kit";
import type { PaletteItem } from "./ui/CommandPalette";
import { Toasts } from "./ui/Toasts";
import { UpdateBar } from "./ui/UpdateBar";
import { DialogHost } from "./ui/Dialog";
import { Home } from "./pages/Home";
import { Audio } from "./pages/Audio";

import { AddonFrame } from "./pages/AddonFrame";
import { Welcome } from "./pages/Welcome";
import { NewOutputs } from "./ui/NewOutputs";

// Rarely used screens load on demand to keep startup small.
const Equalizer = lazy(() => import("./pages/Equalizer").then((m) => ({ default: m.Equalizer })));
const Store = lazy(() => import("./pages/Store").then((m) => ({ default: m.Store })));
const SettingsPage = lazy(() => import("./pages/Settings").then((m) => ({ default: m.SettingsPage })));
const About = lazy(() => import("./pages/About").then((m) => ({ default: m.About })));
const CommandPalette = lazy(() => import("./ui/CommandPalette").then((m) => ({ default: m.CommandPalette })));

export type View = "dashboard" | "audio" | "equalizer" | "addons" | "settings" | "about" | `addon:${string}`;

const NAV: { id: View; label: string; icon: typeof AudioLines }[] = [
  { id: "dashboard", label: "Home", icon: LayoutDashboard },
  { id: "audio", label: "Audio", icon: AudioLines },
  { id: "equalizer", label: "Equaliser", icon: SlidersHorizontal },
];
const NAV_END: typeof NAV = [
  { id: "addons", label: "Add-ons", icon: Puzzle },
  { id: "settings", label: "Settings", icon: Cog },
  { id: "about", label: "About", icon: Info },
];

export function App() {
  const [view, setView] = useState<View>("dashboard");
  const { settings, update, status } = useStore();
  const { addons } = useAddons();
  const mine = addons.filter((a) => a.installed && a.enabled);
  const reduce = useReducedMotion();
  const { run } = useStore();
  const prefs = usePrefs();
  const [palette, setPalette] = useState(false);

  const pages = useMemo(() => [
    ...NAV.map((n) => ({ id: n.id, label: n.label, icon: n.icon })),
    { id: "addons" as View, label: "Add-ons", icon: Puzzle },
    ...addons.filter((a) => a.installed && a.enabled).map((a) => ({ id: `addon:${a.id}` as View, label: a.name, icon: iconFor(a) })),
    ...NAV_END.filter((n) => n.id !== "addons").map((n) => ({ id: n.id, label: n.label, icon: n.icon })),
  ], [addons]);

  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "k") { e.preventDefault(); setPalette((p) => !p); return; }
      if (e.altKey && !e.ctrlKey && !e.metaKey && /^[1-9]$/.test(e.key) && !palette && !(settings && !settings.onboarded)) {
        const p = pages[Number(e.key) - 1];
        if (p) { e.preventDefault(); setView(p.id); }
      }
    };
    window.addEventListener("keydown", h);
    return () => window.removeEventListener("keydown", h);
  }, [pages, palette, settings]);

  const items: PaletteItem[] = useMemo(() => {
    const out: PaletteItem[] = pages.map((p, i) => {
      const Icon = p.icon;
      return { id: `page:${p.id}`, label: p.label, group: "Pages", hint: i < 9 ? `Alt+${i + 1}` : "Page", icon: <Icon className="size-4" />, run: () => setView(p.id) };
    });
    if (settings) {
      out.push({ id: "act:eq", group: "Actions", label: settings.eq.enabled ? "Turn equaliser off" : "Turn equaliser on", run: () => { run(api.setEq({ ...settings.eq, enabled: !settings.eq.enabled })); } });
      for (const pr of settings.profiles ?? []) {
        out.push({ id: `act:profile:${pr.name}`, group: "Actions", label: `Apply profile: ${pr.name}`, hint: pr.name === settings.active_profile ? "Active" : "Profile", run: () => { run(api.profileApply(pr.name), `Applied ${pr.name}`); } });
      }
    }
    out.push({ id: "act:theme", group: "Actions", label: prefs.dark ? "Switch to light mode" : "Switch to dark mode", run: () => setPrefs({ mode: prefs.dark ? "light" : "dark" }) });
    return out;
  }, [pages, settings, prefs.dark, run]);

  useEffect(() => on<string>("show-view", (v) => {
    if (v.startsWith("addon:")) return setView(v as View);
    const known = [...NAV, ...NAV_END].some((n) => n.id === v);
    setView(known ? (v as View) : v === "keyboard" || v === "cursors" ? (`addon:${v}` as View) : v === "profiles" || v === "activity" ? "settings" : "dashboard");
  }), []);

  const page = view.startsWith("addon:")
    ? <AddonFrame id={view.slice(6)} back={() => setView("addons")} />
    : {
        dashboard: <Home go={setView} />,
        audio: <Audio />,
        equalizer: <Equalizer />,
        addons: <Store open={(id) => setView(`addon:${id}` as View)} />,
        settings: <SettingsPage />,
        about: <About />,
      }[view as Exclude<View, `addon:${string}`>];

  const playing = Boolean(status?.running);
  const waiting = !playing && Boolean(status?.wanted);

  return (
    <div className="h-full flex flex-col bg-paper">
      <a href="#main" onClick={(e) => { e.preventDefault(); document.getElementById("main")?.focus(); }} className="sr-only focus:not-sr-only focus:fixed focus:left-3 focus:top-3 focus:z-[60] focus:rounded-pill focus:bg-accent focus:text-accent-ink focus:px-4 focus:py-2 focus:text-sm">Skip to content</a>
      <TitleBar playing={playing} waiting={waiting} state={status?.state} onPalette={() => setPalette(true)} />
      <UpdateBar />
      <div className="flex-1 min-h-0 flex">
        <nav className="w-[220px] shrink-0 flex flex-col px-3 pb-4 pt-2 gap-1" aria-label="Pages">
          {NAV.map((n) => <NavItem key={n.id} item={n} active={view === n.id} onClick={() => setView(n.id)} />)}
          {mine.length > 0 && <div className="text-xs text-ink-3 px-3.5 pt-4 pb-1">Add-ons</div>}
          {mine.map((a) => {
            const id = `addon:${a.id}` as View;
            return <NavItem key={id} item={{ id, label: a.name, icon: iconFor(a) }} active={view === id} onClick={() => setView(id)} />;
          })}
          <div className="flex-1" />
          {NAV_END.map((n) => (
            <NavItem key={n.id} item={n} active={view === n.id} onClick={() => setView(n.id)} badge={n.id === "about" && Boolean(update?.newer)} />
          ))}
        </nav>
        <main id="main" tabIndex={-1} aria-label="Content" className="flex-1 min-w-0 outline-none overflow-y-auto overflow-x-clip pr-3 pb-3">
          <div className="min-h-full rounded-[28px] bg-paper-2/70 px-8 py-7">
            <AnimatePresence mode="wait">
              <motion.div
                key={view}
                initial={{ opacity: 0, y: reduce ? 0 : 14 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: reduce ? 0 : -8 }}
                transition={{ duration: reduce ? 0.01 : 0.26, ease: [0.16, 1, 0.3, 1] }}
                className="max-w-[1180px] mx-auto"
              >
                <Suspense fallback={<div role="status" className="text-ink-3 text-sm py-10">Loading…</div>}>{page}</Suspense>
              </motion.div>
            </AnimatePresence>
          </div>
        </main>
      </div>
      <Toasts />
      <DialogHost />
      {palette && <Suspense fallback={null}><CommandPalette open={palette} onClose={() => setPalette(false)} items={items} /></Suspense>}
      {settings && (!settings.onboarded || settings.setup_pending) && <Welcome go={setView} />}
      <NewOutputs />
    </div>
  );
}

// Module-level so every render hands Motion the same objects: a fresh keyframe
// array each render can restart the animation and keep the GPU busy.
const WIGGLE = { rotate: [0, -12, 8, 0], scale: 1.08 };
const REST = { rotate: 0, scale: 1 };
const NAV_T = { duration: 0.5 };

function NavItem({ item, active, onClick, badge }: { item: (typeof NAV)[number]; active: boolean; onClick: () => void; badge?: boolean }) {
  const Icon = item.icon;
  const reduce = useReducedMotion();
  return (
    <button
      onClick={onClick}
      aria-current={active ? "page" : undefined}
      className={cx(
        "relative h-11 flex items-center gap-3 px-3.5 rounded-pill text-[15px] transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus",
        active ? "text-ink" : "text-ink-3 hover:text-ink-2",
      )}
    >
      {active && <motion.span layoutId="nav-pill" transition={reduce ? { duration: 0 } : spring} className="absolute inset-0 rounded-pill bg-card shadow-card" />}
      <motion.span className="relative" animate={active && !reduce ? WIGGLE : REST} transition={reduce ? { duration: 0 } : NAV_T}>
        <Icon className={cx("size-[19px]", active && "text-accent")} strokeWidth={2} />
      </motion.span>
      <span className="relative">{item.label}</span>
      {badge && <span className="relative ml-auto size-2 rounded-pill bg-accent ping text-accent" title="An update is available" />}
    </button>
  );
}

function TitleBar({ playing, waiting, state, onPalette }: { playing: boolean; waiting: boolean; state?: string; onPalette: () => void }) {
  const { mode, dark } = usePrefs();
  const next = mode === "system" ? (dark ? "light" : "dark") : mode === "dark" ? "light" : "dark";
  return (
    <header className="drag h-14 shrink-0 flex items-center gap-3 pl-5 pr-2">
      <div className="flex items-center gap-2.5">
        <Logo playing={playing} />
        <span className="font-display text-[17px] tracking-tight">Audio Chill</span>
      </div>
      <div className="flex-1" />
      <div className="no-drag flex items-center gap-1">
        <span
          className={cx(
            "hidden md:inline-flex items-center gap-2 h-8 px-3 rounded-pill text-[13px] mr-2 max-w-[420px]",
            playing ? "bg-good-soft text-good" : waiting ? "bg-warn-soft text-warn" : "bg-paper-2 text-ink-3",
          )}
          title={state}
        >
          <span className={cx("relative size-2 shrink-0 rounded-pill bg-current", (playing || waiting) && "ping")} />
          <span className="truncate">{playing ? "Playing" : waiting ? state || "Waiting for devices" : "Audio off"}</span>
        </span>
        <button onClick={onPalette} aria-label="Open command palette (Ctrl+K)" title="Command palette (Ctrl+K)" className="hidden sm:inline-flex items-center gap-2 h-8 px-3 mr-1 rounded-pill bg-paper-2 text-ink-3 text-[13px] hover:text-ink transition-colors">
          <Search className="size-3.5" />Search<kbd className="text-[11px]">Ctrl K</kbd>
        </button>
        <IconBtn label={dark ? "Switch to light mode" : "Switch to dark mode"} onClick={() => setPrefs({ mode: next })}>
          <AnimatePresence mode="wait" initial={false}>
            <motion.span key={dark ? "m" : "s"} initial={{ rotate: -90, opacity: 0 }} animate={{ rotate: 0, opacity: 1 }} exit={{ rotate: 90, opacity: 0 }} transition={{ duration: 0.2 }}>
              {dark ? <Moon className="size-[17px]" /> : <Sun className="size-[17px]" />}
            </motion.span>
          </AnimatePresence>
        </IconBtn>
        <IconBtn label="Minimise" onClick={() => api.winMinimize()}><Minus className="size-[17px]" /></IconBtn>
        <IconBtn label="Maximise" onClick={() => api.winToggleMaximize()}><Square className="size-[14px]" /></IconBtn>
        <IconBtn label="Close to tray" onClick={() => api.winHide()} danger><X className="size-[18px]" /></IconBtn>
      </div>
    </header>
  );
}

function IconBtn({ children, label, onClick, danger }: { children: React.ReactNode; label: string; onClick: () => void; danger?: boolean }) {
  return (
    <button
      aria-label={label}
      title={label}
      onClick={onClick}
      className={cx("size-9 grid place-items-center rounded-pill text-ink-2 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus", danger ? "hover:bg-bad hover:text-accent-ink" : "hover:bg-paper-2 hover:text-ink")}
    >
      {children}
    </button>
  );
}

/** The Audio Chill mark. It breathes softly while audio plays. */
export function Logo({ playing: wantPlaying, size = 30 }: { playing: boolean; size?: number }) {
  // Nothing animates in a hidden window (see store: polling stops there).
  const { visible } = useStore();
  const reduce = useReducedMotion();
  const playing = wantPlaying && visible && !reduce;
  return (
    <motion.img
      src="/chill-logo.png"
      alt=""
      draggable={false}
      width={size}
      height={size}
      className="shrink-0 select-none"
      style={{ width: size, height: size, borderRadius: size * 0.22 }}
      animate={playing ? BREATHE : STILL}
      transition={playing ? BREATHE_T : { duration: 0.3 }}
    />
  );
}
const BREATHE = { scale: [1, 1.06, 1], rotate: [0, 4, 0] };
const STILL = { scale: 1, rotate: 0 };
const BREATHE_T = { duration: 3.2, repeat: Infinity, ease: "easeInOut" } as const;

export { Monitor };
