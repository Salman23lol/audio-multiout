import { AnimatePresence, motion } from "motion/react";
import { ArrowUpCircle, Check, ChevronRight, Download, ExternalLink, HardDrive, Package, Puzzle, RefreshCw, ShieldCheck, Sparkles, Trash2, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api, errText } from "../lib/api";
import { iconFor, useAddons } from "../lib/addons";
import type { AddonView } from "../lib/api";
import { ask } from "../ui/Dialog";
import { useStore } from "../lib/store";
import { Button, Card, Empty, PageHead, Pill, Segmented, Switch, cx, spring } from "../ui/kit";

/* Short feature lists for the details panel; the catalog carries the one-line description. */
const FEATURES: Record<string, string[]> = {
  keyboard: ["Remap any key to media keys, shortcuts or text", "Layers you hold a key for", "Different mappings per app", "A full on-screen keyboard to set it up"],
  cursors: ["Switch whole pointer packs in one click", "Preview a pack before using it", "Undo any change"],
  nowplaying: ["Track, artist and cover art from any media app", "A floating island at the top of the screen", "Play, pause and skip from anywhere"],
  mictools: ["AI noise removal with adjustable strength", "Low cut, warmth and presence", "Levelling, gate and limiter", "Voice presets: Natural, Broadcast, Gaming, Calls", "Record and play back to hear yourself", "Microphone health: finds every hidden mute and fixes it"],
  appvolume: ["A volume slider for every app", "Mute single apps", "Boost quiet apps past 100%"],
  rooms: ["Share this PC's sound with others on the network", "Join rooms other PCs host", "A soundboard that plays into your room"],
};

type Filter = "all" | "installed" | "available";

export function Store({ open }: { open: (id: string) => void }) {
  const { addons, loading, storeError, refresh, updateAll, busy } = useAddons();
  const { toast } = useStore();
  const [auto, setAuto] = useState<boolean | null>(null);
  useEffect(() => { api.addonsAutoUpdate().then(setAuto).catch(() => {}); }, []);
  const [filter, setFilter] = useState<Filter>("all");
  const [detail, setDetail] = useState<string | null>(null);
  const list = addons.filter((a) => (filter === "all" ? true : filter === "installed" ? Boolean(a.installed) : !a.installed));
  const installed = addons.filter((a) => a.installed).length;
  const updates = addons.filter((a) => a.update).length;
  const current = addons.find((a) => a.id === detail) ?? null;
  return (
    <div>
      <PageHead
        title="Add-ons"
        sub="Extra tools that plug into Audio Chill. Each runs on its own — switch it off and it stops completely."
        right={<Button tone="ghost" busy={loading} icon={<RefreshCw className="size-4" />} onClick={refresh}>Check store</Button>}
      />
      <div className="flex flex-wrap items-center gap-3 mb-5">
        <Segmented label="Filter add-ons" value={filter} onChange={setFilter} options={[
          { value: "all", label: <>All <span className="text-ink-3">{addons.length}</span></> },
          { value: "installed", label: <>Installed <span className="text-ink-3">{installed}</span></> },
          { value: "available", label: <>Get more <span className="text-ink-3">{addons.length - installed}</span></> },
        ]} />
        {updates > 0 && <Button size="sm" tone="primary" busy={busy.length > 0} disabled={busy.length > 0} icon={<ArrowUpCircle className="size-4" />} onClick={updateAll}>Update {updates === 1 ? "1 add-on" : `all ${updates}`}</Button>}
        <span className="flex-1" />
        {auto !== null && (
          <label className="flex items-center gap-2 text-sm text-ink-2" title="Check the store every few hours and install add-on updates by themselves">
            Update add-ons automatically
            <Switch label="Update add-ons automatically" on={auto} onChange={async (v) => { try { setAuto(await api.addonsAutoUpdate(v)); } catch (e) { toast(errText(e), "bad"); } }} />
          </label>
        )}
      </div>
      {storeError && (
        <Card role="alert" className="p-4 mb-5 text-sm text-bad bg-bad-soft border-transparent flex flex-wrap items-center gap-3">
          <span className="flex-1 min-w-[200px]">Couldn't reach the add-on store — check your internet connection. Installed add-ons keep working. ({storeError})</span>
          <Button size="sm" busy={loading} icon={<RefreshCw className="size-4" />} onClick={refresh}>Try again</Button>
        </Card>
      )}
      {list.length === 0 && !loading && <Card><Empty icon={<Puzzle />} title={addons.length === 0 ? (storeError ? "The store is unavailable" : "The store is empty") : filter === "installed" ? "Nothing installed yet" : "Nothing here"}>{addons.length === 0 ? (storeError ? "Connect to the internet, then choose “Check store”." : "No add-ons are published right now. Check back later.") : filter === "installed" ? "Pick an add-on from “Get more”." : "Everything available is already installed."}</Empty></Card>}
      <div className="grid gap-4 grid-cols-[repeat(auto-fill,minmax(300px,1fr))]">
        {list.map((a, i) => <AddonCard key={a.id} a={a} i={i} open={() => open(a.id)} details={() => setDetail(a.id)} />)}
      </div>
      <div className="flex items-center gap-2 text-xs text-ink-3 mt-6"><ShieldCheck className="size-4" />Every download is checked against its published fingerprint before it is installed.</div>
      <AnimatePresence>{current && <Details a={current} close={() => setDetail(null)} open={() => { setDetail(null); open(current.id); }} />}</AnimatePresence>
    </div>
  );
}

