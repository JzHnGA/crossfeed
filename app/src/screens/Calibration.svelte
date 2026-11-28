<script lang="ts">
  // Mic calibration (family: instrument / radial workflow). The sender plays
  // a click on each device in turn, listens with the microphone, and sets
  // offsets so everything is heard at once.
  import { onMount } from "svelte";
  import Readout from "../components/Readout.svelte";
  import { live, startPolling, stopPolling, allDevices, watermarkPref, setWatermark } from "../lib/live.svelte";
  import { liveApi, type CalibrationResult } from "../lib/api";
  import { t, crumb } from "../lib/i18n.svelte";
  import { scramble } from "../lib/scramble";

  let running = $state(false);
  let error = $state("");
  let results = $state<CalibrationResult[]>([]);
  /** "cal" shows measured delay + applied offset; "verify" shows residuals. */
  let mode = $state<"cal" | "verify">("cal");

  let role = $derived(live.status?.role ?? "idle");
  let devices = $derived(allDevices(live.status));

  /** Label for a device that was not heard, by the reason calibration gave. */
  function missKey(status: string) {
    return status === "micSilent" ? ("micSilent" as const) : status === "micLowRate" ? ("micLowRate" as const) : ("notHeard" as const);
  }
  /** What to do about the misses: a microphone problem outranks a quiet device. */
  let missHelp = $derived.by(() => {
    const misses = results.filter((r) => r.status !== "ok").map((r) => missKey(r.status));
    const key = misses.includes("micSilent") ? "micSilent" : misses.includes("micLowRate") ? "micLowRate" : misses.length ? "notHeard" : null;
    return key ? t(`cal.${key}Help`) : "";
  });

  // Which microphone listens: "" = the system default. An external mic at
  // the listening position beats the laptop's own, which sits next to its
  // speaker and hears it far louder than the others.
  const MIC_KEY = "crossfeed.calMic";
  let mics = $state<string[]>([]);
  let mic = $state(localStorage.getItem(MIC_KEY) ?? "");
  /** Real-time trim servo: quiet periodic clicks keep offsets on target. */
  const SERVO_KEY = "crossfeed.servo";
  let servoOn = $state(localStorage.getItem(SERVO_KEY) === "1");
  function setServo(on: boolean) {
    servoOn = on;
    localStorage.setItem(SERVO_KEY, on ? "1" : "0");
    liveApi.setServo(on).catch(() => {});
  }
  async function loadMics() {
    try {
      mics = await liveApi.inputs();
      if (mic && !mics.includes(mic)) mic = "";
    } catch {
      mics = [];
    }
  }
  function pickMic(v: string) {
    mic = v;
    if (v) localStorage.setItem(MIC_KEY, v);
    else localStorage.removeItem(MIC_KEY);
  }

  onMount(() => {
    startPolling();
    loadMics();
    // Restore the servo preference into the running session.
    if (servoOn) liveApi.setServo(true).catch(() => {});
    return () => stopPolling();
  });

  // Calibration finished: the accent passes through the button once.
  let justDone = $state(false);

  async function calibrate() {
    if (running) return;
    running = true;
    error = "";
    results = [];
    mode = "cal";
    try {
      results = await liveApi.calibrate(mic || null);
      await new Promise((r) => setTimeout(r, 300));
      justDone = true;
      setTimeout(() => (justDone = false), 700);
    } catch (e) {
      error = String(e);
    } finally {
      running = false;
    }
  }

  /** Re-measure with the current offsets: the result is the residual error. */
  async function verify() {
    if (running) return;
    running = true;
    error = "";
    try {
      results = await liveApi.verifyCalibration(mic || null);
      mode = "verify";
    } catch (e) {
      error = String(e);
    } finally {
      running = false;
    }
  }
</script>

