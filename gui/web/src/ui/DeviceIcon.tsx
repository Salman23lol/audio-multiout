import { Bluetooth, Cable, Headphones, Speaker, Tv } from "lucide-react";
import { deviceKind } from "../lib/audio";
import { cx } from "./kit";

export function DeviceIcon({ name, className }: { name: string; className?: string }) {
  const k = deviceKind(name);
  const I = { headphones: Headphones, speaker: Speaker, cable: Cable, tv: Tv, bt: Bluetooth }[k];
  return <I className={cx("size-5", className)} strokeWidth={1.9} />;
}
