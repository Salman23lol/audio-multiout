/* "New output: X — add it?" when a device appears while mirroring is set up.
   Uses the device list the store already polls (only while the window is
   visible), so this adds no timers of its own. */
import { useEffect, useRef } from "react";
import { api } from "../lib/api";
import { prettyName } from "../lib/audio";
import { newOutputs } from "../lib/quicksetup";
import { useStore } from "../lib/store";

export function NewOutputs() {
  const { devices, settings, status, toast, run } = useStore();
  const seen = useRef<Set<string> | null>(null);

  useEffect(() => {
    if (!devices.length) return;
    const names = new Set(devices.map((d) => d.name));
    if (seen.current === null) { seen.current = names; return; } // first reading is the baseline
    const playing = status?.levels.map((l) => l.name) ?? [];
    const fresh = newOutputs(seen.current, devices, playing);
    seen.current = names;
    // auto_attach adds devices by itself; nothing to ask.
    if (!settings?.onboarded || !settings.auto_mirror || settings.auto_attach) return;
    for (const name of fresh) {
      toast(`New output: ${prettyName(name).title} — add it?`, "info", {
        label: "Add",
        run: () => {
          if (status?.running) run(api.addTarget(name), `${prettyName(name).title} added`);
          else if (settings.source) run(api.start(settings.source, [...settings.targets, name].map((n) => ({ name: n, gain: settings.target_settings[n]?.gain ?? 1 })), settings.latency_ms), `${prettyName(name).title} added`);
        },
      });
    }
  }, [devices, settings, status, toast, run]);

  return null;
}
