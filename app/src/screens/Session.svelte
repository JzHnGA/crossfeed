<script lang="ts">
  // Main page. Family: industrial flow (E) with a data-brief band (F) docked
  // under the stage. Anchor: the topology. Signature: every row's spectrogram
  // shares one time axis, so the device that is out of sync is visibly
  // displaced from the stack, and its link on the stage turns the same colour.
  import Topology from "../components/Topology.svelte";
  import DiagnosticsBand from "../components/DiagnosticsBand.svelte";
  import OffsetControl from "../components/OffsetControl.svelte";
  import Readout from "../components/Readout.svelte";
  import { session, simulate, isStale } from "../lib/session.svelte";
  import { t, crumb } from "../lib/i18n.svelte";
  import { level, formatUs, SYNC_TOLERANCE_US } from "../lib/levels";

  let devices = $derived(session.result?.devices ?? []);
  let stale = $derived(isStale());
  let sel = $derived(session.selected !== null ? devices[session.selected] : undefined);
  let worst = $derived(session.result ? formatUs(session.result.worstPairUs) : null);
  let worstLevel = $derived(session.result && !stale ? level(session.result.worstPairUs, SYNC_TOLERANCE_US) : "normal");
  let selErr = $derived(sel ? formatUs(sel.meanErrorUs, true) : null);
  let selMax = $derived(sel ? formatUs(sel.maxErrorUs) : null);
  let selLevel = $derived(sel && !stale ? level(sel.maxErrorUs, SYNC_TOLERANCE_US) : "normal");
  let selOffsetChanged = $derived(
    session.selected !== null && session.result !== null && session.offsetsMs[session.selected] !== session.ran.offsetsMs[session.selected]
  );
  const select = (i: number) => (session.selected = i);
</script>

