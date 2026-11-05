import { AnimatePresence, motion } from "motion/react";
import { Check, Compass, Star, Download, ExternalLink, Eye, MousePointer2, RotateCcw, Search, Trash2, Undo2, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { errText, type CursorLibrary, type CursorScheme } from "../lib/api";
import { call, confirm, toast } from "./bridge";

const api = {
  cursorSchemes: () => call<CursorLibrary>("schemes"),
  cursorActivate: (name: string) => call<string>("activate", { name }),
  cursorReset: () => call<string>("reset"),
  cursorRestore: () => call<string>("restore"),
  cursorPreview: (path: string, size: number) => call<string>("preview", { path, size }),
  catalog: () => call<CatalogItem[]>("catalog"),
  search: (query: string) => call<Found[]>("search", { query }),
  install: (source: string, label?: string) => call<InstallJob>("install", { source, label }),
  installStatus: () => call<InstallJob>("installStatus"),
  remove: (name: string) => call<string>("remove", { name }),
  openLink: (url: string) => call<void>("openLink", { url }),
};
type CatalogItem = { id: string; name: string; author: string; blurb: string; tags: string[]; repo: string; size_mb: number; installed: boolean };
type Found = { repo: string; name: string; description: string; stars: number; url: string; updated: string };
type InstallJob = { busy: boolean; stage: string; what: string; error: string; done: string[]; serial: number };
/* The host's run(): show the answer, or why it failed. */
const useStore = () => ({
  run: async <T,>(p: Promise<T>, ok?: string) => {
    try { const v = await p; if (ok) toast(ok, "good"); else if (typeof v === "string" && v) toast(v, "good"); return v; }
    catch (e) { toast(errText(e), "bad"); return undefined; }
  },
});
import { Button, Card, Empty, PageHead, Pill, Segmented, cx } from "../ui/kit";

const art = new Map<string, Promise<string>>();
const preview = (path: string, size = 64) => {
  if (!path) return Promise.resolve("");
  const key = size + "|" + path;
  if (!art.has(key)) art.set(key, api.cursorPreview(path, size).catch(() => ""));
  return art.get(key)!;
};

/* Favourites and the first-run hint live in localStorage; every access is guarded (storage can be blocked). */
const FAV_KEY = "cursors.favs.v1";
const HINT_KEY = "cursors.hint.v1";
const readFavs = (): Set<string> => {
  try { const v = JSON.parse(localStorage.getItem(FAV_KEY) ?? "[]"); return new Set(Array.isArray(v) ? v.filter((x) => typeof x === "string") : []); } catch { return new Set(); }
};
function useFavs() {
  const [favs, setFavs] = useState<Set<string>>(readFavs);
  const toggle = (id: string) => setFavs((f) => {
    const n = new Set(f); n.has(id) ? n.delete(id) : n.add(id);
    try { localStorage.setItem(FAV_KEY, JSON.stringify([...n])); } catch { /* ignore */ }
    return n;
  });
  return { favs, toggle };
}
function FavButton({ on, name, onClick }: { on: boolean; name: string; onClick: () => void }) {
  return (
    <button onClick={onClick} aria-pressed={on} aria-label={on ? `Remove ${name} from favourites` : `Add ${name} to favourites`} title={on ? "Favourite" : "Add to favourites"}
      className="size-8 shrink-0 rounded-pill grid place-items-center text-ink-3 hover:bg-paper-2 focus-visible:ring-2 ring-accent outline-none">
      <Star className={cx("size-4", on && "fill-warn text-warn")} />
    </button>
  );
}

export function Cursors() {
  const { run } = useStore();
  const [lib, setLib] = useState<CursorLibrary | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [peek, setPeek] = useState<CursorScheme | null>(null);
  const { favs, toggle: toggleFav } = useFavs();
  const [onlyFavs, setOnlyFavs] = useState(false);
  const [sortBy, setSortBy] = useState<"smart" | "name" | "files">("smart");
  const [hint, setHint] = useState(() => { try { return !localStorage.getItem(HINT_KEY); } catch { return false; } });
  const dismissHint = () => { setHint(false); try { localStorage.setItem(HINT_KEY, "1"); } catch { /* ignore */ } };
  const load = () => api.cursorSchemes().then((l) => { setLib(l); setErr(null); }).catch((e) => setErr(String(e)));
  useEffect(() => { load(); }, []);

  const act = async (p: Promise<string>) => { await run(p); load(); };
  const [tab, setTab] = useState<"mine" | "discover">("mine");
  const [failDismissed, setFailDismissed] = useState(false);
  const [applied, setApplied] = useState<string | null>(null);
  const [job, setJob] = useState<InstallJob | null>(null);
  const seen = useRef(0);
  /* Installing runs in the add-on on its own thread; poll until it finishes. */
  useEffect(() => {
    if (!job?.busy) return;
    const t = setInterval(() => api.installStatus().then((j) => {
      setJob(j);
      if (!j.busy && j.serial !== seen.current) {
        seen.current = j.serial;
        if (j.error) toast(j.error, "bad");
        else { toast(`Installed ${j.done.length} cursor set${j.done.length === 1 ? "" : "s"} — find them in My cursors`, "good"); load(); }
      }
    }).catch(() => {}), 700);
    return () => clearInterval(t);
  }, [job?.busy]);
  const install = async (source: string, label: string) => {
    try { setFailDismissed(false); setJob(await api.install(source, label)); } catch (e) { toast(errText(e), "bad"); }
  };
  const uninstall = async (s: CursorScheme) => {
    if (!(await confirm({ title: `Remove ${s.name}?`, body: "Its files are deleted from this PC. You can install it again from Discover.", ok: "Remove", danger: true }))) return;
    await act(api.remove(s.name));
  };

  const all = lib?.schemes ?? [];
  const schemes = all.filter((s) => !onlyFavs || favs.has(s.name)).sort((a, b) =>
    Number(b.active) - Number(a.active)
    || (sortBy === "files" ? b.available - a.available : sortBy === "name" ? 0 : Number(favs.has(b.name)) - Number(favs.has(a.name)) || Number(b.source === "user") - Number(a.source === "user"))
    || a.name.localeCompare(b.name));

  return (
    <div>
      <PageHead
        title="Cursors"
        sub="Swap the whole pointer set in one click. Every change can be undone."
        right={
          <>
            <Segmented value={tab} onChange={setTab} options={[{ value: "mine", label: "My cursors" }, { value: "discover", label: <><Compass className="size-4 inline -mt-0.5 mr-1" />Discover</> }]} />
            <Button tone="ghost" icon={<Undo2 className="size-4" />} disabled={!lib?.snapshots} onClick={() => act(api.cursorRestore())}>Restore previous cursors</Button>
            <Button icon={<RotateCcw className="size-4" />} onClick={() => act(api.cursorReset())}>Windows default</Button>
          </>
        }
      />
      {job?.busy && <Card className="p-4 mb-4 text-sm text-ink-2" role="status">Installing <b className="font-medium text-ink">{job.what}</b> — {job.stage}…</Card>}
      {!job?.busy && job?.error && !failDismissed && (
        <Card className="p-4 mb-4 flex items-start gap-3 text-sm" role="alert">
          <div className="flex-1"><b className="font-medium text-ink">Could not install {job.what}.</b> <span className="text-ink-2">{job.error}</span></div>
          <button onClick={() => setFailDismissed(true)} aria-label="Dismiss" className="size-7 rounded-pill grid place-items-center text-ink-3 hover:bg-paper-2"><X className="size-4" /></button>
        </Card>
      )}
      {applied && (
        <Card className="p-3 mb-4 flex items-center gap-3 text-sm text-ink-2" role="status">
          <div className="flex-1"><b className="font-medium text-ink">{applied}</b> is now your pointer.</div>
          <Button tone="soft" icon={<Undo2 className="size-4" />} onClick={() => { setApplied(null); act(api.cursorRestore()); }}>Restore previous cursors</Button>
          <button onClick={() => setApplied(null)} aria-label="Dismiss" className="size-7 rounded-pill grid place-items-center text-ink-3 hover:bg-paper-2"><X className="size-4" /></button>
        </Card>
      )}
      {hint && (
        <Card className="p-4 mb-4 flex items-start gap-3 text-sm text-ink-2" role="note">
          <MousePointer2 className="size-4 mt-0.5 text-accent shrink-0" />
          <div className="flex-1">New here? Hover or focus a pack to enlarge its pointers, press <b className="font-medium text-ink">Preview</b> to try it without changing anything, and star the ones you like. <b className="font-medium text-ink">Windows default</b> and <b className="font-medium text-ink">Undo last change</b> are always one click away.</div>
          <button onClick={dismissHint} aria-label="Dismiss hint" className="size-7 rounded-pill grid place-items-center text-ink-3 hover:bg-paper-2"><X className="size-4" /></button>
        </Card>
      )}
      {tab === "discover" && <Discover job={job} onInstall={install} favs={favs} onFav={toggleFav} />}
      {tab === "mine" && <>
      {err && <Card className="p-6 text-bad" role="alert">{err} <Button tone="ghost" onClick={load}>Retry</Button></Card>}
      {all.length > 1 && (
        <div className="flex flex-wrap items-center gap-2 mb-4">
          <button aria-pressed={onlyFavs} onClick={() => setOnlyFavs(!onlyFavs)} className={cx("px-3.5 h-8 rounded-pill text-sm inline-flex items-center gap-1.5 transition-colors", onlyFavs ? "bg-accent text-accent-ink" : "bg-paper-2 text-ink-2 hover:bg-sunk")}><Star className="size-3.5" />Favourites</button>
          <label className="text-sm text-ink-3 ml-auto flex items-center gap-2">Sort
            <select value={sortBy} onChange={(e) => setSortBy(e.target.value as typeof sortBy)} className="h-8 rounded-pill bg-paper-2 px-3 text-sm text-ink outline-none focus:ring-2 ring-accent">
              <option value="smart">Favourites first</option><option value="name">Name</option><option value="files">Most files</option>
            </select>
          </label>
        </div>
      )}
      {lib && schemes.length === 0 && all.length > 0 && <Card><Empty icon={<Star />} title="No favourites yet">Press the star on a pack to keep it here. <Button tone="ghost" onClick={() => setOnlyFavs(false)}>Show all</Button></Empty></Card>}
      {lib && all.length === 0 && <Card><Empty icon={<MousePointer2 />} title="No cursor packs installed">Open Discover to find and install one in a click. <Button tone="primary" icon={<Compass className="size-4" />} onClick={() => setTab("discover")}>Open Discover</Button></Empty></Card>}
      <div className="grid gap-4 grid-cols-[repeat(auto-fill,minmax(260px,1fr))]">
        {schemes.map((s, i) => (
          <motion.div key={s.source + s.name} initial={{ opacity: 0, y: 12 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: Math.min(i, 12) * 0.03 }}>
            <SchemeCard s={s} fav={favs.has(s.name)} onFav={() => toggleFav(s.name)} onUse={async () => { await act(api.cursorActivate(s.name)); setApplied(s.name); }} onPreview={() => setPeek(s)} onRemove={s.removable && !s.active ? () => uninstall(s) : undefined} />
          </motion.div>
        ))}
      </div>
      </>}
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

function SchemeCard({ s, fav, onFav, onUse, onPreview, onRemove }: { s: CursorScheme; fav: boolean; onFav: () => void; onUse: () => void; onPreview: () => void; onRemove?: () => void }) {
  const show = ["Arrow", "Hand", "IBeam", "Wait", "SizeAll"].map((k) => s.roles.find((r) => r.key === k)).filter(Boolean);
  return (
    <Card className={cx("p-5 h-full flex flex-col", s.active && "ring-2 ring-accent")}>
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <div className="font-medium truncate" title={s.name}>{s.name}</div>
          <div className="text-xs text-ink-3">{s.source === "user" ? "Installed pack" : "Built into Windows"} · {s.available}/{s.defined} files</div>
        </div>
        {s.active && <Pill tone="accent">In use</Pill>}
        <FavButton on={fav} name={s.name} onClick={onFav} />
      </div>
      <button onClick={onPreview} className="group relative flex gap-2 my-4 rounded-[16px] bg-paper-2 hover:bg-sunk focus-visible:ring-2 ring-accent outline-none p-3 justify-between transition-colors" aria-label={`Preview ${s.name}`}>
        {show.map((r) => <span key={r!.key} className="transition-transform duration-150 group-hover:scale-125 group-focus-visible:scale-125 outline-none"><Art path={r!.available ? r!.path : ""} title={r!.name} size={36} /></span>)}
        <span className="absolute -bottom-2 left-1/2 -translate-x-1/2 rounded-pill bg-card shadow-card px-2.5 py-0.5 text-xs font-medium opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 transition-opacity pointer-events-none inline-flex items-center gap-1"><Eye className="size-3" />Preview</span>
      </button>
      <div className="mt-auto">
        {s.healthy ? (
          <div className="flex flex-wrap gap-2">
          <Button tone="ghost" icon={<Eye className="size-4" />} onClick={onPreview}>Preview</Button>
          {onRemove && <Button tone="ghost" aria-label={`Remove ${s.name}`} icon={<Trash2 className="size-4" />} onClick={onRemove} />}
          <Button className="flex-1 min-w-[7.5rem]" tone={s.active ? "soft" : "primary"} disabled={s.active} icon={s.active ? <Check className="size-4" /> : undefined} onClick={onUse}>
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

/* Discover: curated packs, GitHub search, or any zip link. */
const FILTERS = ["all", "popular", "dark", "light", "colour", "apple", "modern", "flat", "classic"];
function Discover({ job, onInstall, favs, onFav }: { job: InstallJob | null; onInstall: (source: string, label: string) => void; favs: Set<string>; onFav: (id: string) => void }) {
  const [sizeCap, setSizeCap] = useState(0);
  const [sort, setSort] = useState<"default" | "small" | "large" | "name">("default");
  const [favOnly, setFavOnly] = useState(false);
  const [items, setItems] = useState<CatalogItem[]>([]);
  const [filter, setFilter] = useState("all");
  const [q, setQ] = useState("");
  const [found, setFound] = useState<Found[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [link, setLink] = useState("");
  const [loading, setLoading] = useState(true);
  const [catErr, setCatErr] = useState<string | null>(null);
  const busy = Boolean(job?.busy);
  useEffect(() => { api.catalog().then((l) => { setItems(l); setCatErr(null); }).catch((e) => setCatErr(errText(e))).finally(() => setLoading(false)); }, [job?.serial]);
  const shown = items.filter((i) => (filter === "all" || i.tags.includes(filter)) && (!sizeCap || i.size_mb <= sizeCap) && (!favOnly || favs.has("d:" + i.id)) && (!q.trim() || (i.name + i.author + i.blurb).toLowerCase().includes(q.trim().toLowerCase())))
    .sort((a, b) => Number(favs.has("d:" + b.id)) - Number(favs.has("d:" + a.id)) || (sort === "small" ? a.size_mb - b.size_mb : sort === "large" ? b.size_mb - a.size_mb : sort === "name" ? a.name.localeCompare(b.name) : 0));
  const search = async () => {
    if (!q.trim() || searching) return;
    setSearching(true);
    try { setFound(await api.search(q)); } catch (e) { toast(errText(e), "bad"); } finally { setSearching(false); }
  };
  const add = link.trim().startsWith("https://") && /^https:\/\/[^ ]+$/.test(link.trim());
  return (
    <div className="grid gap-6">
      <Card className="p-4 flex flex-wrap items-center gap-3">
        <div className="relative flex-1 min-w-[220px]">
          <Search className="size-4 absolute left-3 top-1/2 -translate-y-1/2 text-ink-3" />
          <input aria-label="Search cursor packs" value={q} onChange={(e) => setQ(e.target.value)} onKeyDown={(e) => e.key === "Enter" && search()} placeholder="Search packs, or search GitHub for more…"
            className="w-full h-10 rounded-pill bg-paper-2 pl-9 pr-4 text-sm outline-none focus:ring-2 ring-accent" />
        </div>
        <Button tone="primary" busy={searching} disabled={!q.trim()} onClick={search}>Search GitHub</Button>
      </Card>
      <div className="flex flex-wrap gap-2">
        {FILTERS.map((f) => (
          <button key={f} aria-pressed={filter === f} onClick={() => setFilter(f)} className={cx("px-3.5 h-8 rounded-pill text-sm capitalize transition-colors", filter === f ? "bg-accent text-accent-ink" : "bg-paper-2 text-ink-2 hover:bg-sunk")}>{f}</button>
        ))}
      </div>
      <div className="flex flex-wrap items-center gap-3 text-sm text-ink-3">
        <button aria-pressed={favOnly} onClick={() => setFavOnly(!favOnly)} className={cx("px-3.5 h-8 rounded-pill inline-flex items-center gap-1.5 transition-colors", favOnly ? "bg-accent text-accent-ink" : "bg-paper-2 text-ink-2 hover:bg-sunk")}><Star className="size-3.5" />Favourites</button>
        <label className="flex items-center gap-2">Size
          <select value={sizeCap} onChange={(e) => setSizeCap(Number(e.target.value))} className="h-8 rounded-pill bg-paper-2 px-3 text-ink outline-none focus:ring-2 ring-accent">
            <option value={0}>Any</option><option value={2}>Up to 2 MB</option><option value={10}>Up to 10 MB</option><option value={50}>Up to 50 MB</option>
          </select>
        </label>
        <label className="flex items-center gap-2">Sort
          <select value={sort} onChange={(e) => setSort(e.target.value as typeof sort)} className="h-8 rounded-pill bg-paper-2 px-3 text-ink outline-none focus:ring-2 ring-accent">
            <option value="default">Favourites first</option><option value="small">Smallest first</option><option value="large">Largest first</option><option value="name">Name</option>
          </select>
        </label>
        {!loading && <span className="ml-auto">{shown.length} of {items.length} packs</span>}
      </div>
      <div className="grid gap-4 grid-cols-[repeat(auto-fill,minmax(280px,1fr))]">
        {shown.map((i) => (
          <Card key={i.id} className="p-5 flex flex-col">
            <div className="flex items-start gap-2">
              <div className="min-w-0 flex-1">
                <div className="font-medium truncate">{i.name}</div>
                <div className="text-xs text-ink-3">by {i.author} · {i.size_mb} MB</div>
              </div>
              {i.installed && <Pill tone="good">Installed</Pill>}
              <FavButton on={favs.has("d:" + i.id)} name={i.name} onClick={() => onFav("d:" + i.id)} />
            </div>
            <p className="text-sm text-ink-2 mt-3 flex-1">{i.blurb}</p>
            <div className="flex flex-wrap gap-1.5 mt-3">{i.tags.map((t) => <Pill key={t}>{t}</Pill>)}</div>
            <div className="flex gap-2 mt-4">
              <Button tone="ghost" aria-label="View on GitHub" icon={<ExternalLink className="size-4" />} onClick={() => api.openLink(`https://github.com/${i.repo}`)} />
              <Button className="flex-1" tone={i.installed ? "soft" : "primary"} disabled={busy} icon={<Download className="size-4" />} onClick={() => onInstall(i.id, i.name)}>
                {i.installed ? "Reinstall" : "Install"}
              </Button>
            </div>
          </Card>
        ))}
        {loading && <Card className="p-6 text-ink-2 col-span-full" role="status">Loading packs...</Card>}
        {!loading && catErr && <Card className="p-6 text-bad col-span-full" role="alert">Could not load the pack list: {catErr}</Card>}
        {!loading && !catErr && shown.length === 0 && <Card className="p-6 text-ink-2 col-span-full">Nothing matches these filters. {(sizeCap > 0 || favOnly || filter !== "all") && <Button tone="ghost" onClick={() => { setSizeCap(0); setFavOnly(false); setFilter("all"); }}>Clear filters</Button>} {q.trim() ? "Or try Search GitHub." : ""}</Card>}
      </div>

      {found && (
        <div>
          <h3 className="text-lg mb-3">From GitHub</h3>
          <div className="grid gap-3">
            {found.length === 0 && <Card className="p-5 text-ink-2">No repositories found.</Card>}
            {found.map((f) => (
              <Card key={f.repo} className="p-4 flex items-center gap-3">
                <div className="min-w-0 flex-1">
                  <div className="font-medium truncate">{f.repo} <span className="text-xs text-ink-3 font-normal">★ {f.stars} · updated {f.updated}</span></div>
                  <div className="text-sm text-ink-2 truncate">{f.description || "No description"}</div>
                </div>
                <Button tone="ghost" aria-label="View on GitHub" icon={<ExternalLink className="size-4" />} onClick={() => api.openLink(f.url)} />
                <Button disabled={busy} icon={<Download className="size-4" />} onClick={() => onInstall(`repo:${f.repo}`, f.repo)}>Install</Button>
              </Card>
            ))}
          </div>
          <p className="text-xs text-ink-3 mt-3">Only repositories whose latest release has a Windows cursor zip can be installed. Anything you install comes from its author, not Audio Chill.</p>
        </div>
      )}

      <Card className="p-4 flex flex-wrap items-center gap-3">
        <div className="text-sm text-ink-2">Have a link to a cursor zip?</div>
        <input aria-label="Cursor zip link" value={link} onChange={(e) => setLink(e.target.value)} placeholder="https://…/pack.zip"
          className="flex-1 min-w-[220px] h-10 rounded-pill bg-paper-2 px-4 text-sm outline-none focus:ring-2 ring-accent" />
        <Button disabled={!add || busy} onClick={() => onInstall(link.trim(), "that pack")}>Install from link</Button>
      </Card>
    </div>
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
