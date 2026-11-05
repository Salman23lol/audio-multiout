import { AnimatePresence, motion } from "motion/react";
import { ChevronDown, Info, Volume2, VolumeX } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { api, errText, on, type CableHealth, type Device, type Level } from "../lib/api";
import { prettyName, sourceOf, startRouting } from "../lib/audio";
import { meter, useStore } from "../lib/store";
import { DeviceIcon } from "../ui/DeviceIcon";
import { SyncHelper } from "../ui/SyncHelper";
import { Button, Card, Fade, Meter, PageHead, Pill, Select, Slider, Switch, cx } from "../ui/kit";

function CableSetup() {
  const { devices, refresh, toast } = useStore();
  const [busy, setBusy] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [health, setHealth] = useState<CableHealth | null>(null);
  useEffect(() => on<string>("cable-stage", setBusy), []);
  const hasCable = devices.some((d) => d.is_cable);
  useEffect(() => {
    if (hasCable) { setHealth("ready"); return; }
    api.virtualInput().then((v) => setHealth(v.health)).catch(() => setHealth("not_installed"));
  }, [hasCable, busy]);
  if (hasCable && !failure) return null;
  const labels: Record<string, string> = { downloading: "Downloading the driver…", extracting: "Unpacking…", installing: "Installing — approve the Windows prompt…", waiting: "Waiting for Windows to show the new device…", done: "Done" };
  const install = async () => {
    setBusy("downloading");
    setFailure(null);
    try {
      const name = await api.installCable();
      toast(`Virtual cable ready: ${name}`, "good");
    } catch (e) {
      setFailure(errText(e));
    } finally {
      setBusy(null);
      await refresh();
    }
  };
  const disabled = health === "disabled";
  const state = busy ? "installing" : failure ? "failed" : disabled ? "disabled" : "missing";
  const title = { installing: "Installing the virtual cable…", failed: "Virtual cable setup did not finish", disabled: "Virtual cable is installed but turned off", missing: "Set up your virtual cable" }[state];
  const body = {
    installing: labels[busy ?? ""] ?? busy ?? "",
    failed: failure ?? "",
    disabled: "Windows knows about the cable but it is disabled or not visible as a playback device. In Sound settings, open More sound settings → Playback, right-click empty space, tick “Show disabled devices”, then enable CABLE Input.",
    missing: "Audio Chill needs a free virtual audio cable (VB-CABLE) to capture sound on a PC with a single output. Installing takes about a minute and asks for administrator permission.",
  }[state];
  return (
    <Card className="p-5 mb-5 flex flex-wrap items-center gap-4">
      <div className="min-w-0 flex-1" role="status" aria-live="polite">
        <div className={cx("font-display text-lg", state === "failed" && "text-bad")}>{title}</div>
        <div className="text-sm text-ink-3 mt-1">{body}</div>
        {state === "failed" && <div className="text-xs text-ink-3 mt-1">If it keeps failing, use “Get it manually”, or restart Windows if the driver was installed.</div>}
        {state === "installing" && <div className="mt-2 h-1.5 rounded-full bg-ink-3/20 overflow-hidden" role="progressbar" aria-label="Installing virtual cable"><div className="h-full w-1/3 bg-accent-2 animate-pulse" /></div>}
      </div>
      {(state === "missing" || state === "failed") && <Button tone="ghost" onClick={() => api.openCableDownload()}>Get it manually</Button>}
      {state === "disabled" ? (
        <Button tone="primary" onClick={() => api.openOutputSettings()}>Open sound settings</Button>
      ) : (
        <Button tone="primary" disabled={busy !== null} onClick={install}>{busy ? "Installing…" : state === "failed" ? "Retry" : "Install virtual cable"}</Button>
      )}
    </Card>
  );
}
export function Audio() {
  const { devices, status, settings, run, loaded } = useStore();
  const playing = Boolean(status?.running);
  const waiting = !playing && Boolean(status?.wanted);
  const [pickedSource, setPickedSource] = useState<string | null>(null);
  const source = pickedSource ?? sourceOf(settings, devices, status);
  const live = new Map((status?.levels ?? []).map((l) => [l.name, l]));
  const chosen = useMemo(() => new Set(playing ? [...live.keys()] : settings?.targets ?? []), [playing, status, settings]);
  const outputs = devices.filter((d) => d.name !== source);

  const toggleOutput = async (d: Device, on: boolean) => {
    if (playing) {
      await run(on ? api.addTarget(d.name) : api.removeTarget(d.name), on ? `${prettyName(d.name).title} added` : undefined);
    } else if (on && source) {
      await run(startRouting(source, [...chosen, d.name], settings), "Audio is playing");
    } else if (source) {
      const rest = [...chosen].filter((n) => n !== d.name);
      if (rest.length && waiting) await run(startRouting(source, rest, settings));
      else if (!rest.length && waiting) await run(api.stop());
    }
  };

  const changeSource = async (name: string) => {
    setPickedSource(name);
    if (playing || waiting) {
      const rest = [...chosen].filter((n) => n !== name);
      if (rest.length) await run(startRouting(name, rest, settings), `Now capturing ${prettyName(name).title}`);
    }
  };

  return (
    <div>
      <PageHead
        title="Audio"
        sub="Pick where your sound comes from, then switch on every device that should hear it."
        right={
          <Button
            tone={playing || waiting ? "soft" : "primary"}
            size="lg"
            disabled={!source || (!playing && !waiting && chosen.size === 0)}
            onClick={() => (playing || waiting ? run(api.stop(), "Audio stopped") : source && run(startRouting(source, [...chosen], settings), "Audio is playing"))}
          >
            {playing || waiting ? "Stop" : "Start"}
          </Button>
        }
      />

      <CableSetup />

      {/* source → outputs, drawn as a flow */}
      <div className="grid gap-5 lg:grid-cols-[minmax(0,340px)_minmax(0,1fr)] items-start">
        <Card className="p-6 lg:sticky lg:top-0">
          <div className="text-sm text-ink-3 mb-2">Sound comes from</div>
          <div className="flex items-center gap-3">
            <span className="size-12 rounded-[16px] bg-violet-soft text-accent-2 grid place-items-center">
              <DeviceIcon name={source ?? ""} className="size-6" />
            </span>
            <div className="min-w-0">
              <div className="font-display text-xl leading-tight truncate">{source ? prettyName(source).title : "Nothing yet"}</div>
              <div className="text-[13px] text-ink-3 truncate">{source ? prettyName(source).kind : ""}</div>
            </div>
          </div>
          <Meter value={meter(status?.source_peak ?? 0)} className="mt-5" />
          <div className="text-xs text-ink-3 mt-1.5 tnum">
            {playing ? (status?.source_db != null ? `${status.source_db.toFixed(0)} dB coming in` : "Silence coming in") : "Not listening"}
          </div>
          <Select
            className="w-full mt-5"
            label="Capture from"
            value={source ?? ""}
            onChange={changeSource}
            options={devices.map((d) => ({ value: d.name, label: `${d.name}${d.is_default ? " · Windows default" : ""}` }))}
          />
          <Fade show={waiting}>
            <div className="mt-4 rounded-[16px] bg-warn-soft text-warn text-sm p-3.5">{status?.state}</div>
          </Fade>
          <Fade show={Boolean(status?.fault) && playing}>
            <div className="mt-4 rounded-[16px] bg-bad-soft text-bad text-sm p-3.5">{status?.fault}</div>
          </Fade>
          <div className="mt-5 flex gap-2.5 text-[13px] text-ink-3">
            <Info className="size-4 shrink-0 mt-0.5" />
            <span>The source keeps playing to its own speakers. To hear only the outputs below, point Windows at a virtual cable and capture that.</span>
          </div>
        </Card>

        <div className="grid gap-3">
          <div className="flex items-baseline justify-between px-1">
            <h2 className="text-xl">Sends to</h2>
            <span className="text-sm text-ink-3">{chosen.size} of {outputs.length} on</span>
          </div>
          <AnimatePresence initial={false}>
            {outputs.map((d, i) => (
              <motion.div key={d.name} layout initial={{ opacity: 0, y: 10 }} animate={{ opacity: 1, y: 0, transition: { delay: i * 0.04 } }} exit={{ opacity: 0 }}>
                <OutputRow device={d} on={chosen.has(d.name)} level={live.get(d.name)} onToggle={(v) => toggleOutput(d, v)} />
              </motion.div>
            ))}
          </AnimatePresence>
          {!loaded && outputs.length === 0 && <Card className="p-8 text-center text-ink-3 animate-pulse">Looking for your audio devices…</Card>}
          {loaded && outputs.length === 0 && <Card className="p-8 text-center text-ink-2">No other outputs found. Plug in headphones or speakers and they'll appear here.</Card>}
        </div>
      </div>
      <SyncHelper count={chosen.size} />
    </div>
  );
}

function OutputRow({ device, on, level, onToggle }: { device: Device; on: boolean; level?: Level; onToggle: (v: boolean) => void }) {
  const { settings, run } = useStore();
  const saved = settings?.target_settings[device.name];
  const [open, setOpen] = useState(false);
  const [gain, setGain] = useState<number | null>(null);
  const [delay, setDelay] = useState<number | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const g = gain ?? level?.gain ?? saved?.gain ?? 1;
  const dl = delay ?? level?.delay_ms ?? saved?.delay_ms ?? 0;
  const muted = level?.muted ?? saved?.muted ?? false;
  const name = prettyName(device.name);

  const push = (c: { gain?: number; delayMs?: number }) => {
    clearTimeout(timer.current);
    timer.current = window.setTimeout(async () => {
      await run(api.setTargetConfig(device.name, c));
      setGain(null); setDelay(null);
    }, 160);
  };

  return (
    <Card className={cx("transition-colors", on && "border-accent/40")}>
      <div className="flex items-center gap-4 p-4 pl-5">
        <motion.span
          animate={{ scale: on && level && level.peak > 0.02 ? 1 + meter(level.peak) * 0.12 : 1 }}
          transition={{ duration: 0.1 }}
          className={cx("size-12 shrink-0 rounded-[16px] grid place-items-center transition-colors", on ? "bg-accent text-accent-ink" : "bg-paper-2 text-ink-3")}
        >
          <DeviceIcon name={device.name} className="size-6" />
        </motion.span>
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span className="font-medium text-[16px] truncate">{name.title}</span>
            {device.is_cable && <Pill>Virtual cable</Pill>}
            {device.is_default && <Pill>Windows default</Pill>}
          </div>
          {on && level ? (
            <Meter value={meter(level.peak)} muted={muted} className="mt-2 max-w-[420px]" />
          ) : (
            <div className="text-[13px] text-ink-3 truncate">{name.kind} · {device.detail}</div>
          )}
        </div>
        {on && (
          <button
            className={cx("size-9 rounded-pill grid place-items-center transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus", muted ? "bg-bad-soft text-bad" : "text-ink-3 hover:bg-paper-2")}
            title={muted ? "Unmute" : "Mute"}
            aria-label={`${muted ? "Unmute" : "Mute"} ${name.title}`}
            aria-pressed={muted}
            onClick={() => run(api.setTargetConfig(device.name, { muted: !muted }))}
          >
            {muted ? <VolumeX className="size-[18px]" /> : <Volume2 className="size-[18px]" />}
          </button>
        )}
        <button
          className="size-9 rounded-pill grid place-items-center text-ink-3 hover:bg-paper-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus"
          aria-label={`Volume and timing for ${name.title}`}
          aria-expanded={open}
          onClick={() => setOpen(!open)}
        >
          <ChevronDown className={cx("size-[18px] transition-transform duration-200", open && "rotate-180")} />
        </button>
        <Switch on={on} onChange={onToggle} label={`Send to ${device.name}`} />
      </div>
      <Fade show={open}>
        <div className="grid sm:grid-cols-2 gap-x-8 gap-y-4 px-5 pb-5 pt-1">
          <div>
            <div className="flex justify-between text-sm mb-1"><span className="text-ink-2">Volume</span><span className="tnum font-mono text-xs">{Math.round(g * 100)}%</span></div>
            <Slider label={`Volume, ${name.title}`} value={g} min={0} max={2} step={0.01} onChange={(v) => { setGain(v); push({ gain: v }); }} />
          </div>
          <div>
            <div className="flex justify-between text-sm mb-1"><span className="text-ink-2">Delay, to line up with slower devices</span><span className="tnum font-mono text-xs">{dl} ms</span></div>
            <Slider label={`Delay, ${name.title}`} accent="accent-2" value={dl} min={0} max={500} step={5} onChange={(v) => { setDelay(v); push({ delayMs: v }); }} />
          </div>
        </div>
      </Fade>
    </Card>
  );
}
