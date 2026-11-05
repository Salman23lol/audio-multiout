import { AnimatePresence, motion } from "motion/react";
import { Check, Eye, MousePointer2, RotateCcw, Undo2, X } from "lucide-react";
import { useEffect, useState } from "react";
import { errText, type CursorLibrary, type CursorScheme } from "../lib/api";
import { call, toast } from "./bridge";

const api = {
  cursorSchemes: () => call<CursorLibrary>("schemes"),
  cursorActivate: (name: string) => call<string>("activate", { name }),
  cursorReset: () => call<string>("reset"),
  cursorRestore: () => call<string>("restore"),
  cursorPreview: (path: string, size: number) => call<string>("preview", { path, size }),
};
/* The host's run(): show the answer, or why it failed. */
const useStore = () => ({
  run: async <T,>(p: Promise<T>, ok?: string) => {
    try { const v = await p; if (ok) toast(ok, "good"); else if (typeof v === "string" && v) toast(v, "good"); return v; }
    catch (e) { toast(errText(e), "bad"); return undefined; }
  },
});
import { Button, Card, Empty, PageHead, Pill, cx } from "../ui/kit";

const art = new Map<string, Promise<string>>();
const preview = (path: string, size = 64) => {
  if (!path) return Promise.resolve("");
  const key = size + "|" + path;
  if (!art.has(key)) art.set(key, api.cursorPreview(path, size).catch(() => ""));
  return art.get(key)!;
};

export function Cursors() {
  const { run } = useStore();
  const [lib, setLib] = useState<CursorLibrary | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [peek, setPeek] = useState<CursorScheme | null>(null);
  const load = () => api.cursorSchemes().then((l) => { setLib(l); setErr(null); }).catch((e) => setErr(String(e)));
  useEffect(() => { load(); }, []);

  const act = async (p: Promise<string>) => { await run(p); load(); };

  const schemes = [...(lib?.schemes ?? [])].sort((a, b) => Number(b.active) - Number(a.active) || Number(b.source === "user") - Number(a.source === "user") || a.name.localeCompare(b.name));

  return (
    <div>
      <PageHead
        title="Cursors"
        sub="Swap the whole pointer set in one click. Every change can be undone."
        right={
          <>
            <Button tone="ghost" icon={<Undo2 className="size-4" />} disabled={!lib?.snapshots} onClick={() => act(api.cursorRestore())}>Undo last change</Button>
            <Button icon={<RotateCcw className="size-4" />} onClick={() => act(api.cursorReset())}>Windows default</Button>
          </>
        }
      />
      {err && <Card className="p-6 text-bad">{err}</Card>}
      {lib && schemes.length === 0 && <Card><Empty icon={<MousePointer2 />} title="No cursor packs installed">Install a pack from its .inf file, then come back here.</Empty></Card>}
      <div className="grid gap-4 grid-cols-[repeat(auto-fill,minmax(260px,1fr))]">
        {schemes.map((s, i) => (
          <motion.div key={s.source + s.name} initial={{ opacity: 0, y: 12 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: Math.min(i, 12) * 0.03 }}>
            <SchemeCard s={s} onUse={() => act(api.cursorActivate(s.name))} onPreview={() => setPeek(s)} />
          </motion.div>
        ))}
      </div>
      <AnimatePresence>
        {peek && (
          <Preview
            s={peek}
            onClose={() => setPeek(null)}
            onUse={async () => { await act(api.cursorActivate(peek.name)); setPeek(null); }}
          />
        )}
      </AnimatePresence>
    </div>
  );
}

/* Trying a pack before applying it: every pointer in the set, drawn large, and
 * a playground where the real cursor turns into that pack's cursor on hover —
 * without touching the system setting until "Use this pack" is pressed. */
const ZONES: { key: string; label: string; hint: string }[] = [
  { key: "Arrow", label: "Normal", hint: "Move around" },
  { key: "Hand", label: "Link", hint: "Hover a link" },
  { key: "IBeam", label: "Text", hint: "Over text" },
  { key: "Wait", label: "Busy", hint: "Loading" },
  { key: "AppStarting", label: "Working", hint: "In the background" },
  { key: "Crosshair", label: "Precision", hint: "Aiming" },
  { key: "SizeAll", label: "Move", hint: "Dragging" },
  { key: "SizeWE", label: "Resize", hint: "Window edge" },
  { key: "No", label: "Unavailable", hint: "Not allowed" },
];

