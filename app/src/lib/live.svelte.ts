// Live session store: polls the backend, remembers per-device offset and volume.
import { liveApi, inApp, NotInTauriError, type LiveDevice, type LivePeer, type LiveStatus } from "./api";
import { applyShared, setKnownNames, setSharedRoster, setPublisher, sharedJson } from "./room.svelte";

export const live = $state({
  /** iOS cannot capture other apps' audio: receive only. */
  canSend: true,
  outputs: [] as import("./api").OutputItem[],
  status: null as LiveStatus | null,
  peers: [] as LivePeer[],
  scanning: false,
  busy: false,
  error: "" as string,
  notTauri: false,
  /** Device id; "local" is the sender's own speakers (the sender node). */
  selected: null as string | null,
  tab: "send" as "send" | "receive",
  source: "system" as "system" | "tone" | "hal",
  pick: null as string | null,
  manualAddr: "",
  code: "",
  /** Auto-join the last sender on startup. */
  autoConnect: localStorage.getItem("crossfeed.autoConnect") !== "0",
  /** The last sender we paired with, if remembered. */
  remembered: null as { name: string; addr: string } | null,
});

const OFFSET_KEY = "crossfeed.offset.";
const VOLUME_KEY = "crossfeed.volume.";
const LAST_SENDER_KEY = "crossfeed.lastSender";
const MASTER_KEY = "crossfeed.master";
const SEND_CODE_KEY = "crossfeed.sendCode";

/**
 * This machine's sender pairing code. Kept stable across sessions (in
 * storage) so receivers that paired once — e.g. with auto-connect — can
 * rejoin after the sender restarts without re-entering it.
 */
function senderCode(): string {
  let c = localStorage.getItem(SEND_CODE_KEY) ?? "";
  if (!/^\d{6}$/.test(c)) {
    c = String(Math.floor(100000 + Math.random() * 900000));
    localStorage.setItem(SEND_CODE_KEY, c);
  }
  return c;
}

/** Remember the sender we just joined, for auto-connect next time. */
export function rememberSender(name: string, addr: string, code: string) {
  localStorage.setItem(LAST_SENDER_KEY, JSON.stringify({ name, addr, code }));
  live.remembered = { name, addr };
}

export function forgetSender() {
  localStorage.removeItem(LAST_SENDER_KEY);
  live.remembered = null;
}

export function setAutoConnect(on: boolean) {
  live.autoConnect = on;
  localStorage.setItem("crossfeed.autoConnect", on ? "1" : "0");
  if (!on) autoJoinAttempted.clear();
}

function lastSender(): { name: string; addr: string; code?: string } | null {
  try {
    const s = JSON.parse(localStorage.getItem(LAST_SENDER_KEY) ?? "");
    if (s && typeof s.addr === "string") {
      live.remembered = { name: s.name ?? s.addr, addr: s.addr };
      return { name: s.name ?? s.addr, addr: s.addr, code: typeof s.code === "string" ? s.code : undefined };
    }
  } catch {
    /* not set */
  }
  return null;
}

/** Last auto-join attempt per remembered sender; a failed one retries after a backoff. */
const autoJoinAttempted = new Map<string, number>();
const AUTOJOIN_RETRY_MS = 30_000;
/** How often an idle auto-connecting app rescans the network for senders. */
const IDLE_SCAN_MS = 5_000;
let lastScanAt = 0;
// Offsets are remembered per device AND output: the same computer needs a
// very different trim on its built-in speakers than on AirPods (Bluetooth
// adds 100–250 ms the driver does not fully report). The name-only key is
// the older format, still read as a fallback.
const offsetKey = (name: string, output?: string | null) => OFFSET_KEY + name + (output ? `\u0001${output}` : "");
function readNum(key: string): number | null {
  try {
    const v = localStorage.getItem(key);
    return v === null ? null : Number(v);
  } catch {
    return null;
  }
}
export function savedOffset(name: string, output?: string | null): number | null {
  return (output ? readNum(offsetKey(name, output)) : null) ?? readNum(offsetKey(name));
}
export function savedVolume(name: string): { volume: number; muted: boolean } | null {
  const v = localStorage.getItem(VOLUME_KEY + name);
  if (v === null) return null;
  const [vol, m] = v.split(",");
  return { volume: Number(vol), muted: m === "1" };
}
function saveOffset(name: string, ms: number, output?: string | null) {
  try {
    for (const key of output ? [offsetKey(name, output), offsetKey(name)] : [offsetKey(name)]) {
      if (ms === 0) localStorage.removeItem(key);
      else localStorage.setItem(key, String(ms));
    }
  } catch {}
}
function saveVolume(name: string, volume: number, muted: boolean) {
  if (volume === 1 && !muted) localStorage.removeItem(VOLUME_KEY + name);
  else localStorage.setItem(VOLUME_KEY + name, `${volume},${muted ? 1 : 0}`);
}

