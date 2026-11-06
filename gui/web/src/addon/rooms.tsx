import { useEffect, useRef, useState } from "react";
import { motion } from "motion/react";
import { Check, Copy, Download, FolderOpen, Globe, Headphones, Pencil, Play, Plus, Radio, RefreshCw, UserX, Users, Volume2, VolumeX, X } from "lucide-react";
import { call, copyText, toast } from "./bridge";
import { mount } from "./shell";
import { Onboarding } from "./Onboarding";
import { Button, Card, Empty, PageHead, Pill, Segmented, Select } from "../ui/kit";

type RoomType = "lan" | "internet";
type Hosted = {
  id: number; room: string; key: string; port: number; type: RoomType; invite: string | null; muted: boolean;
  listeners: { id: number; name: string; address: string; secs: number }[];
};
type State = {
  rooms: Hosted[];
  max_rooms: number;
  joined: { room: string; state: string; buffered_ms: number } | null;
  found: { room: string; address: string; listeners: number }[];
  outputs: string[];
};
type Tailscale = { installed: boolean; running: boolean; ip: string | null };

const input = "h-10 w-full rounded-pill bg-paper-2 px-4 outline-none focus-visible:ring-2 ring-focus";

function TailscaleHelp({ ts, onCheck }: { ts: Tailscale | null; onCheck: () => void }) {
  return (
    <div className="mt-3 rounded-[16px] bg-paper-2 p-4 text-sm text-ink-2">
      <div className="font-medium text-ink mb-1">Internet rooms use Tailscale (free).</div>
      <ol className="list-decimal ml-5 space-y-0.5">
        <li>Install Tailscale{ts?.installed ? " - installed" : ""}</li>
        <li>Sign in{ts?.installed && !ts.running ? " - not connected yet" : ""}</li>
        <li>Invite your friends to your tailnet (or share this PC) - they install Tailscale too.</li>
      </ol>
      <div className="flex gap-2 mt-3">
        <Button size="sm" tone="primary" icon={<Download className="size-4" />} onClick={() => call("download_tailscale").catch((e) => toast(String(e), "bad"))}>Download Tailscale</Button>
        <Button size="sm" icon={<RefreshCw className="size-4" />} onClick={onCheck}>Check again</Button>
      </div>
    </div>
  );
}

