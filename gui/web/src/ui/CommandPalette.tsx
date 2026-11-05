import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Search } from "lucide-react";
import { cx } from "./kit";

export type PaletteItem = { id: string; label: string; group: "Pages" | "Actions"; hint?: string; icon?: React.ReactNode; run: () => void };

/** Subsequence fuzzy score; null = no match. Lower is better. */
function score(q: string, s: string): number | null {
  if (!q) return 0;
  const t = s.toLowerCase();
  let at = 0, pen = 0, last = -1;
  for (const c of q.toLowerCase()) {
    const k = t.indexOf(c, at);
    if (k < 0) return null;
    pen += last >= 0 ? k - last - 1 : k;
    last = k; at = k + 1;
  }
  return pen;
}

export function CommandPalette({ open, onClose, items }: { open: boolean; onClose: () => void; items: PaletteItem[] }) {
  const [q, setQ] = useState("");
  const [sel, setSel] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const prev = useRef<HTMLElement | null>(null);
  const uid = useId();

  const list = useMemo(() => items
    .map((it) => ({ it, s: score(q.trim(), it.label) }))
    .filter((x): x is { it: PaletteItem; s: number } => x.s !== null)
    .sort((a, b) => a.s - b.s)
    .map((x) => x.it), [items, q]);

  useEffect(() => {
    if (!open) return;
    prev.current = document.activeElement as HTMLElement | null;
    setQ(""); setSel(0);
    input.current?.focus();
    return () => { prev.current?.focus?.(); };
  }, [open]);
  useEffect(() => setSel(0), [q]);
  useEffect(() => { document.getElementById(`${uid}-${sel}`)?.scrollIntoView({ block: "nearest" }); }, [sel, uid]);

  if (!open) return null;
  const choose = (it?: PaletteItem) => { if (!it) return; onClose(); it.run(); };
  const key = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); onClose(); }
    else if (e.key === "ArrowDown") { e.preventDefault(); setSel((s) => (list.length ? (s + 1) % list.length : 0)); }
    else if (e.key === "ArrowUp") { e.preventDefault(); setSel((s) => (list.length ? (s - 1 + list.length) % list.length : 0)); }
    else if (e.key === "Enter") { e.preventDefault(); choose(list[sel]); }
    else if (e.key === "Tab") { e.preventDefault(); input.current?.focus(); }
  };

  return (
    <div className="fixed inset-0 z-50 grid place-items-start justify-center pt-[14vh] bg-ink/40 backdrop-blur-sm p-6" onMouseDown={(e) => { if (e.target === e.currentTarget) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-label="Command palette" onKeyDown={key} className="w-full max-w-[560px] rounded-[24px] bg-card shadow-lift overflow-hidden">
        <div className="flex items-center gap-3 px-5 h-14 border-b border-rule">
          <Search className="size-4 text-ink-3" aria-hidden />
          <input
            ref={input}
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder="Go to a page or run an action…"
            aria-label="Search commands"
            role="combobox"
            aria-expanded="true"
            aria-controls={`${uid}-list`}
            aria-activedescendant={list.length ? `${uid}-${sel}` : undefined}
            aria-autocomplete="list"
            className="flex-1 bg-transparent outline-none text-[15px] placeholder:text-ink-3"
          />
          <kbd className="text-xs text-ink-3">Esc</kbd>
        </div>
        <ul id={`${uid}-list`} role="listbox" aria-label="Commands" className="max-h-[50vh] overflow-y-auto p-2">
          {list.map((it, i) => (
            <li
              key={it.id}
              id={`${uid}-${i}`}
              role="option"
              aria-selected={i === sel}
              onMouseMove={() => setSel(i)}
              onClick={() => choose(it)}
              className={cx("flex items-center gap-3 h-10 px-3 rounded-[12px] text-[14px] cursor-pointer", i === sel ? "bg-accent-soft text-ink" : "text-ink-2")}
            >
              <span className="size-4 grid place-items-center text-ink-3" aria-hidden>{it.icon}</span>
              <span className="flex-1 truncate">{it.label}</span>
              <span className="text-xs text-ink-3">{it.hint ?? it.group}</span>
            </li>
          ))}
          {list.length === 0 && <li role="presentation" className="px-3 py-6 text-center text-sm text-ink-3">Nothing matches “{q}”.</li>}
        </ul>
      </div>
    </div>
  );
}
