// Live session store: polls the backend, remembers per-device offset and volume.
import { liveApi, inApp, NotInTauriError, type LiveDevice, type LivePeer, type LiveStatus } from "./api";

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

function lastSender(): { name: string; addr: string; code: string } | null {
  try {
    const s = JSON.parse(localStorage.getItem(LAST_SENDER_KEY) ?? "");
    if (s && typeof s.addr === "string" && typeof s.code === "string") {
      live.remembered = { name: s.name ?? s.addr, addr: s.addr };
      return s;
    }
  } catch {
    /* not set */
  }
  return null;
}

const autoJoinAttempted = new Set<string>();
export function savedOffset(name: string): number | null {
  const v = localStorage.getItem(OFFSET_KEY + name);
  return v === null ? null : Number(v);
}
export function savedVolume(name: string): { volume: number; muted: boolean } | null {
  const v = localStorage.getItem(VOLUME_KEY + name);
  if (v === null) return null;
  const [vol, m] = v.split(",");
  return { volume: Number(vol), muted: m === "1" };
}
function saveOffset(name: string, ms: number) {
  if (ms === 0) localStorage.removeItem(OFFSET_KEY + name);
  else localStorage.setItem(OFFSET_KEY + name, String(ms));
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

function fail(e: unknown) {
  if (e instanceof NotInTauriError) live.notTauri = true;
  else live.error = String(e);
}

async function poll() {
  try {
    const s = await liveApi.status();
    live.status = s;
    if (s.role === "sender" && Date.now() - lastDelayEdit > 1500) delaySync.apply(s.baseDelayMs || s.targetDelayMs);
    const all = allDevices(s);
    // Re-apply each device's remembered trim and volume the first time it shows up.
    for (const d of all) {
      if (restored.has(d.id)) continue;
      restored.add(d.id);
      const o = savedOffset(d.name);
      if (o !== null && Math.abs(o - d.offsetMs) > 0.05) liveApi.setOffset(d.id, o).catch(fail);
      const v = savedVolume(d.name);
      if (v && (Math.abs(v.volume - d.volume) > 0.005 || v.muted !== d.muted)) liveApi.setVolume(d.id, v.volume, v.muted).catch(fail);
    }
    if (!all.some((d) => d.id === live.selected)) live.selected = s.devices[0]?.id ?? s.local?.id ?? null;
  } catch (e) {
    fail(e);
    stopPolling();
  }
}

let platformChecked = false;
async function checkPlatform() {
  if (platformChecked) return;
  platformChecked = true;
  const info = await import("./api").then((m) => m.appInfo()).catch(() => null);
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
  if (!s) return;
  if (autoJoinAttempted.has(s.addr)) return;
  const peer = live.peers.find((p) => p.role === "sender" && (p.addr === s.addr || p.name === s.name));
  if (!peer) return;
  autoJoinAttempted.add(s.addr);
  const me = live.status?.name ?? "";
  void act(() =>
    liveApi.startReceiver({
      addr: peer.addr,
      code: s.code,
      senderName: peer.name,
      offsetMs: savedOffset(me) ?? 0,
      volume: savedVolume(me)?.volume ?? 1,
    }),
  );
}

async function act(f: () => Promise<void>) {
  live.busy = true;
  live.error = "";
  restored.clear();
  try {
    await f();
    await poll();
  } catch (e) {
    fail(e);
  } finally {
    live.busy = false;
  }
}

export const startSend = (delayMs: number) =>
  act(() => liveApi.startSender({ source: live.source, delayMs, localOffsetMs: 0, localVolume: 1 }));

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
    return liveApi.startReceiver({ addr, code: live.code, senderName: name, offsetMs: savedOffset(me) ?? 0, volume: savedVolume(me)?.volume ?? 1 });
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

export function setOffset(id: string, name: string, ms: number) {
  saveOffset(name, ms);
  const d = find(id);
  if (d) d.offsetMs = ms; // optimistic; the next poll confirms
  debounce("o" + id, () => liveApi.setOffset(id, ms).catch(fail));
}

export function setVolume(id: string, name: string, volume: number, muted: boolean) {
  saveVolume(name, volume, muted);
  // Keep the master fader's base in sync: a per-device edit means "this is
  // the level I want at master 100 %". Master-driven writes skip this.
  if (!muted && !applyingMaster) baseVolume.set(id, master.value > 0.02 ? clamp01(volume / master.value) : 1);
  const d = find(id);
  if (d) {
    d.volume = volume;
    d.muted = muted;
  }
  debounce("v" + id, () => liveApi.setVolume(id, volume, muted).catch(fail));
}

// ── Master volume: one fader that scales every device together ──
// Non-destructive: each device's level at master 100 % is remembered, so
// dragging the master down and back up restores the previous balance.
export const master = $state({
  value: clamp01(Number(localStorage.getItem(MASTER_KEY) ?? "1") || 0),
  muted: false,
});
/** Base volume per device id — its level when the master is at 100 %. */
const baseVolume = new Map<string, number>();
/** True while setMaster / setMasterMuted writes device volumes. */
let applyingMaster = false;

function clamp01(x: number) {
  return Math.min(1, Math.max(0, x));
}

function baseOf(id: string, current: number) {
  if (!baseVolume.has(id)) baseVolume.set(id, current);
  return baseVolume.get(id)!;
}

/** Set the master level (0–1) and rescale every device. */
export function setMaster(value: number) {
  master.value = clamp01(value);
  master.muted = false;
  localStorage.setItem(MASTER_KEY, String(master.value));
  applyingMaster = true;
  try {
    for (const d of allDevices(live.status)) {
      setVolume(d.id, d.name, clamp01(baseOf(d.id, d.volume) * master.value), false);
    }
  } finally {
    applyingMaster = false;
  }
}

/** Mute / unmute everything; levels are kept so unmuting restores them. */
export function setMasterMuted(muted: boolean) {
  master.muted = muted;
  applyingMaster = true;
  try {
    for (const d of allDevices(live.status)) {
      baseOf(d.id, d.volume);
      setVolume(d.id, d.name, d.volume, muted);
    }
  } finally {
    applyingMaster = false;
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

export function setAutoDelay(on: boolean) {
  if (live.status) live.status.autoDelay = on;
  liveApi.setAutoDelay(on).then(poll).catch(fail);
}

export function setDelay(ms: number) {
  lastDelayEdit = Date.now();
  debounce("delay", () => liveApi.setDelay(ms).catch(fail));
}
