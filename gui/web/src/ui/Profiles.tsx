import { AnimatePresence, motion } from "motion/react";
import { Check, Plus, Trash2, Wand2, X } from "lucide-react";
import { useState } from "react";
import { api, errText, type AudioProfile } from "../lib/api";
import { prettyName } from "../lib/audio";
import { useStore } from "../lib/store";
import { ask } from "./Dialog";
import { Button, Card, Switch, cx, spring } from "./kit";

const ICONS = ["🎧", "🎮", "🎬", "🎵", "💼", "🌙", "🔊", "📞"];

/** One-click setups: source, outputs and equaliser together. */
export function Profiles() {
  const { settings, setSettings, toast } = useStore();
  const [editing, setEditing] = useState<AudioProfile | "new" | null>(null);
  if (!settings) return null;
  const go = async (p: Promise<typeof settings>, ok?: string) => {
    try { setSettings(await p); if (ok) toast(ok, "good"); } catch (e) { toast(errText(e), "bad"); }
  };
  return (
    <Card className="p-6 lg:col-span-2">
      <div className="flex flex-wrap items-center justify-between gap-3 mb-4">
        <div>
          <h2 className="text-xl">Profiles</h2>
          <p className="text-sm text-ink-3">Your whole setup — source, outputs and equaliser — in one click.</p>
        </div>
        <div className="flex items-center gap-3">
          <label className="flex items-center gap-2 text-sm text-ink-2" title="Switch when one of a profile's apps is in front">
            <Wand2 className="size-4" />Switch by app
            <Switch label="Switch profiles by app" on={settings.auto_profiles} onChange={(v) => go(api.profilesAuto(v))} />
          </label>
          <Button size="sm" icon={<Plus className="size-4" />} onClick={() => setEditing("new")}>Save current</Button>
        </div>
      </div>
      {settings.profiles.length === 0 ? (
        <p className="text-sm text-ink-3 py-3">Set up your audio the way you like it, then press <b className="font-medium text-ink-2">Save current</b>. Make one for gaming, one for movies, one for calls.</p>
      ) : (
        <div className="grid gap-3 grid-cols-[repeat(auto-fill,minmax(200px,1fr))]">
          {settings.profiles.map((p) => {
            const on = settings.active_profile === p.name;
            return (
              <motion.div key={p.name} layout whileHover={{ y: -3 }} transition={spring}
                className={cx("relative group rounded-[18px] p-4 border-2 cursor-pointer transition-colors", on ? "border-accent bg-accent-soft" : "border-transparent bg-paper-2 hover:border-rule", "focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus")}
                onClick={() => !on && go(api.profileApply(p.name), `${p.name} is on`)}
                role="button" tabIndex={0} aria-pressed={on} aria-label={`${p.name}${on ? " (active)" : ""}`}
                onKeyDown={(e) => { if (e.target === e.currentTarget && e.key === "Delete") { e.preventDefault(); ask({ title: `Delete "${p.name}"?`, body: "The profile is removed. Your current audio setup is not changed.", ok: "Delete", danger: true }).then((y) => { if (y) void go(api.profileDelete(p.name), `${p.name} deleted`); }); return; }
                  if (e.target === e.currentTarget && (e.key === "Enter" || e.key === " ")) { e.preventDefault(); if (!on) go(api.profileApply(p.name), `${p.name} is on`); } }}>
                <div className="flex items-start gap-3">
                  <span className="text-2xl leading-none">{p.icon || "🎧"}</span>
                  <div className="min-w-0 flex-1">
                    <div className="font-medium truncate flex items-center gap-1.5">{p.name}{on && <Check className="size-4 text-accent" />}</div>
                    <div className="text-xs text-ink-3 truncate">{p.targets.map((t) => prettyName(t).title).join(", ") || "No outputs"}</div>
                    <div className="text-xs text-ink-3 truncate">{p.eq.enabled ? "Equaliser on" : "Equaliser off"}{p.apps.length ? ` · auto: ${p.apps.join(", ")}` : ""}</div>
                  </div>
                </div>
                <button className="absolute top-2 right-2 text-xs px-2 h-6 rounded-pill bg-card text-ink-3 opacity-0 group-hover:opacity-100 focus-visible:opacity-100 hover:text-ink focus-visible:ring-2 ring-focus"
                  aria-label={`Edit profile ${p.name}`}
                  onClick={(e) => { e.stopPropagation(); setEditing(p); }}>Edit</button>
              </motion.div>
            );
          })}
        </div>
      )}
      <AnimatePresence>{editing && <Editor initial={editing === "new" ? null : editing} close={() => setEditing(null)} />}</AnimatePresence>
    </Card>
  );
}

function uniqueName(base: string, taken: string[]) {
  let n = `${base} copy`.slice(0, 32), i = 2;
  while (taken.includes(n)) n = `${base.slice(0, 26)} copy ${i++}`;
  return n;
}

