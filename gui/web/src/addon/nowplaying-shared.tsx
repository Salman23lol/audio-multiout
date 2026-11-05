import { useRef, useState } from "react";
import { motion } from "motion/react";
import { Pause, Play, SkipBack, SkipForward, Music2 } from "lucide-react";

export type Media = {
  playing: boolean; title: string | null; artist: string; album: string; app: string;
  art: string | null; position: number; duration: number; can_seek?: boolean;
};

export const fmt = (s: number) => (s > 0 ? `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}` : "");

export function Art({ src, size, playing }: { src: string | null; size: number; playing: boolean }) {
  return (
    <motion.div
      className="shrink-0 overflow-hidden grid place-items-center bg-accent-soft text-accent"
      style={{ width: size, height: size, borderRadius: size * 0.24 }}
      animate={{ scale: playing ? 1 : 0.92 }}
      transition={{ type: "spring", stiffness: 300, damping: 22 }}
    >
      {src ? <img src={src} alt="" className="size-full object-cover" draggable={false} /> : <Music2 style={{ width: size * 0.45, height: size * 0.45 }} />}
    </motion.div>
  );
}

/** Three bars that move while something plays, like the iPhone island. */
export function Bars({ playing, className = "" }: { playing: boolean; className?: string }) {
  return (
    <span className={"flex items-end gap-[2px] h-4 " + className}>
      {[0.5, 1, 0.7, 0.9].map((h, i) => (
        <motion.span key={i} className="w-[3px] rounded-pill bg-accent" style={{ height: `${h * 100}%`, originY: 1 }}
          animate={playing ? { scaleY: [h, 0.3, 1, 0.5, h] } : { scaleY: 0.25 }}
          transition={playing ? { duration: 0.9 + i * 0.13, repeat: Infinity, ease: "easeInOut" } : { duration: 0.3 }} />
      ))}
    </span>
  );
}

export function Controls({ playing, act, size = 18 }: { playing: boolean; act: (a: string) => void; size?: number }) {
  const b = "rounded-pill grid place-items-center transition-colors hover:bg-paper-2 active:scale-95";
  const box = { width: size * 2, height: size * 2 };
  return (
    <div className="flex items-center gap-1">
      <button className={b} style={box} aria-label="Previous" onClick={() => act("previous")}><SkipBack style={{ width: size, height: size }} fill="currentColor" /></button>
      <button className={b + " bg-accent text-accent-ink hover:bg-accent"} style={{ width: size * 2.4, height: size * 2.4 }} aria-label={playing ? "Pause" : "Play"} onClick={() => act("toggle")}>
        {playing ? <Pause style={{ width: size, height: size }} fill="currentColor" /> : <Play style={{ width: size, height: size }} fill="currentColor" className="translate-x-px" />}
      </button>
      <button className={b} style={box} aria-label="Next" onClick={() => act("next")}><SkipForward style={{ width: size, height: size }} fill="currentColor" /></button>
    </div>
  );
}

export const clampSeek = (s: number, duration: number) => Math.max(0, Math.min(duration, Number.isFinite(s) ? s : 0));

/** Progress bar: a slider (arrows ±5s, click/drag) when the player can seek, otherwise read-only. */
export function Progress({ m, seek }: { m: Media; seek: (secs: number) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const [drag, setDrag] = useState<number | null>(null);
  const shown = drag ?? Math.min(m.position, m.duration);
  const at = (e: { clientX: number }) => {
    const r = ref.current!.getBoundingClientRect();
    return clampSeek(((e.clientX - r.left) / r.width) * m.duration, m.duration);
  };
  const bar = (
    <div className="h-full bg-accent rounded-pill" style={{ width: `${Math.min(100, (shown / m.duration) * 100)}%`, transition: drag === null ? "width 1s linear" : "none" }} />
  );
  if (!m.can_seek) {
    return (
      <div className="h-1.5 rounded-pill bg-sunk overflow-hidden" role="progressbar" aria-label="Playback position" aria-valuemin={0} aria-valuemax={Math.round(m.duration)} aria-valuenow={Math.round(shown)} aria-valuetext={`${fmt(m.position)} of ${fmt(m.duration)}`}>{bar}</div>
    );
  }
  return (
    <div className="py-1.5 -my-1.5 cursor-pointer touch-none">
      <div
        ref={ref} tabIndex={0} role="slider" aria-label="Playback position" aria-valuemin={0} aria-valuemax={Math.round(m.duration)} aria-valuenow={Math.round(shown)} aria-valuetext={`${fmt(shown)} of ${fmt(m.duration)}`}
        className="h-1.5 rounded-pill bg-sunk overflow-hidden focus-visible:ring-2 ring-accent outline-none"
        onPointerDown={(e) => { e.currentTarget.setPointerCapture(e.pointerId); setDrag(at(e)); }}
        onPointerMove={(e) => { if (drag !== null) setDrag(at(e)); }}
        onPointerUp={(e) => { const v = at(e); setDrag(null); seek(v); }}
        onPointerCancel={() => setDrag(null)}
        onKeyDown={(e) => {
          const d = e.key === "ArrowRight" || e.key === "ArrowUp" ? 5 : e.key === "ArrowLeft" || e.key === "ArrowDown" ? -5 : 0;
          if (d) { e.preventDefault(); e.stopPropagation(); seek(clampSeek(m.position + d, m.duration)); }
        }}
      >{bar}</div>
    </div>
  );
}
