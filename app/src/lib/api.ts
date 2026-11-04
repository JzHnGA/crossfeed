import { invoke, isTauri } from "@tauri-apps/api/core";

export interface AppInfo {
  version: string;
  os: string;
  arch: string;
}

export type EngineState = "waitingClock" | "waitingStream" | "buffering" | "locked" | "underrun";

export interface SimDevice {
  index: number;
  name: string;
  link: string;
  outputRate: number;
  reportedLatencyMs: number;
  offsetMs: number;
  meanErrorUs: number;
  rmsErrorUs: number;
  maxErrorUs: number;
  trueDriftPpm: number;
  estimatedDriftPpm: number;
  clockJitterUs: number;
  rttMinMs: number;
  bufferMs: number;
  correctionPpm: number;
  packets: number;
  latePackets: number;
  missingFrames: number;
  resyncs: number;
  state: EngineState;
  series: [number, number][];
  /** True error on the snapshot window (µs, positive = early), null if unmeasurable. */
  snapshotErrorUs: number | null;
}

/** What each speaker emitted over one shared window; t = 0 is the ideal burst onset. */
export interface Snapshot {
  startS: number;
  sampleRate: number;
  reference: number[];
  devices: number[][];
}

export interface SimResult {
  devices: SimDevice[];
  worstPairUs: number;
  snapshot: Snapshot;
  durationS: number;
  warmupS: number;
  elapsedMs: number;
}

export interface SimInput {
  seed: number;
  durationS: number;
  targetDelayMs: number;
  devices: { offsetMs: number }[];
}

export class NotInTauriError extends Error {}

export const inApp = (): boolean => isTauri();

export async function appInfo(): Promise<AppInfo | null> {
  if (!inApp()) return null;
  return invoke<AppInfo>("app_info");
}

export async function runSimulation(input: SimInput): Promise<SimResult> {
  if (!inApp()) throw new NotInTauriError();
  return invoke<SimResult>("run_simulation", { input });
}
