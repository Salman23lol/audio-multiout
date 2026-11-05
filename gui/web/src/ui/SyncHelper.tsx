import { useEffect, useState } from "react";
import { Timer } from "lucide-react";
import { api, errText } from "../lib/api";
import { prettyName } from "../lib/audio";
import { useStore } from "../lib/store";
import { Button, Card, Select } from "./kit";

/** Line outputs up automatically: play a tick through each, listen with a mic. */
export function SyncHelper({ count }: { count: number }) {
  const { toast, refresh } = useStore();
  const [mics, setMics] = useState<string[]>([]);
  const [mic, setMic] = useState("");
  const [busy, setBusy] = useState(false);
  const [res, setRes] = useState<{ device: string; latency_ms: number; delay_ms: number }[] | null>(null);
  useEffect(() => { api.listMicrophones().then((m) => { setMics(m); setMic(m.find((x) => !/cable/i.test(x)) ?? m[0] ?? ""); }).catch((e) => toast(errText(e), "bad")); }, []);
  if (count < 2) return null;
  return (
    <Card className="p-6 mt-5">
      <div className="flex flex-wrap items-center gap-4">
        <span className="size-12 rounded-[16px] bg-violet-soft text-accent-2 grid place-items-center"><Timer className="size-6" /></span>
        <div className="flex-1 min-w-[240px]">
          <h2 className="text-xl">Line up outputs automatically</h2>
          <p className="text-sm text-ink-3">Plays a short tick through each output and listens with your microphone, then sets each delay so they play in sync. Takes about 5 seconds per output; audio pauses meanwhile.</p>
        </div>
        <Select label="Microphone" value={mic} onChange={setMic} options={mics.map((m) => ({ value: m, label: m }))} />
        <Button tone="primary" busy={busy} disabled={!mic} onClick={async () => {
          setBusy(true); setRes(null);
          try { const r = await api.syncOutputs(mic); setRes(r); toast("Outputs lined up", "good"); await refresh(); }
          catch (e) { toast(errText(e), "bad"); }
          setBusy(false);
        }}>{busy ? "Listening…" : "Line up"}</Button>
      </div>
      {res && (
        <div className="grid gap-1.5 mt-5">
          {res.map((r) => (
            <div key={r.device} className="flex items-center gap-3 text-sm">
              <span className="w-56 truncate">{prettyName(r.device).title}</span>
              <span className="text-ink-3 font-mono tnum w-28">{r.latency_ms.toFixed(0)} ms late</span>
              <span className="font-mono tnum">{r.delay_ms ? `+${r.delay_ms} ms delay` : "slowest — no delay"}</span>
            </div>
          ))}
        </div>
      )}
    </Card>
  );
}