/** All devices in this session, the sender's own speakers first. */
export function allDevices(s: LiveStatus | null): LiveDevice[] {
  if (!s) return [];
  return s.local ? [s.local, ...s.devices] : s.devices;
}

let timer: ReturnType<typeof setInterval> | undefined;
let lastDelayEdit = 0;
/** Called with the session's real shared delay; the UI shows it unless the user is dragging. */
export const delaySync = { apply: (_ms: number) => {} };
const restored = new Set<string>();
/** Per device id: the output it was on and the offset we last saw or set. */
const seen = new Map<string, { output: string; offset: number; quietUntil: number }>();

function fail(e: unknown) {
  if (e instanceof NotInTauriError) live.notTauri = true;
  else live.error = String(e);
}

async function poll() {
  try {
    const s = await liveApi.status();
    overlayInFlight(s);
    live.status = s;
    if (s.role === "sender" && Date.now() - lastDelayEdit > 1500) delaySync.apply(s.baseDelayMs || s.targetDelayMs);
    const all = allDevices(s);
    // Re-apply each device's remembered trim and level the first time it
    // shows up. On the sender, also set its OS volume to the master (a
    // device that joins later follows the master like the rest). A receiver
    // does not push its own stored master on join: the sender's master
    // reaches it at the same moment and the two would race.
    for (const d of all) {
      trackOffset(d);
      if (restored.has(d.id)) continue;
      restored.add(d.id);
      const v = effectiveVolume(d.name);
      if (Math.abs(v.volume - d.volume) > 0.005 || v.muted !== d.muted) apply(d.id, v.volume, v.muted);
      if (s.role === "sender") applySys(d.id);
    }
    if (![...all, ...(s.peers ?? [])].some((d) => d.id === live.selected)) live.selected = s.devices[0]?.id ?? s.local?.id ?? null;
    syncLayout(s);
    syncWatermark(s);
    // Keep looking for the remembered sender while idle, so auto-connect
    // fires even when the sender starts after this app.
    if (live.autoConnect && s.role === "idle" && !live.scanning && Date.now() - lastScanAt > IDLE_SCAN_MS) void scan();
  } catch (e) {
    fail(e);
    stopPolling();
  }
}

// ── Room layout shared by every device in the session ──
// The sender's copy is authoritative. A newer version from it replaces ours;
// our own edits are sent to it (debounced) and come back to everyone. A
// sender that has no copy yet starts the session with its own layout.
let layoutApplied = 0;
setPublisher((json) => {
  if ((live.status?.role ?? "idle") === "idle") return;
  debounce("layout", () => liveApi.setLayout(json).catch(fail));
});
function syncLayout(s: LiveStatus) {
  if (s.role === "idle") {
    layoutApplied = 0;
    return;
  }
  const names = allDevices(s).map((d) => d.name);
  setKnownNames(names);
  if (s.role === "sender") {
    // Publish the roster with the layout; a device joining or leaving
    // (e.g. the sender adding a Bluetooth speaker) republishes so
    // receivers learn the new group.
    if (setSharedRoster(names) && layoutApplied > 0) {
      debounce("layout", () => liveApi.setLayout(sharedJson()).catch(fail));
    }
  }
  if (s.layoutVersion > layoutApplied && s.layout) {
    layoutApplied = s.layoutVersion;
    applyShared(s.layout);
  } else if (s.role === "sender" && s.layoutVersion === 0 && layoutApplied === 0) {
    layoutApplied = -1; // pushed once; the next poll picks up version 1
    liveApi.setLayout(sharedJson()).catch(fail);
  } else if (s.layoutVersion < layoutApplied) {
    layoutApplied = 0; // a new session restarted the numbering
  }
}

