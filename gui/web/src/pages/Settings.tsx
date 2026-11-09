import { useEffect, useRef, useState } from "react";
import { Monitor, Moon, Sun } from "lucide-react";
import { api, errText, type Settings } from "../lib/api";
import { setPrefs, usePrefs, type Font } from "../lib/prefs";
import { useStore } from "../lib/store";
import { Button, Card, PageHead, Row, Segmented, Slider, Switch, cx } from "../ui/kit";
import { Uninstall } from "../ui/Uninstall";
import { ask } from "../ui/Dialog";

function Head({ title, desc, onReset }: { title: string; desc: string; onReset?: () => void }) {
  return (
    <div className="mb-3 flex items-start justify-between gap-3">
      <div>
        <h2 className="text-xl">{title}</h2>
        <p className="text-sm text-ink-3">{desc}</p>
      </div>
      {onReset && <Button tone="ghost" size="sm" onClick={onReset}>Reset to defaults</Button>}
    </div>
  );
}

export function SettingsPage() {
  const { settings, setSettings, toast, run } = useStore();
  const p = usePrefs();
  if (!settings) return null;

  const put = async (patch: Partial<Settings>) => {
    const next = { ...settings, ...patch };
    setSettings(next);
    try { setSettings(await api.setSettings(next)); } catch (e) { toast(errText(e), "bad"); }
  };

  const reset = async (what: string, apply: () => Promise<void>) => {
    if (!(await ask({ title: `Reset ${what} to defaults?`, body: "Only the settings in this section change. Your profiles and devices are not touched.", ok: "Reset" }))) return;
    try { await apply(); toast(`${what} reset`, "good"); } catch (e) { toast(errText(e), "bad"); }
  };
  const resetLook = () => reset("Look", async () => setPrefs({ mode: "system", font: "metrophobic" }));
  const resetStartup = () => reset("Startup", async () => {
    setSettings(await api.setSettings({ ...settings, start_with_windows: false, start_hidden: false, auto_mirror: false, auto_attach: false, check_updates: true }));
  });
  const resetBuffer = () => reset("Audio buffer", async () => { setSettings(await api.setLatency(80)); });

  return (
    <div>
      <PageHead title="Settings" sub="How the app looks, starts and behaves in the background." />
      <div className="grid gap-5 lg:grid-cols-2 items-start">
        <Card className="p-6">
          <Head title="Look" desc="Colours and lettering. Changes apply straight away." onReset={resetLook} />
          <div className="text-sm text-ink-2 mb-2">Appearance</div>
          <Segmented value={p.mode} onChange={(mode) => setPrefs({ mode })} options={[
            { value: "system", label: <><Monitor className="size-4" />System</> },
            { value: "light", label: <><Sun className="size-4" />Light</> },
            { value: "dark", label: <><Moon className="size-4" />Dark</> },
          ]} />
          <div className="text-sm text-ink-2 mt-6 mb-2">Typeface</div>
          <div className="grid grid-cols-2 gap-3">
            <FontCard id="metrophobic" name="Metrophobic" family='"Metrophobic"' current={p.font} />
            <FontCard id="redhat" name="Red Hat Display" family='"Red Hat Display Variable"' current={p.font} />
          </div>
        </Card>

        <Card className="p-6">
          <Head title="Startup" desc="What happens when Windows starts and when the app opens." onReset={resetStartup} />
          <Row title="Start with Windows" sub="Launch quietly when you sign in.">
            <Switch label="Start with Windows" on={settings.start_with_windows} onChange={(v) => put({ start_with_windows: v })} />
          </Row>
          <Row title="Start hidden in the tray" sub="Skip the window; audio still starts.">
            <Switch label="Start hidden" on={settings.start_hidden} onChange={(v) => put({ start_hidden: v })} />
          </Row>
          <Row title="Resume my audio setup" sub="Pick up where you left off, and wait for devices that are late.">
            <Switch label="Resume audio" on={settings.auto_mirror} onChange={(v) => put({ auto_mirror: v })} />
          </Row>
          <Row title="Add new devices automatically" sub="Anything you plug in joins the outputs.">
            <Switch label="Auto attach" on={settings.auto_attach} onChange={(v) => put({ auto_attach: v })} />
          </Row>
          <Row title="Check for updates" sub="At launch and every six hours.">
            <Switch label="Check for updates" on={settings.check_updates} onChange={(v) => put({ check_updates: v })} />
          </Row>
        </Card>

        <Card className="p-6">
          <Head title="Shortcuts" desc="Keys that work from anywhere in Windows. Click one, then press the new keys." />
          <ShortcutRow what="toggle" title="Show or hide the window" sub="Works from anywhere in Windows." value={settings.toggle_hotkey} />
          <ShortcutRow what="volume-up" title="Every output louder" sub="Raises all outputs together." value={settings.page_hotkeys["volume-up"] ?? ""} />
          <ShortcutRow what="volume-down" title="Every output quieter" sub="Lowers all outputs together." value={settings.page_hotkeys["volume-down"] ?? ""} />
          <ShortcutRow what="mute" title="Mute everything" sub="Press again to unmute." value={settings.page_hotkeys["mute"] ?? ""} />
        </Card>

        <Card className="p-6">
          <Head title="Audio buffer" desc="A buffer is a short wait that gives audio time to arrive smoothly." onReset={resetBuffer} />
          <p className="text-sm text-ink-3 mb-4">Lower keeps devices tighter in sync; higher is safer against crackles. Applies next time audio starts. For devices that still drift apart, use the sync helper on the Audio page; it measures each output and adds delay so they line up. Headroom (volume left below the loudest point) is handled by the equaliser page.</p>
          <BufferSlider value={settings.latency_ms} />
          <div className="mt-5 flex gap-2">
            <Button tone="ghost" size="sm" onClick={() => run(api.openAudioLog())}>Open log file</Button>
          </div>
        </Card>

        <Card className="p-6">
          <Head title="Quick setup" desc="The one-click setup from the first run." />
          <p className="text-sm text-ink-3 mb-4">
            Run it again to pick outputs afresh. Undo puts Windows back on {settings.previous_default_output ? <b className="text-ink-2 font-medium">{settings.previous_default_output}</b> : "your real output"} and stops routing. The virtual cable stays installed.
          </p>
          <div className="flex flex-wrap gap-2">
            <Button tone="soft" size="sm" onClick={() => run(api.setOnboarded(false))}>Run quick setup again</Button>
            <Button tone="ghost" size="sm" onClick={async () => {
              if (await ask({ title: "Undo quick setup?", body: "Windows sound goes back to your previous output and Audio Chill stops routing. The cable is not removed.", ok: "Undo" })) {
                const msg = await run(api.undoQuickSetup());
                if (msg) toast(msg, "good");
              }
            }}>Undo setup</Button>
          </div>
        </Card>

        <Uninstall />
      </div>
    </div>
  );
}

