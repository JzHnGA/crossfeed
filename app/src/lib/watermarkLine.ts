// One line that shows the inaudible watermark is at work, since by design
// nobody can hear it: its level, how many devices the microphone hears, and
// when it last moved a device's offset.
import type { WatermarkStatus } from "./api";

export type WatermarkLine =
  | { kind: "error" }
  | { kind: "quiet" }
  | { kind: "listening"; db: number }
  | { kind: "heard"; db: number; heard: number; count: number }
  | { kind: "fixed"; name: string; ms: number };

/** A correction this recent is what the line shows. */
export const FIX_SHOW_S = 20;

export function watermarkLine(w: WatermarkStatus | null | undefined): WatermarkLine | null {
  if (!w?.enabled) return null;
  if (w.error) return { kind: "error" };
  const fix = w.devices
    .filter((d) => d.lastFixMs !== null && d.lastFixAgoS !== null && d.lastFixAgoS < FIX_SHOW_S)
    .sort((a, b) => (a.lastFixAgoS ?? 0) - (b.lastFixAgoS ?? 0))[0];
  if (fix) return { kind: "fixed", name: fix.name, ms: fix.lastFixMs ?? 0 };
  if (w.levelDbfs === null) return { kind: "quiet" };
  const db = Math.round(w.levelDbfs);
  if (w.devices.length === 0) return { kind: "listening", db };
  return { kind: "heard", db, heard: w.devices.filter((d) => d.heard).length, count: w.devices.length };
}
