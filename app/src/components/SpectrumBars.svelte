<script lang="ts">
  // Live level bars for one device, drawn on a canvas every display frame
  // with attack/release smoothing (no DOM updates per frame).
  import { onMount } from "svelte";
  import { Smoother, cssRgb } from "../lib/spectra";

  interface Props {
    id: string;
    width?: number;
    height?: number;
    label?: string;
  }
  let { id, width = 120, height = 20, label = "" }: Props = $props();
  let canvas: HTMLCanvasElement | undefined = $state();

  onMount(() => {
    const c = canvas!;
    const ctx = c.getContext("2d")!;
    const sm = new Smoother();
    let raf = 0;
    let last = performance.now();
    let colors = { on: "", off: "" };
    const theme = () => {
      const a = cssRgb(c, "var(--data)");
      const b = cssRgb(c, "var(--text-disabled)");
      colors = { on: `rgb(${a})`, off: `rgb(${b})` };
    };
    theme();
    const mo = new MutationObserver(theme);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    const mq = matchMedia("(prefers-color-scheme: light)");
    mq.addEventListener("change", theme);
    const draw = (now: number) => {
      const dt = Math.min(0.1, (now - last) / 1000);
      last = now;
      const dpr = devicePixelRatio || 1;
      const W = Math.round(width * dpr), H = Math.round(height * dpr);
      if (c.width !== W || c.height !== H) {
        c.width = W;
        c.height = H;
      }
      const v = sm.step(id, dt);
      ctx.clearRect(0, 0, W, H);
      ctx.fillStyle = sm.muted ? colors.off : colors.on;
      const gap = Math.max(1, Math.round(dpr));
      const bw = (W - gap * 23) / 24;
      for (let i = 0; i < 24; i++) {
        const h = Math.max(gap, Math.round(v[i] * H));
        ctx.fillRect(Math.round(i * (bw + gap)), H - h, Math.max(1, Math.round(bw)), h);
      }
      raf = requestAnimationFrame(draw);
    };
    raf = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(raf);
      mo.disconnect();
      mq.removeEventListener("change", theme);
    };
  });
</script>

<canvas bind:this={canvas} style:width="{width}px" style:height="{height}px" aria-label={label}></canvas>

<style>
  canvas { display: block; flex: none; }
</style>
