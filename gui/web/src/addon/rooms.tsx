import { useEffect, useRef, useState } from "react";
import { motion } from "motion/react";
import { Check, Copy, FolderOpen, RefreshCw, Headphones, Play, Radio, Users } from "lucide-react";
import { call, toast } from "./bridge";
import { mount } from "./shell";
import { Onboarding } from "./Onboarding";
import { Button, Card, Empty, PageHead, Pill, Select } from "../ui/kit";

type State = {
  hosting: { room: string; key: string; port: number; listeners: string[] } | null;
  joined: { room: string; state: string; buffered_ms: number } | null;
  found: { room: string; address: string; listeners: number }[];
  outputs: string[];
};

function Rooms() {
  const [s, setS] = useState<State | null>(null);
  const [name, setName] = useState(() => { try { return localStorage.getItem("rooms.lastName") ?? ""; } catch { return ""; } });
  const [copied, setCopied] = useState(false);
  const [busy, setBusy] = useState(false);
  const [joinKey, setJoinKey] = useState<Record<string, string>>({});
  const [device, setDevice] = useState("");
  const [sounds, setSounds] = useState<string[]>([]);
  const errShown = useRef(false);
  const refresh = () => call<State>("state").then((x) => { errShown.current = false; setS(x); if (!device && x.outputs[0]) setDevice(x.outputs.find((o) => !/cable/i.test(o)) ?? x.outputs[0]); }).catch((e) => { if (!errShown.current) { errShown.current = true; toast(`Could not load rooms: ${String(e)}`, "bad"); } });
  const copyKey = (k: string) => { if (!navigator.clipboard) { toast("Copy failed - select the key manually", "bad"); return; } navigator.clipboard.writeText(k).then(() => { setCopied(true); setTimeout(() => setCopied(false), 2000); toast("Key copied", "good"); }).catch(() => toast("Copy failed - select the key manually", "bad")); };
  const trimmed = name.trim();
  const openRoom = () => { if (trimmed && !busy) { try { localStorage.setItem("rooms.lastName", trimmed); } catch { /* ignore */ } } if (trimmed && !busy) go(call("host", { name: trimmed }), "Room open"); };
  useEffect(() => {
    refresh();
    call<{ sounds: string[] }>("sounds").then((x) => setSounds(x.sounds)).catch((e) => toast(`Could not load sounds: ${String(e)}`, "bad"));
    const i = setInterval(refresh, 1500);
    return () => clearInterval(i);
  }, []);
  const loadSounds = () => call<{ sounds: string[] }>("sounds").then((x) => setSounds(x.sounds)).catch((e) => toast(`Could not load sounds: ${String(e)}`, "bad"));
  const go = async (p: Promise<unknown>, ok?: string) => {
    setBusy(true);
    try { await p; if (ok) toast(ok, "good"); await refresh(); } catch (e) { toast(String(e), "bad"); }
    setBusy(false);
  };
  if (!s) return null;
  return (
    <div>
      <Onboarding id="rooms" title="Rooms" bullets={["A room shares what this PC is playing, live, with other PCs on your network.","Host a room and give friends its key, or join one with a key you were given.","Everyone needs to be on the same network; allow Windows Firewall if it asks."]} />
      <PageHead title="Network Rooms" sub="Share what this PC is playing with other PCs on your network, or listen to theirs." />
      {!s.hosting && !s.joined && <Card className="p-5 mb-5 text-sm text-ink-2"><b className="text-ink">What is a room?</b> A room streams this PC's sound live to other PCs on the same network. Host one and share its key, or join a nearby room with its key. The first time you host, Windows Firewall may ask for permission - allow it on private networks, or other PCs will not see or reach the room.</Card>}
      <div className="grid gap-5 lg:grid-cols-2 items-start">
        <Card className="p-6">
          <div className="flex items-center gap-2 mb-4"><Radio className="size-5 text-accent" /><h2 className="text-xl">Host a room</h2>
            {s.hosting && <Pill tone="good" dot live>Live</Pill>}</div>
          {s.hosting ? (
            <>
              <div className="font-display text-2xl">{s.hosting.room}</div>
              <div className="text-sm text-ink-3 mt-1 flex items-center gap-1.5"><Users className="size-4" />{s.hosting.listeners.length ? s.hosting.listeners.join(", ") : "Nobody listening yet"}</div>
              <div className="mt-4 text-sm text-ink-2">Room key â€” share it with whoever should join</div>
              <div className="mt-1 flex items-center gap-2">
                <code className="flex-1 min-w-0 truncate rounded-pill bg-paper-2 px-4 h-10 grid items-center font-mono text-xs">{s.hosting.key}</code>
                <Button size="sm" icon={copied ? <Check className="size-4" /> : <Copy className="size-4" />} aria-label="Copy room key" onClick={() => copyKey(s.hosting!.key)}>{copied ? "Copied" : "Copy"}</Button>
              </div>
              <Button className="mt-5" tone="danger" busy={busy} onClick={() => go(call("stop"), "Room closed")}>Close room</Button>
            </>
          ) : (
            <>
              <input aria-label="Room name" value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") openRoom(); }} placeholder="Room name, e.g. Living room"
                className="h-11 w-full rounded-pill bg-paper-2 px-4 outline-none focus-visible:ring-2 ring-focus" />
              <Button className="mt-4" tone="primary" busy={busy} disabled={!trimmed} onClick={openRoom}>Open room</Button>
            </>
          )}
        </Card>

        <Card className="p-6">
          <div className="flex items-center gap-2 mb-4"><Headphones className="size-5 text-accent-2" /><h2 className="text-xl">Join a room</h2>
            {s.joined && <Pill tone="good" dot live>{s.joined.room}</Pill>}</div>
          {s.joined ? (
            <>
              <div className="text-sm text-ink-2">{s.joined.state} - {s.joined.buffered_ms} ms buffered (more buffer = more delay but fewer dropouts)</div>
              <Button className="mt-4" tone="danger" busy={busy} onClick={() => go(call("leave"), "Left the room")}>Leave</Button>
            </>
          ) : (
            <>
              <div className="text-sm text-ink-2 mb-1">Play it on</div>
              <Select className="w-full" label="Output" value={device} onChange={setDevice} options={s.outputs.map((o) => ({ value: o, label: o }))} />
              <div className="grid gap-2 mt-4">
                {s.found.length === 0 && <Empty icon={<Radio />} title="No rooms nearby">Rooms hosted on this network show up here.</Empty>}
                {s.found.map((f) => (
                  <motion.div key={f.address} initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} className="rounded-[16px] bg-paper-2 p-3">
                    <div className="flex items-center gap-2"><span className="font-medium flex-1 truncate">{f.room}</span><span className="text-xs text-ink-3">{f.listeners} listening</span></div>
                    <div className="flex gap-2 mt-2">
                      <input aria-label={`Room key for ${f.room}`} onKeyDown={(e) => { const k = joinKey[f.address]; if (e.key === "Enter" && k && !busy) go(call("join", { address: f.address, key: k, device }), `Joined ${f.room}`); }} value={joinKey[f.address] ?? ""} onChange={(e) => setJoinKey((k) => ({ ...k, [f.address]: e.target.value }))} placeholder="Room key"
                        className="h-9 flex-1 min-w-0 rounded-pill bg-card px-3 text-sm outline-none focus-visible:ring-2 ring-focus" />
                      <Button size="sm" tone="primary" busy={busy} disabled={!joinKey[f.address]} onClick={() => go(call("join", { address: f.address, key: joinKey[f.address], device }), `Joined ${f.room}`)}>Join</Button>
                    </div>
                  </motion.div>
                ))}
              </div>
            </>
          )}
        </Card>

        <Card className="p-6 lg:col-span-2">
          <div className="flex items-center justify-between mb-4">
            <div><h2 className="text-xl">Soundboard</h2><p className="text-sm text-ink-3">Drop .wav files in the folder; tap one to play it into your room.</p></div>
            <Button size="sm" tone="ghost" icon={<FolderOpen className="size-4" />} onClick={() => call("open_folder").then(() => setTimeout(() => call<{ sounds: string[] }>("sounds").then((x) => setSounds(x.sounds)), 4000))}>Open folder</Button>
          </div>
          {sounds.length === 0 ? <div className="text-sm text-ink-3 flex flex-wrap items-center gap-3"><span>No sounds yet. Put .wav files in the sounds folder (Open folder), then refresh. Sounds play into your room, so open one first.</span><Button size="sm" icon={<RefreshCw className="size-4" />} onClick={loadSounds}>Refresh</Button></div> : (
            <div className="grid gap-2 grid-cols-[repeat(auto-fill,minmax(150px,1fr))]">
              {sounds.map((f) => (
                <motion.button key={f} whileTap={{ scale: 0.94 }} disabled={!s.hosting}
                  onClick={() => call("play", { file: f }).catch((e) => toast(String(e), "bad"))}
                  className="rounded-[16px] bg-paper-2 hover:bg-accent-soft p-4 text-left disabled:opacity-45 flex items-center gap-2">
                  <Play className="size-4 text-accent shrink-0" fill="currentColor" /><span className="truncate text-sm">{f.replace(/\.wav$/i, "")}</span>
                </motion.button>
              ))}
            </div>
          )}
        </Card>
      </div>
    </div>
  );
}
mount(<Rooms />);
