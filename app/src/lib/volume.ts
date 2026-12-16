// Volume model shared by the sender UI: per-device trim × master.
//
// Each device has a trim (0–1): the level the user sets on that device's
// own slider so that every speaker sounds equally loud in the room (their
// real maximum loudness differs). The master (0–1) then scales all of them
// together. A device plays at trim × master.
//
// The stream gain is volume² (see crossfeed-core packet.rs), so in dB a
// device plays at 40·log10(trim) + 40·log10(master): the master adds the
// same number of dB to every device, and the differences the trims set up
// hold at every master level. Neither factor goes above 1, so the product
// never clips and the balance is never squashed at the top.

export function clamp01(x: number): number {
  return Number.isFinite(x) ? Math.min(1, Math.max(0, x)) : 0;
}

/** The level a device actually plays at. */
export function playLevel(trim: number, master: number): number {
  return clamp01(clamp01(trim) * clamp01(master));
}

/** Stream gain in dB for a level (gain = level²). */
export function gainDb(level: number): number {
  return level <= 0 ? -Infinity : 40 * Math.log10(level);
}

/** Below this master a reported level says too little about the trim. */
export const MIN_MASTER_FOR_TRIM = 0.02;

/**
 * A device changed its own level (from its own screen) to `reported`;
 * the trim that gives that level at the current master. When the master is
 * near zero the report carries no information, so the old trim stays.
 */
export function trimFromLevel(reported: number, master: number, previousTrim: number): number {
  if (master < MIN_MASTER_FOR_TRIM) return clamp01(previousTrim);
  return clamp01(reported / master);
}

/** Whether a reported level differs from what the trim × master gives. */
export function levelDiffers(reported: number, expected: number): boolean {
  return Math.abs(reported - expected) > 0.01;
}
