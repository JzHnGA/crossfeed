<script lang="ts">
  // Per-device output level. 0–100 %, gain = (v/100)² so the slider feels
  // even; mute keeps the level so unmuting restores it.
  import { t } from "../lib/i18n.svelte";

  interface Props {
    volume: number;
    muted: boolean;
    onchange: (volume: number, muted: boolean) => void;
  }
  let { volume, muted, onchange }: Props = $props();
  let pct = $derived(Math.round(volume * 100));
</script>

<div class="vol">
  <button
    class="mute"
    class:on={muted}
    onclick={() => onchange(volume, !muted)}
    aria-pressed={muted}
    aria-label={muted ? t("volume.unmute") : t("volume.mute")}
    title={muted ? t("volume.unmute") : t("volume.mute")}
  >
    <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
      <path d="M2 6h3l4-3v10l-4-3H2z" fill="currentColor" />
      {#if muted}
        <path d="M11 6l4 4M15 6l-4 4" stroke="currentColor" stroke-width="1.6" />
      {:else}
        <path d="M11 5.5a3.5 3.5 0 0 1 0 5" fill="none" stroke="currentColor" stroke-width="1.6" />
      {/if}
    </svg>
  </button>
  <input
    type="range"
    min="0"
    max="100"
    step="1"
    value={pct}
    oninput={(e) => onchange(+e.currentTarget.value / 100, false)}
    aria-label={t("volume.label")}
    aria-valuetext="{pct} %"
    class:dim={muted}
  />
  <span class="pct num" class:dim={muted}>{muted ? t("volume.muted") : `${pct}%`}</span>
</div>

<style>
  .vol { display: flex; align-items: center; gap: var(--ef-space-3); }
  .mute {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    flex: none;
    border: 0;
    background: var(--control-dark);
    color: var(--text-strong);
    cursor: pointer;
    -webkit-mask: linear-gradient(-45deg, transparent calc(var(--ef-cut) - 0.5px), #000 var(--ef-cut));
    mask: linear-gradient(-45deg, transparent calc(var(--ef-cut) - 0.5px), #000 var(--ef-cut));
    transition: transform var(--ef-dur-micro) var(--ef-ease);
  }
  .mute:active { transform: translateY(1px); }
  /* Muted is a warning-level state: yellow ground, ink icon */
  .mute.on { background: var(--warn); color: var(--on-warn); }
  input { flex: 1; min-width: 0; accent-color: var(--text-strong); }
  .pct { width: 52px; text-align: right; font-size: var(--ef-fs-caption); color: var(--text-strong); }
  .dim { opacity: 0.5; }
</style>
