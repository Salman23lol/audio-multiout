import { useState } from "react";
import { HelpCircle } from "lucide-react";

const key = (id: string) => `chill.onboarding.${id}`;
const seen = (id: string) => { try { return localStorage.getItem(key(id)) === "1"; } catch { return false; } };

/** A small "What is this?" card, shown until dismissed; the "?" button brings it back. */
export function Onboarding({ id, title, bullets }: { id: string; title: string; bullets: [string, string, string] }) {
  const [open, setOpen] = useState(() => !seen(id));
  const set = (v: boolean) => {
    setOpen(v);
    try { if (v) localStorage.removeItem(key(id)); else localStorage.setItem(key(id), "1"); } catch { /* storage blocked */ }
  };
  if (!open) {
    return (
      <div className="flex justify-end mb-2">
        <button type="button" aria-label={`What is ${title}?`} title="What is this?" onClick={() => set(true)}
          className="size-8 rounded-pill bg-paper-2 text-ink-2 grid place-items-center outline-none focus-visible:ring-2 ring-focus">
          <HelpCircle className="size-4" />
        </button>
      </div>
    );
  }
  return (
    <section role="region" aria-label={`What is ${title}?`} className="mb-5 rounded-2xl bg-paper-2 px-5 py-4 text-sm text-ink-2">
      <b className="text-ink">What is this?</b>
      <ul className="list-disc pl-5 mt-1 space-y-0.5">{bullets.map((b) => <li key={b}>{b}</li>)}</ul>
      <button type="button" onClick={() => set(false)}
        className="mt-3 h-8 px-4 rounded-pill bg-accent text-[oklch(18%_0.04_255)] font-medium text-sm outline-none focus-visible:ring-2 ring-focus">Got it</button>
    </section>
  );
}
