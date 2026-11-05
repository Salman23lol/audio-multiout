import { AlertTriangle, ArrowRight, CheckCircle2, Download, Power, Play, Repeat, SlidersHorizontal, Speaker, Cable, WifiOff } from "lucide-react";
import { useEffect, useState } from "react";
import type { View } from "../App";
import { api, errText, type VirtualInput } from "../lib/api";
import { startRouting } from "../lib/audio";
import { useStore } from "../lib/store";
import { Button, Card, cx } from "./kit";

type Check = { id: string; icon: React.ReactNode; label: string; detail: string; ok: boolean; action: string; to: View };

/** Health checks and quick actions for the dashboard. Everything is derived from the store. */
export function HomeHealth({ go, source, targets }: { go: (v: View) => void; source: string | null; targets: string[] }) {
  const { status, settings, update, offline, run, toast } = useStore();
  const [cable, setCable] = useState<VirtualInput | null>(null);
  useEffect(() => {
    let alive = true;
    api.virtualInput().then((v) => alive && setCable(v)).catch(() => {});
    return () => { alive = false; };
  }, []);

  const playing = Boolean(status?.running);
  const waiting = !playing && Boolean(status?.wanted);
  const eqOn = Boolean(settings?.eq.enabled);
  const outputs = playing ? status!.levels.length : targets.length;
  const profiles = settings?.profiles ?? [];

  const checks: Check[] = [];
  if (cable) {
    checks.push({
      id: "cable", icon: <Cable />, ok: cable.health === "ready", to: "audio",
      label: "Virtual cable",
      detail: cable.health === "ready" ? "Ready" : cable.health === "disabled" ? "Installed but disabled" : "Not installed",
      action: cable.health === "ready" ? "Review" : "Fix on Audio page",
    });
  }
  checks.push({
    id: "outputs", icon: <Speaker />, ok: outputs > 0, to: "audio",
    label: "Outputs", detail: outputs > 0 ? `${outputs} selected` : "None selected",
    action: outputs > 0 ? "Change" : "Choose outputs",
  });
  checks.push({
    id: "service", icon: <WifiOff />, ok: !offline, to: "settings",
    label: "Background service", detail: offline ? "Not responding" : "Connected", action: offline ? "Open Settings" : "Settings",
  });
  checks.push({
    id: "update", icon: <Download />, ok: !update?.newer, to: "about",
    label: "Updates", detail: update?.newer ? `Version ${update.latest?.version ?? "new"} available` : "Up to date",
    action: update?.newer ? "Update" : "About",
  });

  const nextProfile = () => {
    if (profiles.length === 0) return go("audio");
    const i = profiles.findIndex((p) => p.name === settings?.active_profile);
    const next = profiles[(i + 1) % profiles.length];
    run(api.profileApply(next.name), `Profile: ${next.name}`);
  };
  const toggleMirror = () =>
    playing || waiting ? run(api.stop(), "Audio stopped")
      : source ? run(startRouting(source, targets, settings), "Audio is playing")
        : go("audio");
  const toggleEq = () => {
    if (!settings) return;
    api.setEq({ ...settings.eq, enabled: !eqOn }).then(() => run(Promise.resolve(), eqOn ? "Equaliser off" : "Equaliser on")).catch((e) => toast(errText(e), "bad"));
  };

  return (
    <>
      <Card className="p-6 lg:col-span-2" aria-labelledby="home-health">
        <h2 id="home-health" className="text-xl mb-3">Health checks</h2>
        <ul className="grid gap-3 grid-cols-1 sm:grid-cols-2 xl:grid-cols-4">
          {checks.map((c) => (
            <li key={c.id} className={cx("rounded-[16px] border p-4 flex flex-col gap-2", c.ok ? "border-rule/60 bg-card" : "border-bad/40 bg-bad-soft")}>
              <div className="flex items-center gap-2 text-sm [&_svg]:size-4 text-ink-2">
                {c.icon}<span className="font-medium text-ink">{c.label}</span>
                <span className={cx("ml-auto", c.ok ? "text-good" : "text-bad")}>
                  {c.ok ? <CheckCircle2 className="size-4" aria-label="OK" /> : <AlertTriangle className="size-4" aria-label="Needs attention" />}
                </span>
              </div>
              <p className="text-sm text-ink-2">{c.detail}</p>
              <Button size="sm" tone={c.ok ? "ghost" : "soft"} className="self-start mt-auto" aria-label={`${c.label}: ${c.action}`} onClick={() => go(c.to)}>
                {c.action} <ArrowRight className="size-3.5" />
              </Button>
            </li>
          ))}
        </ul>
      </Card>

      <Card className="p-6 lg:col-span-2" aria-labelledby="home-quick">
        <h2 id="home-quick" className="text-xl mb-3">Quick actions</h2>
        <div className="flex flex-wrap gap-3">
          <Button onClick={toggleMirror} aria-label={playing || waiting ? "Stop mirroring" : "Start mirroring"}>
            {playing || waiting ? <Power className="size-4" /> : <Play className="size-4" />}
            {playing || waiting ? "Stop mirroring" : "Start mirroring"}
          </Button>
          <Button onClick={nextProfile} aria-label="Switch to next profile">
            <Repeat className="size-4" /> {settings?.active_profile ? `Profile: ${settings.active_profile}` : "Switch profile"}
          </Button>
          <Button onClick={toggleEq} disabled={!settings} aria-pressed={eqOn} aria-label="Toggle equaliser">
            <SlidersHorizontal className="size-4" /> Equaliser {eqOn ? "on" : "off"}
          </Button>
          <Button tone="ghost" onClick={() => go("audio")}>Open Audio page <ArrowRight className="size-4" /></Button>
        </div>
      </Card>
    </>
  );
}
