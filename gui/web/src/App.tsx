import { AnimatePresence, motion } from "motion/react";
import { useEffect, useState } from "react";
import {
  AudioLines, Cog, Info, Keyboard, LayoutDashboard, Minus, MousePointer2, Moon, Square, SlidersHorizontal, Sun, X, Monitor,
} from "lucide-react";
import { api, on } from "./lib/api";
import { setPrefs, usePrefs } from "./lib/prefs";
import { useStore } from "./lib/store";
import { cx, spring } from "./ui/kit";
import { Toasts } from "./ui/Toasts";
import { Home } from "./pages/Home";
import { Audio } from "./pages/Audio";
import { Equalizer } from "./pages/Equalizer";
import { Keys } from "./pages/Keys";
import { Cursors } from "./pages/Cursors";
import { SettingsPage } from "./pages/Settings";
import { About } from "./pages/About";
import { Welcome } from "./pages/Welcome";

export type View = "dashboard" | "audio" | "equalizer" | "keyboard" | "cursors" | "settings" | "about";

const NAV: { id: View; label: string; icon: typeof AudioLines }[] = [
  { id: "dashboard", label: "Home", icon: LayoutDashboard },
  { id: "audio", label: "Audio", icon: AudioLines },
  { id: "equalizer", label: "Equaliser", icon: SlidersHorizontal },
  { id: "keyboard", label: "Keyboard", icon: Keyboard },
  { id: "cursors", label: "Cursors", icon: MousePointer2 },
];
const NAV_END: typeof NAV = [
  { id: "settings", label: "Settings", icon: Cog },
  { id: "about", label: "About", icon: Info },
];

export function App() {
  const [view, setView] = useState<View>("dashboard");
  const { settings, update, status } = useStore();

  useEffect(() => on<string>("show-view", (v) => {
    const known = [...NAV, ...NAV_END].some((n) => n.id === v);
    setView(known ? (v as View) : v === "profiles" || v === "activity" ? "settings" : "dashboard");
  }), []);

  const page = {
    dashboard: <Home go={setView} />,
    audio: <Audio />,
    equalizer: <Equalizer />,
    keyboard: <Keys />,
    cursors: <Cursors />,
    settings: <SettingsPage />,
    about: <About />,
  }[view];

  const playing = Boolean(status?.running);
  const waiting = !playing && Boolean(status?.wanted);

  return (
    <div className="h-full flex flex-col bg-paper">
      <TitleBar playing={playing} waiting={waiting} state={status?.state} />
      <div className="flex-1 min-h-0 flex">
        <nav className="w-[220px] shrink-0 flex flex-col px-3 pb-4 pt-2 gap-1" aria-label="Pages">
          {NAV.map((n) => <NavItem key={n.id} item={n} active={view === n.id} onClick={() => setView(n.id)} />)}
          <div className="flex-1" />
          {NAV_END.map((n) => (
            <NavItem key={n.id} item={n} active={view === n.id} onClick={() => setView(n.id)} badge={n.id === "about" && Boolean(update?.newer)} />
          ))}
        </nav>
        <main className="flex-1 min-w-0 overflow-y-auto overflow-x-clip pr-3 pb-3">
          <div className="min-h-full rounded-[28px] bg-paper-2/70 px-8 py-7">
            <AnimatePresence mode="wait">
              <motion.div
                key={view}
                initial={{ opacity: 0, y: 14 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -8 }}
                transition={{ duration: 0.26, ease: [0.16, 1, 0.3, 1] }}
                className="max-w-[1180px] mx-auto"
              >
                {page}
              </motion.div>
            </AnimatePresence>
          </div>
        </main>
      </div>
      <Toasts />
      {settings && !settings.onboarded && <Welcome />}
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
  return (
    <button
      onClick={onClick}
      aria-current={active ? "page" : undefined}
      className={cx(
        "relative h-11 flex items-center gap-3 px-3.5 rounded-pill text-[15px] transition-colors",
        active ? "text-ink" : "text-ink-3 hover:text-ink-2",
      )}
    >
      {active && <motion.span layoutId="nav-pill" transition={spring} className="absolute inset-0 rounded-pill bg-card shadow-card" />}
      <motion.span className="relative" animate={active ? WIGGLE : REST} transition={NAV_T}>
        <Icon className={cx("size-[19px]", active && "text-accent")} strokeWidth={2} />
      </motion.span>
      <span className="relative">{item.label}</span>
      {badge && <span className="relative ml-auto size-2 rounded-pill bg-accent ping text-accent" title="An update is available" />}
    </button>
  );
}

function TitleBar({ playing, waiting, state }: { playing: boolean; waiting: boolean; state?: string }) {
  const { mode, dark } = usePrefs();
  const next = mode === "system" ? (dark ? "light" : "dark") : mode === "dark" ? "light" : "dark";
  return (
    <header className="drag h-14 shrink-0 flex items-center gap-3 pl-5 pr-2">
      <div className="flex items-center gap-2.5">
        <Logo playing={playing} />
        <span className="font-display text-[17px] tracking-tight">Audio MultiOut</span>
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
      className={cx("size-9 grid place-items-center rounded-pill text-ink-2 transition-colors", danger ? "hover:bg-bad hover:text-accent-ink" : "hover:bg-paper-2 hover:text-ink")}
    >
      {children}
    </button>
  );
}

/** The mark: three bars that dance while audio plays. */
export function Logo({ playing: wantPlaying, size = 30 }: { playing: boolean; size?: number }) {
  // A hidden window must not keep animating: polling stops while it is in the
  // tray, so "playing" can be stale, and Motion runs on JavaScript frames that
  // the CSS pause rule does not reach.
  const { visible } = useStore();
  const playing = wantPlaying && visible;
  const bars = [0.55, 1, 0.75];
  return (
    <span className="grid place-items-center rounded-[10px] bg-accent text-accent-ink" style={{ width: size, height: size }}>
      <span className="flex items-end gap-[3px]" style={{ height: size * 0.5 }}>
        {bars.map((h, i) => (
          <motion.span
            key={i}
            className="w-[3px] rounded-pill bg-current"
            style={{ height: `${h * 100}%`, originY: 1 }}
            animate={playing ? { scaleY: [h, 0.35, 1, 0.5, h] } : { scaleY: 1 }}
            transition={playing ? { duration: 1.1 + i * 0.17, repeat: Infinity, ease: "easeInOut" } : { duration: 0.3 }}
          />
        ))}
      </span>
    </span>
  );
}

export { Monitor };
