import { motion } from "motion/react";
import { ClipboardCopy, Download, ExternalLink, RefreshCw, ShieldCheck } from "lucide-react";
import { useEffect, useState } from "react";
import { Logo } from "../App";
import { api, errText, type Stats } from "../lib/api";
import { useStore } from "../lib/store";
import { Button, Card, PageHead, Pill } from "../ui/kit";
import { useUpdateProgress } from "../ui/UpdateBar";


export function About() {
  const { update, setUpdate, toast, status } = useStore();
  const [stats, setStats] = useState<Stats | null>(null);
  const [checking, setChecking] = useState(false);
  const prog = useUpdateProgress();

  useEffect(() => {
    let warned = false;
    const t = () => api.appStats().then(setStats).catch((e) => { if (!warned) { warned = true; toast(errText(e), "bad"); } });
    t();
    const i = setInterval(t, 2000);
    return () => clearInterval(i);
  }, []);

  const open = (what: string) => { Promise.resolve().then(() => api.openLink(what)).catch((e) => toast(errText(e), "bad")); };

  const copyDiag = async () => {
    try {
      const [devs, vin] = await Promise.all([api.listDevices(), api.virtualInput()]);
      const text = [`Audio Chill ${stats?.version ?? "unknown"}`, `OS: ${navigator.userAgent.match(/Windows NT [\d.]+/)?.[0] ?? navigator.platform}`,
        `Output devices: ${devs.length}`, `Virtual cable: ${vin.health}`].join("\n");
      await navigator.clipboard.writeText(text);
      toast("Diagnostics copied", "good");
    } catch (e) { toast(errText(e), "bad"); }
  };

  const check = async () => {
    setChecking(true);
    try {
      const u = await api.checkUpdate();
      setUpdate(u);
      toast(u.newer ? `Version ${u.latest!.version} is available` : "You have the newest version", u.newer ? "info" : "good");
    } catch (e) { toast(errText(e), "bad"); }
    setChecking(false);
  };

  return (
    <div>
      <PageHead title="About" />
      <div className="grid gap-5 lg:grid-cols-[minmax(0,1.3fr)_minmax(0,1fr)]">
        <Card className="relative overflow-hidden p-8">
          <div className="blob size-64 -top-16 -right-10 bg-accent-2" />
          <div className="relative flex items-center gap-4">
            <Logo playing={Boolean(status?.running)} size={64} />
            <div>
              <div className="font-display text-[32px] leading-tight">Audio Chill</div>
              <div className="text-ink-2">Version {stats?.version ?? "…"}</div>
            </div>
          </div>
          <p className="relative mt-6 text-ink-2 max-w-[52ch]">
            Plays one sound on every speaker you own and shapes it on the way. Add-ons bring the rest: keyboard remapping, cursor packs and whatever comes next.
            Made by Golden Salman at GS Minds.
          </p>
          <div className="relative flex flex-wrap gap-2 mt-6">
            <Button tone="ghost" size="sm" icon={<ExternalLink className="size-4" />} onClick={() => open("releases")}>Release notes</Button>
            <Button tone="ghost" size="sm" icon={<ExternalLink className="size-4" />} onClick={() => open("report")}>Report a problem</Button>
            <Button tone="ghost" size="sm" icon={<ClipboardCopy className="size-4" />} onClick={copyDiag}>Copy diagnostics</Button>
          </div>
        </Card>

        <Card className="p-6 flex flex-col">
          <div className="flex items-center justify-between">
            <h2 className="text-xl">Updates</h2>
            {update && <Pill tone={update.newer ? "accent" : "good"} dot live={update.newer}>{update.newer ? "New version" : "Up to date"}</Pill>}
          </div>
          {update?.newer && update.latest ? (
            <motion.div initial={{ scale: 0.96, opacity: 0 }} animate={{ scale: 1, opacity: 1 }} className="mt-4 rounded-[18px] bg-accent-soft p-5">
              <div className="font-display text-[28px] leading-none text-accent">{update.latest.version}</div>
              <div className="text-sm text-ink-2 mt-1">Released {update.latest.published}{update.latest.download ? ` · ${update.latest.download.size_mb.toFixed(1)} MB` : ""}</div>
              {prog?.stage === "ready" ? (
                <Button tone="primary" className="mt-4" icon={<RefreshCw className="size-4" />} onClick={() => api.applyUpdate().catch((e) => toast(errText(e), "bad"))}>Restart to update</Button>
              ) : (
                <Button tone="primary" className="mt-4" busy={prog?.stage === "downloading" || prog?.stage === "verifying" || prog?.stage === "installing"} icon={<Download className="size-4" />}
                  onClick={() => api.installUpdate().catch((e) => toast(errText(e), "bad"))}>
                  {prog?.stage === "downloading" ? `Downloading ${prog.total ? Math.round((prog.received / prog.total) * 100) : 0}%` : prog?.stage === "verifying" ? "Checking…" : prog?.stage === "installing" ? "Installing…" : "Download update"}
                </Button>
              )}
              {prog?.stage === "error" && <div className="text-xs text-bad mt-2">{prog.error}</div>}
              <div className="flex items-center gap-1.5 text-xs text-ink-3 mt-3"><ShieldCheck className="size-3.5" />The download is checked against its published fingerprint before it runs.</div>
            </motion.div>
          ) : (
            <p className="text-sm text-ink-3 mt-3">{update ? `Checked at ${update.at}. You're on ${update.current}.` : "Not checked yet this session."}</p>
          )}
          <Button className="mt-auto self-start" tone="soft" busy={checking} icon={<RefreshCw className="size-4" />} onClick={check}>Check now</Button>
        </Card>

        <Card className="p-6 lg:col-span-2">
          <h2 className="text-xl mb-3">Keyboard shortcuts</h2>
          <ul className="grid sm:grid-cols-2 gap-x-8 gap-y-2 text-sm text-ink-2 mb-6">
            {[["Ctrl+K", "Open the command palette"], ["Alt+1 to Alt+9", "Jump to a page (sidebar order)"], ["Up / Down, Enter", "Move and choose in the palette"], ["Esc", "Close the palette or welcome"]].map(([k, d]) => (
              <li key={k} className="flex items-center justify-between gap-4"><span>{d}</span><kbd className="font-mono text-xs bg-paper-2 rounded px-2 py-1">{k}</kbd></li>
            ))}
          </ul>
          <div className="grid grid-cols-3 gap-4 text-center">
            <Stat label="Running for" value={stats?.uptime ?? "—"} />
            <Stat label="Memory" value={stats ? `${stats.memory_mb.toFixed(0)} MB` : "—"} />
            <Stat label="Processor" value={stats ? `${stats.cpu_percent.toFixed(1)}%` : "—"} />
          </div>
        </Card>
      </div>
    </div>
  );
}

function Stat({ label, value }: { label: string; value: string }) {
  return (
    <div>
      <div className="font-mono text-2xl tnum">{value}</div>
      <div className="text-sm text-ink-3 mt-1">{label}</div>
    </div>
  );
}

