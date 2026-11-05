<script lang="ts">
  // One device's emitted audio as a spectrogram on the shared time axis.
  // t = 0 is where the burst *should* start on every speaker (dashed line).
  // The marker shows where this device actually played it, measured by the
  // engine; the gap between them is the sync error you would hear.
  import { onMount } from "svelte";
  import { spectrogram } from "../lib/fft";
  import type { Level } from "../lib/levels";

  interface Props {
    samples: number[];
    sampleRate: number;
    startS: number;
    /** Where this device's onset landed (s, relative to ideal). null = reference row / unmeasured. */
    actualS?: number | null;
    level?: Level;
    height?: number;
    label?: string;
  }
  let { samples, sampleRate, startS, actualS = null, level = "normal", height = 40, label = "" }: Props = $props();

  let canvas: HTMLCanvasElement | undefined = $state();
  let themeTick = $state(0);

  let spec = $derived(spectrogram(samples, sampleRate));
  let durS = $derived(samples.length / sampleRate);
  let pct = (s: number) => ((s - startS) / durS) * 100;
  // The canvas covers only the columns with a full analysis window.
  let canvasLeft = $derived(((spec.firstCentre - spec.hop / 2) / samples.length) * 100);
  let canvasWidth = $derived(((spec.columns * spec.hop) / samples.length) * 100);

  function rgb(v: string): [number, number, number] {
    const probe = document.createElement("span");
    probe.style.color = v;
    document.body.appendChild(probe);
    const m = getComputedStyle(probe).color.match(/\d+(\.\d+)?/g) ?? ["0", "0", "0"];
    probe.remove();
    return [+m[0], +m[1], +m[2]];
  }

  $effect(() => {
    void themeTick;
    if (!canvas) return;
    const { v, columns, rows } = spec;
    const stops = [rgb("var(--surface-void)"), rgb("var(--data)"), rgb("var(--text-strong)")];
    canvas.width = columns;
    canvas.height = rows;
    const ctx = canvas.getContext("2d")!;
    const img = ctx.createImageData(columns, rows);
    for (let c = 0; c < columns; c++) {
      for (let r = 0; r < rows; r++) {
        const x = v[c * rows + r];
        const [lo, hi, f] = x < 0.6 ? [stops[0], stops[1], x / 0.6] : [stops[1], stops[2], (x - 0.6) / 0.4];
        const o = ((rows - 1 - r) * columns + c) * 4; // low frequencies at the bottom
        img.data[o] = lo[0] + (hi[0] - lo[0]) * f;
        img.data[o + 1] = lo[1] + (hi[1] - lo[1]) * f;
        img.data[o + 2] = lo[2] + (hi[2] - lo[2]) * f;
        img.data[o + 3] = 255;
      }
    }
    ctx.putImageData(img, 0, 0);
  });

  onMount(() => {
    const bump = () => themeTick++;
    const mo = new MutationObserver(bump);
    mo.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
    const mq = matchMedia("(prefers-color-scheme: light)");
    mq.addEventListener("change", bump);
    return () => {
      mo.disconnect();
      mq.removeEventListener("change", bump);
    };
  });

  let showGap = $derived(actualS !== null && Math.abs(actualS) > 0.0005);
</script>

<div class="spec {level}" style:height="{height}px" role="img" aria-label={label}>
  <canvas bind:this={canvas} style:left="{canvasLeft}%" style:width="{canvasWidth}%"></canvas>
  <span class="ideal" style:left="{pct(0)}%" aria-hidden="true"></span>
  {#if showGap && actualS !== null}
    <span
      class="gap"
      style:left="{Math.min(pct(0), pct(actualS))}%"
      style:width="{Math.abs(pct(actualS) - pct(0))}%"
      aria-hidden="true"
    ></span>
  {/if}
  {#if actualS !== null}
    <span class="actual" style:left="{pct(actualS)}%" aria-hidden="true"></span>
  {/if}
</div>

<style>
  .spec {
    position: relative;
    width: 100%;
    background: var(--surface-void);
    overflow: hidden;
  }
  canvas {
    position: absolute;
    top: 0;
    display: block;
    height: 100%;
  }
  /* Shared schedule: where every device should be */
  .ideal {
    position: absolute;
    top: 0;
    bottom: 0;
    width: 0;
    border-left: 1px dashed var(--text-strong);
    opacity: 0.7;
  }
  /* Where this device actually played */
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
