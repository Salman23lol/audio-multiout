import { motion } from "motion/react";
import { ArrowRight, AudioLines, Play, Power, Puzzle, SlidersHorizontal } from "lucide-react";
import { useEffect, useState } from "react";
import type { View } from "../App";
import { api, errText, type LogEvent } from "../lib/api";
import { useAddons } from "../lib/addons";
import { prettyName, sourceOf, startRouting } from "../lib/audio";
import { meter, useStore } from "../lib/store";
import { DeviceIcon } from "../ui/DeviceIcon";
import { HomeHealth } from "../ui/HomeHealth";
import { Profiles } from "../ui/Profiles";
import { Button, Card, Meter, Pill, cx } from "../ui/kit";

export function Home({ go }: { go: (v: View) => void }) {
  const { status, settings, devices, run, toast, offline, refresh } = useStore();
  const { addons } = useAddons();
  const mine = addons.filter((a) => a.installed);
  const [log, setLog] = useState<LogEvent[]>([]);

  useEffect(() => {
    const tick = () => {
      api.activityLog().then((l) => setLog((p) => (JSON.stringify(p) === JSON.stringify(l) ? p : l))).catch(() => {});
    };
    tick();
    const t = setInterval(tick, 2000);
    return () => clearInterval(t);
  }, []);

  const playing = Boolean(status?.running);
  const waiting = !playing && Boolean(status?.wanted);
  const source = sourceOf(settings, devices, status);
  const targets = playing ? status!.levels.map((l) => l.name) : settings?.targets ?? [];
  const eqOn = Boolean(settings?.eq.enabled);

  const toggle = () =>
    playing || waiting
      ? run(api.stop(), "Audio stopped")
      : source
        ? run(startRouting(source, targets, settings), "Audio is playing")
        : undefined;

  return (
    <div className="grid gap-5 grid-cols-1 lg:grid-cols-[minmax(0,1.55fr)_minmax(0,1fr)]">
      {offline && (
        <div role="alert" className="lg:col-span-2 rounded-[16px] bg-bad-soft text-bad text-sm p-3.5 flex flex-wrap items-center gap-3">
          <span className="flex-1 min-w-[200px]">Can't reach the Audio Chill background service. What you see may be out of date.</span>
          <Button size="sm" onClick={() => refresh()}>Try again</Button>
        </div>
      )}
      {/* The one thing most people open the app for. */}
      <Card className="relative overflow-hidden p-8 lg:row-span-2 min-h-[380px] flex flex-col">
        <div className="blob size-72 -top-20 -right-16 bg-accent" />
        <div className="blob size-64 -bottom-24 -left-10 bg-accent-2" style={{ animationDelay: "-6s" }} />
        <div className="relative flex items-center gap-2">
          <Pill tone={playing ? "good" : waiting ? "warn" : "neutral"} dot live={playing || waiting}>
            {playing ? "Playing now" : waiting ? "Waiting for devices" : "Audio off"}
          </Pill>
          {eqOn && <Pill tone="accent">Equaliser on</Pill>}
          <Pill tone="neutral">{targets.length} output{targets.length === 1 ? "" : "s"}</Pill>
          {playing && <Pill tone={status!.fault || status!.gaps > 0 || status!.dropped > 0 ? "warn" : "good"}>{status!.fault || status!.gaps > 0 || status!.dropped > 0 ? "Sync drifting" : "In sync"}</Pill>}
        </div>
        <h1 className="relative mt-6 text-[clamp(34px,4.4vw,54px)] leading-[1.02] max-w-[14ch] [overflow-wrap:anywhere]">
          {playing ? <>Your sound is going everywhere.</> : waiting ? <>Ready the moment your devices are.</> : <>One sound, every speaker.</>}
        </h1>
        <p className="relative mt-3 text-ink-2 max-w-[48ch]">
          {waiting
            ? status?.state
            : source
              ? <>From <b className="font-medium text-ink">{prettyName(source).title}</b> to {targets.length || "no"} output{targets.length === 1 ? "" : "s"}.</>
              : devices.length === 0
                ? "No audio devices found yet. Plug in speakers or headphones and they will show up here."
                : "Pick where your sound comes from on the Audio page."}
        </p>

        <div className="relative mt-auto pt-8 flex flex-wrap items-center gap-3">
          <BigPower on={playing || waiting} onClick={toggle} disabled={!source} />
          <Button tone="ghost" size="lg" onClick={() => go("audio")}>
            Choose outputs <ArrowRight className="size-4" />
          </Button>
        </div>

        {playing && (
          <div className="relative z-10 mt-7 grid gap-2.5">
            {status!.levels.map((l) => (
              <div key={l.name} className="flex items-center gap-3">
                <DeviceIcon name={l.name} className="text-ink-3 size-4" />
                <span className="w-44 truncate text-sm">{prettyName(l.name).title}</span>
                <Meter value={meter(l.peak)} muted={l.muted} className="flex-1" />
              </div>
            ))}
          </div>
        )}
      </Card>

      <Tile
        onClick={() => go("equalizer")}
        icon={<SlidersHorizontal />}
        tint="violet"
        title="Equaliser"
        value={eqOn ? "On" : "Off"}
        sub={eqOn ? "Tuned to your taste" : "Flat, untouched sound"}
      />
      <Tile
        onClick={() => go("addons")}
        icon={<Puzzle />}
        tint="accent"
        title="Add-ons"
        value={mine.length ? `${mine.length} installed` : "None yet"}
        sub={mine.length ? mine.map((a) => a.name).join(" · ") : "Keyboard Mapper, Cursor Manager and more"}
      />

      <HomeHealth go={go} source={source} targets={targets} />

      <Profiles />

      <Card className="p-6 lg:col-span-2">
        <div className="flex items-center justify-between mb-3">
          <h2 className="text-xl">What just happened</h2>
          <Button tone="ghost" size="sm" onClick={() => api.openAudioLog().catch((e) => toast(errText(e), "bad"))}>Open log file</Button>
        </div>
        {log.length === 0 ? (
          <p className="text-ink-3 text-sm py-4">Nothing yet. Start the audio and it will show up here.</p>
        ) : (
          <ul className="grid gap-0.5">
            {log.slice(0, 7).map((e, i) => (
              <motion.li
                key={e.at + e.text + i}
                initial={{ opacity: 0, x: -8 }}
                animate={{ opacity: 1, x: 0 }}
                transition={{ delay: i * 0.03 }}
                className="flex items-baseline gap-4 py-2 border-t border-rule first:border-t-0 text-sm"
              >
                <span className="font-mono text-xs text-ink-3 tnum w-16 shrink-0">{e.at}</span>
                <span className={cx("shrink-0 grid place-items-center size-6 rounded-[8px]", e.kind === "audio" ? "bg-accent-soft text-accent" : "bg-violet-soft text-accent-2")}>
                  {e.kind === "audio" ? <AudioLines className="size-3.5" /> : <Power className="size-3.5" />}
                </span>
                <span className="text-ink-2">{e.text}</span>
              </motion.li>
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}

function BigPower({ on, onClick, disabled }: { on: boolean; onClick: () => void; disabled?: boolean }) {
  // Both states use the card and accent tokens only, so the label stays
  // readable in light and dark alike.
  return (
    <motion.button
      onClick={onClick}
      disabled={disabled}
      whileHover={{ scale: 1.03 }}
      whileTap={{ scale: 0.95 }}
      transition={{ type: "spring", stiffness: 400, damping: 22 }}
      className={cx(
        "relative z-10 h-14 pl-2 pr-7 rounded-pill flex items-center gap-3 text-[17px] font-medium shadow-lift disabled:opacity-45 whitespace-nowrap",
        on ? "bg-card text-ink border border-rule" : "bg-accent text-accent-ink",
      )}
    >
      <span className={cx("size-10 rounded-pill grid place-items-center shrink-0", on ? "bg-bad-soft text-bad" : "bg-card/25 text-accent-ink")}>
        {on ? <Power className="size-5" /> : <Play className="size-5 translate-x-px" fill="currentColor" />}
      </span>
      <span>{on ? "Stop audio" : "Start audio"}</span>
    </motion.button>
  );
}

function Tile({ icon, title, value, sub, tint, onClick }: {
  icon: React.ReactNode; title: string; value: string; sub: string; tint: "accent" | "violet"; onClick: () => void;
}) {
  return (
    <motion.button
      onClick={onClick}
      whileHover={{ y: -3 }}
      transition={{ type: "spring", stiffness: 380, damping: 24 }}
      className="text-left rounded-card bg-card shadow-card border border-rule/60 p-6 flex items-start gap-4 hover:shadow-lift transition-shadow"
    >
      <span className={cx("size-12 shrink-0 rounded-[16px] grid place-items-center [&_svg]:size-6", tint === "accent" ? "bg-accent-soft text-accent" : "bg-violet-soft text-accent-2")}>
        {icon}
      </span>
      <span className="min-w-0 flex-1">
        <span className="text-ink-3 text-sm">{title}</span>
        <span className="block font-display text-[28px] leading-tight mt-0.5">{value}</span>
        <span className="block text-sm text-ink-2 mt-1 truncate">{sub}</span>
      </span>
      <ArrowRight className="size-5 text-ink-3 mt-1" />
    </motion.button>
  );
}

