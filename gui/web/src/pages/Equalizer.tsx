import { motion } from "motion/react";
import { Plus, RotateCcw, Trash2 } from "lucide-react";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { api, errText, type Eq } from "../lib/api";
import { BANDS, EFFECTS, LIBRARY, MAX_DB, bandLabel, chainOf, flat, same } from "../lib/eq";
import { prettyName } from "../lib/audio";
import { useStore } from "../lib/store";
import { Button, Card, PageHead, Segmented, Slider, Switch, cx } from "../ui/kit";

export function Equalizer() {
  const { settings, status, run, toast, setSettings } = useStore();
  const outputs = status?.levels.map((l) => l.name) ?? settings?.targets ?? [];
  const [target, setTarget] = useState<string>("__all");
  const device = target === "__all" ? null : target;

  // A local copy so sliders move instantly; pushed to the engine on a short timer.
  const saved = device ? settings?.target_settings[device]?.eq ?? flat() : settings?.eq;
  const [eq, setEq] = useState<Eq | null>(null);
  useEffect(() => setEq(null), [target]);
  const cur = eq ?? saved ?? flat();
  const timer = useRef<number | undefined>(undefined);
  const [curve, setCurve] = useState<[number, number][]>([]);

  const push = (next: Eq) => {
    setEq(next);
    clearTimeout(timer.current);
    timer.current = window.setTimeout(async () => {
      try {
        if (device) await api.setTargetEq(device, next);
        else await api.setEq(next);
        if (settings) {
          setSettings(device
            ? { ...settings, target_settings: { ...settings.target_settings, [device]: { ...(settings.target_settings[device] ?? { gain: 1, muted: false, delay_ms: 0 }), eq: next } } }
            : { ...settings, eq: next });
        }
        setEq(null);
        api.eqResponse(160, device).then(setCurve).catch((e) => toast(errText(e), "bad"));
      } catch (e) { toast(errText(e), "bad"); }
    }, 90);
  };

  useEffect(() => { api.eqResponse(160, device).then(setCurve).catch((e) => toast(errText(e), "bad")); }, [device, settings?.eq.enabled]);

  const activePreset = Object.entries(LIBRARY).find(([, e]) => same(chainOf(e), cur))?.[0]
    ?? Object.entries(settings?.eq_presets ?? {}).find(([, e]) => same(e, cur))?.[0];

  const [naming, setNaming] = useState<string | null>(null);

  return (
    <div>
      <PageHead
        title="Equaliser"
        sub="Shape the sound everything plays through. Changes are heard as you drag."
        right={
          <>
            <span className="text-sm text-ink-2 mr-1">{cur.enabled ? "On" : "Off"}</span>
            <Switch label="Equaliser on" on={cur.enabled} onChange={(v) => push({ ...cur, enabled: v })} />
          </>
        }
      />

      {outputs.length > 0 && (
        <div className="mb-5 overflow-x-auto">
          <Segmented
            value={target}
            onChange={setTarget}
            options={[{ value: "__all", label: "Every output" }, ...outputs.map((o) => ({ value: o, label: prettyName(o).title }))]}
          />
        </div>
      )}

      <div className={cx("grid gap-5 transition-opacity", !cur.enabled && "opacity-55")}>
        <Card className="p-6 pb-5">
          <Curve points={curve} />
          <div className="grid grid-cols-[repeat(10,minmax(0,1fr))] gap-1 mt-2 h-[220px]">
            {BANDS.map((hz, i) => (
              <div key={hz} className="flex flex-col items-center gap-2 min-w-0">
                <span className="font-mono text-[11px] tnum text-ink-2">{cur.gains_db[i] > 0 ? "+" : ""}{cur.gains_db[i].toFixed(0)}</span>
                <Slider
                  vertical
                  label={`${bandLabel(hz)} Hz band gain, decibels`}
                  value={cur.gains_db[i]}
                  min={-MAX_DB} max={MAX_DB} step={0.5}
                  accent={i < 4 ? "accent" : "accent-2"}
                  onChange={(v) => { const g = [...cur.gains_db]; g[i] = v; push({ ...cur, enabled: true, gains_db: g }); }}
                  className="flex-1"
                />
                <button type="button" title="Double-click to reset this band" aria-label={`Reset ${bandLabel(hz)} Hz band`} onDoubleClick={() => { const g = [...cur.gains_db]; g[i] = 0; push({ ...cur, gains_db: g }); }} className="font-mono text-[11px] text-ink-3 rounded px-1">{bandLabel(hz)}</button>
              </div>
            ))}
          </div>
          <div className="flex flex-wrap items-center gap-6 mt-5 pt-4 border-t border-rule">
            <div className="flex items-center gap-3 min-w-[260px] flex-1">
              <span className="text-sm text-ink-2 w-16">Preamp</span>
              <Slider label="Preamp gain, decibels" value={cur.preamp_db} min={-12} max={12} step={0.5} onChange={(v) => push({ ...cur, preamp_db: v })} />
              <span className="font-mono text-xs tnum w-14 text-right">{cur.preamp_db.toFixed(1)} dB</span>
            </div>
            <label className="flex items-center gap-3 text-sm text-ink-2">
              Automatic headroom <span className="text-xs text-ink-3">(avoids clipping)</span>
              <Switch label="Automatic headroom" on={cur.auto_headroom} onChange={(v) => push({ ...cur, auto_headroom: v })} />
            </label>
            <span className="text-xs text-ink-3">Arrow keys: 0.5 dB · PageUp/Down: bigger steps · double-click a frequency to reset it</span>
            <Button tone="ghost" size="sm" icon={<RotateCcw className="size-4" />} onClick={() => push({ ...flat(), enabled: cur.enabled })}>Reset all</Button>
          </div>
        </Card>

        <div className="grid gap-5 lg:grid-cols-[minmax(0,1fr)_minmax(0,1fr)]">
          <Card className="p-6">
            <h2 className="text-xl mb-4">Effects</h2>
            <div className="grid gap-4">
              {EFFECTS.map(([key, label, why]) => (
                <div key={key}>
                  <div className="flex items-baseline justify-between">
                    <span className="font-medium">{label}</span>
                    <span className="font-mono text-xs tnum text-ink-2">{(cur[key] as number).toFixed(0)}</span>
                  </div>
                  <div className="text-[13px] text-ink-3 mb-1">{why}</div>
                  <Slider label={label} value={cur[key] as number} min={0} max={10} step={1} onChange={(v) => push({ ...cur, enabled: true, [key]: v })} accent="accent-2" />
                </div>
              ))}
            </div>
          </Card>

          <Card className="p-6">
            <div className="flex items-center justify-between mb-4">
              <h2 className="text-xl">Looks</h2>
              {!device && (
                naming === null
                  ? <Button size="sm" icon={<Plus className="size-4" />} onClick={() => setNaming("")}>Save current</Button>
                  : (
                    <form className="flex gap-2" onSubmit={async (e) => {
                      e.preventDefault();
                      const n = naming.trim();
                      if (!n) return;
                      await run(api.saveEqPreset(n), `Saved “${n}”`);
                      setNaming(null);
                    }}>
                      <input autoFocus value={naming} onChange={(e) => setNaming(e.target.value)} placeholder="Name it" maxLength={40}
                        className="h-8 w-36 rounded-pill bg-paper-2 px-3 text-sm outline-none focus-visible:ring-2 ring-focus" />
                      <Button size="sm" tone="primary" type="submit">Save</Button>
                    </form>
                  )
              )}
            </div>
            <div className="grid grid-cols-2 sm:grid-cols-3 gap-2">
              {Object.entries(LIBRARY).map(([name, e]) => (
                <PresetChip key={name} name={name} why={e.why} active={activePreset === name} onClick={() => push(chainOf(e))} />
              ))}
              {Object.entries(settings?.eq_presets ?? {}).map(([name, e]) => (
                <PresetChip key={"u" + name} name={name} why="Yours" mine active={activePreset === name}
                  onClick={() => push({ ...e, enabled: true })}
                  onDelete={!device ? () => run(api.deleteEqPreset(name), `Removed “${name}”`) : undefined} />
              ))}
            </div>
          </Card>
        </div>
      </div>
    </div>
  );
}

