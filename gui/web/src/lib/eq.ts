import type { Eq } from "./api";

export const BANDS = [31.25, 62.5, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
export const MAX_DB = 12;
export const bandLabel = (hz: number) => (hz >= 1000 ? `${hz / 1000}k` : `${Math.round(hz)}`);

export const EFFECTS: [keyof Eq, string, string][] = [
  ["bass_boost", "Bass Boost", "A shelf under the low end."],
  ["clarity", "Clarity", "Lifts presence so detail cuts through."],
  ["surround", "Surround", "Widens the stereo image."],
  ["dynamic_boost", "Dynamic Boost", "Brings quiet parts up toward loud ones."],
  ["ambience", "Ambience", "A small room around the sound."],
  ["rotation", "8D", "The sound circles your head. Headphones."],
];

type FxKey = "preamp_db" | "clarity" | "ambience" | "surround" | "dynamic_boost" | "bass_boost" | "rotation";
type Entry = { why: string; gains: number[] } & Partial<Record<FxKey, number>>;
/** Built-in looks. Each is a whole chain: anything not named is zero. */
export const LIBRARY: Record<string, Entry> = {
  Flat: { why: "Nothing added.", gains: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
  Music: { why: "Warmth underneath, air on top.", gains: [3, 2, 0, 0, 1, 1, 2, 3, 3, 2], clarity: 3, dynamic_boost: 2 },
  "Bass Heavy": { why: "Everything under 250 Hz, lifted.", gains: [8, 7, 5, 2, 0, 0, 0, 0, 1, 1], bass_boost: 6 },
  Vocal: { why: "A voice sits in front.", gains: [-3, -2, 0, 2, 4, 4, 3, 1, 0, 0], clarity: 5 },
  Movie: { why: "Wide, weighty, quiet lines brought up.", gains: [5, 4, 1, 0, 1, 1, 2, 3, 4, 3], surround: 6, dynamic_boost: 4, bass_boost: 3 },
  Gaming: { why: "Footsteps pushed forward.", gains: [4, 3, 0, -1, 0, 2, 4, 5, 5, 3], surround: 7, clarity: 4 },
  Podcast: { why: "Speech only, level even.", gains: [-6, -4, 0, 3, 4, 3, 2, 0, -1, -2], clarity: 6, dynamic_boost: 5 },
  Night: { why: "Loud parts pulled toward soft.", gains: [-2, -2, -1, 0, 1, 2, 2, 1, 0, -1], clarity: 3, dynamic_boost: 8, preamp_db: -2 },
  Classical: { why: "Barely touched, a small hall.", gains: [3, 2, 1, 0, 0, 0, 1, 2, 3, 3], ambience: 3 },
  Rock: { why: "Drums and cymbals, mids back.", gains: [5, 4, 2, 0, -1, 0, 2, 4, 4, 3], dynamic_boost: 3 },
  "8D": { why: "It circles your head. Headphones.", gains: [3, 2, 0, 0, 0, 0, 1, 2, 2, 1], rotation: 8, ambience: 4, surround: 3 },
};

export function chainOf(e: Entry): Eq {
  const eq: Eq = {
    enabled: true, preamp_db: e.preamp_db ?? 0, gains_db: [...e.gains], auto_headroom: true,
    clarity: 0, ambience: 0, surround: 0, dynamic_boost: 0, bass_boost: 0, rotation: 0,
  };
  for (const [k] of EFFECTS) (eq as Record<string, unknown>)[k] = e[k as FxKey] ?? 0;
  return eq;
}

export function same(a: Eq | undefined, b: Eq | undefined) {
  if (!a || !b) return false;
  const near = (x?: number, y?: number) => Math.abs((x ?? 0) - (y ?? 0)) < 0.01;
  return near(a.preamp_db, b.preamp_db) && BANDS.every((_, i) => near(a.gains_db[i], b.gains_db[i])) && EFFECTS.every(([k]) => near(a[k] as number, b[k] as number));
}

export const flat = (): Eq => chainOf(LIBRARY.Flat);
