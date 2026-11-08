<script lang="ts">
  // Live "emitted audio" for one device: a scrolling spectrogram of what it
  // is playing (low frequencies at the bottom, newest at the right edge).
  // Every row scrolls on the same clock, so devices can be compared.
  //
  // The engine's sync-error estimate overlays the same guide language as
  // the simulation's spectrogram: a dashed line at the right edge is the
  // shared schedule ("now"); a solid line sits to its left by however late
  // this device is playing, with a hatched span in between. Green = in
  // sync, amber = near the limit, red = over it.
  import { onMount } from "svelte";
  import { Smoother, cssRgb } from "../lib/spectra";
  import type { Level } from "../lib/levels";

  interface Props {
    id: string;
    windowS?: number;
    height?: number;
    label?: string;
    /** Engine sync-error estimate (µs). Positive = playing late; null = unmeasured. */
    errorUs?: number | null;
    level?: Level;
  }
  let { id, windowS = 8, height = 40, label = "", errorUs = null, level = "normal" }: Props = $props();
  let canvas: HTMLCanvasElement | undefined = $state();

  // Error lens: the full width spans ±8 ms, anchored at the right edge.
  const LENS_US = 8000;
  let actualPct = $derived(errorUs !== null ? 100 - Math.max(-100, Math.min(100, (errorUs / LENS_US) * 100)) : null);
  let showGap = $derived(actualPct !== null && Math.abs(100 - actualPct) > 0.5);

  onMount(() => {
    const c = canvas!;
    const ctx = c.getContext("2d")!;
    const sm = new Smoother();
    let raf = 0;
    let last = performance.now();
    let acc = 0;
    let ramp: [number, number, number][] = [];
    const theme = () => {
      ramp = [cssRgb(c, "var(--surface-void)"), cssRgb(c, "var(--data)"), cssRgb(c, "var(--text-strong)")];
      ctx.fillStyle = `rgb(${ramp[0]})`;
      ctx.fillRect(0, 0, c.width, c.height);
    };
    const color = (v: number, muted: boolean) => {
      if (muted) v *= 0.35;
      const [lo, hi, f] = v < 0.6 ? [ramp[0], ramp[1], v / 0.6] : [ramp[1], ramp[2], (v - 0.6) / 0.4];
      return `rgb(${lo[0] + (hi[0] - lo[0]) * f},${lo[1] + (hi[1] - lo[1]) * f},${lo[2] + (hi[2] - lo[2]) * f})`;
    };
    const resize = () => {
      const dpr = devicePixelRatio || 1;
      const W = Math.max(1, Math.round(c.clientWidth * dpr)), H = Math.max(1, Math.round(height * dpr));
      if (c.width !== W || c.height !== H) {
        c.width = W;
        c.height = H;
        theme();
      }
    };
    resize();
    const ro = new ResizeObserver(resize);
    ro.observe(c);
    const mo = new MutationObserver(theme);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    const mq = matchMedia("(prefers-color-scheme: light)");
    mq.addEventListener("change", theme);

    const draw = (now: number) => {
      const dt = Math.min(0.25, (now - last) / 1000);
      last = now;
      const v = sm.step(id, dt);
      const W = c.width, H = c.height;
      acc += (dt * W) / windowS;
      const n = Math.floor(acc);
      if (n > 0) {
        acc -= n;
        ctx.drawImage(c, n, 0, W - n, H, 0, 0, W - n, H);
        const rowH = H / 24;
        for (let i = 0; i < 24; i++) {
          ctx.fillStyle = color(v[i], sm.muted);
          ctx.fillRect(W - n, H - (i + 1) * rowH, n, Math.ceil(rowH));
        }
      }
      raf = requestAnimationFrame(draw);
    };
    raf = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      mo.disconnect();
      mq.removeEventListener("change", theme);
    };
  });
</script>

<div class="fall {level}" style:height="{height}px" role="img" aria-label={label}>
  <canvas bind:this={canvas}></canvas>
  <!-- Shared schedule: where every device should be right now -->
  <span class="ideal" aria-hidden="true"></span>
  {#if showGap && actualPct !== null}
    <span class="gap" style:left="{Math.min(actualPct, 100)}%" style:width="{Math.abs(100 - actualPct)}%" aria-hidden="true"></span>
  {/if}
  {#if actualPct !== null}
    <span class="actual" style:left="{actualPct}%" aria-hidden="true"></span>
  {/if}
</div>

<style>
  .fall {
    position: relative;
    width: 100%;
    background: var(--surface-void);
    overflow: hidden;
  }
  canvas { display: block; width: 100%; height: 100%; }
  .ideal {
    position: absolute;
    top: 0;
    bottom: 0;
    right: 0;
    width: 0;
    border-left: 1px dashed var(--text-strong);
    opacity: 0.7;
  }
  /* How late this device is playing (positive error) */
  .actual {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 2px;
    margin-left: -1px;
    background: var(--locked);
  }
  .warn .actual { background: var(--warn); }
  .critical .actual { background: var(--critical); }
  /* Error span between the two, hatched so it reads without colour */
  .gap {
    position: absolute;
    top: 0;
    bottom: 0;
    color: var(--locked);
    background: var(--ef-hatch);
    opacity: 0.55;
  }
  .warn .gap { color: var(--warn); }
  .critical .gap { color: var(--critical); }
</style>
