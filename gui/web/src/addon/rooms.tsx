import { useEffect, useRef, useState, type ReactNode } from "react";
import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import {
  Check, CircleAlert, Copy, ExternalLink, FolderOpen, Globe, Headphones, HelpCircle, Home, Link2, Loader2,
  LogIn, Pause, Pencil, Play, Plus, Radio, RefreshCw, UserX, Users, Wifi, X,
} from "lucide-react";
import { call, confirm, copyText, toast } from "./bridge";
import { mount } from "./shell";
import { Onboarding } from "./Onboarding";
import { Button, Card, Empty, Pill, Segmented, Select, cx } from "../ui/kit";

type RoomType = "lan" | "internet";
type Listener = { id: number; name: string; address: string; secs: number };
type Hosted = { id: number; room: string; key: string; port: number; type: RoomType; invite: string | null; reachable?: string | null; muted: boolean; listeners: Listener[] };
type Closed = { id: number; room: string; key: string; type: RoomType; error: string };
type State = {
  rooms: Hosted[];
  max_rooms: number;
  joined: { room: string; state: string; buffered_ms: number } | null;
  found: { room: string; address: string; listeners: number }[];
  closed?: Closed[];
  recent?: { room: string; address: string }[];
  firewall?: "ok" | "missing" | "blocked";
  network_public?: boolean;
  firewall_fixing?: boolean;
  firewall_error?: string | null;
  outputs: string[];
};
type Stage = "idle" | "downloading" | "installing" | "starting" | "waiting_login" | "ready" | "error";
type Conn = { stage: Stage; error: string | null; installed: boolean; running: boolean; needs_login: boolean; needs_firewall?: boolean; ip: string | null; working: boolean; has_login_page: boolean };

const ADMIN_URL = "https://login.tailscale.com/admin/machines";
const field = "h-11 w-full min-w-0 rounded-pill bg-paper-2 px-4 outline-none focus-visible:ring-2 ring-focus placeholder:text-ink-3";
const TYPE_LABEL: Record<RoomType, string> = { lan: "This network", internet: "Internet" };
const err = (e: unknown) => toast(String(e), "bad");
const NO_CONN: Conn = { stage: "idle", error: null, installed: false, running: false, needs_login: false, ip: null, working: false, has_login_page: false };

function useConnector() {
  const [c, setC] = useState<Conn | null>(null);
  const check = () => call<Conn>("connector_status").then(setC).catch(() => setC((p) => p ?? NO_CONN));
  const working = !!c?.working;
  useEffect(() => {
    check();
    const i = setInterval(check, working ? 1500 : 10000);
    return () => clearInterval(i);
  }, [working]);
  const setup = () => call("connector_setup").then(check).catch(err);
  return { c, check, setup, ready: !!c?.running };
}
type ConnApi = ReturnType<typeof useConnector>;

// ---------- internet setup flow ----------

const STEPS: { stage: Stage; label: string }[] = [
  { stage: "downloading", label: "Download" },
  { stage: "installing", label: "Install" },
  { stage: "starting", label: "Connect" },
  { stage: "waiting_login", label: "Sign in" },
  { stage: "ready", label: "Ready" },
];
const STAGE_TEXT: Record<Stage, string> = {
  idle: "",
  downloading: "Downloading the internet connector…",
  installing: "Installing — choose Yes if Windows asks for permission…",
  starting: "Connecting to the internet…",
  waiting_login: "Finish signing in in your browser",
  ready: "Internet access is ready",
  error: "Setup stopped",
};

function Stepper({ stage, installed }: { stage: Stage; installed: boolean }) {
  const idx = STEPS.findIndex((s) => s.stage === stage);
  const startAt = installed ? 2 : 0;
  return (
    <ol className="flex items-center gap-1.5" aria-label="Setup progress">
      {STEPS.map((s, i) => {
        const done = idx > i || stage === "ready" || (i < startAt && idx >= startAt);
        const now = idx === i && stage !== "ready";
        return (
          <li key={s.stage} className="flex items-center gap-1.5 flex-1 min-w-0" aria-current={now ? "step" : undefined}>
            <span className={cx("grid place-items-center size-6 shrink-0 rounded-full text-[11px] font-semibold transition-colors",
              done ? "bg-good text-white" : now ? "bg-accent text-accent-ink" : "bg-paper-2 text-ink-3")}>
              {done ? <Check className="size-3.5" /> : now ? <Loader2 className="size-3.5 animate-spin" /> : i + 1}
            </span>
            <span className={cx("text-xs truncate hidden sm:inline", now ? "text-ink font-medium" : "text-ink-3")}>{s.label}</span>
            {i < STEPS.length - 1 && <span className={cx("h-px flex-1 min-w-2", done ? "bg-good" : "bg-rule")} />}
          </li>
        );
      })}
    </ol>
  );
}