function RoomCard({ r, busy, go, ts, onCheckTs }: { r: Hosted; busy: boolean; go: (p: Promise<unknown>, ok?: string) => Promise<void>; ts: Tailscale | null; onCheckTs: () => void }) {
  const [copied, setCopied] = useState<"key" | "invite" | null>(null);
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(r.room);
  const copy = (text: string, what: "key" | "invite") => copyText(text).then((ok) => {
    if (ok) { setCopied(what); setTimeout(() => setCopied(null), 2000); toast(what === "key" ? "Room key copied" : "Invite copied", "good"); }
    else toast("Copy failed - select it and press Ctrl+C", "bad");
  });
  const rename = () => { const n = name.trim(); if (n && n !== r.room) go(call("rename", { id: r.id, name: n }), "Room renamed").then(() => setEditing(false)); else setEditing(false); };
  return (
    <motion.div layout initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} className="rounded-[18px] bg-paper-2/60 border border-line p-4">
      <div className="flex items-center gap-2">
        {editing ? (
          <input autoFocus aria-label="New room name" value={name} maxLength={60} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") rename(); if (e.key === "Escape") setEditing(false); }} className={input} />
        ) : <div className="font-display text-xl flex-1 truncate">{r.room}</div>}
        {editing ? <Button size="sm" tone="primary" busy={busy} onClick={rename}>Save</Button>
          : <Button size="sm" tone="ghost" icon={<Pencil className="size-4" />} aria-label="Rename room" onClick={() => { setName(r.room); setEditing(true); }} />}
        {r.muted ? <Pill tone="warn">Paused</Pill> : <Pill tone="good" dot live>Live</Pill>}
      </div>
      <div className="mt-3 flex items-center gap-2 flex-wrap">
        <Segmented size="sm" label="Room type" value={r.type} onChange={(t) => go(call("set_type", { id: r.id, type: t }), t === "internet" ? "Shared over Tailscale" : "This network only")}
          options={[{ value: "lan", label: "This network" }, { value: "internet", label: "Internet (Tailscale)" }]} />
      </div>
      <div className="mt-3 text-sm text-ink-2">Room key</div>
      <div className="mt-1 flex items-center gap-2">
        <code className="flex-1 min-w-0 truncate rounded-pill bg-paper-2 px-4 h-10 grid items-center font-mono text-xl tracking-[0.35em] select-all">{r.key}</code>
        <Button size="sm" icon={copied === "key" ? <Check className="size-4" /> : <Copy className="size-4" />} aria-label="Copy room key" onClick={() => copy(r.key, "key")}>{copied === "key" ? "Copied" : "Copy"}</Button>
      </div>
      {r.type === "internet" && (r.invite ? (
        <>
          <div className="mt-3 text-sm text-ink-2 flex items-center gap-1.5"><Globe className="size-4" />Invite for friends on your tailnet</div>
          <div className="mt-1 flex items-center gap-2">
            <code className="flex-1 min-w-0 truncate rounded-pill bg-paper-2 px-4 h-10 grid items-center font-mono text-sm select-all">{r.invite}</code>
            <Button size="sm" icon={copied === "invite" ? <Check className="size-4" /> : <Copy className="size-4" />} aria-label="Copy invite" onClick={() => copy(r.invite!, "invite")}>{copied === "invite" ? "Copied" : "Copy"}</Button>
          </div>
        </>
      ) : <TailscaleHelp ts={ts} onCheck={onCheckTs} />)}
      <div className="mt-3 text-sm text-ink-3 flex items-center gap-1.5"><Users className="size-4" />{r.listeners.length ? `${r.listeners.length} listening` : "Nobody listening yet"}</div>
      {r.listeners.length > 0 && (
        <div className="mt-2 grid gap-1.5">
          {r.listeners.map((l) => (
            <div key={l.id} className="flex items-center gap-2 rounded-pill bg-paper-2 pl-4 pr-1 h-9 text-sm">
              <span className="flex-1 truncate">{l.name || l.address}</span><span className="text-xs text-ink-3">{l.address}</span>
              <Button size="sm" tone="ghost" icon={<UserX className="size-4" />} aria-label={`Kick ${l.name}`} onClick={() => go(call("kick", { id: r.id, listener: l.id }), `Removed ${l.name || "listener"}`)}>Kick</Button>
            </div>
          ))}
        </div>
      )}
      <div className="mt-4 flex gap-2 flex-wrap">
        <Button size="sm" icon={r.muted ? <Volume2 className="size-4" /> : <VolumeX className="size-4" />} onClick={() => go(call("mute", { id: r.id, muted: !r.muted }), r.muted ? "Room resumed" : "Room paused - sending silence")}>{r.muted ? "Resume" : "Pause"}</Button>
        <Button size="sm" tone="danger" icon={<X className="size-4" />} busy={busy} onClick={() => go(call("close", { id: r.id }), "Room closed")}>Close room</Button>
      </div>
    </motion.div>
  );
}

