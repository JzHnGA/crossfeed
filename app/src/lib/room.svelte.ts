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

/** Position key of the sender node: one per session, so not by name (a
 *  receiver may only know the sender by its address). */
export const SENDER_KEY = "sender";

function save() {
  localStorage.setItem(KEY, JSON.stringify(room));
}

// ── Sharing: every device in a session shows the same layout ──
// The sender holds the shared copy; edits made anywhere are sent to it and
// come back to everyone (see live.svelte.ts).
let publisher: ((json: string) => void) | null = null;
/** Device names in the current session; the shared copy only carries these. */
let known: Set<string> | null = null;
/** The session's device roster: published by the sender, echoed by
 * receivers, so every screen can show the whole group even though live
 * data only ever flows sender → its own view. */
let roster: string[] = [];

export function setPublisher(f: ((json: string) => void) | null) {
  publisher = f;
}
export function setKnownNames(names: string[]) {
  known = new Set([...names, SENDER_KEY]);
}
/** Sender: the full device list to publish. Returns true when it changed. */
export function setSharedRoster(names: string[]): boolean {
  const changed = names.length !== roster.length || names.some((n, i) => n !== roster[i]);
  roster = names;
  return changed;
}
/** The roster last received from the sender (all session devices). */
export function sessionRoster(): string[] {
  return roster;
}

const r3 = (v: number) => Math.round(v * 1000) / 1000;

/** The layout as the compact JSON document devices exchange. */
export function sharedJson(): string {
  // Entries this device keeps for the session: the ones it knows directly
  // plus the roster (a receiver echoes positions of the sender's devices).
  const keep = (k: string) => !known || known.has(k) || roster.includes(k);
  const pos: Saved["pos"] = {};
  for (const [k, p] of Object.entries(room.pos)) if (keep(k)) pos[k] = { x: r3(p.x), y: r3(p.y) };
  const choice: Saved["choice"] = {};
  for (const [k, c] of Object.entries(room.choice)) if (keep(k)) choice[k] = c;
  const listener = room.listener ? { x: r3(room.listener.x), y: r3(room.listener.y) } : null;
  return JSON.stringify({ spatial: room.spatial, pos, listener, choice, devices: roster });
}

/** Adopt the session's shared layout (from the sender). */
export function applyShared(json: string) {
  try {
    const s = JSON.parse(json);
    room.spatial = !!s.spatial;
    room.listener = s.listener ?? null;
    if (Array.isArray(s.devices)) roster = s.devices.filter((x: unknown): x is string => typeof x === "string");
    // Positions and channel choices of this session's devices come from the
    // shared copy (a device it no longer places goes back to automatic);
    // remembered entries for devices not in the session are kept.
    const pos = { ...room.pos };
    const choice = { ...room.choice };
    if (known) for (const k of known) {
      delete pos[k];
      delete choice[k];
    }
    room.pos = { ...pos, ...(s.pos ?? {}) };
    room.choice = { ...choice, ...(s.choice ?? {}) };
    save();
  } catch {
    /* malformed: keep ours */
  }
}

function changed() {
  save();
  publisher?.(sharedJson());
}

export function setSpatial(on: boolean) {
  room.spatial = on;
  changed();
}
export function setPos(name: string, x: number, y: number) {
  room.pos[name] = { x, y };
  changed();
}
export function setListener(x: number, y: number) {
  room.listener = { x, y };
  changed();
}
export function setChoice(name: string, c: ChannelChoice) {
  if (c === "auto") delete room.choice[name];
  else room.choice[name] = c;
  changed();
}
export function resetLayout() {
  room.pos = {};
  room.listener = null;
  changed();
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
