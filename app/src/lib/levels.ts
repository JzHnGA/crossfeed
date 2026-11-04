// Two-level warning system from the design guide (section G):
//   ≥ 95 % of a limit → warn (yellow ground, ink text)
//   > limit           → critical (red text, underline, slow breathe)

export type Level = "normal" | "warn" | "critical";

export const WARN_RATIO = 0.95;

/** Product requirement: devices stay within 0.1 ms of the shared schedule. */
export const SYNC_TOLERANCE_US = 100;

export function level(value: number, limit: number): Level {
  const v = Math.abs(value);
  if (v > limit) return "critical";
  if (v >= limit * WARN_RATIO) return "warn";
  return "normal";
}

export function formatUs(us: number, signed = false): { value: string; unit: string } {
  const a = Math.abs(us);
  const sign = signed ? (us > 0 ? "+" : us < 0 ? "−" : "±") : us < 0 ? "−" : "";
  if (a >= 1000) return { value: `${sign}${(a / 1000).toFixed(2)}`, unit: "ms" };
  return { value: `${sign}${a.toFixed(1)}`, unit: "µs" };
}
