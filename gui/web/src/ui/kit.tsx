/* The handful of controls every page is built from. All tokens, no raw colours. */
import { motion, AnimatePresence } from "motion/react";
import { useId, type ButtonHTMLAttributes, type ReactNode } from "react";
import { Loader2 } from "lucide-react";

export const cx = (...c: (string | false | null | undefined)[]) => c.filter(Boolean).join(" ");
export const spring = { type: "spring", stiffness: 420, damping: 32 } as const;

type BtnProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  tone?: "primary" | "ghost" | "soft" | "danger";
  size?: "sm" | "md" | "lg";
  busy?: boolean;
  icon?: ReactNode;
};
export function Button({ tone = "soft", size = "md", busy, icon, children, className, disabled, ...rest }: BtnProps) {
  const tones = {
    primary: "bg-accent text-accent-ink hover:brightness-105 shadow-card",
    soft: "bg-paper-2 text-ink hover:bg-sunk",
    ghost: "text-ink-2 hover:text-ink hover:bg-paper-2",
    danger: "bg-bad-soft text-bad hover:brightness-95",
  };
  const sizes = { sm: "h-8 px-3 text-[13px] gap-1.5", md: "h-10 px-4 text-sm gap-2", lg: "h-12 px-6 text-[15px] gap-2.5" };
  return (
    <motion.button
      whileTap={{ scale: 0.96 }}
      transition={spring}
      className={cx(
        "inline-flex items-center justify-center rounded-pill font-medium whitespace-nowrap select-none focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus focus-visible:ring-offset-2 focus-visible:ring-offset-paper",
        "transition-[background-color,color,filter,opacity] duration-150 disabled:opacity-45 disabled:pointer-events-none",
        tones[tone], sizes[size], className,
      )}
      disabled={disabled || busy}
      aria-busy={busy || undefined}
      {...(rest as object)}
    >
      {busy ? <Loader2 className="size-4 animate-spin" /> : icon}
      {children}
    </motion.button>
  );
}

export function Card({ children, className, ...rest }: { children: ReactNode; className?: string } & React.HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={cx("rounded-card bg-card shadow-card border border-rule/60", className)} {...rest}>
      {children}
    </div>
  );
}

export function Switch({ on, onChange, label, disabled }: { on: boolean; onChange: (v: boolean) => void; label: string; disabled?: boolean }) {
  return (
    <button
      role="switch"
      aria-checked={on}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!on)}
      className={cx(
        "relative h-7 w-12 shrink-0 rounded-pill transition-colors duration-200 disabled:opacity-45 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus focus-visible:ring-offset-2 focus-visible:ring-offset-paper",
        on ? "bg-accent" : "bg-sunk",
      )}
    >
      <motion.span
        layout
        transition={spring}
        className={cx("absolute top-1 size-5 rounded-pill bg-card shadow-card", on ? "right-1" : "left-1")}
      />
    </button>
  );
}

export function Slider({
  value, min, max, step = 1, onChange, label, format, accent = "accent", vertical, className,
}: {
  value: number; min: number; max: number; step?: number; onChange: (v: number) => void; label: string;
  format?: (v: number) => string; accent?: "accent" | "accent-2"; vertical?: boolean; className?: string;
}) {
  const pct = Math.min(100, Math.max(0, ((value - min) / (max - min)) * 100));
  const zero = min < 0 ? ((0 - min) / (max - min)) * 100 : 0;
  const lo = Math.min(pct, zero), hi = Math.max(pct, zero);
  const fill = accent === "accent" ? "var(--accent)" : "var(--accent-2)";
  return (
    <label className={cx("group relative block", vertical ? "h-full w-8" : "h-8 w-full", className)} title={format ? format(value) : String(value)}>
      <span className="sr-only">{label}</span>
      <span
        className={cx("absolute rounded-pill bg-sunk", vertical ? "left-1/2 -translate-x-1/2 w-2 h-full" : "top-1/2 -translate-y-1/2 h-2 w-full")}
        style={{
          background: vertical
            ? `linear-gradient(to top, var(--sunk) ${lo}%, ${fill} ${lo}%, ${fill} ${hi}%, var(--sunk) ${hi}%)`
            : `linear-gradient(to right, var(--sunk) ${lo}%, ${fill} ${lo}%, ${fill} ${hi}%, var(--sunk) ${hi}%)`,
        }}
      />
      <span
        className="absolute size-5 rounded-pill bg-card shadow-lift border-2 transition-transform duration-150 group-hover:scale-110 group-active:scale-95 group-focus-within:ring-2 group-focus-within:ring-focus group-focus-within:ring-offset-2 group-focus-within:ring-offset-paper"
        style={{
          borderColor: fill,
          ...(vertical ? { left: "50%", bottom: `calc(${pct}% - 10px)`, transform: "translateX(-50%)" } : { top: "50%", left: `calc(${pct}% - 10px)`, transform: "translateY(-50%)" }),
        }}
      />
      <input
        type="range"
        aria-label={label}
        aria-valuetext={format ? format(value) : undefined}
        aria-orientation={vertical ? "vertical" : undefined}
        min={min} max={max} step={step} value={value}
        onChange={(e) => onChange(Number(e.target.value))}
        className={cx("absolute inset-0 opacity-0 cursor-pointer", vertical && "[writing-mode:vertical-lr] [direction:rtl]")}
      />
    </label>
  );
}

