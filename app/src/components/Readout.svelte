<script lang="ts">
  // A number that can escalate. Warn: yellow ground sweeps in behind ink
  // text. Critical: text turns red and an underline draws in, then breathes.
  // Colour is never the only signal: an icon glyph accompanies each level.
  import type { Level } from "../lib/levels";

  interface Props {
    value: string;
    unit?: string;
    level?: Level;
    size?: "sm" | "md" | "lg" | "hero";
    label?: string;
  }
  let { value, unit = "", level = "normal", size = "md", label }: Props = $props();
</script>

<span class="readout {size} {level}" aria-label={label ? `${label}: ${value} ${unit}` : undefined}>
  <span class="ground" aria-hidden="true"></span>
  {#if level !== "normal"}
    <span class="glyph" aria-hidden="true">{level === "critical" ? "‼" : "!"}</span>
  {/if}
  <span class="v num">{value}</span>{#if unit}<span class="u">{unit}</span>{/if}
  <span class="line" aria-hidden="true"></span>
</span>

<style>
  .readout {
    position: relative;
    display: inline-flex;
    align-items: baseline;
    gap: 0.15em;
    padding: 0 0.2em;
    margin: 0 -0.2em;
    color: var(--text-strong);
    font-family: var(--ef-font-ui);
    font-stretch: var(--ef-wide);
    font-weight: var(--ef-fw-semibold, 600);
    line-height: 1.1;
    isolation: isolate;
  }
  .sm { font-size: var(--ef-fs-body); }
  .md { font-size: var(--ef-fs-title); }
  .lg { font-size: var(--ef-fs-heading); }
  .hero { font-size: var(--ef-fs-hero); font-weight: var(--ef-fw-xbold); letter-spacing: -0.01em; }
  .u {
    font-size: 0.5em;
    font-weight: var(--ef-fw-medium);
    color: var(--text-muted);
    letter-spacing: 0.04em;
  }
  .hero .u { font-size: 0.36em; }
  .glyph {
    font-size: 0.6em;
    font-weight: var(--ef-fw-bold);
    align-self: center;
  }

  .ground {
    position: absolute;
    inset: 0;
    z-index: -1;
    background: var(--warn);
    transform: scaleX(0);
    transform-origin: left;
    transition: transform var(--ef-dur-warn-sweep) var(--ef-ease-out);
  }
  .warn { color: var(--on-warn); }
  .warn .u { color: var(--on-warn); }
  .warn .ground {
    transform: scaleX(1);
    animation: flash var(--ef-dur-page) var(--ef-ease-out) 1;
  }

  .line {
    position: absolute;
    left: 0.2em;
    right: 0.2em;
    bottom: -0.12em;
    height: 2px;
    background: var(--critical);
    transform: scaleX(0);
    transform-origin: left;
    transition: transform var(--ef-dur-crit-line) var(--ef-ease-out);
  }
  .critical { color: var(--critical-text); transition: color var(--ef-dur-panel) var(--ef-ease-out); }
  .critical .line {
    transform: scaleX(1);
    animation: breathe var(--ef-dur-breathe) ease-in-out var(--ef-dur-crit-line) infinite;
  }

  @keyframes flash {
    0% { filter: brightness(1); }
    40% { filter: brightness(1.35); }
    100% { filter: brightness(1); }
  }
  @keyframes breathe {
    0%, 100% { opacity: 1; }
    50% { opacity: 0.3; }
  }
  @media (prefers-reduced-motion: reduce) {
    .warn .ground, .critical .line { animation: none; }
  }
</style>
