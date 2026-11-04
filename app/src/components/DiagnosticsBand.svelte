<script lang="ts">
  // Data-brief band under the topology: one dark row per device, in node
  // order so rows line up with the stage. The spectrogram column shares one
  // time axis across all rows (plus the ideal on top), so a device that plays
  // early or late is visibly displaced from the stack.
  import type { SimResult } from "../lib/api";
  import { level, formatUs, SYNC_TOLERANCE_US } from "../lib/levels";
  import { t, crumb } from "../lib/i18n.svelte";
  import Spectrogram from "./Spectrogram.svelte";
  import Sparkline from "./Sparkline.svelte";
  import Readout from "./Readout.svelte";

  interface Props {
    result: SimResult | null;
    selected: number | null;
    stale: boolean;
    onselect: (i: number) => void;
  }
  let { result, selected, stale, onselect }: Props = $props();

  let snap = $derived(result?.snapshot);
  let durMs = $derived(snap ? (snap.reference.length / snap.sampleRate) * 1000 : 40);
  let startMs = $derived(snap ? snap.startS * 1000 : -8);
  let ticks = $derived.by(() => {
    const out: number[] = [];
    for (let v = Math.ceil(startMs / 8) * 8; v <= startMs + durMs; v += 8) out.push(v);
    return out;
  });
</script>