function Editor({ initial, close }: { initial: AudioProfile | null; close: () => void }) {
  const { setSettings, toast } = useStore();
  const [name, setName] = useState(initial?.name ?? "");
  const [icon, setIcon] = useState(initial?.icon || "🎧");
  const [apps, setApps] = useState((initial?.apps ?? []).join(", "));
  const list = () => apps.split(/[,\s]+/).map((a) => a.trim()).filter(Boolean).map((a) => (a.includes(".") ? a : a + ".exe"));
  const { settings } = useStore();
  const taken = (settings?.profiles ?? []).map((p) => p.name);
  const del = async () => {
    if (!initial) return;
    if (!(await ask({ title: `Delete "${initial.name}"?`, body: "The profile is removed. Your current audio setup is not changed.", ok: "Delete", danger: true }))) return;
    try { setSettings(await api.profileDelete(initial.name)); close(); } catch (e) { toast(errText(e), "bad"); }
  };
  /** Copies via the existing API: apply the profile, then save that setup under the new name. */
  const copyAs = async (newName: string, dropOld: boolean) => {
    if (!initial) return;
    try {
      await api.profileApply(initial.name);
      let s = await api.profileSave(newName, icon, list());
      if (dropOld) s = await api.profileDelete(initial.name);
      setSettings(s);
      toast(dropOld ? `Renamed to "${newName}"` : `Duplicated as "${newName}"`, "good");
      close();
    } catch (e) { toast(errText(e), "bad"); }
  };
  const save = async () => {
    try {
      if (initial && initial.name !== name.trim() && !taken.includes(name.trim())) return copyAs(name.trim(), true);
      if (initial && initial.name === name.trim()) setSettings(await api.profileSetApps(initial.name, list(), icon));
      else setSettings(await api.profileSave(name, icon, list()));
      toast(initial ? "Profile saved" : `Saved “${name.trim()}” from your current setup`, "good");
      close();
    } catch (e) { toast(errText(e), "bad"); }
  };
  return (
    <motion.div className="fixed inset-0 z-40 grid place-items-center bg-ink/40 backdrop-blur-sm p-6" initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }} onClick={close}>
      <motion.div initial={{ scale: 0.94, y: 12 }} animate={{ scale: 1, y: 0 }} exit={{ scale: 0.96 }} transition={spring}
        onClick={(e) => e.stopPropagation()} role="dialog" aria-modal="true" aria-label={initial ? "Edit profile" : "New profile"} className="w-full max-w-[460px] rounded-[26px] bg-card shadow-lift p-7">
        <div className="flex items-center justify-between mb-5">
          <h2 className="text-2xl">{initial ? "Edit profile" : "New profile"}</h2>
          <button onClick={close} aria-label="Close" className="size-9 rounded-pill grid place-items-center hover:bg-paper-2 focus-visible:ring-2 ring-focus"><X className="size-5" /></button>
        </div>
        {!initial && <p className="text-sm text-ink-3 mb-4">Saves what is set right now: the source, the outputs and the equaliser.</p>}
        <label className="block text-sm text-ink-2 mb-1">Name</label>
        <input autoFocus value={name} maxLength={32} onChange={(e) => setName(e.target.value)} placeholder="Gaming"
          className="h-11 w-full rounded-pill bg-paper-2 px-4 outline-none focus-visible:ring-2 ring-focus" />
        <div className="flex flex-wrap gap-2 mt-4">
          {ICONS.map((i) => (
            <button key={i} onClick={() => setIcon(i)} aria-label={`Icon ${i}`} aria-pressed={icon === i} className={cx("size-10 rounded-[12px] text-xl focus-visible:ring-2 ring-focus", icon === i ? "bg-accent-soft ring-2 ring-accent" : "bg-paper-2")}>{i}</button>
          ))}
        </div>
        <label className="block text-sm text-ink-2 mt-5 mb-1">Switch to it automatically when these apps are in front</label>
        <input value={apps} onChange={(e) => setApps(e.target.value)} placeholder="valorant.exe, discord.exe"
          className="h-11 w-full rounded-pill bg-paper-2 px-4 outline-none focus-visible:ring-2 ring-focus" />
        <div className="flex items-center gap-2 mt-7">
          {initial && (
            <Button tone="danger" icon={<Trash2 className="size-4" />} onClick={del}>Delete</Button>
          )}
          <span className="flex-1" />
          {initial && <Button tone="ghost" onClick={() => copyAs(uniqueName(initial.name, taken), false)}>Duplicate</Button>}
          {initial && <Button tone="ghost" onClick={async () => { try { setSettings(await api.profileSave(initial.name, icon, list())); toast("Updated with your current setup", "good"); close(); } catch (e) { toast(errText(e), "bad"); } }}>Update from current</Button>}
          <Button tone="primary" disabled={!name.trim()} onClick={save}>Save</Button>
        </div>
      </motion.div>
    </motion.div>
  );
}


