<script lang="ts">
  // What a device is playing right now: 24 log-spaced bands, 40 Hz–16 kHz.
  // Measured blue = data; muted devices draw in the disabled grey.
  interface Props {
    bands: number[] | null;
    muted?: boolean;
    width?: number;
    height?: number;
    label?: string;
  }
  let { bands, muted = false, width = 120, height = 20, label = "" }: Props = $props();
  const N = 24;
  let vals = $derived(Array.from({ length: N }, (_, i) => (bands?.[i] ?? 0) / 255));
</script>

<span class="bars" class:muted style:width="{width}px" style:height="{height}px" role="img" aria-label={label}>
  {#each vals as v}
    <span class="b" style:height="{Math.max(v * 100, 4)}%"></span>
  {/each}
</span>

<style>
  .bars {
    display: inline-flex;
    align-items: flex-end;
    gap: 1px;
    flex: none;
  }
  .b {
    flex: 1;
    min-height: 1px;
    background: var(--data);
    transition: height var(--ef-dur-micro) var(--ef-ease-out);
  }
  .muted .b {
    background: var(--text-disabled);
  }
  @media (prefers-reduced-motion: reduce) {
    .b { transition: none; }
  }
</style>