let platformChecked = false;
async function checkPlatform() {
  if (platformChecked) return;
  platformChecked = true;
  const info = await import("./api").then((m) => m.appInfo()).catch(() => null);
  // Lets CSS pick platform type sizes (see tokens.css, iOS Dynamic Type).
  if (info?.os) document.documentElement.dataset.os = info.os;
  if (info?.os === "ios" || info?.os === "android") {
    live.canSend = false;
    live.tab = "receive";
  }
}

export function startPolling() {
  checkPlatform();
  if (timer || !inApp()) {
    live.notTauri = !inApp();
    return;
  }
  poll();
  timer = setInterval(poll, 300);
  if (live.peers.length === 0) scan();
}

export function stopPolling() {
  clearInterval(timer);
  timer = undefined;
}

export async function scan() {
  if (live.scanning) return;
  live.scanning = true;
  lastScanAt = Date.now();
  try {
    live.peers = await liveApi.devices();
    const senders = live.peers.filter((p) => p.role === "sender");
    if (!live.pick && senders.length === 1) live.pick = senders[0].addr;
    maybeAutoJoin();
  } catch (e) {
    fail(e);
  } finally {
    live.scanning = false;
  }
}

/** Join the last sender if it is visible and we are idle. */
function maybeAutoJoin() {
  if (!live.autoConnect) return;
  if (live.status?.role !== "idle") return;
  const s = lastSender();
  // Without a usable remembered code (e.g. a sender that restarted with a
  // new one before this device persisted codes) auto-join cannot work; the
  // user joins manually once and the new code is remembered.
  if (!s?.code || !/^\d{6}$/.test(s.code)) return;
  const last = autoJoinAttempted.get(s.addr) ?? 0;
  if (Date.now() - last < AUTOJOIN_RETRY_MS) return;
  const peer = live.peers.find((p) => p.role === "sender" && (p.addr === s.addr || p.name === s.name));
  if (!peer) return;
  autoJoinAttempted.set(s.addr, Date.now());
  const me = live.status?.name ?? "";
  void act(() =>
    liveApi.startReceiver({
      addr: peer.addr,
      code: s.code as string,
      senderName: peer.name,
      offsetMs: savedOffset(me) ?? 0,
      volume: effectiveVolume(me).volume,
    }),
  ).then((ok) => {
    if (ok) return;
    // The join failed — most likely the remembered code no longer matches
    // this sender. Drop the stored code so the user is asked for the
    // current one, and stop auto-joining until they join successfully.
    const cur = lastSender();
    if (cur) localStorage.setItem(LAST_SENDER_KEY, JSON.stringify({ name: cur.name, addr: cur.addr }));
    autoJoinAttempted.clear();
  });
}

/** Run an action against the live service; resolves false if it failed. */
async function act(f: () => Promise<void>): Promise<boolean> {
  live.busy = true;
  live.error = "";
  restored.clear();
  seen.clear();
  try {
    await f();
    await poll();
    return true;
  } catch (e) {
    fail(e);
    return false;
  } finally {
    live.busy = false;
  }
}

const AV_TRIM_KEY = "crossfeed.avTrim";
/** Lip-sync trim (ms) on top of the measured delay, remembered per machine. */
export function savedAvTrim(): number {
  const v = Number(localStorage.getItem(AV_TRIM_KEY) ?? 0);
  return Number.isFinite(v) ? Math.max(-500, Math.min(500, v)) : 0;
}
export function setAvTrim(ms: number) {
  ms = Math.max(-500, Math.min(500, Math.round(ms)));
  localStorage.setItem(AV_TRIM_KEY, String(ms));
  if (live.status) live.status.avTrimMs = ms;
  liveApi.setAvTrim(ms).catch(fail);
}

export const startSend = (delayMs: number) =>
  act(async () => {
    await liveApi.setAvTrim(savedAvTrim()).catch(() => {});
    return liveApi.startSender({ source: live.source, delayMs, localOffsetMs: 0, localVolume: 1, code: senderCode() });
  });

