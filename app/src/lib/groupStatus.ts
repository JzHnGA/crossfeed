// One plain-language line for the whole group, so nobody has to read the
// per-device numbers to know whether it sounds right: in sync, lining up,
// or a named device with a named problem.
import type { DeviceView } from "./view";
import { level, SYNC_TOLERANCE_US } from "./levels";

export type GroupState = "synced" | "aligning" | "problem";

export interface GroupStatus {
  state: GroupState;
  /** Devices counted (muted ones included: they still keep time). */
  count: number;
  /** The device to look at, for "problem". */
  device: string | null;
  /** What is wrong with it, for "problem". */
  reason: "out" | "underrun" | null;
}

export function groupStatus(devices: DeviceView[]): GroupStatus | null {
  if (devices.length === 0) return null;
  const count = devices.length;
  // A problem outranks lining up: it is what the listener hears.
  for (const d of devices) {
    const playing = d.state === "locked" || d.state === "underrun";
    if (!playing) continue;
    if (level(d.maxErrorUs, SYNC_TOLERANCE_US) === "critical") return { state: "problem", count, device: d.name, reason: "out" };
  }
  for (const d of devices) {
    if (d.dropouts) return { state: "problem", count, device: d.name, reason: "underrun" };
  }
  if (devices.some((d) => d.state !== "locked")) return { state: "aligning", count, device: null, reason: null };
  return { state: "synced", count, device: null, reason: null };
}
