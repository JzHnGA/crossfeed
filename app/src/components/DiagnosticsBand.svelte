<script lang="ts">
  // Data-brief band under the topology: one dark row per device, in node
  // order. Simulation: each row's spectrogram of what the speaker emitted,
  // all on one time axis (ground truth). Live: the engine's own sync-error
  // estimate over the last 60 s — clearly labelled as an estimate, since
  // nothing measures the sound at the speaker until mic calibration.
  import type { Snapshot } from "../lib/api";
  import type { DeviceView } from "../lib/view";
  import { LIVE_WINDOW_S } from "../lib/view";
  import { level, formatUs, SYNC_TOLERANCE_US } from "../lib/levels";
  import { t, crumb } from "../lib/i18n.svelte";
  import Spectrogram from "./Spectrogram.svelte";
  import Sparkline from "./Sparkline.svelte";
  import Readout from "./Readout.svelte";
  import Waterfall from "./Waterfall.svelte";

  interface Props {
    devices: DeviceView[];
    snapshot: Snapshot | null;
    durationS: number;
    warmupS: number;
    live: boolean;
    subtitle: string;
    selected: string | null;
    stale: boolean;
    onselect: (key: string) => void;
  }
  let { devices, snapshot, durationS, warmupS, live, subtitle, selected, stale, onselect }: Props = $props();
  const WATERFALL_S = 8;

  let durMs = $derived(snapshot ? (snapshot.reference.length / snapshot.sampleRate) * 1000 : 40);
  let startMs = $derived(snapshot ? snapshot.startS * 1000 : -8);
  let ticks = $derived.by(() => {
    const out: number[] = [];
    if (live) {
      for (let v = -WATERFALL_S; v <= 0; v += 2) out.push(v);
      return out;
    }
    for (let v = Math.ceil(startMs / 8) * 8; v <= startMs + durMs; v += 8) out.push(v);
    return out;
  });
  let tickPos = (v: number) => (live ? ((v + WATERFALL_S) / WATERFALL_S) * 100 : ((v - startMs) / durMs) * 100);
</script>