function PresetChip({ name, why, active, onClick, onDelete, mine }: { name: string; why: string; active: boolean; onClick: () => void; onDelete?: () => void; mine?: boolean }) {
  return (
    <motion.div whileHover={{ y: -2 }} whileTap={{ scale: 0.97 }} className="relative group">
      <button
        onClick={onClick} aria-pressed={active}
        className={cx(
          "w-full text-left rounded-[16px] p-3 transition-colors border focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus",
          active ? "bg-accent text-accent-ink border-transparent" : "bg-paper-2 border-transparent hover:border-rule",
        )}
      >
        <div className="font-medium truncate">{name}</div>
        <div className={cx("text-xs truncate mt-0.5", active ? "opacity-80" : "text-ink-3")}>{mine ? "Saved by you" : why}</div>
      </button>
      {onDelete && (
        <button onClick={onDelete} aria-label={`Delete ${name}`}
          className="absolute top-2 right-2 size-7 rounded-pill grid place-items-center bg-card text-ink-3 hover:text-bad focus-visible:ring-2 ring-focus opacity-0 group-hover:opacity-100 focus-visible:opacity-100 transition-opacity">
          <Trash2 className="size-3.5" />
        </button>
      )}
    </motion.div>
  );
}

/** The response of the filters that are actually running, from the backend. */
const Curve = memo(function Curve({ points }: { points: [number, number][] }) {
  const W = 1000, H = 120;
  const path = useMemo(() => {
    if (points.length < 2) return "";
    const lo = Math.log10(20), hi = Math.log10(20000);
    const xy = points.map(([hz, db]) => [((Math.log10(hz) - lo) / (hi - lo)) * W, H / 2 - (Math.max(-15, Math.min(15, db)) / 15) * (H / 2 - 6)]);
    return xy.map(([x, y], i) => `${i ? "L" : "M"}${x.toFixed(1)},${y.toFixed(1)}`).join(" ");
  }, [points]);
  return (
    <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" className="w-full h-[120px] overflow-visible" role="img" aria-label="Frequency response of the current equaliser">
      <defs>
        <linearGradient id="eqfill" x1="0" x2="1">
          <stop offset="0" stopColor="var(--accent)" stopOpacity="0.35" />
          <stop offset="1" stopColor="var(--accent-2)" stopOpacity="0.35" />
        </linearGradient>
        <linearGradient id="eqline" x1="0" x2="1">
          <stop offset="0" stopColor="var(--accent)" />
          <stop offset="1" stopColor="var(--accent-2)" />
        </linearGradient>
      </defs>
      <line x1="0" x2={W} y1={H / 2} y2={H / 2} stroke="var(--rule)" strokeDasharray="4 6" />
      {path && (
        <>
          <motion.path d={`${path} L${W},${H / 2} L0,${H / 2} Z`} fill="url(#eqfill)" animate={{ d: `${path} L${W},${H / 2} L0,${H / 2} Z` }} transition={{ duration: 0.25 }} />
          <motion.path d={path} fill="none" stroke="url(#eqline)" strokeWidth="3" strokeLinecap="round" vectorEffect="non-scaling-stroke" animate={{ d: path }} transition={{ duration: 0.25 }} />
        </>
      )}
    </svg>
  );
});
