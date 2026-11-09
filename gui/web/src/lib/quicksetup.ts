/* Pure helpers for the quick setup wizard and the "new output" prompt. */
import type { Device } from "./api";

/** Outputs pre-ticked on the first screen: every real device, never a cable. */
export function preselect(devices: Device[]): string[] {
  return devices.filter((d) => !d.is_cable).map((d) => d.name);
}

/** Wizard steps as the backend names them, with the words shown for each. */
export const STEP_LABELS: { id: string; label: string }[] = [
  { id: "cable", label: "Installing the free virtual cable" },
  { id: "remember", label: "Remembering your current output" },
  { id: "default", label: "Sending Windows sound through the cable" },
  { id: "route", label: "Connecting your outputs" },
  { id: "finish", label: "Turning on start with Windows" },
];

/** Real outputs that have just appeared and are not already playing. */
export function newOutputs(before: Set<string>, now: Device[], playing: string[]): string[] {
  return now.filter((d) => !d.is_cable && !before.has(d.name) && !playing.includes(d.name)).map((d) => d.name);
}