<section class="band" aria-label={t("diag.title")}>
  <header class="head">
    <h2 class="crumb">{crumb("diag.title")}</h2>
    {#if subtitle}<span class="sub num">{subtitle}</span>{/if}
    {#if live}
      <span class="legend est">{t("diag.estimate")}</span>
    {:else}
      <span class="legend">
        <span class="lg-ideal" aria-hidden="true"></span>{t("diag.legendIdeal")}
        <span class="lg-actual" aria-hidden="true"></span>{t("diag.legendActual")}
      </span>
    {/if}
  </header>

  {#if devices.length === 0}
    <p class="empty">{live ? t("diag.emptyLive") : t("diag.empty")}</p>
  {:else}
    <div class="table" class:stale role="table" aria-label={t("diag.title")}>
      <div class="row cols" role="row">
        <span role="columnheader">{t("diag.device")}</span>
        <span role="columnheader" class="axis">
          <span class="axis-title">{live ? t("diag.liveEmitted") : t("diag.spectrum")}</span>
          {#each ticks as v, i}
            <span class="tick num" class:first={i === 0 && tickPos(v) < 5} class:last={i === ticks.length - 1 && tickPos(v) > 95} style:left="{tickPos(v)}%">{v > 0 ? "+" : ""}{v}</span>
          {/each}
        </span>
        <span role="columnheader" class="r">{live ? t("diag.now") : t("diag.atBurst")}</span>
        <span role="columnheader" class="wide">{live ? t("diag.liveTrace") : t("diag.error")}</span>
        <span role="columnheader" class="r wide">{live ? t("diag.max10") : t("diag.max")}</span>
        <span role="columnheader" class="r wide">{t("diag.loss")}</span>
      </div>

      {#if snapshot && !live}
        <div class="row ideal-row come" style:--i={0} role="row">
          <span class="dev" role="cell">
            <span class="idx" aria-hidden="true">—</span>
            <span class="name">{t("diag.ideal")}</span>
            <span class="meta">{t("diag.idealHelp")}</span>
          </span>
          <span class="spec" role="cell">
            <Spectrogram samples={snapshot.reference} sampleRate={snapshot.sampleRate} startS={snapshot.startS} height={30} label={t("diag.ideal")} />
          </span>
          <span role="cell"></span><span role="cell" class="wide"></span><span role="cell" class="wide"></span><span role="cell" class="wide"></span>
        </div>
      {/if}

      {#each devices as d, i (d.key)}
        {@const lv = stale || d.state === "waitingClock" || d.state === "waitingStream" ? "normal" : level(d.maxErrorUs, SYNC_TOLERANCE_US)}
        {@const nowErr = live ? d.errorUs : d.snapshotErrorUs}
        {@const nowLv = stale || nowErr === null || d.state === "waitingClock" || d.state === "waitingStream" ? "normal" : level(nowErr, SYNC_TOLERANCE_US)}
        {@const nowFmt = nowErr !== null ? formatUs(nowErr, true) : null}
        {@const max = formatUs(d.maxErrorUs)}
        <div
          class="row dev-row come {lv}"
          class:sel={selected === d.key}
          style:--i={snapshot && !live ? i + 1 : i}
          role="row"
          tabindex="0"
          aria-selected={selected === d.key}
          onclick={() => onselect(d.key)}
          onkeydown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), onselect(d.key))}
        >
          <span class="dev" role="cell">
            <span class="idx num">{String(i + 1).padStart(2, "0")}</span>
            <span class="name mono">{d.name}</span>
            <span class="meta">{d.link}{d.outputRate ? ` · ${(d.outputRate / 1000).toFixed(1)} kHz` : ""}</span>
          </span>
          <span class="spec" role="cell">
            {#if live}
              <Waterfall
                id={d.key}
                windowS={WATERFALL_S}
                height={40}
                label="{d.name}: {t('diag.liveEmitted')}"
                errorUs={stale || d.state === "waitingClock" || d.state === "waitingStream" ? null : nowErr}
                level={nowLv}
              />
            {:else if snapshot}
              <Spectrogram
                samples={snapshot.devices[i]}
                sampleRate={snapshot.sampleRate}
                startS={snapshot.startS}
                actualS={d.snapshotErrorUs === null ? null : -d.snapshotErrorUs / 1e6}
                level={nowLv}
                label="{d.name}: {nowFmt ? nowFmt.value + ' ' + nowFmt.unit : '—'}"
              />
            {/if}
          </span>
          <span class="r" role="cell">
            {#if nowFmt}<Readout value={nowFmt.value} unit={nowFmt.unit} level={nowLv} size="sm" />{:else}—{/if}
          </span>
          <span class="trace wide" role="cell">
            {#if live}
              <Sparkline series={d.series} durationS={LIVE_WINDOW_S} warmupS={0} height={28} />
              {#if d.note}<span class="rec num">{d.note}</span>{/if}
            {:else}
              <Sparkline series={d.series} durationS={durationS} warmupS={warmupS} height={36} />
            {/if}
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
    padding: var(--ef-space-4);
    border-top: 1px solid var(--line);
    overflow: auto;
  }
  .head { display: flex; align-items: baseline; gap: var(--ef-space-4); flex-wrap: wrap; }
  .head h2 { margin: 0; }
  .sub { font-size: var(--ef-fs-caption); color: var(--text-muted); }
  .legend { margin-left: auto; display: flex; align-items: center; gap: 6px; font-size: var(--ef-fs-micro); letter-spacing: 0.06em; color: var(--text-muted); }
  .legend.est { border: 1px solid var(--line-strong); padding: 1px 6px; text-transform: uppercase; letter-spacing: var(--ef-tracking-label); }
  .lg-ideal { width: 0; height: 12px; border-left: 1px dashed var(--text-strong); }
  .lg-actual { width: 2px; height: 12px; background: var(--locked); margin-left: var(--ef-space-2); }
  .empty { margin: 0; color: var(--text-muted); max-width: 56ch; font-size: var(--ef-fs-caption); }

  .table { display: flex; flex-direction: column; gap: 3px; min-width: 760px; }
  .table.stale { opacity: 0.55; }
  .row {
    display: grid;
    grid-template-columns: 168px minmax(260px, 1fr) 84px minmax(150px, 0.5fr) 76px 72px;
    align-items: center;
    gap: var(--ef-space-3);
    padding: 0 var(--ef-space-3);
  }
  /* Column head: eyebrow style over an ink line, not a pill */
  .cols {
    height: 28px;
    border-bottom: 1px solid var(--line-strong);
    font-size: var(--ef-fs-eyebrow);
    font-stretch: var(--ef-wider);
    font-weight: var(--ef-fw-semibold);
    letter-spacing: var(--ef-tracking-label);
    text-transform: uppercase;
    color: var(--text-muted);
  }
  .r { text-align: right; justify-self: end; }
  /* Title on its own line, tick labels on the line below it: they never share a row. */
  .cols { height: 40px; }
  .axis { position: relative; height: 100%; align-self: stretch; }
  .axis-title { position: absolute; left: 0; right: 0; top: 3px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .tick { position: absolute; bottom: 1px; transform: translateX(-50%); font-size: 9px; letter-spacing: 0; text-transform: none; }
  /* Edge ticks stay inside the column instead of being cut in half. */
  .tick.first { transform: none; }
  .tick.last { transform: translateX(-100%); }
  .tick.first::before { left: 0; }
  .tick.last::before { left: auto; right: 0; }
  .tick::before { content: ""; position: absolute; left: 50%; bottom: -3px; height: 3px; border-left: 1px solid var(--text-muted); }

  .ideal-row { min-height: 40px; }
  .ideal-row .name { color: var(--text-strong); font-weight: var(--ef-fw-bold); }

  .dev-row {
    min-height: 56px;
    background: var(--surface-panel);
    box-shadow: inset var(--ef-accent-bar) 0 0 var(--locked);
    cursor: pointer;
    transition: background var(--ef-dur-micro) var(--ef-ease), transform 250ms var(--ef-snap);
  }
  /* Hover: the row steps right, like a record row */
  .dev-row:hover { background: var(--surface-raised); transform: translateX(6px); }
  .dev-row.warn { box-shadow: inset var(--ef-accent-bar) 0 0 var(--warn); }
  .dev-row.critical { box-shadow: inset var(--ef-accent-bar) 0 0 var(--critical); background: linear-gradient(90deg, var(--critical-tint), var(--surface-panel) 30%); }
  .dev-row:active { transform: translateX(6px) scale(0.995); }
  .dev-row.sel .idx { background: var(--action); color: var(--on-action); -webkit-text-stroke: 0; }
  .dev-row.sel { outline: 1px solid var(--line-strong); outline-offset: -1px; }

  .dev { display: grid; grid-template-columns: 34px 1fr; column-gap: var(--ef-space-2); align-items: center; min-width: 0; }
  .idx { grid-row: span 2; display: grid; place-items: center; height: 34px; font-size: var(--ef-fs-title); font-weight: var(--ef-fw-bold); color: transparent; -webkit-text-stroke: 1px var(--text-muted); }
  .ideal-row .idx { color: var(--text-muted); -webkit-text-stroke: 0; }
  .name { color: var(--text-strong); font-size: var(--ef-fs-caption); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .meta { font-size: var(--ef-fs-micro); letter-spacing: 0.06em; text-transform: uppercase; color: var(--text-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .spec { min-width: 0; }
  .rec { display: block; font-size: var(--ef-fs-micro); color: var(--text-muted); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .trace { min-width: 0; }
  .dim { color: var(--text-muted); }

  /* Phone: the same columns in portrait and in the landscape split */
  :global(.compact) .table { min-width: 0; }
  :global(.compact) .row { grid-template-columns: 128px minmax(0, 1fr) 84px; gap: var(--ef-space-2); padding: 0 var(--ef-space-2); }
  :global(.compact) .wide { display: none; }
  :global(.compact) .legend { margin-left: 0; }
  @media (max-width: 760px) {
    .table { min-width: 0; }
    .row { grid-template-columns: 112px minmax(0, 1fr) 72px; gap: var(--ef-space-2); padding: 0 var(--ef-space-2); }
    .wide { display: none; }
    .legend { margin-left: 0; }
  }
</style>
