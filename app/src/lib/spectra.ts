// Fast spectrum feed for smooth display. Polled ~15×/s outside Svelte's
// reactivity (canvases read it in their own animation frames), so frames
// never trigger re-renders of the page.
import { liveApi, inApp } from "./api";

export interface Frame {
  bands: Float32Array; // 0–1
  muted: boolean;
  at: number;
}

export const frames = new Map<string, Frame>();
let running = false;

function put(id: string, bands: number[], muted: boolean) {
  const f = frames.get(id) ?? { bands: new Float32Array(24), muted, at: 0 };
  for (let i = 0; i < 24; i++) f.bands[i] = (bands[i] ?? 0) / 255;
  f.muted = muted;
  f.at = performance.now();
  frames.set(id, f);
}

async function loop() {
  while (running) {
    const t = performance.now();
    try {
      const s = await liveApi.spectra();
      if (s.source) put("source", s.source, false);
      for (const d of s.devices) put(d.id, d.bands, d.muted);
    } catch {
      /* session ended or not in app; keep trying quietly */
    }
    await new Promise((r) => setTimeout(r, Math.max(15, 66 - (performance.now() - t))));
  }
}

export function startSpectra() {
  if (running || !inApp()) return;
  running = true;
  loop();
}

export function stopSpectra() {
  running = false;
  frames.clear();
}

/** Per-canvas smoother: fast attack, slower release, at display rate. */
export class Smoother {
  v = new Float32Array(24);
  muted = false;
  step(id: string, dt: number): Float32Array {
    const f = frames.get(id);
    const stale = !f || performance.now() - f.at > 1500;
    const atk = 1 - Math.exp(-dt / 0.035);
    const rel = 1 - Math.exp(-dt / 0.18);
    for (let i = 0; i < 24; i++) {
      const target = stale ? 0 : f!.bands[i];
      const k = target > this.v[i] ? atk : rel;
      this.v[i] += (target - this.v[i]) * k;
    }
    this.muted = !!f?.muted;
    return this.v;
  }
}

/** Resolve a CSS colour (incl. var()) to rgb components. */
export function cssRgb(el: Element, v: string): [number, number, number] {
  const probe = document.createElement("span");
  probe.style.color = v;
  el.appendChild(probe);
  const m = getComputedStyle(probe).color.match(/[\d.]+/g) ?? ["0", "0", "0"];
  probe.remove();
  return [+m[0], +m[1], +m[2]];
}
