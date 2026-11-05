// Physical layout: where each device and the listener sit on the stage,
// and which channel each device plays. Positions are stage fractions,
// remembered per device name.

export type ChannelChoice = "auto" | 0 | 1 | 2 | 3; // auto, stereo, left, right, mono
export const CH_STEREO = 0, CH_LEFT = 1, CH_RIGHT = 2, CH_MONO = 3;

const KEY = "crossfeed.room";

interface Saved {
  spatial: boolean;
  pos: Record<string, { x: number; y: number }>;
  listener: { x: number; y: number } | null;
  choice: Record<string, ChannelChoice>;
}

function load(): Saved {
  try {
    const s = JSON.parse(localStorage.getItem(KEY) ?? "");
    return { spatial: !!s.spatial, pos: s.pos ?? {}, listener: s.listener ?? null, choice: s.choice ?? {} };
  } catch {
    return { spatial: false, pos: {}, listener: null, choice: {} };
  }
}

export const room = $state(load());

function save() {
  localStorage.setItem(KEY, JSON.stringify(room));
}

export function setSpatial(on: boolean) {
  room.spatial = on;
  save();
}
export function setPos(name: string, x: number, y: number) {
  room.pos[name] = { x, y };
  save();
}
export function setListener(x: number, y: number) {
  room.listener = { x, y };
  save();
}
export function setChoice(name: string, c: ChannelChoice) {
  if (c === "auto") delete room.choice[name];
  else room.choice[name] = c;
  save();
}
export function resetLayout() {
  room.pos = {};
  room.listener = null;
  save();
}

/** Dead zone around the listener where a device keeps playing stereo. */
const CENTRE = 0.06;

/** Channel a device at stage-fraction `x` gets from its position. */
export function channelFromPosition(x: number, listenerX: number): number {
  const dx = x - listenerX;
  if (Math.abs(dx) < CENTRE) return CH_STEREO;
  return dx < 0 ? CH_LEFT : CH_RIGHT;
}

/** Final channel: explicit choice, else position (room mode), else stereo. */
export function effectiveChannel(name: string, fromPos: number | undefined): number {
  const c = room.choice[name];
  if (c !== undefined && c !== "auto") return c;
  return room.spatial && fromPos !== undefined ? fromPos : CH_STEREO;
}

export function channelShort(c: number): string {
  return ["ST", "L", "R", "M"][c] ?? "ST";
}
