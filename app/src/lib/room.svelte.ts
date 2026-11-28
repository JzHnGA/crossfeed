// Physical layout: where each device and the listener sit on the stage,
// and what each device plays. Positions are stage fractions, remembered per
// device name; the room size turns them into metres.
//
// Room mode is position-based surround: the stereo source is split into
// four virtual sources (front L/R at ±30°, rear L/R at ±110° from a passive
// matrix upmix) and each one is panned between the two real speakers
// around it, by angle seen from the listener. Position never changes a
// device's loudness (each matrix is normalised on its own; volume stays
// with the volume controls). Arrival-time differences are left to the microphone
// calibration, which aligns sound at the microphone: run it with the mic
// at the listening seat.

/** auto, stereo, left, right, mono, rear left, rear right */
export type ChannelChoice = "auto" | 0 | 1 | 2 | 3 | 4 | 5;
export const CH_STEREO = 0, CH_LEFT = 1, CH_RIGHT = 2, CH_MONO = 3;
/** Channel value a device reports while it plays a free matrix. */
export const CH_MIX = 4;
/** Fixed choices that are matrices, not legacy channels. */
export const CHOICE_REAR_L = 4, CHOICE_REAR_R = 5;

/** Output matrix `[ll, lr, rl, rr]`: out_L = ll·L + lr·R, out_R = rl·L + rr·R. */
export type Mix = [number, number, number, number];

const KEY = "crossfeed.room";

interface Saved {
  spatial: boolean;
  pos: Record<string, { x: number; y: number }>;
  listener: { x: number; y: number } | null;
  choice: Record<string, ChannelChoice>;
  /** Room width × depth in metres (the stage's horizontal × vertical). */
  size: { w: number; d: number };
}

export const DEFAULT_SIZE = { w: 5, d: 4 };
export const isDefaultSize = (s: { w: number; d: number }) => s.w === DEFAULT_SIZE.w && s.d === DEFAULT_SIZE.d;
function cleanSize(v: unknown): { w: number; d: number } {
  const o = v as { w?: unknown; d?: unknown } | null;
  const ok = (n: unknown) => typeof n === "number" && isFinite(n) && n >= 1 && n <= 50;
  return o && ok(o.w) && ok(o.d) ? { w: o.w as number, d: o.d as number } : { ...DEFAULT_SIZE };
}

