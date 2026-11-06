<script lang="ts">
  // Per-device manual trim, 0.1 ms resolution. Slider covers ±50 ms for quick
  // moves; step buttons and the field reach ±500 ms (long Bluetooth chains).
  import { t } from "../lib/i18n.svelte";

  interface Props {
    value: number;
    onchange: (ms: number) => void;
  }
  let { value, onchange }: Props = $props();

  const LIMIT = 500;
  const SLIDER = 50;

  function set(v: number) {
    const clamped = Math.max(-LIMIT, Math.min(LIMIT, Math.round(v * 10) / 10));
    onchange(clamped);
  }

  let sign = $derived(value > 0 ? "+" : value < 0 ? "−" : "±");
  let direction = $derived(value > 0 ? t("device.later") : value < 0 ? t("device.earlier") : "");
  let pct = $derived(((Math.max(-SLIDER, Math.min(SLIDER, value)) + SLIDER) / (2 * SLIDER)) * 100);
</script>

<div class="offset">
  <div class="big">
    <span class="v num">{sign}{Math.abs(value).toFixed(1)}</span><span class="u">ms</span>
    {#if direction}<span class="dir">{direction}</span>{/if}
  </div>

  <div class="track" style:--pct="{pct}%">
    <input
      type="range"
      min={-SLIDER}
      max={SLIDER}
      step="0.1"
      value={Math.max(-SLIDER, Math.min(SLIDER, value))}
      oninput={(e) => set(+e.currentTarget.value)}
      aria-label={t("device.offset")}
      aria-valuetext="{sign}{Math.abs(value).toFixed(1)} ms"
    />
    <div class="ticks" aria-hidden="true">
      <span>−50</span><span>−25</span><span>0</span><span>+25</span><span>+50</span>
    </div>
  </div>

  <div class="steps">
    <button class="step" onclick={() => set(value - 1)} aria-label="−1 ms">−1</button>
    <button class="step" onclick={() => set(value - 0.1)} aria-label="−0.1 ms">−.1</button>
    <input
      class="field num"
      type="number"
      step="0.1"
      min={-LIMIT}
      max={LIMIT}
      value={value.toFixed(1)}
      onchange={(e) => set(+e.currentTarget.value || 0)}
      aria-label="{t('device.offset')} (ms)"
    />
    <button class="step" onclick={() => set(value + 0.1)} aria-label="+0.1 ms">+.1</button>
    <button class="step" onclick={() => set(value + 1)} aria-label="+1 ms">+1</button>
    <button class="reset" onclick={() => set(0)} disabled={value === 0}>{t("device.reset")}</button>
  </div>
</div>

<style>
  .offset { display: flex; flex-direction: column; gap: var(--ef-space-3); }
  .big {
    display: flex;
    align-items: baseline;
    gap: 6px;
    color: var(--text-strong);
    font-family: var(--ef-font-latin);
    line-height: 1;
  }
  .v { font-size: var(--ef-fs-hero); font-weight: var(--ef-fw-bold); letter-spacing: -0.01em; }
  .u { font-size: var(--ef-fs-title); color: var(--text-muted); }
  .dir {
    margin-left: auto;
    font-size: var(--ef-fs-caption);
    letter-spacing: var(--ef-tracking-label);
    text-transform: uppercase;
    color: var(--text-muted);
  }

  .track { position: relative; }
  input[type="range"] {
    -webkit-appearance: none;
    appearance: none;
    width: 100%;
    height: 28px;
    margin: 0;
    background: transparent;
    cursor: pointer;
  }
  input[type="range"]::-webkit-slider-runnable-track {
    height: 4px;
    background:
      linear-gradient(var(--text-strong), var(--text-strong)) no-repeat 50% 0 / 1px 100%,
      var(--surface-raised);
  }
  input[type="range"]::-webkit-slider-thumb {
    -webkit-appearance: none;
    width: 14px;
    height: 24px;
    margin-top: -10px;
    background: var(--text-strong);
    box-shadow: 0 0 0 2px var(--surface-panel);
  }
  input[type="range"]:focus-visible { outline: none; }
  input[type="range"]:focus-visible::-webkit-slider-thumb { box-shadow: 0 0 0 2px var(--surface-panel), 0 0 0 4px var(--focus-ring); }
  .ticks {
    display: flex;
    justify-content: space-between;
    font-size: var(--ef-fs-micro);
    color: var(--text-muted);
    font-variant-numeric: tabular-nums;
  }

  .steps { display: flex; gap: 6px; align-items: center; flex-wrap: wrap; }
  .step, .reset {
    min-width: 40px;
    height: 36px;
    padding: 0 10px;
    border: 0;
    background: var(--control-dark);
    color: var(--text-strong);
    font-weight: var(--ef-fw-medium);
    font-variant-numeric: tabular-nums;
    cursor: pointer;
    -webkit-mask: linear-gradient(-45deg, transparent calc(var(--ef-cut) - 0.5px), #000 var(--ef-cut));
    mask: linear-gradient(-45deg, transparent calc(var(--ef-cut) - 0.5px), #000 var(--ef-cut));
    transition: transform var(--ef-dur-micro) var(--ef-ease), box-shadow var(--ef-dur-micro) var(--ef-ease);
  }
  .step:hover, .reset:hover:not(:disabled) { box-shadow: inset 0 0 0 1px var(--line-strong); }
  .step:active, .reset:active:not(:disabled) { transform: translateY(1px); box-shadow: inset 0 0 0 2px var(--trace); }
  .reset { margin-left: auto; background: transparent; box-shadow: inset 0 0 0 1px var(--line-strong); }
  .reset:disabled { color: var(--text-disabled); cursor: default; }
  .field {
    width: 76px;
    height: 36px;
    padding: 0 8px;
    border: 1px solid var(--line-strong);
    background: var(--surface-base);
    color: var(--text-strong);
    text-align: center;
  }
</style>
