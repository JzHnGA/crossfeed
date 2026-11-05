// Live session store: polls the backend, remembers per-device offsets.
import { liveApi, inApp, NotInTauriError, type LivePeer, type LiveStatus } from "./api";

export const live = $state({
  status: null as LiveStatus | null,
  peers: [] as LivePeer[],
  scanning: false,
  busy: false,
  error: "" as string,
  notTauri: false,
  selected: null as string | null,
  tab: "send" as "send" | "receive",
  source: "system" as "system" | "tone",
  pick: null as string | null,
  manualAddr: "",
  code: "",
});

const OFFSET_KEY = "crossfeed.offset.";
export function savedOffset(name: string): number | null {
  const v = localStorage.getItem(OFFSET_KEY + name);
  return v === null ? null : Number(v);
}
function saveOffset(name: string, ms: number) {
  if (ms === 0) localStorage.removeItem(OFFSET_KEY + name);
  else localStorage.setItem(OFFSET_KEY + name, String(ms));
}
const bare = (n: string) => n.replace(" (this device)", "");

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
    if (s.role === "sender" && Date.now() - lastDelayEdit > 1500) delaySync.apply(s.targetDelayMs);
    // Re-apply each device's remembered trim the first time it shows up.
    for (const d of s.devices) {
      if (restored.has(d.id)) continue;
      restored.add(d.id);
      const saved = savedOffset(bare(d.name));
      if (saved !== null && Math.abs(saved - d.offsetMs) > 0.05) liveApi.setOffset(d.id, saved).catch(fail);
    }
    if (!s.devices.some((d) => d.id === live.selected)) live.selected = s.devices[0]?.id ?? null;
  } catch (e) {
    fail(e);
    stopPolling();
  }
}

export function startPolling() {
  if (timer || !inApp()) {
    live.notTauri = !inApp();
    return;
  }
  poll();
  timer = setInterval(poll, 500);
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
  } catch (e) {
    fail(e);
  } finally {
    live.scanning = false;
  }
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
  act(() => liveApi.startSender({ source: live.source, delayMs, localOffsetMs: 0 }));

export function join() {
  const addr = live.manualAddr.trim() || live.pick;
  if (!addr) {
    live.error = "Pick a sender or type its address.";
    return;
  }
  const peer = live.peers.find((p) => p.addr === addr);
  const me = live.status?.name ?? "";
  return act(() =>
    liveApi.startReceiver({ addr, code: live.code, senderName: peer?.name ?? addr, offsetMs: savedOffset(me) ?? 0 }),
  );
}

export const stop = () => act(() => liveApi.stop());

const pending = new Map<string, ReturnType<typeof setTimeout>>();
function debounce(key: string, f: () => void) {
  clearTimeout(pending.get(key));
  pending.set(key, setTimeout(f, 120));
}

export function setOffset(id: string, name: string, ms: number) {
  saveOffset(bare(name), ms);
  const d = live.status?.devices.find((x) => x.id === id);
  if (d) d.offsetMs = ms; // optimistic; the next poll confirms
  debounce("o" + id, () => liveApi.setOffset(id, ms).catch(fail));
}

export function setDelay(ms: number) {
  lastDelayEdit = Date.now();
  debounce("delay", () => liveApi.setDelay(ms).catch(fail));
}