function load(): Saved {
  try {
    const s = JSON.parse(localStorage.getItem(KEY) ?? "");
    return { spatial: !!s.spatial, pos: s.pos ?? {}, listener: s.listener ?? null, choice: s.choice ?? {}, size: cleanSize(s.size) };
  } catch {
    return { spatial: false, pos: {}, listener: null, choice: {}, size: { ...DEFAULT_SIZE } };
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
  return JSON.stringify({ spatial: room.spatial, pos, listener, choice, size: room.size, devices: roster });
}

/** Adopt the session's shared layout (from the sender). */
export function applyShared(json: string) {
  try {
    const s = JSON.parse(json);
    room.spatial = !!s.spatial;
    room.listener = s.listener ?? null;
    if (s.size) room.size = cleanSize(s.size);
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
export function setRoomSize(w: number, d: number) {
  room.size = cleanSize({ w, d });
  changed();
}
export function resetLayout() {
  room.pos = {};
  room.listener = null;
  changed();
}

type Pt = { x: number; y: number };

/** Where a device sits as seen from the listener: degrees (0 = front,
 *  + = right, ±180 = behind) and metres. Front is up the stage. */
export function polar(p: Pt, listener: Pt): { angle: number; dist: number } {
  const dx = (p.x - listener.x) * room.size.w;
  const dy = (listener.y - p.y) * room.size.d;
  return { angle: (Math.atan2(dx, dy) * 180) / Math.PI, dist: Math.hypot(dx, dy) };
}

/** Closer than this (m) a device is "at the listener" and plays stereo. */
const AT_LISTENER_M = 0.35;
/** Within this angle of straight ahead/behind a device keeps its own L/R. */
const CENTRE_DEG = 10;
/** A speaker this far round (degrees) counts as behind you. */
const REAR_DEG = 95;
/** Rear upmix: Ls = REAR·(L − CROSS·R), Rs = REAR·(R − CROSS·L). */
const CROSS = 0.5, REAR = 0.71;

const SOURCES: { angle: number; l: number; r: number }[] = [
  { angle: -30, l: 1, r: 0 },
  { angle: 30, l: 0, r: 1 },
  { angle: -110, l: REAR, r: -REAR * CROSS },
  { angle: 110, l: -REAR * CROSS, r: REAR },
];

const wrap = (a: number) => ((a % 360) + 360) % 360;
const angDist = (a: number, b: number) => Math.min(wrap(a - b), wrap(b - a));

/** Add `g` × a virtual source to a speaker's matrix. */
function feed(s: { angle: number; l: [number, number]; r: [number, number] }, src: (typeof SOURCES)[number], g: number) {
  // A device straight ahead/behind keeps its own two speakers apart:
  // left-side sources to its left output, right-side to its right.
  const centre = Math.abs(s.angle) < CENTRE_DEG || Math.abs(s.angle) > 180 - CENTRE_DEG;
  const toL = !centre || src.angle < 0, toR = !centre || src.angle > 0;
  if (toL) (s.l[0] += g * src.l), (s.l[1] += g * src.r);
  if (toR) (s.r[0] += g * src.l), (s.r[1] += g * src.r);
}

export interface Placement {
  mix: Mix;
  /** Short role label for the stage chip: FL, FR, C, SL, RR, … */
  label: string;
  angle: number;
  dist: number;
}

/**
 * Surround matrices for every placed device. Each virtual source is panned
 * (constant power) between the two speakers on either side of it; a gap
 * wider than 180° has no speakers to pan between, so the nearer one takes
 * it. Rear sources only play when some speaker is behind the listener, so
 * a front-only layout stays plain left/right stereo.
 */
export function surround(pos: Record<string, Pt>, listener: Pt): Record<string, Placement> {
  const out: Record<string, Placement> = {};
  const spk: { name: string; angle: number; dist: number; l: [number, number]; r: [number, number] }[] = [];
  for (const [name, p] of Object.entries(pos)) {
    const { angle, dist } = polar(p, listener);
    if (dist < AT_LISTENER_M) out[name] = { mix: [1, 0, 0, 1], label: "ST", angle, dist };
    else spk.push({ name, angle, dist, l: [0, 0], r: [0, 0] });
  }
  if (!spk.length) return out;
  const rear = spk.some((s) => Math.abs(s.angle) > REAR_DEG);
  const sorted = [...spk].sort((a, b) => wrap(a.angle) - wrap(b.angle));
  for (const src of SOURCES) {
    if (Math.abs(src.angle) > 90 && !rear) continue;
    const gains: [typeof spk[number], number][] = [];
    if (sorted.length === 1) gains.push([sorted[0], 1]);
    else {
      const phi = wrap(src.angle);
      for (let i = 0; i < sorted.length; i++) {
        const a = sorted[i], b = sorted[(i + 1) % sorted.length];
        const span = i === sorted.length - 1 ? wrap(b.angle) + 360 - wrap(a.angle) : wrap(b.angle) - wrap(a.angle);
        const off = wrap(phi - wrap(a.angle));
        if (off > span && !(span === 0 && off === 0)) continue;
        if (span > 180) gains.push(off <= span - off ? [a, 1] : [b, 1]);
        else {
          const t = span > 0 ? off / span : 0.5;
          gains.push([a, Math.cos((t * Math.PI) / 2)], [b, Math.sin((t * Math.PI) / 2)]);
        }
        break;
      }
    }
    for (const [s, g] of gains) feed(s, src, g);
  }
  // A speaker between two others can end up with no source at all; rather
  // than fall silent it plays the source nearest its direction.
  for (const s of spk) {
    if (s.l.some((v) => v !== 0) || s.r.some((v) => v !== 0)) continue;
    const near = SOURCES.filter((src) => rear || Math.abs(src.angle) <= 90).reduce((best, src) =>
      angDist(src.angle, s.angle) < angDist(best.angle, s.angle) ? src : best,
    );
    feed(s, near, 1);
  }
  // Position decides WHAT a device plays, never how loud: each device's
  // matrix is scaled on its own so its louder output peaks at full scale
  // (no clipping, and no level change when it or another device moves).
  // Loudness stays with the volume controls.
  spk.forEach((s) => {
    const m: Mix = [s.l[0], s.l[1], s.r[0], s.r[1]];
    const peak = Math.max(Math.abs(m[0]) + Math.abs(m[1]), Math.abs(m[2]) + Math.abs(m[3]));
    const k = peak > 1e-6 ? 1 / peak : 0;
    out[s.name] = { mix: m.map((v) => Math.round(v * k * 1000) / 1000) as Mix, label: roleLabel(s.angle), angle: s.angle, dist: s.dist };
  });
  return out;
}

function roleLabel(a: number): string {
  const side = a < 0 ? "L" : "R";
  const m = Math.abs(a);
  if (m < CENTRE_DEG) return "C";
  if (m > 180 - CENTRE_DEG) return "RC";
  if (m <= 60) return "F" + side;
  if (m <= 120) return "S" + side;
  return "R" + side;
}

const FIXED: Record<number, Mix> = {
  [CH_STEREO]: [1, 0, 0, 1],
  [CH_LEFT]: [1, 0, 1, 0],
  [CH_RIGHT]: [0, 1, 0, 1],
  [CH_MONO]: [0.5, 0.5, 0.5, 0.5],
  [CHOICE_REAR_L]: [REAR, -REAR * CROSS, REAR, -REAR * CROSS],
  [CHOICE_REAR_R]: [-REAR * CROSS, REAR, -REAR * CROSS, REAR],
};

/** What a device should play: a legacy channel (0–3), or a matrix. */
export type Target = { channel: number } | { mix: Mix };

/** Final output: explicit choice, else position (room mode), else stereo. */
export function effectiveTarget(name: string, auto: Placement | undefined): Target {
  const c = room.choice[name];
  if (c !== undefined && c !== "auto") return c <= CH_MONO ? { channel: c } : { mix: FIXED[c] };
  return room.spatial && auto ? { mix: auto.mix } : { channel: CH_STEREO };
}

/** Stage chip text for a device. */
export function targetShort(name: string, auto: Placement | undefined): string {
  const c = room.choice[name];
  if (c !== undefined && c !== "auto") return ["ST", "L", "R", "M", "RL", "RR"][c] ?? "ST";
  return room.spatial && auto ? auto.label : "ST";
}
