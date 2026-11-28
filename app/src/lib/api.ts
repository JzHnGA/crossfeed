import { invoke, isTauri } from "@tauri-apps/api/core";

/** One device's calibration result; `id` matches the device's status id. */
export type CalibrationResult = { id: string; name: string; measuredDelayMs: number; offsetMs: number; status: string; spreadMs: number };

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

/** Tell the app shell the UI language, for the menu bar / tray menu. */
export function setNativeLocale(locale: string) {
  if (inApp()) invoke("set_locale", { locale }).catch(() => {});
}

export async function appInfo(): Promise<AppInfo | null> {
  if (!inApp()) return null;
  return invoke<AppInfo>("app_info");
}

export async function runSimulation(input: SimInput): Promise<SimResult> {
  if (!inApp()) throw new NotInTauriError();
  return invoke<SimResult>("run_simulation", { input });
}

// ── Live sessions ──────────────────────────────────────────────

export interface LiveDevice {
  id: string;
  name: string;
  /** "extra": a further speaker this receiving computer also plays on. */
  kind: "local" | "remote" | "self" | "extra";
  state: EngineState;
  syncErrorUs: number;
  maxErrorUs: number;
  driftPpm: number;
  bufferMs: number;
  clockJitterUs: number;
  rttMs: number;
  offsetMs: number;
  recovered: number;
  gaps: number;
  latePackets: number;
  missingFrames: number;
  resyncs: number;
  volume: number;
  muted: boolean;
  /** 24 log bands, 40 Hz – 16 kHz, 0–255 (0 = −72 dBFS). */
  spectrum: number[];
  /** 0 stereo, 1 left, 2 right, 3 mono. */
  channel: number;
  output: string;
  transport: Transport;
  outputLatencyMs: number;
  /** Local devices: chosen output, null = following the system default. */
  outputChoice: string | null;
  /** Why this device's output is silent (speaker disconnected, …). */
  outputError: string | null;
  series: [number, number][];
}

export interface Spectra {
  source: number[] | null;
  devices: { id: string; bands: number[]; muted: boolean }[];
}

export interface WatermarkDevice {
  name: string;
  /** The microphone heard this device's watermark in the last few readings. */
  heard: boolean;
  residualMs: number | null;
  snr: number;
  trimMs: number;
  /** Last offset change the watermark made (ms), and how long ago (s). */
  lastFixMs: number | null;
  lastFixAgoS: number | null;
}

export interface WatermarkStatus {
  enabled: boolean;
  /** null while gated off (quiet music: nothing to hide it in). */
  levelDbfs: number | null;
  listening: boolean;
  lastRoundAgoS: number | null;
  devices: WatermarkDevice[];
  error: string | null;
}

export interface LiveStatus {
  role: "idle" | "sender" | "receiver";
  name: string;
  code: string | null;
  port: number | null;
  source: string | null;
  localOutput: string | null;
  targetDelayMs: number;
  /** Sender: how long after capture this computer's speakers play, ms. */
  videoDelayMs: number;
  /** Sender: videoDelayMs is reported to macOS as the device's latency. */
  videoDelayReported: boolean;
  /** Sender: the user's lip-sync trim (ms), included in videoDelayMs. */
  avTrimMs: number;
  senderName: string | null;
  senderAddr: string | null;
  uptimeS: number;
  retransmits: number;
  capturePeakDb: number | null;
  captureError: string | null;
  servo: {
    enabled: boolean;
    lastRoundAgoS: number | null;
    devices: { name: string; residualMs: number; spreadMs: number; trimMs: number; recalibrate: boolean }[];
    error: string | null;
  } | null;
  /** Sender only: the inaudible watermark and its microphone tracking. */
  watermark: WatermarkStatus | null;
  local: LiveDevice | null;
  autoDelay: boolean;
  delayReason: string;
  baseDelayMs: number;
  sourceSpectrum: number[] | null;
  devices: LiveDevice[];
  /** Receiver view: the group's other devices, relayed by the sender
   * (live data, not controllable from here). */
  peers: LiveDevice[];
  /** Shared room layout (JSON) held by the sender; null until one is set. */
  layout: string | null;
  layoutVersion: number;
}