function AddonCard({ a, i, open, details }: { a: AddonView; i: number; open: () => void; details: () => void }) {
  const { busy, progress, install, cancel, setEnabled } = useAddons();
  const Icon = iconFor(a);
  const working = busy.includes(a.id);
  const p = progress[a.id];
  const [err, setErr] = useState<string | null>(null);
  const doInstall = async () => {
    setErr(null);
    const r = await install(a.id);
    if (r === "cancelled") return;
    if (r) { setErr(`That didn't finish: ${r}`); return; }
    try {
      const now = (await api.addonsList()).find((x) => x.id === a.id);
      if (!now?.installed || now.update) setErr("That didn't finish. Check your connection and try again.");
    } catch (e) { setErr(errText(e)); }
  };
  const on = Boolean(a.installed) && a.enabled;
  return (
    <motion.div initial={{ opacity: 0, y: 14 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: i * 0.04 }} whileHover={{ y: -3 }}>
      <div onClick={details} role="button" tabIndex={0} aria-label={`${a.name} — details`} onKeyDown={(e) => { if (e.target === e.currentTarget && (e.key === "Enter" || e.key === " ")) { e.preventDefault(); details(); } }}
        className={cx("group relative h-full rounded-card border p-5 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus focus-visible:ring-offset-2 focus-visible:ring-offset-paper flex flex-col cursor-pointer transition-[box-shadow,border-color,background-color]",
          on ? "bg-card border-accent/35 shadow-card hover:shadow-lift" : "bg-card/70 border-rule/60 hover:border-rule hover:shadow-card")}>
        {on && <span className="absolute inset-x-6 top-0 h-[3px] rounded-b-pill bg-accent" />}
        <div className="flex items-start gap-4">
          <motion.span animate={{ rotate: on ? 0 : -6, scale: on ? 1 : 0.94 }} transition={spring}
            className={cx("size-14 shrink-0 rounded-[18px] grid place-items-center", on ? "bg-accent text-accent-ink shadow-card" : "bg-paper-2 text-ink-3")}>
            <Icon className="size-7" />
          </motion.span>
          <div className="min-w-0 flex-1">
            <div className="font-display text-lg leading-tight">{a.name}</div>
            <div className="text-xs text-ink-3 mt-1 flex items-center gap-1.5">
              {a.installed ? (
                <><span className={cx("relative size-1.5 rounded-pill", on ? (a.running ? "bg-good ping text-good" : "bg-warn") : "bg-ink-3")} />{on ? (a.running ? "Running" : "Starting…") : "Off"} · v{a.installed}</>
              ) : <>Not installed{a.size_mb ? ` · ${a.size_mb.toFixed(1)} MB` : ""}</>}
            </div>
          </div>
          {a.installed && (
            <div onClick={(e) => e.stopPropagation()}>
              <Switch label={`${a.name} on`} on={a.enabled} disabled={working} onChange={(v) => setEnabled(a.id, v)} />
            </div>
          )}
        </div>
        <p className="text-sm text-ink-2 mt-4 line-clamp-2 flex-1">{a.description}</p>
        {err && <div role="alert" className="mt-3 text-xs text-bad">{err}</div>}
        {working && p ? (
          <div className="mt-4">
            <div className="h-1.5 rounded-pill bg-sunk overflow-hidden" role="progressbar" aria-label={`${a.name} progress`} aria-valuemin={0} aria-valuemax={100} aria-valuenow={p.stage === "installing" || !p.total ? undefined : Math.round((p.received / p.total) * 100)}>
              <motion.div className="h-full bg-accent rounded-pill" animate={{ width: p.stage === "installing" ? "100%" : p.total ? `${(p.received / p.total) * 100}%` : "8%" }} />
            </div>
            <div className="text-xs text-ink-3 mt-1" aria-live="polite">{p.stage === "installing" ? "Installing…" : `Downloading… ${p.total ? Math.round((p.received / p.total) * 100) : 0}%`}</div>
            {p.stage !== "installing" && <div className="mt-2" onClick={(e) => e.stopPropagation()}><Button size="sm" aria-label={`Cancel ${a.name}`} onClick={() => cancel(a.id)}>Cancel</Button></div>}
          </div>
        ) : (
          <div className="flex items-center gap-2 mt-4" onClick={(e) => e.stopPropagation()}>
            {!a.installed ? (
              <Button size="sm" tone="primary" busy={working} disabled={working || !a.latest} aria-label={`Get ${a.name}`} icon={<Download className="size-4" />} onClick={doInstall}>{err ? "Retry" : "Get"}</Button>
            ) : a.update ? (
              <Button size="sm" tone="primary" busy={working} disabled={working} aria-label={`Update ${a.name}`} icon={<ArrowUpCircle className="size-4" />} onClick={doInstall}>Update to v{a.latest}</Button>
            ) : (
              <Button size="sm" disabled={!on} onClick={open}>Open</Button>
            )}
            <span className="flex-1" />
            <span className="text-xs text-ink-3 group-hover:text-ink-2 flex items-center">Details<ChevronRight className="size-4" /></span>
          </div>
        )}
      </div>
    </motion.div>
  );
}

