<script lang="ts">
  // Main page. Family: industrial flow (E) with a data-brief band (F) docked
  // under the stage. Anchor: the topology. Two modes share the layout:
  // Live (real devices, engine estimates) and Simulation (ground truth).
  import { onMount } from "svelte";
  import Topology from "../components/Topology.svelte";
  import DiagnosticsBand from "../components/DiagnosticsBand.svelte";
  import OffsetControl from "../components/OffsetControl.svelte";
  import Readout from "../components/Readout.svelte";
  import RelayLive from "../components/RelayLive.svelte";
  import VolumeControl from "../components/VolumeControl.svelte";
  import { session, simulate, isStale } from "../lib/session.svelte";
  import { live, startPolling, stopPolling, setOffset as setLiveOffset, setVolume as setLiveVolume, deviceSlider, allDevices, loadOutputs, setOutput, master, masterChange } from "../lib/live.svelte";
  import { t, crumb } from "../lib/i18n.svelte";
  import { level, formatUs, SYNC_TOLERANCE_US } from "../lib/levels";
  import { fromSim, fromLive, type DeviceView } from "../lib/view";
  import { groupStatus } from "../lib/groupStatus";
  import { watermarkLine } from "../lib/watermarkLine";
  import { liveApi, isWireless } from "../lib/api";
  import { startSpectra, stopSpectra } from "../lib/spectra";
  import { ui } from "../lib/ui.svelte";
  import { room, setSpatial, setChoice, setRoomSize, resetLayout, DEFAULT_SIZE, isDefaultSize, effectiveTarget, sessionRoster, CH_MIX, type ChannelChoice, type Placement, type Target } from "../lib/room.svelte";

  let isLive = $derived(session.mode === "live");
  // A receive-only device (iOS) has no use for the simulator: always live.
  $effect(() => {
    if (!live.canSend && session.mode !== "live") session.mode = "live";
  });
  $effect(() => {
    localStorage.setItem("crossfeed.mode", session.mode);
    if (isLive) {
      startPolling();
      startSpectra();
    } else {
      stopPolling();
      stopSpectra();
    }
  });
  onMount(() => () => {
    stopPolling();
    stopSpectra();
  });

  // ── Simulation ──
  let simDevices = $derived(session.result?.devices ?? []);
  let stale = $derived(!isLive && isStale());
  let worst = $derived(session.result ? formatUs(session.result.worstPairUs) : null);
  let worstLevel = $derived(session.result && !stale ? level(session.result.worstPairUs, SYNC_TOLERANCE_US) : "normal");

  // ── Shared view ──
  let status = $derived(live.status);
  let views: DeviceView[] = $derived(
    isLive
      ? [
          ...(status?.devices ?? []).map((d, i) => fromLive(d, i, status!, t("live.thisDevice"))),
          // The rest of the group, relayed by the sender: shown with live
          // data (state, sync error, spectrum), not controllable from here.
          ...(status?.peers ?? []).map((d, i) => fromLive(d, ((status?.devices.length) ?? 0) + i, status!, t("live.thisDevice"))),
        ]
      : simDevices.map(fromSim),
  );
  let selectedKey = $derived(isLive ? live.selected : session.selected !== null ? String(session.selected) : null);
  function select(k: string) {
    if (isLive) live.selected = k;
    else session.selected = Number(k);
  }
  let localView = $derived.by(() => {
    if (!isLive || !status?.local) return undefined;
    const v = fromLive(status.local, 0, status, t("live.thisDevice"));
    v.link = `${t("stage.sender")} · ${t("live.thisDevice")}`;
    return v;
  });
  /** Diagnostics rows: the sender's own speakers first, then receivers. */
  let diagViews = $derived(localView ? [localView, ...views] : views);
  /** One line for the whole live group (this device's speakers included). */
  let group = $derived(isLive && (status?.role ?? "idle") !== "idle" ? groupStatus(diagViews) : null);
  let groupText = $derived.by(() => {
    if (!group) return "";
    const key = group.state === "problem" ? (group.reason === "out" ? "group.out" : "group.underrun") : group.state === "aligning" ? "group.aligning" : "group.synced";
    return t(key).replace("{n}", String(group.count)).replace("{name}", group.device ?? "");
  });
  /** The watermark is inaudible by design, so say what it is doing. */
  let wm = $derived(isLive && status?.role === "sender" ? watermarkLine(status.watermark) : null);
  let wmText = $derived.by(() => {
    if (!wm) return "";
    switch (wm.kind) {
      case "error": return t("wm.error");
      case "quiet": return t("wm.quiet");
      case "listening": return t("wm.listening").replace("{db}", String(wm.db));
      case "heard": return t("wm.heard").replace("{db}", String(wm.db)).replace("{h}", String(wm.heard)).replace("{n}", String(wm.count));
      case "fixed": return t("wm.fixed").replace("{name}", wm.name).replace("{ms}", (wm.ms >= 0 ? "+" : "") + wm.ms.toFixed(1));
    }
  });
  /** Session devices this screen has no live data for (from the shared
   * roster): drawn read-only on a receiver's stage. The sender itself is
   * never a ghost — the sender node stands for it — and neither is any
   * device whose live data the sender relays. */
  let ghostNames = $derived.by(() => {
    if (!isLive || !status || status.role !== "receiver") return [] as string[];
    const mine = new Set(status.devices.map((d) => d.name));
    const withData = new Set([...(status.peers ?? []).map((d) => d.name), status.senderName ?? ""]);
    return sessionRoster().filter((n) => !mine.has(n) && !withData.has(n));
  });

  // ── Room: what each device plays from its position, applied by the sender ──
  let placements = $state<Record<string, Placement>>({});
  const targetKey = (x: Target) => ("mix" in x ? x.mix.join(",") : `c${x.channel}`);
  function apply(id: string, x: Target) {
    return "mix" in x ? liveApi.setMix(id, x.mix) : liveApi.setChannel(id, x.channel);
  }
  /** Whether a device's report already shows the target (a matrix can only
   *  be confirmed as "some matrix": its exact values are re-sent below). */
  const reached = (ch: number, x: Target) => ("mix" in x ? ch === CH_MIX : ch === x.channel);
  const sent = new Map<string, { k: string; t: number }>();
  $effect(() => {
    if (!isLive || status?.role !== "sender") return;
    for (const d of allDevices(status)) {
      const x = effectiveTarget(d.name, placements[d.name]);
      const k = targetKey(x);
      const last = sent.get(d.id);
      // Resend a change at once; an unconfirmed one every 2 s; a matrix
      // every 5 s anyway, in case one datagram was lost.
      const age = last ? Date.now() - last.t : Infinity;
      if (last && last.k === k && (reached(d.channel, x) ? !("mix" in x) || age < 5000 : age < 2000)) continue;
      sent.set(d.id, { k, t: Date.now() });
      apply(d.id, x).catch(() => {});
    }
  });
  const choices: { v: ChannelChoice; key: "room.auto" | "room.stereo" | "room.left" | "room.right" | "room.mono" | "room.rearLeft" | "room.rearRight" }[] = [
    { v: "auto", key: "room.auto" },
    { v: 0, key: "room.stereo" },
    { v: 1, key: "room.left" },
    { v: 2, key: "room.right" },
    { v: 3, key: "room.mono" },
    { v: 4, key: "room.rearLeft" },
    { v: 5, key: "room.rearRight" },
  ];
  function choose(name: string, id: string, c: ChannelChoice) {
    setChoice(name, c);
    // A receiver's own screen applies its choice directly.
    if (status?.role === "receiver") apply(id, effectiveTarget(name, placements[name])).catch(() => {});
  }
  function placeText(p: Placement | undefined): string {
    if (!p) return t("room.stereo");
    return `${p.label} · ${Math.round(p.angle)}° · ${p.dist.toFixed(1)} m`;
  }
  // Default room size unless the user picks Custom (or a shared layout already has another size).
  let customSize = $state(!isDefaultSize(room.size));
  $effect(() => { if (!isDefaultSize(room.size)) customSize = true; });
  function sizeMode(v: string) {
    customSize = v === "custom";
    if (!customSize) setRoomSize(DEFAULT_SIZE.w, DEFAULT_SIZE.d);
  }
  function sizeInput(which: "w" | "d", v: string) {
    const n = Number(v);
    if (!isFinite(n)) return;
    setRoomSize(which === "w" ? n : room.size.w, which === "d" ? n : room.size.d);
  }
  let isLocalSel = $derived(isLive && selectedKey === "local" && !!localView);
  let sel = $derived(isLocalSel ? localView : views.find((v) => v.key === selectedKey));
  let selIdx = $derived(views.findIndex((v) => v.key === selectedKey));
  let simSel = $derived(!isLive && session.selected !== null ? simDevices[session.selected] : undefined);
  let liveSel = $derived(isLive ? allDevices(status).find((d) => d.id === selectedKey) : undefined);

  let senderName = $derived(
    !isLive ? t("live.simSender") : status?.role === "receiver" ? (status.senderName ?? "") : (status?.name ?? ""),
  );
  let emptyTitle = $derived(isLive ? t("live.idleTitle") : t("stage.empty"));
  let emptyHelp = $derived(isLive ? t(live.canSend ? "live.idleHelp" : "live.idleHelpReceive") : t("stage.emptyHelp"));
  // First run: numbered steps on the empty stage until a session has run
  // once on this device.
  const ONBOARDED = "crossfeed.onboarded";
  let onboarded = $state(readOnboarded());
  function readOnboarded() {
    try {
      return localStorage.getItem(ONBOARDED) === "1";
    } catch {
      return false;
    }
  }
  $effect(() => {
    if (!onboarded && (status?.role ?? "idle") !== "idle") {
      onboarded = true;
      try {
        localStorage.setItem(ONBOARDED, "1");
      } catch {}
    }
  });
  let emptySteps = $derived(
    !isLive || onboarded
      ? []
      : live.canSend
        ? [t("onboard.send"), t("onboard.join"), t("onboard.calibrate")]
        : [t("onboard.send"), t("onboard.joinHere")],
  );
  let bandSubtitle = $derived(
    isLive
      ? status?.role === "sender"
        ? `${t("relay.target")} ${status.targetDelayMs} ms · ±${SYNC_TOLERANCE_US} µs`
        : status?.role === "receiver"
          ? `${t("live.receivingFrom")} ${status.senderName} · ±${SYNC_TOLERANCE_US} µs`
          : ""
      : session.result
        ? `${session.result.durationS} s · ${t("diag.warmup")} ${session.result.warmupS} s · ±${SYNC_TOLERANCE_US} µs`
        : "",
  );

  let selErr = $derived(sel ? formatUs(sel.errorUs, true) : null);
  let selMax = $derived(sel ? formatUs(sel.maxErrorUs) : null);
  let selLevel = $derived(
    sel && !stale && sel.state !== "waitingClock" && sel.state !== "waitingStream" ? level(sel.maxErrorUs, SYNC_TOLERANCE_US) : "normal",
  );
  let selOffset = $derived(isLive ? (liveSel?.offsetMs ?? 0) : session.selected !== null ? session.offsetsMs[session.selected] : 0);
  let selOffsetChanged = $derived(
    !isLive && session.selected !== null && session.result !== null && session.offsetsMs[session.selected] !== session.ran.offsetsMs[session.selected],
  );
  function changeOffset(ms: number) {
    if (isLive) {
      if (liveSel) setLiveOffset(liveSel.id, liveSel.name, ms);
    } else if (session.selected !== null) session.offsetsMs[session.selected] = ms;
  }

  // ── Phone: which section is on screen ──
  // A receive-only device that has not joined opens on Connect; joining
  // shows the room; leaving goes back to Connect.
  let role = $derived(status?.role ?? "idle");
  let paneChosen = false;
  let prevRole = "idle";
  $effect(() => {
    const r = role;
    if (!paneChosen && status && !live.canSend) {
      paneChosen = true;
      if (r === "idle") ui.pane = "relay";
    } else if (prevRole === "idle" && r !== "idle") ui.pane = "room";
    else if (prevRole !== "idle" && r === "idle" && !live.canSend) ui.pane = "relay";
    prevRole = r;
  });
  // Devices section on a phone: never open on an empty detail panel.
  $effect(() => {
    if (ui.compact && !sel && views.length) select(views[0].key);
  });

  // Simulation finished: the accent passes through the run button once.
  let justDone = $state(false);
  let wasRunning = false;
  $effect(() => {
    if (wasRunning && !session.running && session.result && !session.error) {
      justDone = true;
      setTimeout(() => (justDone = false), 700);
    }
    wasRunning = session.running;
  });
