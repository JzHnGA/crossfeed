<script lang="ts">
  // Mic calibration (family: instrument / radial workflow). The sender plays
  // a click on each device in turn, listens with the microphone, and sets
  // offsets so everything is heard at once.
  import { onMount } from "svelte";
  import Readout from "../components/Readout.svelte";
  import { live, startPolling, stopPolling, allDevices } from "../lib/live.svelte";
  import { liveApi } from "../lib/api";
  import { t, crumb } from "../lib/i18n.svelte";

  let running = $state(false);
  let error = $state("");
  let results = $state<{ name: string; measuredDelayMs: number; offsetMs: number; status: string }[]>([]);

  let role = $derived(live.status?.role ?? "idle");
  let devices = $derived(allDevices(live.status));

  onMount(() => {
    startPolling();
    return () => stopPolling();
  });

  async function calibrate() {
    if (running) return;
    running = true;
    error = "";
    results = [];
    try {
      results = await liveApi.calibrate();
      await new Promise((r) => setTimeout(r, 300));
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

  {#if role !== "sender"}
    <div class="empty">
      <p class="empty-title">{t("cal.needsSender")}</p>
      <p class="empty-help">{t("cal.needsSenderHelp")}</p>
    </div>
  {:else}
    <div class="panel">
      <p class="lede">{t("cal.how")}</p>
      <ol class="steps">
        <li>{t("cal.step1")}</li>
        <li>{t("cal.step2")}</li>
        <li>{t("cal.step3")}</li>
      </ol>

      <ul class="devices">
        {#each devices as d (d.id)}
          <li>
            <span class="idx num">{d.name === live.status?.local?.name ? "◼" : "●"}</span>
            <span class="name mono">{d.name}</span>
            {#if results.length}
              {@const r = results.find((x) => x.name === d.name)}
              <span class="res">
                {#if r?.status === "ok"}
                  <span class="num">{r.measuredDelayMs.toFixed(1)} ms</span>
                  <Readout value={(r.offsetMs >= 0 ? "+" : "") + r.offsetMs.toFixed(1)} unit="ms" size="sm" />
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

      {#if error}
        <p class="error" role="alert"><strong>{t("error.generic")}</strong>{error}</p>
      {/if}

      <button class="primary" onclick={calibrate} disabled={running || devices.length === 0} aria-busy={running}>
        <span class="icon" aria-hidden="true">{#if running}<span class="spin"></span>{:else}◎{/if}</span>
        {running ? t("cal.running") : t("cal.start")}
      </button>
    </div>
  {/if}
</div>

<style>
  .cal { height: 100%; overflow: auto; padding: var(--ef-space-8) var(--ef-gutter-screen); display: flex; flex-direction: column; gap: var(--ef-space-6); }
  .head { display: flex; align-items: baseline; gap: var(--ef-space-4); flex-wrap: wrap; }
  .head h2 { margin: 0; }
  .sub { font-size: var(--ef-fs-caption); color: var(--text-muted); max-width: 56ch; }
  .empty { margin-top: var(--ef-space-8); }
  .empty-title { margin: 0 0 4px; font-size: var(--ef-fs-title); font-weight: 600; }
  .empty-help { margin: 0; color: var(--text-muted); max-width: 56ch; }

  .panel { display: flex; flex-direction: column; gap: var(--ef-space-6); max-width: 560px; }
  .lede { margin: 0; color: var(--text); }
  .steps { margin: 0; padding-left: 20px; color: var(--text-muted); display: grid; gap: 4px; }

  .devices { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .devices li { display: flex; align-items: center; gap: var(--ef-space-3); padding: var(--ef-space-3); background: var(--surface-panel); border-radius: var(--ef-radius-panel); }
  .idx { width: 24px; text-align: center; color: var(--text-muted); }
  .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .res { display: flex; gap: var(--ef-space-4); align-items: center; }
  .muted { color: var(--text-muted); font-size: var(--ef-fs-caption); }

  .error { margin: 0; padding: var(--ef-space-3); border-left: var(--ef-accent-bar) solid var(--critical); background: var(--critical-tint); font-size: var(--ef-fs-caption); }
  .error strong { display: block; color: var(--critical-text); }

  .primary { align-self: flex-start; display: flex; align-items: center; gap: var(--ef-space-3); height: 48px; padding: 0 var(--ef-space-6) 0 6px; border: 0; border-radius: var(--ef-radius-pill); background: var(--action); color: var(--on-action); font-size: var(--ef-fs-body); font-weight: var(--ef-fw-bold); cursor: pointer; transition: transform var(--ef-dur-micro) var(--ef-ease-out); }
  .primary:hover:not(:disabled) { filter: brightness(1.05); }
  .primary:active:not(:disabled) { transform: scale(var(--ef-scale-press)); }
  .primary:disabled { opacity: 0.55; cursor: not-allowed; }
  .primary[aria-busy="true"] { cursor: progress; opacity: 0.85; }
  .icon { display: grid; place-items: center; width: 36px; height: 36px; border-radius: var(--ef-radius-round); background: var(--on-action); color: var(--action); }
  .spin { width: 14px; height: 14px; border: 2px solid var(--action); border-right-color: transparent; border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