function Details({ a, close, open }: { a: AddonView; close: () => void; open: () => void }) {
  const { busy, install, remove, setEnabled } = useAddons();
  const Icon = iconFor(a);
  const working = busy.includes(a.id);
  const on = Boolean(a.installed) && a.enabled;
  const feats = FEATURES[a.id] ?? [];
  const panel = useRef<HTMLElement>(null);
  const closeRef = useRef(close);
  closeRef.current = close;
  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    panel.current?.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    const k = (e: KeyboardEvent) => {
      if (document.querySelector("[role=alertdialog]")) return; // the confirm dialog owns the keyboard
      if (e.key === "Escape") { e.preventDefault(); closeRef.current(); return; }
      if (e.key !== "Tab" || !panel.current) return;
      const f = Array.from(panel.current.querySelectorAll<HTMLElement>("button:not([disabled])")).filter((x) => x.tabIndex >= 0);
      if (!f.length) return;
      const i = f.indexOf(document.activeElement as HTMLElement);
      if (e.shiftKey && i <= 0) { e.preventDefault(); f[f.length - 1].focus(); }
      else if (!e.shiftKey && (i === -1 || i === f.length - 1)) { e.preventDefault(); f[0].focus(); }
    };
    window.addEventListener("keydown", k);
    return () => { window.removeEventListener("keydown", k); if (prev?.isConnected) prev.focus(); };
  }, []);
  return (
    <motion.div className="fixed inset-0 z-40 flex justify-end bg-ink/35 backdrop-blur-[2px]" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} onClick={close}>
      <motion.aside ref={panel} initial={{ x: 60, opacity: 0 }} animate={{ x: 0, opacity: 1 }} exit={{ x: 60, opacity: 0 }} transition={spring}
        onClick={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-label={a.name}
        className="h-full w-full max-w-[440px] bg-card shadow-lift overflow-y-auto">
        <div className="relative p-7 pb-6 bg-paper-2">
          <button data-autofocus onClick={close} aria-label="Close" className="absolute top-4 right-4 size-9 rounded-pill grid place-items-center hover:bg-card focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus"><X className="size-5" /></button>
          <span className={cx("size-16 rounded-[20px] grid place-items-center", on ? "bg-accent text-accent-ink" : "bg-card text-ink-2")}><Icon className="size-8" /></span>
          <h2 className="text-[28px] leading-tight mt-4">{a.name}</h2>
          <div className="flex flex-wrap gap-1.5 mt-2">
            {a.installed ? <Pill tone={on ? "good" : "neutral"} dot live={on && a.running}>{on ? "On" : "Off"}</Pill> : <Pill>Not installed</Pill>}
            {a.update && <Pill tone="accent">Update v{a.latest}</Pill>}
          </div>
        </div>
        <div className="p-7 grid gap-6">
          <p className="text-ink-2">{a.description}</p>
          {feats.length > 0 && (
            <div>
              <div className="text-sm text-ink-3 mb-2 flex items-center gap-1.5"><Sparkles className="size-4" />What it does</div>
              <ul className="grid gap-2">{feats.map((f) => <li key={f} className="flex gap-2 text-sm"><Check className="size-4 text-accent shrink-0 mt-0.5" />{f}</li>)}</ul>
            </div>
          )}
          <div className="grid grid-cols-2 gap-3 text-sm">
            <Fact icon={<Package className="size-4" />} label="Installed" value={a.installed ? `v${a.installed}` : "—"} />
            <Fact icon={<ArrowUpCircle className="size-4" />} label="Latest" value={a.latest ? `v${a.latest}` : "—"} />
            <Fact icon={<HardDrive className="size-4" />} label="Download" value={a.size_mb ? `${a.size_mb.toFixed(1)} MB` : "—"} />
            <Fact icon={<ShieldCheck className="size-4" />} label="Checked" value="SHA-256" />
          </div>
          {a.installed && (
            <label className="flex items-center justify-between gap-4 rounded-[18px] bg-paper-2 p-4">
              <span><span className="font-medium block">Switched {a.enabled ? "on" : "off"}</span><span className="text-xs text-ink-3">{a.enabled ? "Running in the background." : "Stopped completely. Nothing runs until you switch it back on."}</span></span>
              <Switch label="On" on={a.enabled} disabled={working} onChange={(v) => setEnabled(a.id, v)} />
            </label>
          )}
          <div className="flex flex-wrap gap-2">
            {!a.installed ? (
              <Button tone="primary" busy={working} disabled={!a.latest} icon={<Download className="size-4" />} onClick={() => install(a.id)}>Get{a.size_mb ? ` · ${a.size_mb.toFixed(1)} MB` : ""}</Button>
            ) : (
              <>
                <Button tone="primary" disabled={!on} icon={<ExternalLink className="size-4" />} onClick={open}>Open</Button>
                {a.update && <Button busy={working} icon={<ArrowUpCircle className="size-4" />} onClick={() => install(a.id)}>Update</Button>}
                <Button tone="danger" busy={working} icon={<Trash2 className="size-4" />} onClick={async () => {
                  if (await ask({ title: `Remove ${a.name}?`, body: `${a.name} stops and its files are deleted from this PC. Your settings for it are kept, so getting it again picks up where you left off.`, ok: "Remove", danger: true })) { await remove(a.id); close(); }
                }}>Remove</Button>
              </>
            )}
          </div>
        </div>
      </motion.aside>
    </motion.div>
  );
}

function Fact({ icon, label, value }: { icon: React.ReactNode; label: string; value: string }) {
  return (
    <div className="rounded-[16px] bg-paper-2 p-3">
      <div className="text-xs text-ink-3 flex items-center gap-1.5">{icon}{label}</div>
      <div className="font-medium mt-0.5">{value}</div>
    </div>
  );
}