function ConnectorSetup({ conn, compact }: { conn: ConnApi; compact?: boolean }) {
  const c = conn.c ?? NO_CONN;
  if (c.running) return (
    <div className="flex items-center gap-2 rounded-[14px] bg-good-soft text-good px-4 py-3 text-sm">
      <Check className="size-4 shrink-0" /><span>Internet access is ready{c.ip ? ` — this PC is ${c.ip}` : ""}.</span>
    </div>
  );
  const active = c.working || c.stage === "waiting_login";
  return (
    <div className="rounded-[16px] border border-rule/70 bg-paper-2/50 p-4 grid gap-3">
      {!active && c.stage !== "error" && (
        <div className="text-sm text-ink-2">
          {c.needs_firewall
            ? "Almost ready: Windows Firewall still blocks friends from reaching your rooms. Allow it once (Windows will ask for permission)."
            : c.installed
            ? "Internet access is installed but not signed in. Sign in once and you are ready."
            : compact ? "Internet rooms need a one-time setup on this PC." : "Internet rooms need a free, one-time setup on this PC: it downloads a small connector, asks Windows for permission, and opens a sign-in page."}
        </div>
      )}
      {(active || c.stage === "error") && <Stepper stage={c.stage === "error" ? "idle" : c.stage} installed={c.installed} />}
      {active && (
        <div className="flex items-center gap-2 text-sm" role="status" aria-live="polite">
          {c.stage === "waiting_login" ? <LogIn className="size-4 text-accent" /> : <Loader2 className="size-4 animate-spin text-accent" />}
          <span className={c.stage === "waiting_login" ? "font-medium" : "text-ink-2"}>{STAGE_TEXT[c.stage]}</span>
        </div>
      )}
      {c.stage === "error" && (
        <div className="flex items-start gap-2 text-sm text-bad" role="alert"><CircleAlert className="size-4 mt-0.5 shrink-0" /><span>{c.error ?? "Setup stopped."}</span></div>
      )}
      <div className="flex flex-wrap gap-2">
        {!active && (
          <Button size="sm" tone="primary" icon={<Globe className="size-4" />} onClick={conn.setup}>
            {c.stage === "error" ? "Try again" : c.needs_firewall ? "Allow friends to connect" : c.installed ? "Sign in to finish setup" : "Set up internet rooms"}
          </Button>
        )}
        {c.stage === "waiting_login" && (
          <Button size="sm" tone="primary" icon={<ExternalLink className="size-4" />} onClick={() => call("connector_open_login").catch(err)}>Open sign-in page again</Button>
        )}
        <Button size="sm" tone="ghost" icon={<RefreshCw className="size-4" />} onClick={conn.check}>Check again</Button>
      </div>
    </div>
  );
}