function Preview({ s, onClose, onUse }: { s: CursorScheme; onClose: () => void; onUse: () => void }) {
  const [cur, setCur] = useState<Record<string, string>>({});
  useEffect(() => {
    let on = true;
    for (const r of s.roles) {
      if (!r.available || !r.path) continue;
      preview(r.path, 32).then((src) => on && src && setCur((c) => ({ ...c, [r.key]: src })));
    }
    const esc = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", esc);
    return () => { on = false; window.removeEventListener("keydown", esc); };
  }, [s]);
  const cursorFor = (key: string, fallback: string) => (cur[key] ? `url(${cur[key]}) 0 0, ${fallback}` : fallback);

  return (
    <motion.div
      className="fixed inset-0 z-40 grid place-items-center bg-ink/40 backdrop-blur-sm p-6"
      initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }}
      onClick={onClose}
      style={{ cursor: cursorFor("Arrow", "default") }}
    >
      <motion.div
        initial={{ scale: 0.94, y: 16 }} animate={{ scale: 1, y: 0 }} exit={{ scale: 0.96, y: 8 }}
        transition={{ type: "spring", stiffness: 320, damping: 28 }}
        onClick={(e) => e.stopPropagation()}
        role="dialog" aria-label={`Preview ${s.name}`}
        className="w-full max-w-[880px] max-h-full overflow-y-auto rounded-[28px] bg-card shadow-lift p-7"
      >
        <div className="flex items-start gap-3">
          <div className="min-w-0 flex-1">
            <div className="text-sm text-ink-3">Preview</div>
            <h2 className="text-[28px] leading-tight [overflow-wrap:anywhere]">{s.name}</h2>
            <p className="text-sm text-ink-2 mt-1">Your pointer is already wearing it inside this window. Hover the tiles to try the rest — nothing changes on your PC until you press Use.</p>
          </div>
          <button onClick={onClose} aria-label="Close preview" className="size-9 rounded-pill grid place-items-center text-ink-3 hover:bg-paper-2"><X className="size-5" /></button>
        </div>

        <div className="grid grid-cols-3 gap-3 mt-6">
          {ZONES.map((z) => {
            const role = s.roles.find((r) => r.key === z.key);
            const has = Boolean(cur[z.key]);
            return (
              <div
                key={z.key}
                className="h-24 rounded-[18px] bg-paper-2 hover:bg-accent-soft transition-colors p-4 flex flex-col justify-between"
                style={{ cursor: cursorFor(z.key, "default") }}
              >
                <div className="font-medium">{z.label}</div>
                <div className="text-xs text-ink-3">{has ? z.hint : role?.path ? "File missing" : "Uses Windows' own"}</div>
              </div>
            );
          })}
        </div>

        <div className="mt-6">
          <div className="text-sm text-ink-3 mb-2">Everything in the pack</div>
          <div className="grid grid-cols-[repeat(auto-fill,minmax(96px,1fr))] gap-2">
            {s.roles.map((r) => (
              <div key={r.key} className="rounded-[14px] bg-paper-2 p-3 flex flex-col items-center gap-2 text-center" title={r.detail}>
                <Art path={r.available ? r.path : ""} title={r.name} size={48} />
                <div className="text-[11px] font-medium leading-tight">{r.name}</div>
              </div>
            ))}
          </div>
        </div>

        <div className="flex items-center justify-end gap-2 mt-7">
          {!s.healthy && <span className="text-xs text-bad mr-auto">This pack is missing files, so it can't be used as a whole.</span>}
          <Button tone="ghost" onClick={onClose}>Close</Button>
          <Button tone="primary" disabled={!s.healthy || s.active} icon={s.active ? <Check className="size-4" /> : undefined} onClick={onUse}>
            {s.active ? "Already in use" : "Use this pack"}
          </Button>
        </div>
      </motion.div>
    </motion.div>
  );
}

function SchemeCard({ s, onUse, onPreview }: { s: CursorScheme; onUse: () => void; onPreview: () => void }) {
  const show = ["Arrow", "Hand", "IBeam", "Wait", "SizeAll"].map((k) => s.roles.find((r) => r.key === k)).filter(Boolean);
  return (
    <Card className={cx("p-5 h-full flex flex-col", s.active && "ring-2 ring-accent")}>
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <div className="font-medium truncate" title={s.name}>{s.name}</div>
          <div className="text-xs text-ink-3">{s.source === "user" ? "Installed pack" : "Built into Windows"} · {s.available}/{s.defined} files</div>
        </div>
        {s.active && <Pill tone="accent">In use</Pill>}
      </div>
      <button onClick={onPreview} className="group relative flex gap-2 my-4 rounded-[16px] bg-paper-2 hover:bg-sunk p-3 justify-between transition-colors" aria-label={`Preview ${s.name}`}>
        {show.map((r) => <Art key={r!.key} path={r!.available ? r!.path : ""} title={r!.name} />)}
        <span className="absolute inset-0 rounded-[16px] grid place-items-center bg-card/80 opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 transition-opacity text-sm font-medium">
          <span className="inline-flex items-center gap-1.5"><Eye className="size-4" />Preview</span>
        </span>
      </button>
      <div className="mt-auto">
        {s.healthy ? (
          <div className="flex gap-2">
          <Button tone="ghost" icon={<Eye className="size-4" />} onClick={onPreview}>Preview</Button>
          <Button className="flex-1" tone={s.active ? "soft" : "primary"} disabled={s.active} icon={s.active ? <Check className="size-4" /> : undefined} onClick={onUse}>
            {s.active ? "Using this" : "Use this pack"}
          </Button>
          </div>
        ) : (
          <div className="text-xs text-bad">{s.missing.length ? `Missing ${s.missing.length} file${s.missing.length === 1 ? "" : "s"}` : "Has no pointer"}</div>
        )}
      </div>
    </Card>
  );
}

function Art({ path, title, size = 32 }: { path: string; title: string; size?: number }) {
  const [src, setSrc] = useState("");
  useEffect(() => { let on = true; preview(path, size > 40 ? 96 : 64).then((s) => on && setSrc(s)); return () => { on = false; }; }, [path, size]);
  return (
    <span className="grid place-items-center" style={{ width: size + 8, height: size + 8 }} title={title}>
      {src ? <img src={src} alt="" className="object-contain" style={{ width: size, height: size }} /> : <span className="size-2 rounded-pill bg-rule" />}
    </span>
  );
}

import { mount } from "./shell";
mount(<Cursors />);