export type Transport = "unknown" | "built-in" | "bluetooth" | "usb" | "hdmi" | "airplay" | "virtual" | "other";
export const isWireless = (t: Transport) => t === "bluetooth" || t === "airplay";

export interface OutputItem {
  name: string;
  transport: Transport;
  isDefault: boolean;
}

export interface LivePeer {
  name: string;
  role: "sender" | "receiver";
  os: string;
  addr: string;
}

function need() {
  if (!inApp()) throw new NotInTauriError();
}

export const liveApi = {
  devices: async () => (need(), invoke<LivePeer[]>("live_devices")),
  startSender: async (request: { source: "system" | "tone" | "hal"; delayMs: number; localOffsetMs: number; localVolume: number; code?: string | null }) =>
    (need(), invoke<void>("live_start_sender", { request })),
  startReceiver: async (request: { addr: string; code: string; senderName: string; offsetMs: number; volume: number }) =>
    (need(), invoke<void>("live_start_receiver", { request })),
  stop: async () => (need(), invoke<void>("live_stop")),
  status: async () => (need(), invoke<LiveStatus>("live_status")),
  setOffset: async (id: string, ms: number) => (need(), invoke<void>("live_set_offset", { id, ms })),
  setVolume: async (id: string, volume: number, muted: boolean) => (need(), invoke<void>("live_set_volume", { id, volume, muted })),
  /** Master volume: the device's real (OS) output volume, 0–1. */
  setSysVolume: async (id: string, level: number) => (need(), invoke<void>("live_set_sys_volume", { id, level })),
  setChannel: async (id: string, channel: number) => (need(), invoke<void>("live_set_channel", { id, channel })),
  /** Room surround: `[ll, lr, rl, rr]` output matrix for one device. */
  /** Lip-sync trim added to the delay reported to video players. */
  setAvTrim: async (ms: number) => (need(), invoke<void>("live_set_av_trim", { ms })),
  setMix: async (id: string, mix: [number, number, number, number]) => (need(), invoke<void>("live_set_mix", { id, mix })),
  /** `mic`: input device to listen with; null = the default microphone. */
  /** `status`: "ok", "micSilent", "micLowRate" or "notHeard". */
  calibrate: async (mic: string | null = null) =>
    (need(), invoke<CalibrationResult[]>("live_calibrate", { mic })),
  /** Re-measure with current offsets: `measuredDelayMs` is the residual. */
  verifyCalibration: async (mic: string | null = null) =>
    (need(), invoke<CalibrationResult[]>("live_verify_calibration", { mic })),
  inputs: async () => (need(), invoke<string[]>("live_inputs")),
  spectra: async () => (need(), invoke<Spectra>("live_spectra")),
  outputs: async () => (need(), invoke<OutputItem[]>("live_outputs")),
  setOutput: async (id: string, name: string | null) => (need(), invoke<void>("live_set_output", { id, name })),
  setLayout: async (json: string) => (need(), invoke<void>("live_set_layout", { json })),
  addOutput: async (name: string) => (need(), invoke<void>("live_add_output", { name })),
  removeOutput: async (id: string) => (need(), invoke<void>("live_remove_output", { id })),
  setAutoDelay: async (on: boolean) => (need(), invoke<void>("live_set_auto_delay", { on })),
  /** Real-time trim servo: quiet periodic clicks keep offsets on target. */
  setServo: async (on: boolean) => (need(), invoke<void>("live_set_servo", { on })),
  /** Inaudible watermark: marks each device's stream and lets the mic keep them in sync. */
  setWatermark: async (on: boolean) => (need(), invoke<void>("live_set_watermark", { on })),
  setDelay: async (ms: number) => (need(), invoke<void>("live_set_delay", { ms })),
};