function FriendsHelp() {
  const [open, setOpen] = useState(false);
  return (
    <div className="text-sm">
      <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className="inline-flex items-center gap-1.5 text-ink-2 hover:text-ink rounded-pill px-1 focus-visible:ring-2 ring-focus outline-none">
        <HelpCircle className="size-4" />How friends join
      </button>
      <AnimatePresence initial={false}>
        {open && (
          <motion.div initial={{ height: 0, opacity: 0 }} animate={{ height: "auto", opacity: 1 }} exit={{ height: 0, opacity: 0 }} className="overflow-hidden">
            <ol className="list-decimal ml-5 mt-2 space-y-1 text-ink-2">
              <li>Your friend installs Audio Chill and the Network Rooms add-on.</li>
              <li>They open Rooms → Internet → Set up internet rooms, and sign in.</li>
              <li><b className="text-ink">Important:</b> on the host PC, share it with each friend: open the account page, find this PC, choose <b className="text-ink">Share…</b> and send the link. Your friend opens the link and accepts. Without this step their PC cannot reach yours.</li>
              <li>Send them the room's invite; they paste it into “Join with invite”.</li>
            </ol>
            <Button className="mt-3" size="sm" icon={<ExternalLink className="size-4" />} onClick={() => call("open_url", { url: ADMIN_URL }).catch(err)}>Open account page</Button>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}

// ---------- room card ----------

function initials(n: string) { return (n.trim().split(/[\s\-_.]+/).map((w) => w[0]).join("").slice(0, 2) || "?").toUpperCase(); }
function since(secs: number) { return secs < 60 ? "just now" : secs < 3600 ? `${Math.floor(secs / 60)} min` : `${Math.floor(secs / 3600)} h ${Math.floor((secs % 3600) / 60)} min`; }

function CopyButton({ text, what, label }: { text: string; what: string; label?: string }) {
  const [ok, setOk] = useState(false);
  return (
    <Button size="sm" tone="soft" aria-label={`Copy ${what}`} icon={ok ? <Check className="size-4" /> : <Copy className="size-4" />}
      onClick={() => copyText(text).then((done) => {
        if (done) { setOk(true); setTimeout(() => setOk(false), 1800); toast(`${what[0].toUpperCase()}${what.slice(1)} copied`, "good"); }
        else toast("Copy failed — select it and press Ctrl+C", "bad");
      })}>{label ?? (ok ? "Copied" : "Copy")}</Button>
  );
}

function RoomCard({ r, go, conn }: { r: Hosted; go: (p: Promise<unknown>, ok?: string) => Promise<boolean>; conn: ConnApi }) {
  const reduce = useReducedMotion();
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState(r.room);
  const [saving, setSaving] = useState(false);
  const rename = async () => {
    const n = name.trim();
    if (!n || n === r.room) { setEditing(false); return; }
    setSaving(true);
    if (await go(call("rename", { id: r.id, name: n }), "Room renamed")) setEditing(false);
    setSaving(false);
  };
  const close = async () => {
    if (r.listeners.length && !(await confirm({ title: `Close “${r.room}”?`, body: `${r.listeners.length} listening will be disconnected.`, ok: "Close room", danger: true }))) return;
    go(call("close", { id: r.id }), "Room closed");
  };
  const live = !r.muted;
  return (
    <motion.article layout={!reduce} initial={reduce ? false : { opacity: 0, y: 8, scale: 0.98 }} animate={{ opacity: 1, y: 0, scale: 1 }} exit={reduce ? undefined : { opacity: 0, scale: 0.97 }}
      className="rounded-card bg-card border border-rule/60 shadow-card p-5 flex flex-col gap-4 min-w-0" aria-label={`Room ${r.room}`}>
      <header className="flex items-start gap-2 min-w-0">
        <div className={cx("grid place-items-center size-10 shrink-0 rounded-[12px]", r.type === "internet" ? "bg-accent-soft text-accent" : "bg-paper-2 text-ink-2")}>
          {r.type === "internet" ? <Globe className="size-5" /> : <Home className="size-5" />}
        </div>
        <div className="flex-1 min-w-0">
          {editing ? (
            <div className="flex gap-1.5">
              <input autoFocus aria-label="Room name" value={name} maxLength={60} onChange={(e) => setName(e.target.value)}
                onKeyDown={(e) => { if (e.key === "Enter") rename(); if (e.key === "Escape") setEditing(false); }} className="h-9 w-full min-w-0 rounded-pill bg-paper-2 px-3 outline-none focus-visible:ring-2 ring-focus" />
              <Button size="sm" tone="primary" busy={saving} aria-label="Save name" icon={<Check className="size-4" />} onClick={rename} />
              <Button size="sm" tone="ghost" aria-label="Cancel rename" icon={<X className="size-4" />} onClick={() => setEditing(false)} />
            </div>
          ) : (
            <button type="button" onClick={() => { setName(r.room); setEditing(true); }} className="group flex items-center gap-1.5 max-w-full text-left rounded-[8px] outline-none focus-visible:ring-2 ring-focus" aria-label={`Rename ${r.room}`}>
              <span className="font-display text-lg truncate">{r.room}</span>
              <Pencil className="size-3.5 text-ink-3 opacity-0 group-hover:opacity-100 group-focus-visible:opacity-100 shrink-0" />
            </button>
          )}
          <div className="mt-1 flex items-center gap-1.5 flex-wrap">
            <Pill tone={r.type === "internet" ? "accent" : "neutral"}>{TYPE_LABEL[r.type]}</Pill>
            {live ? <Pill tone="good" dot live>Live</Pill> : <Pill tone="warn">Paused</Pill>}
          </div>
        </div>
      </header>

      <div className="rounded-[16px] bg-paper-2 px-4 py-3 flex items-center gap-3 min-w-0">
        <div className="flex-1 min-w-0">
          <div className="text-[11px] uppercase tracking-wider text-ink-3">Room key</div>
          <div className="font-mono text-2xl sm:text-[28px] leading-tight tracking-[0.3em] select-all truncate">{r.key}</div>
        </div>
        <CopyButton text={r.key} what="room key" />
      </div>

      {r.type === "internet" && (r.invite ? (
        <div className="min-w-0">
          <div className="text-xs text-ink-3 mb-1 flex items-center gap-1"><Link2 className="size-3.5" />Invite for internet friends</div>
          <div className="flex items-center gap-2 min-w-0">
            <code className="flex-1 min-w-0 truncate rounded-pill bg-paper-2 px-3 h-9 grid items-center font-mono text-sm select-all">{r.invite}</code>
            <CopyButton text={r.invite} what="invite" />
          </div>
          {r.reachable && <div className="text-xs text-ink-3 mt-1">Reachable at <span className="font-mono">{r.reachable}</span></div>}
        </div>
      ) : <ConnectorSetup conn={conn} compact />)}

      <div className="min-w-0">
        <div className="flex items-center gap-2 text-sm text-ink-2 mb-2">
          <Users className="size-4" />
          <span className="flex-1">{r.listeners.length ? `${r.listeners.length} listening` : "Waiting for listeners"}</span>
          {r.listeners.length > 0 && (
            <div className="flex -space-x-2" aria-hidden>
              {r.listeners.slice(0, 4).map((l) => <span key={l.id} className="grid place-items-center size-7 rounded-full bg-accent-soft text-accent text-[11px] font-semibold ring-2 ring-card">{initials(l.name || l.address)}</span>)}
              {r.listeners.length > 4 && <span className="grid place-items-center size-7 rounded-full bg-paper-2 text-ink-2 text-[11px] ring-2 ring-card">+{r.listeners.length - 4}</span>}
            </div>
          )}
        </div>
        {r.listeners.length > 0 && (
          <ul className="grid gap-1">
            <AnimatePresence initial={false}>
              {r.listeners.map((l) => (
                <motion.li key={l.id} initial={reduce ? false : { opacity: 0, x: -6 }} animate={{ opacity: 1, x: 0 }} exit={reduce ? undefined : { opacity: 0, x: 6 }}
                  className="flex items-center gap-2 rounded-[12px] hover:bg-paper-2 pl-2 pr-1 h-10 text-sm min-w-0">
                  <span className="grid place-items-center size-7 shrink-0 rounded-full bg-accent-soft text-accent text-[11px] font-semibold">{initials(l.name || l.address)}</span>
                  <span className="flex-1 min-w-0 truncate">{l.name || l.address}<span className="text-ink-3 text-xs ml-2">{since(l.secs)}</span></span>
                  <Button size="sm" tone="ghost" icon={<UserX className="size-4" />} aria-label={`Remove ${l.name || l.address}`} onClick={() => go(call("kick", { id: r.id, listener: l.id }), `Removed ${l.name || "listener"}`)} />
                </motion.li>
              ))}
            </AnimatePresence>
          </ul>
        )}
      </div>

      <footer className="mt-auto pt-3 border-t border-rule/60 flex items-center gap-2 flex-wrap">
        <Segmented size="sm" label="Room type" value={r.type}
          onChange={(t) => go(call("set_type", { id: r.id, type: t }), t === "internet" ? "Room shared over the internet" : "This network only")}
          options={[{ value: "lan", label: "This network" }, { value: "internet", label: "Internet" }]} />
        <span className="flex-1" />
        <Button size="sm" icon={live ? <Pause className="size-4" /> : <Play className="size-4" />} onClick={() => go(call("mute", { id: r.id, muted: live }), live ? "Room paused — sending silence" : "Room resumed")}>{live ? "Pause" : "Resume"}</Button>
        <Button size="sm" tone="danger" icon={<X className="size-4" />} aria-label={`Close ${r.room}`} onClick={close}>Close</Button>
      </footer>
    </motion.article>
  );
}

// ---------- panels ----------

function Section({ icon, title, sub, right, children, className }: { icon: ReactNode; title: string; sub?: ReactNode; right?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <Card className={cx("p-5 sm:p-6 min-w-0", className)}>
      <div className="flex items-start gap-3 mb-4">
        <div className="grid place-items-center size-9 shrink-0 rounded-[12px] bg-paper-2 text-accent">{icon}</div>
        <div className="flex-1 min-w-0"><h2 className="text-lg leading-tight">{title}</h2>{sub && <p className="text-sm text-ink-3 mt-0.5">{sub}</p>}</div>
        {right}
      </div>
      {children}
    </Card>
  );
}

function Stat({ label, value, tone }: { label: string; value: ReactNode; tone?: "good" | "warn" }) {
  return (
    <div className="rounded-[16px] bg-card/70 border border-rule/50 px-4 py-3 min-w-0">
      <div className="text-[11px] uppercase tracking-wider text-ink-3">{label}</div>
      <div className={cx("text-xl font-display mt-0.5 truncate", tone === "good" && "text-good", tone === "warn" && "text-ink-2")}>{value}</div>
    </div>
  );
}

function Rooms() {
  const reduce = useReducedMotion();
  const [s, setS] = useState<State | null>(null);
  const [name, setName] = useState(() => { try { return localStorage.getItem("rooms.lastName") ?? ""; } catch { return ""; } });
  const [type, setType] = useState<RoomType>("lan");
  const [busy, setBusy] = useState(false);
  const [joinKey, setJoinKey] = useState<Record<string, string>>({});
  const [invite, setInvite] = useState("");
  const [pcAddr, setPcAddr] = useState("");
  const [pcKey, setPcKey] = useState("");
  const [inviteNeedsSetup, setInviteNeedsSetup] = useState(false);
  const [device, setDevice] = useState("");
  const [sounds, setSounds] = useState<string[]>([]);
  const conn = useConnector();
  const errShown = useRef(false);
  const openRef = useRef<HTMLInputElement>(null);

  const refresh = () => call<State>("state").then((x) => {
    errShown.current = false; setS(x);
    setDevice((d) => d || (x.outputs.find((o) => !/cable/i.test(o)) ?? x.outputs[0] ?? ""));
  }).catch((e) => { if (!errShown.current) { errShown.current = true; toast(`Could not load rooms: ${String(e)}`, "bad"); } });
  const loadSounds = () => call<{ sounds: string[] }>("sounds").then((x) => setSounds(x.sounds)).catch((e) => toast(`Could not load sounds: ${String(e)}`, "bad"));
  const go = async (p: Promise<unknown>, ok?: string) => {
    setBusy(true);
    let good = true;
    try { await p; if (ok) toast(ok, "good"); await refresh(); } catch (e) { good = false; err(e); }
    setBusy(false);
    return good;
  };
  useEffect(() => {
    refresh(); loadSounds();
    const i = setInterval(refresh, 1500);
    return () => clearInterval(i);
  }, []);
  useEffect(() => { if (conn.ready) setInviteNeedsSetup(false); }, [conn.ready]);

  if (!s) return <div className="grid place-items-center h-64 text-ink-3"><Loader2 className="size-6 animate-spin" /></div>;

  const trimmed = name.trim();
  const full = s.rooms.length >= s.max_rooms;
  const hosting = s.rooms.length > 0;
  const listeners = s.rooms.reduce((n, r) => n + r.listeners.length, 0);
  const canOpen = !!trimmed && !busy && !full && (type === "lan" || conn.ready);
  const openRoom = () => {
    if (!canOpen) return;
    try { localStorage.setItem("rooms.lastName", trimmed); } catch { /* ignore */ }
    go(call("host", { name: trimmed, type }), "Room open").then((ok) => { if (ok) setName(""); });
  };
  const joinInvite = () => {
    const t = invite.trim();
    if (!t || busy) return;
    const host = t.split("@")[1] ?? "";
    // 100.64.0.0/10 addresses need internet access set up on this PC first.
    const m = /^100\.(\d+)\./.exec(host);
    if (m && (Number(m[1]) & 0xc0) === 64 && !conn.ready) { setInviteNeedsSetup(true); return; }
    go(call("join_invite", { invite: t, device }), "Joined the room").then((ok) => { if (ok) setInvite(""); });
  };
  const joinPc = () => {
    const a = pcAddr.trim(), k = pcKey.trim();
    if (!a || !k || busy) return;
    go(call("join_invite", { invite: `${k}@${a}`, device }), "Joined the room").then((ok) => { if (ok) { setPcAddr(""); setPcKey(""); } });
  };
  const nearby = [...s.found.map((f) => ({ ...f, recent: false })), ...(s.recent ?? []).map((r) => ({ room: r.room, address: r.address, listeners: -1, recent: true }))];
  const joinFound = (address: string, room: string) => { const k = joinKey[address]; if (k && !busy) go(call("join", { address, key: k, device }), `Joined ${room}`); };
  const closeAll = async () => {
    if (await confirm({ title: "Close all rooms?", body: listeners ? `${listeners} listening will be disconnected.` : undefined, ok: "Close all", danger: true })) go(call("close_all"), "All rooms closed");
  };

  return (
    <div className="grid gap-5 min-w-0">
      <Onboarding id="rooms" title="Rooms" bullets={[
        "A room shares what this PC is playing, live, with other PCs on your network — or over the internet.",
        "Host up to 5 rooms and give friends each room's key, or join one with a key or invite you were given.",
        "On the same network nothing else is needed; allow Windows Firewall if it asks.",
      ]} />

      {/* hero */}
      <motion.section initial={reduce ? false : { opacity: 0, y: 8 }} animate={{ opacity: 1, y: 0 }}
        className="relative overflow-hidden rounded-card border border-rule/60 bg-gradient-to-br from-accent-soft via-card to-paper-2 p-5 sm:p-7 shadow-card">
        <div className="flex flex-wrap items-start gap-4">
          <div className="flex-1 min-w-[240px]">
            <div className="flex items-center gap-2 text-accent text-sm font-medium"><Radio className="size-4" />Network Rooms</div>
            <h1 className="font-display text-3xl sm:text-4xl leading-tight mt-1">Share your sound, live.</h1>
            <p className="text-ink-2 mt-2 max-w-xl text-sm sm:text-base">Stream what this PC is playing to friends on this network or over the internet — or tune in to theirs.</p>
          </div>
          <div className="flex flex-wrap gap-2">
            <Button tone="primary" icon={<Plus className="size-4" />} disabled={full} onClick={() => { openRef.current?.focus(); openRef.current?.scrollIntoView({ behavior: reduce ? "auto" : "smooth", block: "center" }); }}>Open a room</Button>
            {s.rooms.length > 1 && <Button tone="danger" icon={<X className="size-4" />} busy={busy} onClick={closeAll}>Close all</Button>}
          </div>
        </div>
        <div className="mt-5 grid gap-3 grid-cols-2 md:grid-cols-4">
          <Stat label="Rooms open" value={`${s.rooms.length} / ${s.max_rooms}`} tone={hosting ? "good" : undefined} />
          <Stat label="Listening" value={listeners} />
          <Stat label="Internet" value={conn.ready ? "Ready" : conn.c?.working ? "Setting up…" : "Not set up"} tone={conn.ready ? "good" : "warn"} />
          <Stat label="Listening to" value={s.joined ? s.joined.room : "—"} />
        </div>
      </motion.section>

      {/* firewall / network profile */}
      {hosting && (s.firewall === "missing" || s.firewall === "blocked" || s.network_public) && (
        <section aria-label="Network access" role="status" className="grid gap-2 rounded-card border border-rule/60 bg-paper-2 px-4 py-3 min-w-0">
          {(s.firewall === "missing" || s.firewall === "blocked") && (
            <div className="flex flex-wrap items-center gap-3">
              <CircleAlert className="size-5 text-warn shrink-0" />
              <div className="flex-1 min-w-[200px] text-sm">
                <div className="font-medium">Other PCs can't reach your rooms yet — Allow in Windows Firewall</div>
                <div className="text-xs text-ink-3">{s.firewall === "blocked" ? "Windows Firewall is blocking Rooms (the permission prompt was probably cancelled)." : "Windows asks for permission once."}{s.firewall_error ? ` ${s.firewall_error}` : ""}</div>
              </div>
              <Button size="sm" tone="primary" busy={!!s.firewall_fixing} onClick={() => call("fix_firewall").then(refresh).catch(err)}>Allow in Windows Firewall</Button>
            </div>
          )}
          {s.network_public && (
            <div className="flex flex-wrap items-center gap-3">
              <Wifi className="size-5 text-warn shrink-0" />
              <div className="flex-1 min-w-[200px] text-sm font-medium">Your network is set to Public — switch it to Private</div>
              <Button size="sm" icon={<ExternalLink className="size-4" />} onClick={() => call("open_network_settings").catch(err)}>Network settings</Button>
            </div>
          )}
        </section>
      )}

      {/* rooms that could not be reopened */}
      {(s.closed ?? []).length > 0 && (
        <section aria-label="Closed rooms" className="grid gap-2">
          {(s.closed ?? []).map((c) => (
            <div key={c.id} role="status" className="flex flex-wrap items-center gap-3 rounded-card border border-rule/60 bg-paper-2 px-4 py-3 min-w-0">
              <CircleAlert className="size-5 text-warn shrink-0" />
              <div className="flex-1 min-w-[200px]">
                <div className="font-medium truncate">{c.room} <Pill tone="warn">Room closed</Pill></div>
                <div className="text-xs text-ink-3 truncate">Key {c.key} · {TYPE_LABEL[c.type]} · {c.error}</div>
              </div>
              <Button size="sm" tone="primary" icon={<RefreshCw className="size-4" />} busy={busy} disabled={full} onClick={() => go(call("reopen", { id: c.id }), "Room reopened")}>Reopen</Button>
              <Button size="sm" tone="ghost" aria-label={`Dismiss ${c.room}`} icon={<X className="size-4" />} onClick={() => go(call("dismiss", { id: c.id }))} />
            </div>
          ))}
        </section>
      )}

      {/* hosted rooms */}
      {hosting && (
        <section aria-label="Your rooms" className="grid gap-4 grid-cols-[repeat(auto-fill,minmax(min(100%,340px),1fr))]">
          <AnimatePresence initial={false}>
            {s.rooms.map((r) => <RoomCard key={r.id} r={r} go={go} conn={conn} />)}
          </AnimatePresence>
        </section>
      )}

      <div className="grid gap-5 lg:grid-cols-2 items-start min-w-0">
        {/* open a room */}
        <Section icon={<Plus className="size-5" />} title={hosting ? "Open another room" : "Open a room"} sub={full ? `You are hosting the maximum of ${s.max_rooms} rooms.` : "Pick a name and who can join."}>
          {full ? <div className="text-sm text-ink-3">Close a room to open another.</div> : (
            <div className="grid gap-4">
              <label className="grid gap-1.5 text-sm">
                <span className="text-ink-2">Room name</span>
                <input ref={openRef} value={name} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") openRoom(); }} placeholder="e.g. Living room" maxLength={60} className={field} />
              </label>
              <div className="grid gap-1.5 text-sm">
                <span className="text-ink-2">Who can join</span>
                <Segmented label="Room type" value={type} onChange={(t) => { setType(t); if (t === "internet") conn.check(); }}
                  options={[
                    { value: "lan", label: <span className="inline-flex items-center gap-1.5"><Wifi className="size-4" />This network</span> },
                    { value: "internet", label: <span className="inline-flex items-center gap-1.5"><Globe className="size-4" />Internet</span> },
                  ]} />
                <p className="text-xs text-ink-3">{type === "lan" ? "PCs on the same Wi-Fi or network find it nearby and join with the key." : "Friends anywhere join with an invite. Needs a one-time setup on each PC."}</p>
              </div>
              <AnimatePresence initial={false}>
                {type === "internet" && (
                  <motion.div key="inet" initial={reduce ? false : { opacity: 0, height: 0 }} animate={{ opacity: 1, height: "auto" }} exit={reduce ? undefined : { opacity: 0, height: 0 }} className="overflow-hidden grid gap-3">
                    <ConnectorSetup conn={conn} />
                    <FriendsHelp />
                  </motion.div>
                )}
              </AnimatePresence>
              <div><Button tone="primary" icon={<Radio className="size-4" />} busy={busy} disabled={!canOpen} onClick={openRoom}>Open room</Button></div>
            </div>
          )}
        </Section>

        {/* join */}
        <Section icon={<Headphones className="size-5" />} title="Join a room" sub="Listen to a room someone else is hosting." right={s.joined ? <Pill tone="good" dot live>Listening</Pill> : undefined}>
          {s.joined ? (
            <div className="grid gap-3">
              <div className="rounded-[16px] bg-paper-2 p-4">
                <div className="font-display text-xl truncate">{s.joined.room}</div>
                <div className="text-sm text-ink-2 mt-1">{s.joined.state} · {s.joined.buffered_ms} ms buffered</div>
                <div className="text-xs text-ink-3 mt-1">More buffer means more delay but fewer dropouts.</div>
              </div>
              <div><Button tone="danger" icon={<X className="size-4" />} busy={busy} onClick={() => go(call("leave"), "Left the room")}>Leave</Button></div>
            </div>
          ) : (
            <div className="grid gap-4">
              <label className="grid gap-1.5 text-sm"><span className="text-ink-2">Play it on</span>
                <Select className="w-full" label="Output" value={device} onChange={setDevice} options={s.outputs.map((o) => ({ value: o, label: o }))} />
              </label>
              {hosting && <div className="text-xs text-ink-3 -mt-2">Joining a room closes the rooms you are hosting.</div>}
              <div className="grid gap-1.5 text-sm">
                <span className="text-ink-2">Join with invite</span>
                <div className="flex gap-2 min-w-0">
                  <input aria-label="Invite" value={invite} onChange={(e) => { setInvite(e.target.value); setInviteNeedsSetup(false); }} onKeyDown={(e) => { if (e.key === "Enter") joinInvite(); }} placeholder="KEY@100.x.y.z:port or KEY@192.168.1.20" maxLength={120} className={cx(field, "font-mono text-sm")} />
                  <Button tone="primary" busy={busy} disabled={!invite.trim()} onClick={joinInvite}>Join</Button>
                </div>
                {inviteNeedsSetup && <div className="mt-2 grid gap-2"><div className="text-sm text-ink-2">This is an internet room. Set up internet access on this PC first, then press Join again.</div><ConnectorSetup conn={conn} compact /></div>}
              </div>
              <div className="grid gap-1.5 text-sm">
                <span className="text-ink-2">Join by PC address</span>
                <div className="flex gap-2 min-w-0">
                  <input aria-label="Room key" value={pcKey} onChange={(e) => setPcKey(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") joinPc(); }} placeholder="Key" maxLength={60} className={cx(field, "font-mono text-sm uppercase w-28 flex-none")} />
                  <input aria-label="PC address" value={pcAddr} onChange={(e) => setPcAddr(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter") joinPc(); }} placeholder="192.168.1.20" maxLength={80} className={cx(field, "font-mono text-sm")} />
                  <Button tone="primary" busy={busy} disabled={!pcAddr.trim() || !pcKey.trim()} onClick={joinPc}>Join</Button>
                </div>
                <p className="text-xs text-ink-3">If a room doesn't appear nearby, type its key and the host PC's address — e.g. 6-letter key @ 192.168.1.20 (port optional).</p>
              </div>
              <div className="grid gap-2">
                <div className="text-sm text-ink-2 flex items-center gap-1.5"><Wifi className="size-4" />Nearby rooms</div>
                {nearby.length === 0 ? <Empty icon={<Radio />} title="No rooms nearby yet">Rooms hosted on this network appear here automatically.</Empty> : (
                  <ul className="grid gap-2">
                    {nearby.map((f) => (
                      <motion.li key={f.address} initial={reduce ? false : { opacity: 0, y: 6 }} animate={{ opacity: 1, y: 0 }} className="rounded-[16px] bg-paper-2 p-3 min-w-0">
                        <div className="flex items-center gap-2 min-w-0"><span className="font-medium flex-1 truncate">{f.room}</span><span className="text-xs text-ink-3 flex items-center gap-1">{f.recent ? <>Recent · {f.address}<Button size="sm" tone="ghost" aria-label={`Forget ${f.room}`} icon={<X className="size-3.5" />} onClick={() => go(call("forget_recent", { address: f.address }))} /></> : <><Users className="size-3.5" />{f.listeners}</>}</span></div>
                        <div className="flex gap-2 mt-2 min-w-0">
                          <input aria-label={`Room key for ${f.room}`} value={joinKey[f.address] ?? ""} onChange={(e) => setJoinKey((k) => ({ ...k, [f.address]: e.target.value }))}
                            onKeyDown={(e) => { if (e.key === "Enter") joinFound(f.address, f.room); }} placeholder="6-letter key" maxLength={60}
                            className="h-9 flex-1 min-w-0 rounded-pill bg-card px-3 text-sm font-mono tracking-widest uppercase outline-none focus-visible:ring-2 ring-focus placeholder:normal-case placeholder:tracking-normal placeholder:font-sans" />
                          <Button size="sm" tone="primary" busy={busy} disabled={!joinKey[f.address]} onClick={() => joinFound(f.address, f.room)}>Join</Button>
                        </div>
                      </motion.li>
                    ))}
                  </ul>
                )}
              </div>
            </div>
          )}
        </Section>
      </div>

      {/* soundboard */}
      <Section icon={<Play className="size-5" />} title="Soundboard" sub={hosting ? "Tap a sound to play it into all your open rooms." : "Open a room first — sounds play into your rooms."}
        right={<div className="flex gap-1"><Button size="sm" tone="ghost" aria-label="Refresh sounds" icon={<RefreshCw className="size-4" />} onClick={loadSounds} /><Button size="sm" tone="ghost" icon={<FolderOpen className="size-4" />} onClick={() => call("open_folder").then(() => setTimeout(loadSounds, 4000)).catch(err)}>Folder</Button></div>}>
        {sounds.length === 0 ? <Empty icon={<FolderOpen />} title="No sounds yet">Put 16-bit .wav files in the sounds folder, then refresh.</Empty> : (
          <div className="grid gap-2 grid-cols-[repeat(auto-fill,minmax(140px,1fr))]">
            {sounds.map((f) => (
              <motion.button key={f} type="button" whileTap={reduce ? undefined : { scale: 0.95 }} disabled={!hosting}
                onClick={() => call("play", { file: f }).catch(err)}
                className="group rounded-[14px] bg-paper-2 hover:bg-accent-soft p-3 h-16 text-left disabled:opacity-45 disabled:hover:bg-paper-2 flex items-center gap-2.5 outline-none focus-visible:ring-2 ring-focus min-w-0">
                <span className="grid place-items-center size-8 shrink-0 rounded-full bg-card text-accent group-hover:bg-accent group-hover:text-accent-ink transition-colors"><Play className="size-3.5" fill="currentColor" /></span>
                <span className="truncate text-sm">{f.replace(/\.wav$/i, "")}</span>
              </motion.button>
            ))}
          </div>
        )}
      </Section>
    </div>
  );
}
mount(<Rooms />);