export function Pill({ tone = "neutral", children, dot, live }: { tone?: "good" | "warn" | "bad" | "neutral" | "accent"; children: ReactNode; dot?: boolean; live?: boolean }) {
  const t = {
    good: "bg-good-soft text-good", warn: "bg-warn-soft text-warn", bad: "bg-bad-soft text-bad",
    neutral: "bg-paper-2 text-ink-2", accent: "bg-accent-soft text-accent",
  }[tone];
  return (
    <span className={cx("inline-flex items-center gap-1.5 rounded-pill px-2.5 h-6 text-xs font-medium whitespace-nowrap", t)}>
      {dot && <span className={cx("relative size-1.5 rounded-pill bg-current", live && "ping")} />}
      {children}
    </span>
  );
}

export function Segmented<T extends string>({ value, options, onChange, size = "md", label }: {
  label?: string; value: T; options: { value: T; label: ReactNode }[]; onChange: (v: T) => void; size?: "sm" | "md";
}) {
  const id = useId();
  return (
    <div role="group" aria-label={label} className="inline-flex rounded-pill bg-paper-2 p-1">
      {options.map((o) => (
        <button
          key={o.value}
          onClick={() => onChange(o.value)}
          aria-pressed={value === o.value}
          className={cx(
            "relative rounded-pill font-medium transition-colors whitespace-nowrap focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus focus-visible:ring-offset-2 focus-visible:ring-offset-paper",
            size === "sm" ? "h-7 px-3 text-xs" : "h-8 px-4 text-sm",
            value === o.value ? "text-ink" : "text-ink-3 hover:text-ink-2",
          )}
        >
          {value === o.value && (
            <motion.span layoutId={id} transition={spring} className="absolute inset-0 rounded-pill bg-accent-soft ring-1 ring-accent/40 shadow-card" />
          )}
          <span className="relative inline-flex items-center gap-1.5">{o.label}</span>
        </button>
      ))}
    </div>
  );
}

export function Select({ value, onChange, options, className, label }: {
  value: string; onChange: (v: string) => void; options: { value: string; label: string }[]; className?: string; label: string;
}) {
  return (
    <select
      aria-label={label}
      value={value}
      onChange={(e) => onChange(e.target.value)}
      className={cx("h-10 rounded-pill bg-paper-2 px-4 pr-8 text-sm border-0 cursor-pointer hover:bg-sunk transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus focus-visible:ring-offset-2 focus-visible:ring-offset-paper", className)}
    >
      {options.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
    </select>
  );
}

export function PageHead({ title, sub, right }: { title: string; sub?: ReactNode; right?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-end justify-between gap-4 mb-6">
      <div className="min-w-0">
        <h1 className="text-[34px] leading-tight [overflow-wrap:anywhere]">{title}</h1>
        {sub && <p className="text-ink-2 mt-1 max-w-[62ch]">{sub}</p>}
      </div>
      {right && <div className="flex items-center gap-2">{right}</div>}
    </div>
  );
}

export function Row({ title, sub, children }: { title: ReactNode; sub?: ReactNode; children: ReactNode }) {
  return (
    <div className="flex items-center gap-4 py-3.5 border-t border-rule first:border-t-0">
      <div className="min-w-0 flex-1">
        <div className="font-medium">{title}</div>
        {sub && <div className="text-[13px] text-ink-3 mt-0.5">{sub}</div>}
      </div>
      {children}
    </div>
  );
}

export function Empty({ icon, title, children }: { icon: ReactNode; title: string; children?: ReactNode }) {
  return (
    <div className="flex flex-col items-center text-center gap-3 py-12 px-6">
      <div className="size-14 rounded-[18px] bg-paper-2 grid place-items-center text-ink-3">{icon}</div>
      <div className="font-medium text-lg">{title}</div>
      {children && <div className="text-ink-2 text-sm max-w-[44ch]">{children}</div>}
    </div>
  );
}

export function Fade({ show, children }: { show: boolean; children: ReactNode }) {
  return (
    <AnimatePresence initial={false}>
      {show && (
        <motion.div initial={{ opacity: 0, height: 0 }} animate={{ opacity: 1, height: "auto" }} exit={{ opacity: 0, height: 0 }} transition={{ duration: 0.22 }} className="overflow-hidden">
          {children}
        </motion.div>
      )}
    </AnimatePresence>
  );
}

/** A live level bar. `value` is 0..1. */
export function Meter({ value, muted, className }: { value: number; muted?: boolean; className?: string }) {
  return (
    <div className={cx("h-2 rounded-pill bg-sunk overflow-hidden", className)}>
      <div
        className="h-full rounded-pill origin-left transition-transform duration-100 ease-out"
        style={{
          transform: `scaleX(${muted ? 0 : value})`,
          background: "linear-gradient(90deg, var(--good) 0%, var(--good) 62%, var(--warn) 82%, var(--bad) 100%)",
          backgroundSize: `${100 / Math.max(value, 0.001)}% 100%`,
        }}
      />
    </div>
  );
}
