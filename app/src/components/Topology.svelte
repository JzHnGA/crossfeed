<script lang="ts">
  // Session stage. Real connections only: sender → each receiver, drawn as
  // right-angle runs (industrial flow). A link's treatment is that receiver's
  // measured state: flowing when in sync, yellow near the limit, red beyond.
  import type { DeviceView } from "../lib/view";
  import { level, formatUs, SYNC_TOLERANCE_US, type Level } from "../lib/levels";
  import { t } from "../lib/i18n.svelte";
  import Readout from "./Readout.svelte";
  import SpectrumBars from "./SpectrumBars.svelte";

  interface Props {
    devices: DeviceView[];
    selected: string | null;
    stale: boolean;
    senderName: string;
    /** This device is a receiver: the sender node is remote. */
    remoteSender?: boolean;
    showSender?: boolean;
    /** Spectrum of the source (what everyone plays). */
    senderSpectrum?: number[] | null;
    /** Sender node can be selected (it holds this device's own speakers). */
    senderKey?: string | null;
    senderMuted?: boolean;
    emptyTitle: string;
    emptyHelp: string;
    onselect: (key: string) => void;
  }
  let { devices, selected, stale, senderName, remoteSender = false, showSender = true, senderSpectrum = null, senderKey = null, senderMuted = false, emptyTitle, emptyHelp, onselect }: Props = $props();
  let selIndex = $derived(devices.findIndex((d) => d.key === selected));

  let w = $state(800);
  let h = $state(480);

  const NODE = 22; // receiver node radius
  let sx = $derived(Math.max(56, w * 0.14));
  let sy = $derived(h / 2);
  let rx = $derived(Math.min(w * 0.52, w - 260));
  let jx = $derived(sx + (rx - sx) * 0.45);
  let ry = (i: number, n: number) => (h * (i + 1)) / (n + 1);

  function devLevel(d: DeviceView): Level {
    return level(d.maxErrorUs, SYNC_TOLERANCE_US);
  }

  function linkPath(i: number, n: number) {
    const y = ry(i, n);
    return `M${jx} ${sy} V${y} H${rx - NODE}`;
  }

  function stateText(d: DeviceView): string {
    if (d.state !== "locked" && d.state !== "underrun") return t(`state.${d.state}` as const);
    const lv = devLevel(d);
    if (lv === "critical") return t("state.out");
    if (lv === "warn") return t("state.drifting");
    return d.dropouts ? `${t("state.locked")} · ${t("state.underrun")}` : t("state.locked");
  }

  function onKey(e: KeyboardEvent, i: number) {
    const n = devices.length;
    if (e.key === "ArrowDown" || e.key === "ArrowRight") {
      e.preventDefault();
      onselect(devices[(i + 1) % n].key);
    } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
      e.preventDefault();
      onselect(devices[(i - 1 + n) % n].key);
    }
  }
</script>