function FontCard({ id, name, family, current }: { id: Font; name: string; family: string; current: Font }) {
  const on = current === id;
  return (
    <button onClick={() => setPrefs({ font: id })}
      className={cx("text-left rounded-[18px] p-4 border-2 transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus", on ? "border-accent bg-accent-soft" : "border-transparent bg-paper-2 hover:border-rule")}
      aria-pressed={on}>
      <div className="text-[32px] leading-none" style={{ fontFamily: family }}>Aa</div>
      <div className="text-sm mt-2" style={{ fontFamily: family }}>{name}</div>
    </button>
  );
}

function BufferSlider({ value }: { value: number }) {
  const { setSettings, toast, status } = useStore();
  const [v, setV] = useState(value);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => setV(value), [value]);
  const change = (n: number) => {
    setV(n);
    clearTimeout(timer.current);
    timer.current = window.setTimeout(async () => {
      try {
        setSettings(await api.setLatency(n));
        if (status?.running) toast("Saved. It applies the next time audio starts.", "info");
      } catch (e) { toast(errText(e), "bad"); }
    }, 400);
  };
  return (
    <div className="flex items-center gap-4">
      <Slider label="Audio buffer size" value={v} min={20} max={300} step={10} onChange={change} />
      <span className="font-mono text-sm tnum w-16 text-right">{v} ms</span>
    </div>
  );
}

function ShortcutRow({ what, title, value, sub }: { what: string; title: string; value: string; sub?: string }) {
  const { setSettings, toast } = useStore();
  const [rec, setRec] = useState(false);
  useEffect(() => {
    if (!rec) return;
    const onKey = async (e: KeyboardEvent) => {
      e.preventDefault();
      if (e.key === "Escape") return setRec(false);
      if (["Control", "Shift", "Alt", "Meta"].includes(e.key)) return;
      const k = e.key.length === 1 ? e.key.toUpperCase() : e.key;
      const combo = [e.ctrlKey && "Ctrl", e.altKey && "Alt", e.shiftKey && "Shift", e.metaKey && "Win", k].filter(Boolean).join("+");
      setRec(false);
      try { setSettings(await api.setShortcut(what, combo)); toast(`${title}: ${combo}`, "good"); } catch (err) { toast(errText(err), "bad"); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [rec]);
  return (
    <Row title={title} sub={sub}>
      <button onClick={() => setRec(true)} aria-label={`${title} shortcut: ${value || "none"}. Activate to record a new one`}
        className={cx("h-9 min-w-28 px-3 rounded-pill font-mono text-[13px] transition-colors", "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus", rec ? "bg-accent text-accent-ink animate-pulse" : "bg-paper-2 hover:bg-sunk")}>
        {rec ? "Press keys…" : value || "None"}
      </button>
      {value && !rec && (
        <button aria-label={`Clear shortcut for ${title}`} className="text-xs text-ink-3 hover:text-bad rounded-pill px-1 focus-visible:ring-2 ring-focus" onClick={async () => { try { setSettings(await api.setShortcut(what, "")); } catch (e) { toast(errText(e), "bad"); } }}>Clear</button>
      )}
    </Row>
  );
}

