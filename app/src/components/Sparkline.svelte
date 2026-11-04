<script lang="ts">
  // Error-over-time trace. Blue = measured quantity; dashed hairlines mark the
  // ± tolerance; points beyond it are drawn in the critical red. The warm-up
  // span is hatched so convergence is visible but not mistaken for failure.
  import { SYNC_TOLERANCE_US } from "../lib/levels";

  interface Props {
    series: [number, number][];
    durationS: number;
    warmupS: number;
    height?: number;
  }
  let { series, durationS, warmupS, height = 44 }: Props = $props();

  const W = 240;
  const tol = SYNC_TOLERANCE_US;

  // Vertical scale: at least ±2× tolerance, more if errors are larger.
  let range = $derived(Math.max(tol * 2, ...series.filter(([t]) => t >= warmupS).map(([, v]) => Math.abs(v))) * 1.1);
  let y = $derived((v: number) => height / 2 - (Math.max(-range, Math.min(range, v)) / range) * (height / 2 - 2));
  let x = (t: number) => (t / durationS) * W;
  let path = $derived(series.map(([t, v], i) => `${i ? "L" : "M"}${x(t).toFixed(1)} ${y(v).toFixed(1)}`).join(" "));
  let over = $derived(series.filter(([t, v]) => t >= warmupS && Math.abs(v) > tol));
</script>

<svg viewBox="0 0 {W} {height}" preserveAspectRatio="none" style:height="{height}px" role="img" aria-label="error trace">
  <defs>
    <pattern id="hatch" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(-60)">
      <rect width="2" height="6" fill="var(--texture)" />
    </pattern>
  </defs>
  <rect x="0" y="0" width={x(warmupS)} height={height} fill="url(#hatch)" />
  <line x1="0" x2={W} y1={y(tol)} y2={y(tol)} class="tol" />
  <line x1="0" x2={W} y1={y(-tol)} y2={y(-tol)} class="tol" />
  <line x1="0" x2={W} y1={y(0)} y2={y(0)} class="zero" />
  <path d={path} class="trace" />
  {#each over as [t, v]}
    <circle cx={x(t)} cy={y(v)} r="1.6" class="over" />
  {/each}
</svg>

<style>
  svg {
    display: block;
    width: 100%;
    overflow: visible;
  }
  .trace {
    fill: none;
    stroke: var(--data);
    stroke-width: 1.25;
    vector-effect: non-scaling-stroke;
  }
  .tol {
    stroke: var(--text-muted);
    stroke-dasharray: 2 3;
    stroke-width: 1;
    vector-effect: non-scaling-stroke;
    opacity: 0.6;
  }
  .zero {
    stroke: var(--line);
    stroke-width: 1;
    vector-effect: non-scaling-stroke;
  }
  .over {
    fill: var(--critical);
  }
</style>