function Rooms() {
  const [s, setS] = useState<State | null>(null);
  const [name, setName] = useState(() => { try { return localStorage.getItem("rooms.lastName") ?? ""; } catch { return ""; } });
  const [type, setType] = useState<RoomType>("lan");
  const [busy, setBusy] = useState(false);
  const [joinKey, setJoinKey] = useState<Record<string, string>>({});
  const [invite, setInvite] = useState("");
  const [device, setDevice] = useState("");
  const [sounds, setSounds] = useState<string[]>([]);
  const [ts, setTs] = useState<Tailscale | null>(null);
  const errShown = useRef(false);
  const refresh = () => call<State>("state").then((x) => { errShown.current = false; setS(x); if (!device && x.outputs[0]) setDevice(x.outputs.find((o) => !/cable/i.test(o)) ?? x.outputs[0]); }).catch((e) => { if (!errShown.current) { errShown.current = true; toast(`Could not load rooms: ${String(e)}`, "bad"); } });
  const checkTs = () => call<Tailscale>("tailscale").then(setTs).catch(() => setTs({ installed: false, running: false, ip: null }));
  const trimmed = name.trim();
  const go = async (p: Promise<unknown>, ok?: string) => {
    setBusy(true);
    try { await p; if (ok) toast(ok, "good"); await refresh(); } catch (e) { toast(String(e), "bad"); }
    setBusy(false);
  };
  const full = !!s && s.rooms.length >= s.max_rooms;
  const tsReady = !!ts?.running;
  const openRoom = () => {
    if (!trimmed || busy || full || (type === "internet" && !tsReady)) return;
    try { localStorage.setItem("rooms.lastName", trimmed); } catch { /* ignore */ }
    go(call("host", { name: trimmed, type }), "Room open").then(() => setName(""));
  };
  const joinInvite = () => { const t = invite.trim(); if (t && !busy) go(call("join_invite", { invite: t, device }), "Joined the room").then(() => setInvite("")); };
  useEffect(() => {
    refresh(); checkTs();
    call<{ sounds: string[] }>("sounds").then((x) => setSounds(x.sounds)).catch((e) => toast(`Could not load sounds: ${String(e)}`, "bad"));
    const i = setInterval(refresh, 1500);
    return () => clearInterval(i);
  }, []);
  const loadSounds = () => call<{ sounds: string[] }>("sounds").then((x) => setSounds(x.sounds)).catch((e) => toast(`Could not load sounds: ${String(e)}`, "bad"));
  if (!s) return null;
  const hosting = s.rooms.length > 0;
  return (
    <div>
      <Onboarding id="rooms" title="Rooms" bullets={["A room shares what this PC is playing, live, with other PCs on your network - or over the internet with Tailscale.", "Host up to 5 rooms and give friends each room's key, or join one with a key or invite you were given.", "On the same network nothing else is needed; allow Windows Firewall if it asks."]} />
      <PageHead title="Network Rooms" sub="Share what this PC is playing with other PCs on your network or over Tailscale, or listen to theirs." />
      {!hosting && !s.joined && <Card className="p-5 mb-5 text-sm text-ink-2"><b className="text-ink">What is a room?</b> A room streams this PC's sound live to other PCs. Host one and share its key, or join a nearby room with its key. Internet rooms work through Tailscale, a free private network you and your friends join. The first time you host, Windows Firewall may ask for permission - allow it on private networks, or other PCs will not see or reach the room.</Card>}
      <div className="grid gap-5 lg:grid-cols-2 items-start">
        <Card className="p-6">
          <div className="flex items-center gap-2 mb-4"><Radio className="size-5 text-accent" /><h2 className="text-xl flex-1">Host rooms</h2>
            {hosting && <Pill tone="good" dot live>{s.rooms.length} / {s.max_rooms} live</Pill>}
            {s.rooms.length > 1 && <Button size="sm" tone="danger" busy={busy} onClick={() => go(call("close_all"), "All rooms closed")}>Close all</Button>}</div>
          <div className="grid gap-3">
            {s.rooms.map((r) => <RoomCard key={r.id} r={r} busy={busy} go={go} ts={ts} onCheckTs={checkTs} />)}
          </div>
          {full ? <div className="text-sm text-ink-3 mt-3">You are hosting the maximum of {s.max_rooms} rooms. Close one to open another.</div> : (
            <div className={hosting ? "mt-5 pt-4 border-t border-line" : ""}>
              {hosting && <div className="text-sm text-ink-2 mb-2 flex items-center gap-1.5"><Plus className="size-4" />Open another room</div>}
              <input aria-label="Room name" value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") openRoom(); }} placeholder="Room name, e.g. Living room"
                className="h-11 w-full rounded-pill bg-paper-2 px-4 outline-none focus-visible:ring-2 ring-focus" />
              <div className="mt-3"><Segmented label="Room type" value={type} onChange={(t) => { setType(t); if (t === "internet") checkTs(); }}
                options={[{ value: "lan", label: "This network" }, { value: "internet", label: "Internet (via Tailscale)" }]} /></div>
              {type === "internet" && (tsReady ? <div className="text-sm text-ink-3 mt-2">Friends on your tailnet join with an invite (key@{ts?.ip}:port) shown on the room.</div> : <TailscaleHelp ts={ts} onCheck={checkTs} />)}
              <Button className="mt-4" tone="primary" busy={busy} disabled={!trimmed || (type === "internet" && !tsReady)} onClick={openRoom}>Open room</Button>
            </div>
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
              {hosting && <div className="text-xs text-ink-3 mt-2">Joining a room closes the rooms you are hosting.</div>}
              <div className="text-sm text-ink-2 mt-4 mb-1">Join with invite</div>
              <div className="flex gap-2">
                <input aria-label="Invite" value={invite} onChange={(e) => setInvite(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") joinInvite(); }} placeholder="KEY@100.x.y.z:port" maxLength={120}
                  className="h-9 flex-1 min-w-0 rounded-pill bg-paper-2 px-3 text-sm font-mono outline-none focus-visible:ring-2 ring-focus" />
                <Button size="sm" tone="primary" busy={busy} disabled={!invite.trim()} onClick={joinInvite}>Join</Button>
              </div>
              <div className="text-sm text-ink-2 mt-4 mb-1">Nearby rooms</div>
              <div className="grid gap-2">
                {s.found.length === 0 && <Empty icon={<Radio />} title="No rooms nearby">Rooms hosted on this network show up here.</Empty>}
                {s.found.map((f) => (
                  <motion.div key={f.address} initial={{ opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} className="rounded-[16px] bg-paper-2 p-3">
                    <div className="flex items-center gap-2"><span className="font-medium flex-1 truncate">{f.room}</span><span className="text-xs text-ink-3">{f.listeners} listening</span></div>
                    <div className="flex gap-2 mt-2">
                      <input aria-label={`Room key for ${f.room}`} onKeyDown={(e) => { const k = joinKey[f.address]; if (e.key === "Enter" && k && !busy) go(call("join", { address: f.address, key: k, device }), `Joined ${f.room}`); }} value={joinKey[f.address] ?? ""} onChange={(e) => setJoinKey((k) => ({ ...k, [f.address]: e.target.value }))} placeholder="6-letter key" maxLength={60}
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
            <div><h2 className="text-xl">Soundboard</h2><p className="text-sm text-ink-3">Drop .wav files in the folder; tap one to play it into all your open rooms.</p></div>
            <Button size="sm" tone="ghost" icon={<FolderOpen className="size-4" />} onClick={() => call("open_folder").then(() => setTimeout(() => call<{ sounds: string[] }>("sounds").then((x) => setSounds(x.sounds)), 4000))}>Open folder</Button>
          </div>
          {sounds.length === 0 ? <div className="text-sm text-ink-3 flex flex-wrap items-center gap-3"><span>No sounds yet. Put .wav files in the sounds folder (Open folder), then refresh. Sounds play into your rooms, so open one first.</span><Button size="sm" icon={<RefreshCw className="size-4" />} onClick={loadSounds}>Refresh</Button></div> : (
            <div className="grid gap-2 grid-cols-[repeat(auto-fill,minmax(150px,1fr))]">
              {sounds.map((f) => (
                <motion.button key={f} whileTap={{ scale: 0.94 }} disabled={!hosting}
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