<div class="cal">
  <header class="head">
    <h2 class="crumb">{crumb("nav.calibration")}</h2>
    <span class="sub">{t("cal.help")}</span>
  </header>
  <div class="tri" aria-hidden="true"><i></i><i></i><i></i></div>

  {#if role !== "sender"}
    <div class="empty hatch">
      <div class="empty-inner">
        <p class="empty-title">{t("cal.needsSender")}</p>
        <p class="empty-help">{t("cal.needsSenderHelp")}</p>
      </div>
    </div>
  {:else}
    <div class="panel">
      <p class="lede"><span class="marker stroke">{t("cal.how")}</span></p>
      <ol class="steps">
        <li>{t("cal.step1")}</li>
        <li>{t("cal.step2")}</li>
        <li>{t("cal.step3")}</li>
      </ol>

      <div class="field">
        <label class="label" for="calmic">{t("cal.mic")}</label>
        <select id="calmic" class="select" onfocus={loadMics} disabled={running} onchange={(e) => pickMic(e.currentTarget.value)}>
          <option value="" selected={mic === ""}>{t("cal.micDefault")}</option>
          {#each mics as m (m)}
            <option value={m} selected={mic === m}>{m}</option>
          {/each}
        </select>
        <p class="hint">{t("cal.micHelp")}</p>
      </div>

      <div class="field">
        <label class="auto" title={t("cal.servoHelp")}>
          <input type="checkbox" checked={servoOn} onchange={(e) => setServo(e.currentTarget.checked)} /> {t("cal.servo")}
        </label>
        {#if servoOn && live.status?.servo}
          {@const sv = live.status.servo}
          <p class="hint">
            {#if sv.error}
              {sv.error}
            {:else if sv.lastRoundAgoS !== null}
              {t("cal.servoLast")} · {Math.round(sv.lastRoundAgoS)} s
            {:else}
              {t("cal.servoPending")}
            {/if}
          </p>
          {#if sv.devices.length}
            <ul class="servo">
              {#each sv.devices as d}
                <li>
                  <span class="mono">{d.name}</span>
                  <span class="num">{d.trimMs >= 0 ? "+" : ""}{d.trimMs.toFixed(1)} ms</span>
                  <span class="muted num">±{d.spreadMs.toFixed(1)}</span>
                  {#if d.recalibrate}<span class="warn">{t("cal.recalibrate")}</span>{/if}
                </li>
              {/each}
            </ul>
          {/if}
        {/if}
      </div>

      <div class="field">
        <label class="auto" title={t("cal.watermarkHelp")}>
          <input type="checkbox" checked={watermarkPref.on} onchange={(e) => setWatermark(e.currentTarget.checked)} /> {t("cal.watermark")}
        </label>
        <p class="hint">{t("cal.watermarkHelp")}</p>
        {#if watermarkPref.on && live.status?.watermark?.devices.length}
          <ul class="servo">
            {#each live.status.watermark.devices as d}
              <li>
                <span class="mono">{d.name}</span>
                {#if d.heard && d.residualMs !== null}
                  <span class="num">{d.residualMs >= 0 ? "+" : ""}{d.residualMs.toFixed(1)} ms</span>
                  <span class="muted">{t("cal.wmHeard")}</span>
                {:else}
                  <span class="warn">{t("cal.wmNotHeard")}</span>
                {/if}
                <span class="muted num">{d.trimMs >= 0 ? "+" : ""}{d.trimMs.toFixed(1)}</span>
              </li>
            {/each}
          </ul>
        {/if}
      </div>

      <ul class="devices">
        {#each devices as d, i (d.id)}
          <li class="come" style:--i={i}>
            <span class="idx num">{d.name === live.status?.local?.name ? "◼" : "●"}</span>
            <span class="name mono">{d.name}</span>
            {#if results.length}
              {@const r = results.find((x) => x.id === d.id) ?? results.find((x) => x.name === d.name)}
              <span class="res">
                {#if r?.status === "ok"}
                  {#if mode === "cal"}
                    <span class="num" use:scramble>{r.measuredDelayMs.toFixed(1)} ms</span>
                    <span class="muted num">±{r.spreadMs.toFixed(1)}</span>
                    <Readout value={(r.offsetMs >= 0 ? "+" : "") + r.offsetMs.toFixed(1)} unit="ms" size="sm" />
                  {:else}
                    <span class="muted">{t("cal.residual")}</span>
                    {@const a = Math.abs(r.measuredDelayMs)}
                    <Readout value={(r.measuredDelayMs >= 0 ? "+" : "") + r.measuredDelayMs.toFixed(1)} unit="ms" size="sm" level={a < 1 ? "normal" : a < 3 ? "warn" : "critical"} />
                    <span class="muted num">±{r.spreadMs.toFixed(1)}</span>
                  {/if}
                {:else if r}
                  <span class="muted">{t(`cal.${missKey(r.status)}`)}</span>
                {:else}
                  <span class="muted">{t("cal.notHeard")}</span>
                {/if}
              </span>
            {:else}
              <span class="muted">{t("cal.pending")}</span>
            {/if}
          </li>
        {/each}
      </ul>

      {#if missHelp}
        <p class="hint" role="status">{missHelp}</p>
      {/if}

      {#if error}
        <p class="error" role="alert"><strong>{t("error.generic")}</strong>{error}</p>
      {/if}

      <div class="actions">
        <button class="btn go big primary" class:done={justDone} onclick={calibrate} disabled={running || devices.length === 0} aria-busy={running && mode === "cal"}>
          <span aria-hidden="true">◎</span>
          {running && mode === "cal" ? t("cal.running") : t("cal.start")}
        </button>
        <button class="btn big" onclick={verify} disabled={running || devices.length === 0} aria-busy={running && mode === "verify"} title={t("cal.verifyHelp")}>
          {t("cal.verify")}
        </button>
      </div>
      <p class="hint">{mode === "verify" ? t("cal.verifyHelp") : ""}</p>
    </div>
  {/if}
</div>

<style>
  .cal { height: 100%; overflow: auto; padding: var(--ef-space-8) var(--ef-gutter-screen); display: flex; flex-direction: column; gap: var(--ef-space-6); }
  .head { display: flex; align-items: baseline; gap: var(--ef-space-4); flex-wrap: wrap; }
  .head h2 { margin: 0; }
  .sub { font-size: var(--ef-fs-caption); color: var(--text-muted); max-width: 56ch; }

  /* Empty state: hatched frame, the sentence sits on a paper island */
  .empty { margin-top: var(--ef-space-4); padding: var(--ef-space-12) var(--ef-space-8); border: 1px solid var(--line); }
  .empty-inner { max-width: 56ch; padding: var(--ef-space-4); background: var(--surface-panel); }
  .empty-title { margin: 0 0 4px; font-size: var(--ef-fs-title); font-weight: var(--ef-fw-bold); color: var(--text-strong); }
  .empty-help { margin: 0; color: var(--text-muted); }

  .panel { display: flex; flex-direction: column; gap: var(--ef-space-6); max-width: 560px; }
  .lede { margin: 0; color: var(--text); }
  .steps { margin: 0; padding-left: 24px; color: var(--text-muted); display: grid; gap: 4px; }
  .steps li::marker { font-family: var(--ef-font-ui); font-stretch: var(--ef-wide); font-weight: var(--ef-fw-semibold); color: var(--text-muted); font-variant-numeric: tabular-nums; }

  /* Device results: record rows, hairline separation, not cards */
  .devices { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; border-top: 1px solid var(--line); border-bottom: 1px solid var(--line); }
  .devices li { display: flex; align-items: center; gap: var(--ef-space-3); padding: var(--ef-space-3) var(--ef-space-2); }
  .devices li + li { border-top: 1px solid var(--line); }
  .idx { width: 24px; text-align: center; color: var(--text-muted); }
  .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .res { display: flex; gap: var(--ef-space-4); align-items: center; }
  .muted { color: var(--text-muted); font-size: var(--ef-fs-caption); }

  .field { display: flex; flex-direction: column; gap: var(--ef-space-2); }
  .label { font-size: var(--ef-fs-caption); font-weight: var(--ef-fw-medium); color: var(--text-muted); letter-spacing: 0.04em; }
  .select { height: 36px; padding: 0 8px; border: 1px solid var(--line-strong); background: var(--surface-base); color: var(--text-strong); font: inherit; font-size: var(--ef-fs-caption); min-width: 0; max-width: 100%; }
  .hint { margin: 0; font-size: var(--ef-fs-caption); color: var(--text-muted); line-height: 1.5; }
  .servo { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; border-top: 1px solid var(--line); border-bottom: 1px solid var(--line); }
  .servo li { display: flex; gap: var(--ef-space-4); align-items: baseline; padding: var(--ef-space-2); font-size: var(--ef-fs-caption); }
  .servo li + li { border-top: 1px solid var(--line); }
  .servo .warn { color: var(--warn); }
  .servo .mono { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

  .actions { display: flex; gap: var(--ef-space-3); align-items: center; }
  .primary { align-self: flex-start; }
</style>