<div class="session">
  <!-- ── Relay rail ── -->
  <aside class="rail" aria-label={t("relay.title")}>
    <h2 class="crumb">{crumb("relay.title")}</h2>

    <div class="mode">
      <span class="tag">{t("mode.simulation")}</span>
      <p>{t("mode.simulationNote")}</p>
    </div>

    <div class="field">
      <span class="label">{t("relay.source")}</span>
      <span class="locked-row">
        <svg width="12" height="14" viewBox="0 0 12 14" aria-hidden="true"><rect x="1" y="6" width="10" height="7" fill="currentColor" /><path d="M3 6V4a3 3 0 0 1 6 0v2" fill="none" stroke="currentColor" stroke-width="1.6" /></svg>
        {t("relay.sourceLocked")}
      </span>
    </div>

    <div class="field">
      <label class="label" for="target">{t("relay.target")}</label>
      <Readout value={String(session.targetDelayMs)} unit="ms" size="lg" />
      <input id="target" type="range" min="40" max="400" step="10" bind:value={session.targetDelayMs} />
      <span class="ends"><span>{t("relay.tight")}</span><span>{t("relay.stable")}</span></span>
      <p class="help">{t("relay.targetHelp")}</p>
    </div>

    <dl class="kv">
      <dt>{t("relay.tolerance")}</dt>
      <dd class="num">±{SYNC_TOLERANCE_US} µs</dd>
      {#if session.result && worst}
        <dt>{t("relay.worstPair")}</dt>
        <dd><Readout value={worst.value} unit={worst.unit} level={worstLevel} size="sm" /></dd>
        <dt>{t("relay.seconds")}</dt>
        <dd class="num">{session.result.durationS} s · {(session.result.elapsedMs / 1000).toFixed(1)} s CPU</dd>
      {/if}
    </dl>

    {#if session.error}
      <p class="error" role="alert">
        <strong>{t("error.generic")}</strong>
        {session.error === "notTauri" ? t("error.notTauri") : session.errorDetail}
      </p>
    {/if}

    <button class="primary" onclick={simulate} disabled={session.running} aria-busy={session.running}>
      <span class="icon" aria-hidden="true">{#if session.running}<span class="spin"></span>{:else}▶{/if}</span>
      {session.running ? t("relay.running") : session.result ? t("relay.rerun") : t("relay.run")}
    </button>
  </aside>

  <!-- ── Stage ── -->
  <section class="stage" aria-label={t("nav.session")}>
    <Topology {devices} selected={session.selected} {stale} onselect={select} />
  </section>

  <!-- ── Diagnostics band: spans under stage and detail ── -->
  <div class="diag">
    <DiagnosticsBand result={session.result} selected={session.selected} {stale} onselect={select} />
  </div>

  <!-- ── Selected receiver ── -->
  <aside class="detail" aria-label={t("device.title")}>
    {#if sel && session.selected !== null}
      <h2 class="crumb">{crumb("device.title")} <span class="idx num">{String(session.selected + 1).padStart(2, "0")}</span></h2>
      <p class="dev-name mono">{sel.name}</p>

      <section class="block">
        <h3 class="label">{t("device.offset")}</h3>
        <OffsetControl
          value={session.offsetsMs[session.selected]}
          onchange={(ms) => {
            if (session.selected !== null) session.offsetsMs[session.selected] = ms;
          }}
        />
        <p class="help">{t("device.offsetHelp")}</p>
      </section>

      <section class="block">
        <h3 class="label">{t("device.error")}</h3>
        {#if selErr && selMax}
          <div class="err-row">
            <Readout value={selErr.value} unit={selErr.unit} level={selLevel} size="hero" label={t("device.error")} />
            <span class="err-max">{t("diag.max")} <span class="num">{selMax.value} {selMax.unit}</span></span>
          </div>
        {/if}
        {#if selOffsetChanged || stale}
          <p class="stale-note">↻ {t("device.rerunHint")}</p>
        {:else}
          <p class="help">{t("device.errorHelp")}</p>
        {/if}
      </section>

      <dl class="kv">
        <dt>{t("device.link")}</dt><dd>{sel.link}</dd>
        <dt>{t("device.output")}</dt><dd class="num">{(sel.outputRate / 1000).toFixed(1)} kHz</dd>
        <dt>{t("device.reportedLatency")}</dt><dd class="num">{sel.reportedLatencyMs.toFixed(1)} ms</dd>
        <dt>{t("diag.drift")}</dt><dd class="num">{sel.trueDriftPpm.toFixed(1)} ppm · {t("diag.driftEst")} {sel.estimatedDriftPpm.toFixed(1)}</dd>
        <dt>{t("diag.clockJitter")}</dt><dd class="num">{sel.clockJitterUs.toFixed(0)} µs</dd>
        <dt>{t("diag.rtt")}</dt><dd class="num">{sel.rttMinMs.toFixed(2)} ms</dd>
        <dt>{t("diag.buffer")}</dt><dd class="num">{sel.bufferMs.toFixed(0)} ms</dd>
        <dt>{t("diag.loss")}</dt><dd class="num">{sel.missingFrames.toLocaleString()}</dd>
        <dt>{t("diag.resyncs")}</dt><dd class="num">{sel.resyncs}</dd>
      </dl>
    {:else}
      <h2 class="crumb">{crumb("device.title")}</h2>
      <p class="help">{t("device.none")}</p>
    {/if}
  </aside>
</div>

<style>
  .session {
    display: grid;
    grid-template-columns: 264px minmax(0, 1fr) 312px;
    grid-template-rows: minmax(280px, 1fr) auto;
    grid-template-areas:
      "rail stage detail"
      "rail diag  diag";
    height: 100%;
    min-height: 0;
  }
  .rail, .detail {
    display: flex;
    flex-direction: column;
    gap: var(--ef-space-6);
    padding: var(--ef-space-6) var(--ef-space-4);
    overflow-y: auto;
    background: var(--surface-panel);
  }
  .rail { grid-area: rail; border-right: 1px solid var(--line); }
  .detail { grid-area: detail; border-left: 1px solid var(--line); min-height: 0; }
  .stage { grid-area: stage; min-width: 0; min-height: 0; position: relative; }
  .diag { grid-area: diag; min-width: 0; display: flex; max-height: 52vh; }
  .diag > :global(.band) { flex: 1; min-width: 0; }

  h2.crumb { margin: 0; }
  .idx { color: var(--text-strong); margin-left: 4px; }
  .dev-name { margin: -16px 0 0; font-size: var(--ef-fs-title); color: var(--text-strong); word-break: break-all; }

  .label {
    display: block;
    margin: 0 0 var(--ef-space-2);
    font-size: var(--ef-fs-caption);
    font-weight: var(--ef-fw-medium);
    color: var(--text-muted);
    letter-spacing: 0.04em;
  }
  .help { margin: 0; font-size: var(--ef-fs-caption); color: var(--text-muted); line-height: 1.5; }
  .field { display: flex; flex-direction: column; gap: var(--ef-space-2); }
  .field input[type="range"] { width: 100%; accent-color: var(--text-strong); }
  .ends { display: flex; justify-content: space-between; font-size: var(--ef-fs-micro); letter-spacing: var(--ef-tracking-label); text-transform: uppercase; color: var(--text-muted); }

  .mode { border-left: var(--ef-accent-bar) solid var(--text-muted); padding-left: var(--ef-space-3); }
  .mode p { margin: 4px 0 0; font-size: var(--ef-fs-caption); color: var(--text-muted); line-height: 1.5; }
  .tag {
    display: inline-block;
    padding: 1px 6px;
    border: 1px solid currentColor;
    font-size: var(--ef-fs-micro);
    font-weight: var(--ef-fw-bold);
    letter-spacing: var(--ef-tracking-label);
    text-transform: uppercase;
    color: var(--text);
  }
  .locked-row {
    display: flex;
    gap: var(--ef-space-2);
    align-items: center;
    padding: var(--ef-space-2) var(--ef-space-3);
    background: var(--surface-base);
    color: var(--text-muted);
    font-size: var(--ef-fs-caption);
    border-radius: var(--ef-radius-panel);
  }

  .kv { display: grid; grid-template-columns: auto 1fr; gap: 6px var(--ef-space-4); margin: 0; font-size: var(--ef-fs-caption); }
  .kv dt { color: var(--text-muted); }
  .kv dd { margin: 0; text-align: right; color: var(--text); }

  .block { display: flex; flex-direction: column; gap: var(--ef-space-2); }
  .err-row { display: flex; align-items: baseline; justify-content: space-between; gap: var(--ef-space-3); flex-wrap: wrap; }
  .err-max { font-size: var(--ef-fs-caption); color: var(--text-muted); }
  .stale-note { margin: 0; font-size: var(--ef-fs-caption); color: var(--text); }

  .error {
    margin: 0;
    padding: var(--ef-space-3);
    border-left: var(--ef-accent-bar) solid var(--critical);
    background: var(--critical-tint);
    font-size: var(--ef-fs-caption);
  }
  .error strong { display: block; color: var(--critical-text); }

  .primary {
    margin-top: auto;
    display: flex;
    align-items: center;
    gap: var(--ef-space-3);
    height: 48px;
    padding: 0 var(--ef-space-6) 0 6px;
    border: 0;
    border-radius: var(--ef-radius-pill);
    background: var(--action);
    color: var(--on-action);
    font-size: var(--ef-fs-body);
    font-weight: var(--ef-fw-bold);
    letter-spacing: 0.04em;
    cursor: pointer;
    transition: transform var(--ef-dur-micro) var(--ef-ease-out), box-shadow var(--ef-dur-micro) var(--ef-ease-out);
  }
  .primary:hover:not(:disabled) { filter: brightness(1.05); }
  .primary:active:not(:disabled) { transform: scale(var(--ef-scale-press)); box-shadow: 0 0 0 2px var(--surface-panel), 0 0 0 4px var(--action); }
  .primary:disabled { cursor: progress; opacity: 0.85; }
  .icon {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    border-radius: var(--ef-radius-round);
    background: var(--on-action);
    color: var(--action);
    font-size: 12px;
  }
  .spin { width: 14px; height: 14px; border: 2px solid var(--action); border-right-color: transparent; border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }

  /* Narrower desktop: the receiver panel moves under the diagnostics */
  @media (max-width: 1280px) {
    .session {
      grid-template-columns: 248px minmax(0, 1fr);
      grid-template-rows: minmax(340px, 52vh) auto auto;
      grid-template-areas:
        "rail stage"
        "rail diag"
        "rail detail";
      overflow-y: auto;
    }
    .rail { position: sticky; top: 0; max-height: 100%; }
    .diag { max-height: none; }
    .detail {
      border-left: 0;
      border-top: 1px solid var(--line);
      display: grid;
      grid-template-columns: 1fr 1fr;
      align-items: start;
      overflow: visible;
    }
    .detail > h2, .detail > .dev-name { grid-column: 1 / -1; }
  }
  /* Phone: one column — stage, diagnostics, receiver, relay */
  @media (max-width: 760px) {
    .session { display: flex; flex-direction: column; height: auto; min-height: 100%; overflow: visible; }
    .stage { order: 1; height: 360px; flex: none; }
    .diag { order: 2; }
    .detail { order: 3; display: flex; }
    .rail { order: 4; position: static; max-height: none; border-right: 0; border-top: 1px solid var(--line); overflow: visible; }
    .primary { position: sticky; bottom: var(--ef-space-3); }
  }
</style>
