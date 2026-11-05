/* Shared helpers for starting, stopping and describing the routing. */
import { api, type Device, type Settings, type Status } from "./api";

export const isCable = (d: Device) => d.is_cable;

/** Plain names for the parts of a device string Windows clutters. */
export function prettyName(name: string) {
  const m = name.match(/^(.*?)\s*\((?:\d+-\s*)?(.*)\)\s*$/);
  return m ? { title: m[2], kind: m[1] } : { title: name, kind: "" };
}

export function sourceOf(settings: Settings | null, devices: Device[], status: Status | null) {
  return status?.source_name ?? settings?.source ?? devices.find((d) => d.is_default)?.name ?? devices[0]?.name ?? null;
}

export async function startRouting(source: string, targets: string[], settings: Settings | null) {
  const list = targets.filter((t) => t !== source).map((name) => ({ name, gain: settings?.target_settings[name]?.gain ?? 1 }));
  if (!list.length) throw "Pick at least one output to send audio to.";
  await api.start(source, list, settings?.latency_ms ?? 80);
}

export function deviceKind(name: string): "headphones" | "speaker" | "cable" | "tv" | "bt" {
  const n = name.toLowerCase();
  if (/cable|voicemeeter|virtual/.test(n)) return "cable";
  if (/headphone|headset|airpods|buds|earphone/.test(n)) return "headphones";
  if (/hdmi|display audio|tv|monitor|nvidia|intel\(r\) display/.test(n)) return "tv";
  if (/bluetooth|hands-free|airmars/.test(n)) return "bt";
  return "speaker";
}
