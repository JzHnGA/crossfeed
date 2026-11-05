import { runSimulation, NotInTauriError, type SimResult } from "./api";

export const DEVICE_COUNT = 3;

export const session = $state({
  mode: (localStorage.getItem("crossfeed.mode") === "sim" ? "sim" : "live") as "live" | "sim",
  result: null as SimResult | null,
  running: false,
  error: null as "notTauri" | "generic" | null,
  errorDetail: "",
  targetDelayMs: 200,
  offsetsMs: Array.from({ length: DEVICE_COUNT }, () => 0) as number[],
  selected: null as number | null,
  ran: { targetDelayMs: 200, offsetsMs: [] as number[] },
  seed: 1,
});

/** Settings changed since the last measurement → the numbers on screen are stale. */
export function isStale(): boolean {
  if (!session.result) return false;
  return (
    session.ran.targetDelayMs !== session.targetDelayMs ||
    session.offsetsMs.some((v, i) => v !== session.ran.offsetsMs[i])
  );
}

export async function simulate() {
  if (session.running) return;
  session.running = true;
  session.error = null;
  const offsets = [...session.offsetsMs];
  const target = session.targetDelayMs;
  try {
    const result = await runSimulation({
      seed: session.seed++,
      durationS: 30,
      targetDelayMs: target,
      devices: offsets.map((offsetMs) => ({ offsetMs })),
    });
    session.result = result;
    session.ran = { targetDelayMs: target, offsetsMs: offsets };
    if (session.selected === null) session.selected = 0;
  } catch (e) {
    session.error = e instanceof NotInTauriError ? "notTauri" : "generic";
    session.errorDetail = e instanceof NotInTauriError ? "" : String(e);
  } finally {
    session.running = false;
  }
}