export function join() {
  const addr = live.manualAddr.trim() || live.pick;
  if (!addr) {
    live.error = "Pick a sender or type its address.";
    return;
  }
  const peer = live.peers.find((p) => p.addr === addr);
  const me = live.status?.name ?? "";
  const name = peer?.name ?? addr;
  return act(() => {
    rememberSender(name, addr, live.code);
    return liveApi.startReceiver({ addr, code: live.code, senderName: name, offsetMs: savedOffset(me) ?? 0, volume: effectiveVolume(me).volume });
  });
}

export const stop = () => act(() => liveApi.stop());

const pending = new Map<string, ReturnType<typeof setTimeout>>();
function debounce(key: string, f: () => void) {
  clearTimeout(pending.get(key));
  pending.set(key, setTimeout(f, 120));
}

function find(id: string) {
  return allDevices(live.status).find((x) => x.id === id);
}

/**
 * Keep each device's trim tied to the output it plays on. When a device
 * first appears, or switches output (say speakers → AirPods), restore the
 * trim remembered for that output. Otherwise, when the trim changes under
 * us (calibration, the servo following a Bluetooth latency jump), remember
 * it, so the next session on that output starts where this one ended.
 */
function trackOffset(d: LiveDevice) {
  const now = Date.now();
  const prev = seen.get(d.id);
  if (!prev || prev.output !== d.output) {
    const o = savedOffset(d.name, d.output);
    if (o !== null && Math.abs(o - d.offsetMs) > 0.05) {
      liveApi.setOffset(d.id, o).catch(fail);
      seen.set(d.id, { output: d.output, offset: o, quietUntil: now + 2000 });
      return;
    }
    seen.set(d.id, { output: d.output, offset: d.offsetMs, quietUntil: now });
    return;
  }
  if (now < prev.quietUntil) return; // our own write is still landing
  if (Math.abs(d.offsetMs - prev.offset) > 0.05) {
    prev.offset = d.offsetMs;
    saveOffset(d.name, d.offsetMs, d.output);
  }
}

export function setOffset(id: string, name: string, ms: number) {
  const d = find(id);
  saveOffset(name, ms, d?.output);
  const s = seen.get(id);
  if (s) Object.assign(s, { offset: ms, quietUntil: Date.now() + 2000 });
  if (d) d.offsetMs = ms; // optimistic; the next poll confirms
  debounce("o" + id, () => liveApi.setOffset(id, ms).catch(fail));
}

// ── Volume: master + per-device ──
// The master is every device's real output volume: it sets the operating
// system's volume of the output each device plays on (master 100 % = the
// speaker at 100 %). A device whose output has no OS volume control applies
// it as gain instead. Each device's own slider is Crossfeed's gain on top
// (its balance in the group), remembered per device name across sessions.
// Muted if either the master or the device is muted.
export const master = $state({
  value: clamp01(Number(localStorage.getItem(MASTER_KEY) ?? "1") || 0),
  muted: localStorage.getItem(MASTER_KEY + ".muted") === "1",
});

function clamp01(x: number) {
  return Math.min(1, Math.max(0, x));
}

/** A device's own level (its gain in Crossfeed), from storage; 1 if never set. */
function baseOf(name: string): number {
  return savedVolume(name)?.volume ?? 1;
}

/** The device's own mute (independent of the master mute). */
function ownMuted(name: string): boolean {
  return savedVolume(name)?.muted ?? false;
}

/** The level and mute to send to a device's own slider/gain right now. */
export function effectiveVolume(name: string): { volume: number; muted: boolean } {
  return { volume: clamp01(baseOf(name)), muted: master.muted || ownMuted(name) };
}

/**
 * Levels just sent but not yet echoed back by the device (a remote receiver
 * reports ~10×/s). Polls keep showing these so a slider doesn't jump back.
 */
const inFlight = new Map<string, { volume: number; muted: boolean; until: number }>();

function apply(id: string, volume: number, muted: boolean) {
  inFlight.set(id, { volume, muted, until: Date.now() + 2000 });
  const d = find(id);
  if (d) {
    d.volume = volume;
    d.muted = muted;
  }
  debounce("v" + id, () => liveApi.setVolume(id, volume, muted).catch(fail));
}