<div class="stage" bind:clientWidth={w} bind:clientHeight={h}>
  <svg width={w} height={h} aria-hidden="true">
    {#if devices.length}<path d="M{sx + 30} {sy} H{jx}" class="link trunk" />{/if}
    {#each devices as d, i (d.key)}
      {@const lv = devLevel(d)}
      <path d={linkPath(i, devices.length)} class="link base" />
      <path
        d={linkPath(i, devices.length)}
        class="link {stale ? 'stale' : lv}"
        class:flow={!stale && lv === "normal"}
        class:sel={selected === d.key}
      />
    {/each}
  </svg>

  <!-- Sender -->
  {#if showSender}
  <svelte:element
    this={senderKey ? "button" : "div"}
    class="sender"
    class:pick={!!senderKey}
    class:sel={!!senderKey && selected === senderKey}
    style:left="{sx}px"
    style:top="{sy}px"
    onclick={() => senderKey && onselect(senderKey)}
    aria-pressed={senderKey ? selected === senderKey : undefined}
    aria-label={senderKey ? `${t("stage.sender")} ${senderName}` : undefined}
    role={senderKey ? undefined : "group"}
  >
    <span class="sender-node" aria-hidden="true"></span>
    <span class="sender-label">
      <span class="micro">{t("stage.sender")}{remoteSender ? "" : " · " + t("live.thisDevice")}</span>
      <span class="sender-name">{senderName}</span>
      {#if senderSpectrum}
        <span class="sender-bars"><SpectrumBars bands={senderSpectrum} muted={senderMuted} width={96} height={18} label={t("live.sourceSpectrum")} /></span>
      {/if}
    </span>
  </svelte:element>
  {/if}

  {#if devices.length === 0}
    <div class="empty" style:left="{rx - NODE}px">
      <p class="empty-title">{emptyTitle}</p>
      <p class="empty-help">{emptyHelp}</p>
    </div>
  {/if}

  <div class="receivers" role="radiogroup" aria-label={t("device.title")}>
    {#each devices as d, i (d.key)}
      {@const lv = devLevel(d)}
      {@const err = formatUs(d.errorUs, true)}
      <button
        class="rx {lv}"
        class:sel={selected === d.key}
        class:stale
        style:left="{rx - NODE}px"
        style:top="{ry(i, devices.length)}px"
        role="radio"
        aria-checked={selected === d.key}
        tabindex={selected === d.key || (selIndex < 0 && i === 0) ? 0 : -1}
        onclick={() => onselect(d.key)}
        onkeydown={(e) => onKey(e, i)}
      >
        <span class="node num">{String(i + 1).padStart(2, "0")}</span>
        <span class="info">
          <span class="name mono">{d.name}</span>
          <span class="meta">
            <span class="chip">{d.link}</span>
            <span class="state">{stateText(d)}</span>
          </span>
          {#if d.spectrum}
            <span class="rx-bars"><SpectrumBars bands={d.spectrum} muted={d.muted} width={132} height={16} label="{d.name} {t('live.spectrum')}" /></span>
          {/if}
        </span>
        <span class="err">
          <Readout value={err.value} unit={err.unit} level={stale ? "normal" : lv} size="md" />
        </span>
      </button>
    {/each}
  </div>

  {#if selIndex >= 0}
    <span class="ghost num" aria-hidden="true">{String(selIndex + 1).padStart(2, "0")}</span>
  {/if}
</div>

<style>
  .stage {
    position: relative;
    width: 100%;
    height: 100%;
    min-height: 320px;
    overflow: hidden;
  }
  svg {
    position: absolute;
    inset: 0;
  }
  .link {
    fill: none;
    stroke-width: 2;
    stroke-linejoin: miter;
    transition: stroke var(--ef-dur-panel) var(--ef-ease-out);
  }
  .link.base { stroke: var(--line); }
  .link.trunk { stroke: var(--text-muted); stroke-width: 3; }
  .link.normal { stroke: var(--locked); }
  .link.warn { stroke: var(--warn); }
  .link.critical { stroke: var(--critical); stroke-width: 2.5; }
  .link.stale { stroke: var(--text-muted); stroke-dasharray: 1 5; }
  .link.sel { stroke-width: 3; }
  .link.flow {
    stroke-dasharray: 10 6;
    animation: flow 900ms var(--ef-ease-linear-flow) infinite;
  }
  @keyframes flow {
    to { stroke-dashoffset: -16; }
  }
  @media (prefers-reduced-motion: reduce) {
    .link.flow { animation: none; stroke-dasharray: none; }
  }

  .sender {
    position: absolute;
    transform: translate(-50%, -50%);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--ef-space-2);
  }
  button.sender { border: 0; background: none; padding: 0; color: inherit; font: inherit; cursor: pointer; }
  .sender.pick:hover .sender-node { filter: brightness(1.06); }
  /* Selected sender: same yellow ring language as a selected receiver */
  .sender.sel .sender-node { box-shadow: inset 0 0 0 6px var(--surface-base), inset 0 0 0 8px var(--action), 0 0 0 3px var(--surface-base), 0 0 0 6px var(--selected); }
  .sender.pick:active .sender-node { transform: scale(var(--ef-scale-press)); }
  .sender-bars { margin-top: 6px; display: block; }
  .rx-bars { margin-top: 4px; display: block; line-height: 0; }
  .sender-node {
    width: 60px;
    height: 60px;
    background: var(--action);
    /* square = the device that owns the clock; receivers are round */
    border-radius: var(--ef-radius-panel);
    box-shadow: inset 0 0 0 6px var(--surface-base), inset 0 0 0 8px var(--action);
  }
  .sender-label {
    position: absolute;
    top: calc(100% + 10px);
    display: flex;
    flex-direction: column;
    align-items: center;
    white-space: nowrap;
  }
  .sender-name {
    font-family: var(--ef-font-mono);
    font-size: var(--ef-fs-caption);
    color: var(--text);
  }

  .receivers { position: absolute; inset: 0; pointer-events: none; }
  .rx {
    pointer-events: auto;
    position: absolute;
    transform: translateY(-50%);
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) auto;
    align-items: center;
    gap: var(--ef-space-3);
    min-width: 260px;
    max-width: calc(100% - 16px);
    padding: var(--ef-space-2) var(--ef-space-3) var(--ef-space-2) 0;
    border: 0;
    background: transparent;
    text-align: left;
    cursor: pointer;
    border-radius: var(--ef-radius-pill);
    transition: background var(--ef-dur-micro) var(--ef-ease-out), transform var(--ef-dur-micro) var(--ef-ease-out);
  }
  .rx:hover { background: var(--texture); }
  .rx:active { transform: translateY(-50%) scale(var(--ef-scale-press)); }
  .node {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border-radius: var(--ef-radius-round);
    background: var(--surface-raised);
    color: var(--text-strong);
    font-weight: var(--ef-fw-bold);
    font-size: var(--ef-fs-body);
    box-shadow: 0 0 0 2px var(--line-strong);
    transition: box-shadow var(--ef-dur-micro) var(--ef-ease-out);
  }
  .rx.normal .node { box-shadow: 0 0 0 2px var(--locked); }
  .rx.warn .node { box-shadow: 0 0 0 2px var(--warn); }
  .rx.critical .node { box-shadow: 0 0 0 2px var(--critical); }
  .rx.stale .node { box-shadow: 0 0 0 2px var(--line-strong); }
  /* Selection = inversion + yellow ring, not a glow */
  .rx.sel .node {
    background: var(--text-strong);
    color: var(--surface-base);
    box-shadow: 0 0 0 2px var(--surface-base), 0 0 0 5px var(--selected);
  }
  .info { display: flex; flex-direction: column; min-width: 0; }
  .name {
    font-size: var(--ef-fs-body);
    color: var(--text-strong);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meta { display: flex; gap: var(--ef-space-2); align-items: center; font-size: var(--ef-fs-caption); color: var(--text-muted); }
  .chip {
    padding: 0 6px;
    border: 1px solid var(--line-strong);
    border-radius: var(--ef-radius-pill);
    font-size: var(--ef-fs-micro);
    letter-spacing: 0.08em;
    text-transform: uppercase;
  }
  .rx.critical .state { color: var(--critical-text); }
  .err { padding-left: var(--ef-space-2); }

  .empty {
    position: absolute;
    top: 50%;
    transform: translateY(-50%);
    max-width: 320px;
  }
  .empty-title { margin: 0 0 4px; color: var(--text-strong); font-size: var(--ef-fs-title); font-weight: 600; }
  .empty-help { margin: 0; color: var(--text-muted); }

  .ghost {
    position: absolute;
    right: var(--ef-space-4);
    bottom: -0.18em;
    font-family: var(--ef-font-latin);
    font-size: 180px;
    font-weight: var(--ef-fw-bold);
    line-height: 1;
    color: transparent;
    -webkit-text-stroke: 1px var(--line);
    pointer-events: none;
    user-select: none;
  }

  @media (max-width: 640px) {
    /* No room beside the branch lines; the relay and diagnostics name it. */
    .sender-label { display: none; }
    .rx { min-width: 0; }
    .err { display: none; }
    .ghost { font-size: 120px; }
  }
</style>
