<script lang="ts">
  // Live "emitted audio" for one device: a scrolling spectrogram of what it
  // is playing (low frequencies at the bottom, newest at the right edge).
  // Every row scrolls on the same clock, so devices can be compared.
  import { onMount } from "svelte";
  import { Smoother, cssRgb } from "../lib/spectra";

  interface Props {
    id: string;
    windowS?: number;
    height?: number;
    label?: string;
  }
  let { id, windowS = 8, height = 40, label = "" }: Props = $props();
  let canvas: HTMLCanvasElement | undefined = $state();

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

<canvas bind:this={canvas} style:height="{height}px" aria-label={label}></canvas>

<style>
  canvas { display: block; width: 100%; }
</style>
