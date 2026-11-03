import { motion } from "motion/react";
import { Download, Puzzle, RefreshCw, ShieldCheck, Trash2, ArrowUpCircle } from "lucide-react";
import { iconFor, useAddons } from "../lib/addons";
import { Button, Card, Empty, PageHead, Pill, Switch, cx } from "../ui/kit";

export function Store({ open }: { open: (id: string) => void }) {
  const { addons, loading, storeError, busy, progress, refresh, install, remove, setEnabled } = useAddons();
  return (
    <div>
      <PageHead
        title="Add-ons"
        sub="Extra tools that plug into Audio Chill. Get only the ones you want; each runs on its own and can be switched off or removed."
        right={<Button tone="ghost" busy={loading} icon={<RefreshCw className="size-4" />} onClick={refresh}>Check store</Button>}
      />
      {storeError && <Card className="p-4 mb-5 text-sm text-bad bg-bad-soft border-transparent">Couldn't reach the add-on store: {storeError}</Card>}
      {addons.length === 0 && !loading && <Card><Empty icon={<Puzzle />} title="No add-ons yet">When the store is reachable, the add-ons you can get will appear here.</Empty></Card>}
      <div className="grid gap-4 grid-cols-[repeat(auto-fill,minmax(320px,1fr))]">
        {addons.map((a, i) => {
          const Icon = iconFor(a);
          const working = busy.includes(a.id);
          return (
            <motion.div key={a.id} initial={{ opacity: 0, y: 12 }} animate={{ opacity: 1, y: 0 }} transition={{ delay: i * 0.05 }}>
              <Card className="p-6 h-full flex flex-col">
                <div className="flex items-start gap-4">
                  <span className={cx("size-14 shrink-0 rounded-[18px] grid place-items-center", a.installed ? "bg-accent text-accent-ink" : "bg-paper-2 text-ink-2")}>
                    <Icon className="size-7" />
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="font-display text-xl leading-tight">{a.name}</div>
                    <div className="flex flex-wrap gap-1.5 mt-1.5">
                      {a.installed ? <Pill tone={a.enabled ? "good" : "neutral"} dot live={a.running}>{a.enabled ? (a.running ? "Running" : "On") : "Off"}</Pill> : <Pill>Not installed</Pill>}
                      {(a.installed || a.latest) && <Pill>v{a.installed ?? a.latest}</Pill>}
                      {a.update && <Pill tone="accent">v{a.latest} available</Pill>}
                    </div>
                  </div>
                  {a.installed && <Switch label={`${a.name} on`} on={a.enabled} disabled={working} onChange={(v) => setEnabled(a.id, v)} />}
                </div>
                <p className="text-sm text-ink-2 mt-4 flex-1">{a.description}</p>
                {working && progress[a.id] && (
                  <div className="mt-4">
                    <div className="h-1.5 rounded-pill bg-sunk overflow-hidden">
                      <motion.div className="h-full bg-accent rounded-pill" animate={{ width: progress[a.id].stage === "installing" ? "100%" : progress[a.id].total ? `${(progress[a.id].received / progress[a.id].total) * 100}%` : "8%" }} />
                    </div>
                    <div className="text-xs text-ink-3 mt-1">{progress[a.id].stage === "installing" ? "Installing…" : "Downloading…"}</div>
                  </div>
                )}
                <div className="flex flex-wrap items-center gap-2 mt-5">
                  {!a.installed ? (
                    <Button tone="primary" busy={working} disabled={!a.latest} icon={<Download className="size-4" />} onClick={() => install(a.id)}>
                      Get{a.size_mb ? ` · ${a.size_mb.toFixed(1)} MB` : ""}
                    </Button>
                  ) : (
                    <>
                      <Button tone="primary" disabled={!a.enabled} onClick={() => open(a.id)}>Open</Button>
                      {a.update && <Button busy={working} icon={<ArrowUpCircle className="size-4" />} onClick={() => install(a.id)}>Update</Button>}
                      <Button tone="ghost" busy={working} icon={<Trash2 className="size-4" />} onClick={() => { if (confirm(`Remove ${a.name}? Its settings are kept if you get it again.`)) remove(a.id); }}>Remove</Button>
                    </>
                  )}
                </div>
              </Card>
            </motion.div>
          );
        })}
      </div>
      <div className="flex items-center gap-2 text-xs text-ink-3 mt-6"><ShieldCheck className="size-4" />Every add-on download is checked against its published fingerprint before it is installed.</div>
    </div>
  );
}