/** Overlay levels still in flight onto a fresh status. */
function overlayInFlight(s: LiveStatus) {
  const now = Date.now();
  for (const d of allDevices(s)) {
    const f = inFlight.get(d.id);
    if (!f) continue;
    const echoed = Math.abs(f.volume - d.volume) < 0.005 && f.muted === d.muted;
    if (echoed || now > f.until) inFlight.delete(d.id);
    else {
      d.volume = f.volume;
      d.muted = f.muted;
    }
  }
}

/** A device's own slider / mute button. */
export function setVolume(id: string, name: string, volume: number, muted: boolean) {
  saveVolume(name, clamp01(volume), muted);
  apply(id, clamp01(volume), muted || master.muted);
}

/** Set a device's OS output volume to the master level. */
function applySys(id: string) {
  const level = master.value;
  debounce("s" + id, () => liveApi.setSysVolume(id, level).catch(fail));
}

/** Push the master to every device (OS volume, and mute via its gain). */
function applyMaster() {
  for (const d of allDevices(live.status)) {
    const e = effectiveVolume(d.name);
    apply(d.id, e.volume, e.muted);
    applySys(d.id);
  }
}

/** Set the master level (0–1): every device's OS output volume. */
export function setMaster(value: number) {
  master.value = clamp01(value);
  master.muted = false;
  localStorage.setItem(MASTER_KEY, String(master.value));
  localStorage.setItem(MASTER_KEY + ".muted", "0");
  applyMaster();
}

/** Mute / unmute everything; levels are kept so unmuting restores them. */
export function setMasterMuted(muted: boolean) {
  master.muted = muted;
  localStorage.setItem(MASTER_KEY + ".muted", muted ? "1" : "0");
  for (const d of allDevices(live.status)) {
    const e = effectiveVolume(d.name);
    apply(d.id, e.volume, e.muted);
  }
}

/** VolumeControl handler: a click with an unchanged level is the mute button. */
export function masterChange(volume: number, muted: boolean) {
  if (muted !== master.muted && Math.abs(volume - master.value) < 0.005) setMasterMuted(muted);
  else setMaster(volume);
}

export async function loadOutputs() {
  try {
    live.outputs = await liveApi.outputs();
  } catch (e) {
    fail(e);
  }
}

export function setOutput(id: string, name: string | null) {
  liveApi.setOutput(id, name).then(poll).catch(fail);
}

/** Receiver: also play on another speaker of this computer, in sync. */
export async function addOutput(name: string) {
  live.busy = true;
  live.error = "";
  try {
    await liveApi.addOutput(name);
    await poll();
  } catch (e) {
    fail(e);
  } finally {
    live.busy = false;
  }
}

export function removeOutput(id: string) {
  liveApi.removeOutput(id).then(poll).catch(fail);
}

/** Receiver: whether this computer's own output plays too (mute, level kept). */
export function setPlayHere(on: boolean) {
  const me = live.status?.devices.find((d) => d.kind === "self");
  if (me) setVolume(me.id, me.name, me.volume, !on);
}

// ── Inaudible watermark (experimental) ──
// A per-app preference: every send session starts with it as last chosen.
const WATERMARK_KEY = "crossfeed.watermark";
export const watermarkPref = $state({ on: readPref() });
function readPref(): boolean {
  try {
    return localStorage.getItem(WATERMARK_KEY) === "1";
  } catch {
    return false;
  }
}
function syncWatermark(s: LiveStatus) {
  if (s.role !== "sender" || !s.watermark) return;
  if (s.watermark.enabled !== watermarkPref.on) liveApi.setWatermark(watermarkPref.on).catch(() => {});
}
export function setWatermark(on: boolean) {
  watermarkPref.on = on;
  try {
    localStorage.setItem(WATERMARK_KEY, on ? "1" : "0");
  } catch {}
  if (live.status?.watermark) live.status.watermark.enabled = on;
  liveApi.setWatermark(on).then(poll).catch(fail);
}

export function setAutoDelay(on: boolean) {
  if (live.status) live.status.autoDelay = on;
  liveApi.setAutoDelay(on).then(poll).catch(fail);
}

export function setDelay(ms: number) {
  lastDelayEdit = Date.now();
  debounce("delay", () => liveApi.setDelay(ms).catch(fail));
}
