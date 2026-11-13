// One shape for a device row/node, whether it comes from the simulator
// (ground truth measured at the DAC) or a live session (engine estimate).
import { isWireless, type EngineState, type LiveDevice, type LiveStatus, type SimDevice } from "./api";

export interface DeviceView {
  key: string;
  index: number;
  name: string;
  /** Short chip: link type, or "this device". */
  link: string;
  state: EngineState;
  /** Sim: mean error over the run. Live: current estimate. Positive = early. */
  errorUs: number;
  /** Sim: max over the run. Live: max over the last 10 s while locked. */
  maxErrorUs: number;
  missingFrames: number;
  /** Sim: any frames lost in the run. Live: dropping out right now. */
  dropouts: boolean;
  series: [number, number][];
  snapshotErrorUs: number | null;
  outputRate: number | null;
  offsetMs: number;
  /** Live: loss-recovery summary. */
  note: string;
  /** Live: what the device is playing (24 bands, 0–255). */
  spectrum: number[] | null;
  muted: boolean;
  /** Live: the output device it plays on; disambiguates same-name devices. */
  output: string | null;
}

export function fromSim(d: SimDevice): DeviceView {
  return {
    key: String(d.index),
    index: d.index,
    name: d.name,
    link: d.link,
    state: d.state,
    errorUs: d.meanErrorUs,
    maxErrorUs: d.maxErrorUs,
    missingFrames: d.missingFrames,
    dropouts: d.missingFrames > 0,
    series: d.series,
    snapshotErrorUs: d.snapshotErrorUs,
    outputRate: d.outputRate,
    offsetMs: d.offsetMs,
    note: "",
    spectrum: null,
    muted: false,
    output: null,
  };
}

/** Live series are shifted onto a fixed 60 s window ending now. */
export const LIVE_WINDOW_S = 60;

export function fromLive(d: LiveDevice, i: number, s: LiveStatus, thisDevice: string): DeviceView {
  const start = s.uptimeS - LIVE_WINDOW_S;
  return {
    key: d.id,
    index: i,
    name: d.name,
    link: (d.kind === "remote" ? "remote" : thisDevice) + (isWireless(d.transport) ? (d.transport === "airplay" ? " · AirPlay" : " · Bluetooth") : ""),
    state: d.state,
    errorUs: d.syncErrorUs,
    maxErrorUs: d.maxErrorUs,
    missingFrames: d.missingFrames,
    dropouts: d.state === "underrun",
    series: d.series.map(([t, v]) => [t - start, v]).filter(([t]) => t >= 0) as [number, number][],
    snapshotErrorUs: null,
    outputRate: null,
    offsetMs: d.offsetMs,
    note: `${d.recovered} recovered · ${d.gaps} gaps · ${d.latePackets} late`,
    spectrum: d.spectrum,
    muted: d.muted,
    output: d.output || null,
  };
}