<section class="band" aria-label={t("diag.title")}>
  <header class="head">
    <h2 class="crumb">{crumb("diag.title")}</h2>
    {#if result}
      <span class="sub num">{result.durationS} s · {t("diag.warmup")} {result.warmupS} s · ±{SYNC_TOLERANCE_US} µs</span>
    {/if}
    <span class="legend">
      <span class="lg-ideal" aria-hidden="true"></span>{t("diag.legendIdeal")}
      <span class="lg-actual" aria-hidden="true"></span>{t("diag.legendActual")}
    </span>
  </header>

  {#if !result || !snap}
    <p class="empty">{t("diag.empty")}</p>
  {:else}
    <div class="table" class:stale role="table" aria-label={t("diag.title")}>
      <div class="row cols" role="row">
        <span role="columnheader">{t("diag.device")}</span>
        <span role="columnheader" class="axis">
          <span class="axis-title">{t("diag.spectrum")}</span>
          {#each ticks as v}
            <span class="tick num" style:left="{((v - startMs) / durMs) * 100}%">{v > 0 ? "+" : ""}{v}</span>
          {/each}
        </span>
        <span role="columnheader" class="r">{t("diag.atBurst")}</span>
        <span role="columnheader" class="wide">{t("diag.error")}</span>
        <span role="columnheader" class="r wide">{t("diag.max")}</span>
        <span role="columnheader" class="r wide">{t("diag.loss")}</span>
      </div>

      <!-- The ideal: what perfect sync sounds like -->
      <div class="row ideal-row" role="row">
        <span class="dev" role="cell">
          <span class="idx" aria-hidden="true">—</span>
          <span class="name">{t("diag.ideal")}</span>
          <span class="meta">{t("diag.idealHelp")}</span>
        </span>
        <span class="spec" role="cell">
          <Spectrogram samples={snap.reference} sampleRate={snap.sampleRate} startS={snap.startS} height={30} label={t("diag.ideal")} />
        </span>
        <span role="cell"></span><span role="cell" class="wide"></span><span role="cell" class="wide"></span><span role="cell" class="wide"></span>
      </div>

      {#each result.devices as d, i (d.index)}
        {@const lv = stale ? "normal" : level(d.maxErrorUs, SYNC_TOLERANCE_US)}
        {@const snapLv = stale || d.snapshotErrorUs === null ? "normal" : level(d.snapshotErrorUs, SYNC_TOLERANCE_US)}
        {@const atBurst = d.snapshotErrorUs !== null ? formatUs(d.snapshotErrorUs, true) : null}
        {@const max = formatUs(d.maxErrorUs)}
        <div
          class="row dev-row {lv}"
          class:sel={selected === i}
          role="row"
          tabindex="0"
          aria-selected={selected === i}
          onclick={() => onselect(i)}
          onkeydown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), onselect(i))}
        >
          <span class="dev" role="cell">
            <span class="idx num">{String(i + 1).padStart(2, "0")}</span>
            <span class="name mono">{d.name}</span>
            <span class="meta">{d.link} · {(d.outputRate / 1000).toFixed(1)} kHz</span>
          </span>
          <span class="spec" role="cell">
            <Spectrogram
              samples={snap.devices[i]}
              sampleRate={snap.sampleRate}
              startS={snap.startS}
              actualS={d.snapshotErrorUs === null ? null : -d.snapshotErrorUs / 1e6}
              level={snapLv}
              label="{d.name}: {atBurst ? atBurst.value + ' ' + atBurst.unit : '—'}"
            />
          </span>
          <span class="r" role="cell">
            {#if atBurst}<Readout value={atBurst.value} unit={atBurst.unit} level={snapLv} size="sm" />{:else}—{/if}
          </span>
          <span class="trace wide" role="cell">
            <Sparkline series={d.series} durationS={result.durationS} warmupS={result.warmupS} height={36} />
          </span>
          <span class="r wide" role="cell"><Readout value={max.value} unit={max.unit} level={lv} size="sm" /></span>
          <span class="r num wide" role="cell" class:dim={d.missingFrames === 0}>{d.missingFrames.toLocaleString()}</span>
        </div>
      {/each}
    </div>
  {/if}
</section>

<style>
  .band {
    display: flex;
    flex-direction: column;
    gap: var(--ef-space-2);
    padding: var(--ef-space-4) var(--ef-space-4) var(--ef-space-4);
    border-top: 1px solid var(--line);
    overflow: auto;
  }
  .head { display: flex; align-items: baseline; gap: var(--ef-space-4); flex-wrap: wrap; }
  .head h2 { margin: 0; }
  .sub { font-size: var(--ef-fs-caption); color: var(--text-muted); }
  .legend { margin-left: auto; display: flex; align-items: center; gap: 6px; font-size: var(--ef-fs-micro); letter-spacing: 0.06em; color: var(--text-muted); }
  .lg-ideal { width: 0; height: 12px; border-left: 1px dashed var(--text-strong); }
  .lg-actual { width: 2px; height: 12px; background: var(--locked); margin-left: var(--ef-space-2); }
  .empty { margin: 0; color: var(--text-muted); max-width: 56ch; font-size: var(--ef-fs-caption); }

  .table { display: flex; flex-direction: column; gap: 3px; min-width: 760px; }
  .table.stale { opacity: 0.55; }
  .row {
    display: grid;
    grid-template-columns: 168px minmax(260px, 1fr) 84px minmax(120px, 0.45fr) 76px 72px;
    align-items: center;
    gap: var(--ef-space-3);
    padding: 0 var(--ef-space-3);
  }
  .cols {
    height: 26px;
    background: var(--surface-raised);
    border-radius: var(--ef-radius-pill);
    font-size: var(--ef-fs-micro);
    letter-spacing: 0.08em;
    text-transform: uppercase;
    color: var(--text-muted);
  }
  .r { text-align: right; justify-self: end; }
  .axis { position: relative; height: 100%; }
  .axis-title { position: absolute; left: 0; top: 50%; transform: translateY(-50%); }
  .tick {
    position: absolute;
    bottom: 1px;
    transform: translateX(-50%);
    font-size: 9px;
    letter-spacing: 0;
    text-transform: none;
  }
  .tick::before {
    content: "";
    position: absolute;
    left: 50%;
    bottom: -3px;
    height: 3px;
    border-left: 1px solid var(--text-muted);
  }

  .ideal-row { min-height: 40px; }
  .ideal-row .name { color: var(--text-strong); font-weight: var(--ef-fw-bold); }

  /* Device rows: dark square bands; the left spine carries run-level state */
  .dev-row {
    min-height: 56px;
    background: var(--surface-panel);
    box-shadow: inset var(--ef-accent-bar) 0 0 var(--locked);
    cursor: pointer;
    transition: background var(--ef-dur-micro) var(--ef-ease-out);
  }
  .dev-row:hover { background: var(--surface-raised); }
  .dev-row.warn { box-shadow: inset var(--ef-accent-bar) 0 0 var(--warn); }
  .dev-row.critical {
    box-shadow: inset var(--ef-accent-bar) 0 0 var(--critical);
    background: linear-gradient(90deg, var(--critical-tint), var(--surface-panel) 30%);
  }
  .dev-row:active { transform: scale(0.995); }
  /* Selection mirrors the topology: inverted index numeral */
  .dev-row.sel .idx { background: var(--text-strong); color: var(--surface-base); -webkit-text-stroke: 0; }
  .dev-row.sel { outline: 1px solid var(--line-strong); outline-offset: -1px; }

  .dev { display: grid; grid-template-columns: 34px 1fr; column-gap: var(--ef-space-2); align-items: center; min-width: 0; }
  .idx {
    grid-row: span 2;
    display: grid;
    place-items: center;
    height: 34px;
    font-size: var(--ef-fs-title);
    font-weight: var(--ef-fw-bold);
    color: transparent;
    -webkit-text-stroke: 1px var(--text-muted);
  }
  .ideal-row .idx { color: var(--text-muted); -webkit-text-stroke: 0; }
  .name { color: var(--text-strong); font-size: var(--ef-fs-caption); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .meta { font-size: var(--ef-fs-micro); letter-spacing: 0.06em; text-transform: uppercase; color: var(--text-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .spec { min-width: 0; }
  .dim { color: var(--text-muted); }

  /* Phone: keep what answers "who is out of sync" — name, spectrogram, error */
  @media (max-width: 760px) {
    .table { min-width: 0; }
    .row { grid-template-columns: 112px minmax(0, 1fr) 72px; gap: var(--ef-space-2); padding: 0 var(--ef-space-2); }
    .wide { display: none; }
    .legend { margin-left: 0; }
  }
</style>