</script>

<div class="session" class:join-first={!live.canSend && (status?.role ?? "idle") === "idle"} class:compact={ui.compact} class:landscape={ui.landscape} data-pane={ui.pane}>
  <!-- ── Relay rail ── -->
  <aside class="rail" aria-label={t("relay.title")}>
    {#if live.canSend}
      <div class="seg modes" role="tablist" aria-label={t("mode.label")}>
        <button role="tab" aria-selected={isLive} class:on={isLive} onclick={() => (session.mode = "live")}>{t("mode.live")}</button>
        <button role="tab" aria-selected={!isLive} class:on={!isLive} onclick={() => (session.mode = "sim")}>{t("mode.simulation")}</button>
      </div>
    {/if}

    {#if isLive}
      <RelayLive />
      {#if status?.role === "sender"}
        <div class="field">
          <h3 class="label">{t("master.label")}</h3>
          <VolumeControl volume={master.value} muted={master.muted} onchange={masterChange} />
          <p class="help">{t("master.help")}</p>
        </div>
      {/if}
    {:else}
      <h2 class="crumb">{crumb("relay.title")}</h2>
      <div class="mode">
        <span class="tag-no">{t("mode.simulation")}</span>
        <p>{t("mode.simulationNote")}</p>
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

      <button class="btn go big primary" class:done={justDone} onclick={simulate} disabled={session.running} aria-busy={session.running}>
        <span aria-hidden="true">▶</span>
        {session.running ? t("relay.running") : session.result ? t("relay.rerun") : t("relay.run")}
      </button>
    {/if}
    {#if ui.compact && ui.version}
      <p class="version mono">Crossfeed {ui.version}</p>
    {/if}
  </aside>

  <!-- ── Stage ── -->
  <section class="stage" class:spatial={room.spatial} aria-label={t("nav.session")} style:--roster-top={group && wm ? "86px" : group || wm ? "54px" : "12px"}>
    <div class="room-bar">
      <button class="room-toggle cut-br" class:on={room.spatial} aria-pressed={room.spatial} onclick={() => setSpatial(!room.spatial)} title={t("room.help")}>
        <span class="dot" aria-hidden="true"></span>{t("room.toggle")}
      </button>
      {#if room.spatial}
        <div class="room-size" title={t("room.sizeHelp")}>
          <span class="micro">{t("room.size")}</span>
          <select class="size-mode" value={customSize ? "custom" : "default"} onchange={(e) => sizeMode(e.currentTarget.value)} aria-label={t("room.sizeMode")}>
            <option value="default">{t("room.sizeDefault")} · {DEFAULT_SIZE.w} × {DEFAULT_SIZE.d} m</option>
            <option value="custom">{t("room.sizeCustom")}</option>
          </select>
          {#if customSize}
          <input type="number" min="1" max="50" step="0.5" value={room.size.w} onchange={(e) => sizeInput("w", e.currentTarget.value)} aria-label={t("room.width")} />
          <span class="x" aria-hidden="true">×</span>
          <input type="number" min="1" max="50" step="0.5" value={room.size.d} onchange={(e) => sizeInput("d", e.currentTarget.value)} aria-label={t("room.depth")} />
          <span class="micro">m</span>
          {/if}
        </div>
      {/if}
      <button class="room-reset" onclick={resetLayout}>{t("room.reset")}</button>
    </div>
    {#if group || wm}
      <div class="stage-status">
        {#if group}
          <p class="group-status cut-br {group.state}" role="status" aria-live="polite">
            <span class="dot" aria-hidden="true"></span>{groupText}
          </p>
        {/if}
        {#if wm}
          <p class="wm-status cut-br {wm.kind}" role="status" title={t("wm.help")}>
            <span class="wave" aria-hidden="true"></span>{wmText}
          </p>
        {/if}
      </div>
    {/if}
    <div class="topo">
    <Topology
      devices={views}
      ghosts={ghostNames}
      selected={selectedKey}
      {stale}
      {senderName}
      remoteSender={isLive && status?.role === "receiver"}
      showSender={!isLive || (status?.role ?? "idle") !== "idle"}
      liveBars={isLive && (status?.role ?? "idle") !== "idle"}
      senderKey={isLive && status?.local ? "local" : null}
      onplacements={(m) => (placements = m)}
      {emptyTitle}
      {emptyHelp}
      {emptySteps}
      onselect={select}
    />
    </div>
  </section>

  <!-- Diagnostics and the selected device: separate grid areas on the
       desktop, one "Devices" section on a phone. -->
  <div class="devices">
  <!-- ── Diagnostics band: spans under stage and detail ── -->
  <div class="diag">
    <DiagnosticsBand
      devices={isLive ? diagViews : views}
      snapshot={isLive ? null : (session.result?.snapshot ?? null)}
      durationS={session.result?.durationS ?? 30}
      warmupS={session.result?.warmupS ?? 0}
      live={isLive}
      subtitle={bandSubtitle}
      selected={selectedKey}
      {stale}
      onselect={select}
    />
  </div>

  <!-- ── Selected device ── -->
  <aside class="detail" aria-label={t("device.title")}>
    {#if sel}
      <header class="detail-head">
        {#if isLocalSel}
          <h2 class="crumb">{crumb("stage.sender")}</h2>
          <span class="tag-no current">{t("live.thisDevice")}</span>
        {:else}
          <h2 class="crumb">{crumb("device.title")}</h2>
          <span class="tag-no current">{String(selIdx + 1).padStart(2, "0")}</span>
        {/if}
      </header>
      <div class="tri" aria-hidden="true"><i></i><i></i><i></i></div>
      <p class="dev-name mono">{sel.name}</p>

      {#if liveSel}
        <section class="block">
          <h3 class="label">{t("volume.label")}</h3>
          <VolumeControl volume={deviceSlider(liveSel).volume} muted={deviceSlider(liveSel).muted} onchange={(v, m) => liveSel && setLiveVolume(liveSel.id, liveSel.name, v, m)} />
          <p class="help">{status?.role === "sender" ? t("volume.helpTrim") : isLocalSel ? t("volume.helpLocal") : liveSel.kind === "remote" ? t("volume.helpRemote") : t("volume.helpSelf")}</p>
        </section>
      {/if}

      {#if liveSel}
        {@const local = liveSel.kind === "local" || liveSel.kind === "self"}
        <section class="block">
          <h3 class="label">{t("out.label")}</h3>
          {#if local}
            <select class="select" onfocus={loadOutputs} onchange={(e) => liveSel && setOutput(liveSel.id, e.currentTarget.value || null)}>
              <option value="" selected={liveSel.outputChoice === null}>{t("out.follow")}</option>
              {#each live.outputs.length ? live.outputs : [{ name: liveSel.output, transport: liveSel.transport, isDefault: false }] as o}
                {#if o.name}
                  <option value={o.name} selected={liveSel.outputChoice === o.name}>{o.name}{isWireless(o.transport) ? ` · ${o.transport === "airplay" ? t("out.airplay") : t("out.bluetooth")}` : ""}</option>
                {/if}
              {/each}
            </select>
          {/if}
          <p class="out-now">
            {#if isWireless(liveSel.transport)}<span class="bt">{liveSel.transport === "airplay" ? t("out.airplay") : t("out.bluetooth")}</span>{/if}
            <span class="mono">{liveSel.output || "—"}</span>
            <span class="num muted">{liveSel.outputLatencyMs.toFixed(0)} ms {t("out.reported")}</span>
          </p>
          {#if liveSel.outputError}
            <p class="help" role="status">{t("multi.offline")}</p>
          {/if}
          {#if isWireless(liveSel.transport)}
            <p class="help">{t("out.wirelessHint")}</p>
            {#if Math.abs(liveSel.offsetMs) < 0.05}
              <button class="btn try" onclick={() => liveSel && setLiveOffset(liveSel.id, liveSel.name, -150)}>{t("out.try")}</button>
            {/if}
          {:else if liveSel.kind === "remote"}
            <p class="help">{t("out.remote")}</p>
          {/if}
        </section>
      {/if}

      {#if sel}
        {@const choice = room.choice[sel.name] ?? "auto"}
        <section class="block">
          <h3 class="label">{t("room.channel")}</h3>
          <div class="seg seg5" role="radiogroup" aria-label={t("room.channel")}>
            {#each choices as c}
              <button role="radio" aria-checked={choice === c.v} class:on={choice === c.v} onclick={() => choose(sel.name, liveSel?.id ?? sel.key, c.v)}>{t(c.key)}</button>
            {/each}
          </div>
          <p class="help">
            {#if choice === "auto"}
              {room.spatial ? `${t("room.fromPosition")}: ${placeText(placements[sel.name])}` : t("room.autoOff")}
            {:else}
              {t("room.fixed")}
            {/if}
            {#if liveSel && !reached(liveSel.channel, effectiveTarget(sel.name, placements[sel.name])) && status?.role === "sender"}· {t("room.applying")}{/if}
          </p>
        </section>
      {/if}

      <section class="block">
        <h3 class="label">{t("device.offset")}</h3>
        <OffsetControl value={selOffset} onchange={changeOffset} />
        <p class="help">{isLive ? t("device.offsetHelpLive") : t("device.offsetHelp")}</p>
      </section>

      <section class="block">
        <h3 class="label">{isLive ? t("device.errorLive") : t("device.error")}</h3>
        {#if selErr && selMax}
          <div class="err-row">
            <Readout value={selErr.value} unit={selErr.unit} level={selLevel} size="hero" label={t("device.error")} />
            <span class="err-max">{isLive ? t("diag.max10") : t("diag.max")} <span class="num">{selMax.value} {selMax.unit}</span></span>
          </div>
        {/if}
        {#if selOffsetChanged || stale}
          <p class="stale-note">↻ {t("device.rerunHint")}</p>
        {:else}
          <p class="help">{isLive ? t("live.estimateNote") : t("device.errorHelp")}</p>
        {/if}
      </section>

      {#if simSel}
        <dl class="kv">
          <dt>{t("device.link")}</dt><dd>{simSel.link}</dd>
          <dt>{t("device.output")}</dt><dd class="num">{(simSel.outputRate / 1000).toFixed(1)} kHz</dd>
          <dt>{t("device.reportedLatency")}</dt><dd class="num">{simSel.reportedLatencyMs.toFixed(1)} ms</dd>
          <dt>{t("diag.drift")}</dt><dd class="num">{simSel.trueDriftPpm.toFixed(1)} ppm · {t("diag.driftEst")} {simSel.estimatedDriftPpm.toFixed(1)}</dd>
          <dt>{t("diag.clockJitter")}</dt><dd class="num">{simSel.clockJitterUs.toFixed(0)} µs</dd>
          <dt>{t("diag.rtt")}</dt><dd class="num">{simSel.rttMinMs.toFixed(2)} ms</dd>
          <dt>{t("diag.buffer")}</dt><dd class="num">{simSel.bufferMs.toFixed(0)} ms</dd>
          <dt>{t("diag.loss")}</dt><dd class="num">{simSel.missingFrames.toLocaleString()}</dd>
          <dt>{t("diag.resyncs")}</dt><dd class="num">{simSel.resyncs}</dd>
        </dl>
      {:else if liveSel}
        <dl class="kv">
          <dt>{t("device.state")}</dt><dd>{t(`state.${liveSel.state}` as const)}</dd>
          {#if liveSel.kind !== "local"}
            <dt>{t("diag.drift")}</dt><dd class="num">{liveSel.driftPpm.toFixed(2)} ppm</dd>
            <dt>{t("diag.clockJitter")}</dt><dd class="num">{liveSel.clockJitterUs.toFixed(0)} µs</dd>
            <dt>{t("diag.rtt")}</dt><dd class="num">{liveSel.rttMs.toFixed(2)} ms</dd>
          {/if}
          <dt>{t("diag.buffer")}</dt><dd class="num">{liveSel.bufferMs.toFixed(0)} ms</dd>
          {#if liveSel.kind !== "local"}
            <dt>{t("live.recovered")}</dt><dd class="num">{liveSel.recovered}</dd>
            <dt>{t("live.gaps")}</dt><dd class="num">{liveSel.gaps}</dd>
            <dt>{t("live.late")}</dt><dd class="num">{liveSel.latePackets}</dd>
          {/if}
          <dt>{t("diag.loss")}</dt><dd class="num">{liveSel.missingFrames.toLocaleString()}</dd>
          <dt>{t("diag.resyncs")}</dt><dd class="num">{liveSel.resyncs}</dd>
        </dl>
      {/if}
    {:else}
      <h2 class="crumb">{crumb("device.title")}</h2>
      <p class="help">{t("device.none")}</p>
    {/if}
  </aside>
  </div>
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
  .detail-head { display: flex; align-items: center; justify-content: space-between; gap: var(--ef-space-3); }
  .detail > .tri { margin: calc(-1 * var(--ef-space-4)) 0; }
  .dev-name { margin: calc(-1 * var(--ef-space-3)) 0 0; font-size: var(--ef-fs-title); color: var(--text-strong); word-break: break-all; }

  /* Segmented control: square ink frame, current segment = ink block.
     Accent stays reserved for navigation "current" and the primary action. */
  .seg { display: grid; border: 1px solid var(--line-strong); padding: 2px; gap: 2px; }
  .seg button {
    height: 32px;
    border: 0;
    background: transparent;
    color: var(--text-muted);
    font-size: var(--ef-fs-caption);
    font-weight: var(--ef-fw-medium);
    letter-spacing: 0.06em;
    text-transform: uppercase;
    cursor: pointer;
  }
  .seg button:hover { color: var(--text-strong); }
  .seg button.on { background: var(--control); color: var(--on-control); font-weight: var(--ef-fw-bold); }
  .modes { grid-template-columns: 1fr 1fr; }
  .seg5 { grid-template-columns: repeat(4, 1fr); }
  .seg5 button { text-transform: none; letter-spacing: 0; }

  .label {
    display: block;
    margin: 0 0 var(--ef-space-2);
    font-size: var(--ef-fs-caption);
    font-weight: var(--ef-fw-medium);
    color: var(--text-muted);
    letter-spacing: 0.04em;
  }
  .select { height: 36px; padding: 0 8px; border: 1px solid var(--line-strong); background: var(--surface-base); color: var(--text-strong); font: inherit; font-size: var(--ef-fs-caption); min-width: 0; }
  .out-now { margin: 0; display: flex; flex-wrap: wrap; gap: 6px; align-items: baseline; font-size: var(--ef-fs-caption); color: var(--text); }
  .out-now .muted { color: var(--text-muted); }
  .bt { padding: 0 6px; background: var(--data); color: var(--surface-base); font-size: var(--ef-fs-micro); font-weight: var(--ef-fw-bold); letter-spacing: 0.06em; text-transform: uppercase; }
  .try { align-self: flex-start; }
  .room-bar { position: absolute; top: var(--ef-space-3); left: var(--ef-space-3); z-index: 6; display: flex; flex-wrap: wrap; gap: var(--ef-space-2); align-items: center; max-width: calc(100% - 2 * var(--ef-space-3)); }
  .room-bar > * { flex: none; }
  .room-toggle { display: flex; align-items: center; gap: 8px; height: 30px; padding: 0 12px 0 10px; border: 0; background: var(--control-dark); color: var(--text); font-size: var(--ef-fs-caption); cursor: pointer; }
  .room-toggle .dot { width: 10px; height: 10px; box-shadow: inset 0 0 0 2px var(--text-muted); }
  .room-toggle.on { background: var(--control); color: var(--on-control); }
  .room-toggle.on .dot { background: var(--action); box-shadow: none; }
  .stage-status { position: absolute; top: var(--ef-space-3); right: var(--ef-space-3); z-index: 6; display: flex; flex-direction: column; align-items: flex-end; gap: 6px; max-width: 45%; pointer-events: none; }
  .stage-status > p { pointer-events: auto; }
  .stage.spatial .stage-status { max-width: 276px; }
  .wm-status { margin: 0; display: flex; align-items: center; gap: 8px; height: 26px; padding: 0 10px; max-width: 100%; background: var(--control-dark); color: var(--text-muted); font-size: var(--ef-fs-caption); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .wm-status .wave { width: 12px; height: 8px; flex: none; background: repeating-linear-gradient(90deg, currentColor 0 2px, transparent 2px 4px); opacity: 0.8; }
  .wm-status.heard, .wm-status.listening { color: var(--text-strong); }
  .wm-status.heard .wave { color: var(--locked); }
  .wm-status.fixed { color: var(--text-strong); box-shadow: inset var(--ef-accent-bar) 0 0 var(--trace); }
  .wm-status.fixed .wave { color: var(--trace); }
  .wm-status.error { box-shadow: inset var(--ef-accent-bar) 0 0 var(--critical); }
  .group-status { margin: 0; display: flex; align-items: center; gap: 8px; height: 30px; padding: 0 12px 0 10px; max-width: 100%; background: var(--control-dark); color: var(--text-strong); font-size: var(--ef-fs-caption); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .group-status .dot { width: 10px; height: 10px; flex: none; background: var(--locked); }
  .group-status.aligning .dot { background: var(--text-muted); animation: group-pulse 1.2s ease-in-out infinite; }
  .group-status.problem { box-shadow: inset var(--ef-accent-bar) 0 0 var(--critical); }
  .group-status.problem .dot { background: var(--critical); }
  @keyframes group-pulse { 50% { opacity: 0.35; } }
  @media (prefers-reduced-motion: reduce) { .group-status.aligning .dot { animation: none; } }
  @media (max-width: 760px) { .stage-status { top: auto; bottom: var(--ef-space-3); left: var(--ef-space-3); right: auto; align-items: flex-start; max-width: calc(100% - 2 * var(--ef-space-3)); } }
  .room-size { display: flex; align-items: center; gap: 6px; height: 30px; padding: 0 10px; background: var(--control-dark); color: var(--text); font-size: var(--ef-fs-caption); white-space: nowrap; }
  .room-size .micro { margin-right: 2px; }
  .room-size .x { color: var(--text-muted); }
  .room-size .size-mode { height: 22px; padding: 0 4px; border: 0; box-shadow: inset 0 0 0 1px var(--line-strong); background: var(--surface-base); color: var(--text-strong); font: inherit; cursor: pointer; }
  /* No native spinners: on macOS/Windows they overlap the digits at this width. */
  .room-size input { box-sizing: content-box; width: 4ch; height: 22px; padding: 0 6px; border: 0; box-shadow: inset 0 0 0 1px var(--line-strong); background: var(--surface-base); color: var(--text-strong); font: inherit; font-variant-numeric: tabular-nums; text-align: center; appearance: textfield; -moz-appearance: textfield; }
  .room-size input::-webkit-inner-spin-button, .room-size input::-webkit-outer-spin-button { -webkit-appearance: none; margin: 0; }
  .room-size input:focus-visible { outline: 2px solid var(--action); outline-offset: 0; }
  .room-reset { height: 30px; padding: 0 10px; border: 0; background: var(--control-dark); color: var(--text); font-size: var(--ef-fs-caption); white-space: nowrap; cursor: pointer; }
  .room-reset:hover { color: var(--text-strong); text-decoration: underline; }
  .help { margin: 0; font-size: var(--ef-fs-caption); color: var(--text-muted); line-height: 1.5; }
  .field { display: flex; flex-direction: column; gap: var(--ef-space-2); }
  .field input[type="range"] { width: 100%; accent-color: var(--text-strong); }
  .ends { display: flex; justify-content: space-between; font-size: var(--ef-fs-micro); letter-spacing: var(--ef-tracking-label); text-transform: uppercase; color: var(--text-muted); }

  .mode { border-left: var(--ef-accent-bar) solid var(--text-muted); padding-left: var(--ef-space-3); }
  .mode p { margin: 4px 0 0; font-size: var(--ef-fs-caption); color: var(--text-muted); line-height: 1.5; }

  .kv { display: grid; grid-template-columns: auto 1fr; gap: 6px var(--ef-space-4); margin: 0; font-size: var(--ef-fs-caption); }
  .kv dt { color: var(--text-muted); }
  .kv dd { margin: 0; text-align: right; color: var(--text); }

  .block { display: flex; flex-direction: column; gap: var(--ef-space-2); }
  .err-row { display: flex; align-items: baseline; justify-content: space-between; gap: var(--ef-space-3); flex-wrap: wrap; }
  .err-max { font-size: var(--ef-fs-caption); color: var(--text-muted); }
  .stale-note { margin: 0; font-size: var(--ef-fs-caption); color: var(--text); }

  .primary { margin-top: auto; width: 100%; }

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
    .detail > header, .detail > h2, .detail > .tri, .detail > .dev-name { grid-column: 1 / -1; }
  }
  .devices { display: contents; }
  .topo { display: contents; }
  .version { display: none; }

  /* ── Phone: one section at a time, chosen in the app's tab bar ── */
  .session.compact { display: block; position: relative; height: 100%; overflow: hidden; }
  .compact > .rail, .compact > .stage, .compact > .devices { display: none; }
  .compact > .rail, .compact > .stage, .compact > .devices { position: absolute; inset: 0; }

  /* Connect: the relay controls, one column, the join button in thumb reach */
  .compact[data-pane="relay"] > .rail {
    display: flex;
    border: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: var(--ef-space-6) var(--ef-space-4) 0;
    gap: var(--ef-space-6);
  }
  .compact.landscape[data-pane="relay"] > .rail { padding-inline: max(var(--ef-space-6), calc((100% - 560px) / 2)); }
  .compact .version { display: block; margin: 0; padding-bottom: var(--ef-space-4); font-size: var(--ef-fs-micro); color: var(--text-muted); text-align: center; }
  .compact .primary { position: sticky; bottom: var(--ef-space-3); }
  /* The join / leave button comes last, under the master volume */
  .compact > .rail > :global(.primary-bar) { order: 10; }
  .compact > .rail > .version { order: 11; padding-top: var(--ef-space-2); }

  /* Room: the controls in a row above the map, never over it */
  .compact[data-pane="room"] > .stage { display: flex; flex-direction: column; }
  .compact .room-bar, .compact .stage-status { position: static; max-width: none; }
  .compact .room-bar { padding: var(--ef-space-3) var(--ef-space-4) 0; gap: var(--ef-space-2); }
  .compact .stage-status { flex-direction: row; flex-wrap: wrap; align-items: center; padding: var(--ef-space-2) var(--ef-space-4) 0; }
  .compact .room-toggle, .compact .room-reset, .compact .room-size { height: 44px; }
  .compact .room-size .size-mode, .compact .room-size input { height: 32px; }
  .compact .topo { display: flex; flex: 1; min-height: 0; position: relative; }
  .compact .topo > :global(.stage) { min-height: 0; flex: 1; }
  .compact.landscape .room-bar { padding-top: var(--ef-space-2); }
  .compact.landscape .room-bar, .compact.landscape .stage-status { padding-inline: var(--ef-space-3); }

  /* Devices: list then the selected device; side by side when held sideways */
  .compact[data-pane="devices"] > .devices {
    display: flex;
    flex-direction: column;
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  .compact .diag { max-height: none; flex: none; grid-area: auto; }
  .compact .detail { grid-area: auto; display: flex; flex: none; border: 0; border-top: 1px solid var(--line); overflow: visible; padding-bottom: var(--ef-space-8); }
  .compact.landscape[data-pane="devices"] > .devices {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(280px, 340px);
    overflow: hidden;
  }
  .compact.landscape .diag, .compact.landscape .detail { overflow-y: auto; overscroll-behavior: contain; min-height: 0; }
  .compact.landscape .detail { border-top: 0; border-left: 1px solid var(--line); padding-bottom: calc(var(--ef-space-6) + env(safe-area-inset-bottom)); }
  .compact.landscape .diag { padding-bottom: env(safe-area-inset-bottom); }

  /* Touch: 44 pt targets */
  .compact .seg button { height: 44px; }
  .compact .select { height: 44px; font-size: var(--ef-fs-field); }
  .compact :global(.text) { height: 44px; }
  .compact :global(.seg button) { height: 44px; }
  .compact :global(.link) { min-height: 44px; }
  .compact :global(.auto), .compact :global(.radio) { min-height: 44px; }
  .compact :global(input[type="range"]) { height: 32px; }
  .compact :global(.btn.big) { min-height: 52px; }
</style>
