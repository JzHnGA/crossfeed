<script lang="ts">
  // Live relay rail: choose Send or Receive, pair with a 6-digit code,
  // and run the session. The one action available at any moment is the
  // yellow button.
  import Readout from "./Readout.svelte";
  import { live, scan, startSend, setAvTrim, join, stop, setDelay, setAutoDelay, delaySync, setAutoConnect, forgetSender, loadOutputs, addOutput, removeOutput, setPlayHere } from "../lib/live.svelte";
  import { session } from "../lib/session.svelte";
  import { t, crumb } from "../lib/i18n.svelte";
  import { scramble } from "../lib/scramble";
  import { isWireless } from "../lib/api";

  let role = $derived(live.status?.role ?? "idle");
  // Receiver: this computer's own output, and the further speakers it also drives.
  let me = $derived(live.status?.devices.find((d) => d.kind === "self"));
  let extras = $derived(live.status?.devices.filter((d) => d.kind === "extra") ?? []);
  /** Outputs not yet playing: Bluetooth / AirPlay first. */
  let choosable = $derived(
    live.outputs
      .filter((o) => o.name !== live.status?.localOutput && !extras.some((x) => x.output === o.name))
      .sort((a, b) => Number(isWireless(b.transport)) - Number(isWireless(a.transport))),
  );
  // Keep the list current during a session: a speaker paired in Bluetooth
  // settings after the session started must show up without a restart.
  $effect(() => {
    if (role !== "receiver" && role !== "sender") return;
    loadOutputs();
    const timer = setInterval(loadOutputs, 3000);
    return () => clearInterval(timer);
  });
  let senders = $derived(live.peers.filter((p) => p.role === "sender"));
  let codeOk = $derived(/^\d{6}$/.test(live.code.replace(/[\s-]/g, "")));
  let canJoin = $derived(codeOk && (!!live.pick || live.manualAddr.trim().length > 0));
  let code = $derived(live.status?.code ?? "");

  delaySync.apply = (ms) => (session.targetDelayMs = ms);

  function onDelay(v: number) {
    session.targetDelayMs = v;
    if (role === "sender") setDelay(v);
  }
</script>

<h2 class="crumb">{crumb("relay.title")}</h2>

{#if live.notTauri}
  <p class="note">{t("live.notTauri")}</p>
{:else if role === "sender" && live.status}
  <section class="code-block" aria-label={t("live.code")}>
    <span class="label">{t("live.code")}</span>
    <span class="code num" aria-live="polite" use:scramble={code}>{code.slice(0, 3)} {code.slice(3)}</span>
    <p class="help">{t("live.codeHelp")}</p>
  </section>
  <dl class="kv">
    <dt>{t("live.source")}</dt><dd>{live.status.source}</dd>
    {#if live.status.capturePeakDb !== null}
      <dt>{t("live.capture")}</dt>
      <dd class="num">{live.status.capturePeakDb < -100 ? t("live.silent") : `${live.status.capturePeakDb.toFixed(1)} dBFS`}</dd>
    {/if}
    <dt>{t("live.output")}</dt><dd>{live.status.localOutput ?? "—"}</dd>
    <dt>{t("live.resent")}</dt><dd class="num">{live.status.retransmits}</dd>
  </dl>
  {#if live.status.captureError}
    <p class="error" role="alert"><strong>{t("live.captureError")}</strong>{live.status.captureError}</p>
  {/if}
  <div class="field">
    <span class="label row">
      <label for="ldelay">{t("relay.target")}</label>
      <label class="auto" title={t("delay.autoHelp")}>
        <input type="checkbox" checked={live.status.autoDelay} onchange={(e) => setAutoDelay(e.currentTarget.checked)} /> {t("delay.auto")}
      </label>
    </span>
    <Readout value={String(Math.round(live.status.targetDelayMs))} unit="ms" size="lg" />
    <input id="ldelay" type="range" min="80" max="500" step="10" value={session.targetDelayMs} oninput={(e) => onDelay(+e.currentTarget.value)} />
    <span class="ends"><span>{t("relay.tight")}</span><span>{t("relay.stable")}</span></span>
    {#if live.status.autoDelay && live.status.delayReason}
      <p class="raised">{t("delay.raised").replace("{ms}", String(Math.round(live.status.targetDelayMs))).replace("{why}", live.status.delayReason)}</p>
    {:else if live.status.autoDelay}
      <p class="help">{t("delay.autoHelp")}</p>
    {/if}
  </div>
  <!-- Lip sync: the delay a video player on this computer must match. -->
  <div class="field">
    <span class="label">{t("video.label")}</span>
    <Readout value={String(Math.round(live.status.videoDelayMs))} unit="ms" size="md" />
    <span class="trim">
      <span class="label">{t("video.trim")}</span>
      <button class="link" onclick={() => setAvTrim((live.status?.avTrimMs ?? 0) - 10)} aria-label={t("video.earlier")}>−10</button>
      <span class="num">{(live.status.avTrimMs > 0 ? "+" : "") + Math.round(live.status.avTrimMs)} ms</span>
      <button class="link" onclick={() => setAvTrim((live.status?.avTrimMs ?? 0) + 10)} aria-label={t("video.later")}>+10</button>
      {#if live.status.avTrimMs !== 0}<button class="link" onclick={() => setAvTrim(0)}>{t("video.reset")}</button>{/if}
    </span>
    <p class="help">{t("video.trimHelp")}</p>
    <p class="help">{live.status.videoDelayReported ? t("video.reported") : t("video.manual").replace("{ms}", String(Math.round(live.status.videoDelayMs)))}</p>
  </div>
  <!-- This computer's further outputs (e.g. a Bluetooth speaker), in sync
       like any other device; the sending computer can drive them too. -->
  {#if extras.length || choosable.length}
    <div class="field">
      <span class="label">{t("multi.label")}</span>
      {#if extras.length}
        <ul class="extras">
          {#each extras as x (x.id)}
            <li>
              <span class="dot" class:off={!!x.outputError} aria-hidden="true"></span>
              <span class="x-name">
                <span class="pname">{x.name}</span>
                <span class="pmeta">{x.outputError ? t("multi.offline") : t(`state.${x.state}` as const)}</span>
              </span>
              <button class="link" onclick={() => removeOutput(x.id)}>{t("multi.remove")}</button>
            </li>
          {/each}
        </ul>
      {/if}
      <select class="text" onfocus={loadOutputs} disabled={live.busy}
        onchange={(e) => { const v = e.currentTarget.value; e.currentTarget.value = ""; if (v) addOutput(v); }}>
        <option value="" selected>{t("multi.pick")}</option>
        {#each choosable as o (o.name)}
          <option value={o.name}>{o.name}{isWireless(o.transport) ? ` · ${o.transport === "airplay" ? t("out.airplay") : t("out.bluetooth")}` : ""}</option>
        {/each}
      </select>
      {#if live.outputs.length > 0 && choosable.length === 0}
        <p class="hint" role="status">{t("multi.none")}</p>
      {/if}
      <p class="help">{t("multi.help")}</p>
    </div>
  {/if}
{:else if role === "receiver" && live.status}
  <dl class="kv">
    <dt>{t("live.receivingFrom")}</dt><dd>{live.status.senderName}</dd>
    <dt>{t("live.address")}</dt><dd class="mono">{live.status.senderAddr}</dd>
    <dt>{t("live.output")}</dt><dd>{live.status.localOutput ?? "—"}</dd>
  </dl>
  <div class="field">
    <span class="label">{t("multi.label")}</span>
    <label class="auto">
      <input type="checkbox" checked={!(me?.muted ?? false)} onchange={(e) => setPlayHere(e.currentTarget.checked)} /> {t("multi.here")}
      <span class="muted mono">{live.status.localOutput ?? ""}</span>
    </label>
    {#if extras.length}
      <ul class="extras">
        {#each extras as x (x.id)}
          <li>
            <span class="dot" class:off={!!x.outputError} aria-hidden="true"></span>
            <span class="x-name">
              <span class="pname">{x.name}</span>
              <span class="pmeta">{x.outputError ? t("multi.offline") : t(`state.${x.state}` as const)}</span>
            </span>
            <button class="link" onclick={() => removeOutput(x.id)}>{t("multi.remove")}</button>
          </li>
        {/each}
      </ul>
    {/if}
    <select class="text" onfocus={loadOutputs} disabled={live.busy}
      onchange={(e) => { const v = e.currentTarget.value; e.currentTarget.value = ""; if (v) addOutput(v); }}>
      <option value="" selected>{t("multi.pick")}</option>
      {#each choosable as o (o.name)}
        <option value={o.name}>{o.name}{isWireless(o.transport) ? ` · ${o.transport === "airplay" ? t("out.airplay") : t("out.bluetooth")}` : ""}</option>
      {/each}
    </select>
    {#if live.outputs.length > 0 && choosable.length === 0}
      <!-- Shown in full here: a <select> option cannot wrap and was cut off. -->
      <p class="hint" role="status">{t("multi.none")}</p>
    {/if}
    <p class="help">{t("multi.help")}</p>
  </div>
{:else}
  {#if !live.canSend}
    <p class="help">{t("live.receiveOnly")}</p>
  {:else}
  <div class="seg" role="tablist" aria-label={t("live.role")}>
    <button role="tab" aria-selected={live.tab === "send"} class:on={live.tab === "send"} onclick={() => (live.tab = "send")}>{t("live.send")}</button>
    <button role="tab" aria-selected={live.tab === "receive"} class:on={live.tab === "receive"} onclick={() => { live.tab = "receive"; scan(); }}>{t("live.receive")}</button>
  </div>
  {/if}

  {#if live.tab === "send"}
    <p class="help">{t("live.sendHelp")}</p>
    <fieldset class="field">
      <legend class="label">{t("live.source")}</legend>
      <label class="radio"><input type="radio" name="src" value="system" bind:group={live.source} /> {t("live.system")}</label>
      <label class="radio"><input type="radio" name="src" value="tone" bind:group={live.source} /> {t("live.tone")}</label>
      <label class="radio"><input type="radio" name="src" value="hal" bind:group={live.source} /> {t("live.hal")}</label>
    </fieldset>
    <div class="field">
      <label class="label" for="sdelay">{t("relay.target")}</label>
      <Readout value={String(session.targetDelayMs)} unit="ms" size="lg" />
      <input id="sdelay" type="range" min="80" max="500" step="10" bind:value={session.targetDelayMs} />
      <span class="ends"><span>{t("relay.tight")}</span><span>{t("relay.stable")}</span></span>
      <p class="help">{t("relay.targetHelp")}</p>
    </div>
  {:else}
    {#if live.remembered}
      <div class="remembered">
        <span class="dot" aria-hidden="true"></span>
        <span class="r-name mono">{live.remembered.name}</span>
        <button class="link" onclick={forgetSender}>{t("live.forget")}</button>
      </div>
    {/if}
    <div class="field">
      <span class="label row">{t("live.senders")}
        <button class="link" onclick={scan} disabled={live.scanning}>{live.scanning ? t("live.scanning") : t("live.scan")}</button>
      </span>
      {#if senders.length === 0}
        <p class="help">{live.scanning ? t("live.scanning") : t("live.noSenders")}</p>
      {:else}
        <ul class="peers" role="radiogroup" aria-label={t("live.senders")}>
          {#each senders as p (p.addr)}
            <li>
              <button role="radio" aria-checked={live.pick === p.addr} class:sel={live.pick === p.addr} onclick={() => { live.pick = p.addr; live.manualAddr = ""; }}>
                <span class="pname">{p.name}</span><span class="pmeta mono">{p.os} · {p.addr}</span>
              </button>
            </li>
          {/each}
        </ul>
      {/if}
      <label class="label" for="maddr">{t("live.manual")}</label>
      <input id="maddr" class="text mono" placeholder="192.168.1.20:47800" bind:value={live.manualAddr} />
    </div>
    <div class="field">
      <label class="label" for="lcode">{t("live.enterCode")}</label>
      <input id="lcode" class="text code-in num" inputmode="numeric" autocomplete="one-time-code" maxlength="7" placeholder="000 000" bind:value={live.code}
        onkeydown={(e) => e.key === "Enter" && canJoin && join()} />
    </div>
    <label class="auto" title={t("live.autoConnectHelp")}>
      <input type="checkbox" checked={live.autoConnect} onchange={(e) => setAutoConnect(e.currentTarget.checked)} /> {t("live.autoConnect")}
    </label>
  {/if}
{/if}

{#if live.error}
  <p class="error" role="alert"><strong>{t("error.generic")}</strong>{live.error}</p>
{/if}

{#if !live.notTauri}
  <div class="primary-bar">
    {#if role === "idle"}
      {#if live.tab === "send"}
        <button class="btn go big primary" onclick={() => startSend(session.targetDelayMs)} disabled={live.busy} aria-busy={live.busy}>
          <span aria-hidden="true">▶</span>
          {live.busy ? t("live.starting") : t("live.start")}
        </button>
      {:else}
        <button class="btn go big primary" onclick={join} disabled={live.busy || !canJoin} aria-busy={live.busy}>
          <span aria-hidden="true">▶</span>
          {live.busy ? t("live.joining") : t("live.join")}
        </button>
      {/if}
    {:else}
      <button class="btn go big primary" onclick={stop} disabled={live.busy}>
        <span aria-hidden="true">■</span>
        {role === "sender" ? t("live.stop") : t("live.leave")}
      </button>
    {/if}
  </div>
{/if}

<style>
  h2.crumb { margin: 0; }
  .label { display: block; margin: 0 0 var(--ef-space-2); font-size: var(--ef-fs-caption); font-weight: var(--ef-fw-medium); color: var(--text-muted); letter-spacing: 0.04em; padding: 0; }
  .label.row { display: flex; justify-content: space-between; align-items: baseline; }
  .help, .note { margin: 0; font-size: var(--ef-fs-caption); color: var(--text-muted); line-height: 1.5; }
  .field { display: flex; flex-direction: column; gap: var(--ef-space-2); border: 0; margin: 0; padding: 0; min-width: 0; }
  .field input[type="range"] { width: 100%; accent-color: var(--text-strong); }
  .trim { display: flex; align-items: baseline; gap: var(--ef-space-2); flex-wrap: wrap; }
  .ends { display: flex; justify-content: space-between; font-size: var(--ef-fs-micro); letter-spacing: var(--ef-tracking-label); text-transform: uppercase; color: var(--text-muted); }
  .auto { display: inline-flex; align-items: center; gap: 4px; cursor: pointer; color: var(--text); }
  .auto input { accent-color: var(--text-strong); margin: 0; }
  .remembered { display: flex; align-items: center; gap: var(--ef-space-2); padding: var(--ef-space-2) var(--ef-space-3); background: var(--surface-base); border: 1px solid var(--line); font-size: var(--ef-fs-caption); }
  .remembered .dot { width: 8px; height: 8px; background: var(--locked); flex: none; }
  .remembered .r-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .remembered .link { text-decoration: underline; }
  .raised { margin: 0; font-size: var(--ef-fs-caption); color: var(--text); border-left: var(--ef-accent-bar) solid var(--warn); padding-left: var(--ef-space-2); overflow-wrap: anywhere; }
  .radio { display: flex; align-items: center; gap: var(--ef-space-2); min-height: 32px; cursor: pointer; }
  .radio input { accent-color: var(--text-strong); }

  /* Segmented control: square ink frame, current segment = ink block */
  .seg { display: grid; grid-template-columns: 1fr 1fr; border: 1px solid var(--line-strong); padding: 2px; gap: 2px; }
  .seg button { height: 32px; border: 0; background: transparent; color: var(--text-muted); font-size: var(--ef-fs-caption); font-weight: var(--ef-fw-medium); letter-spacing: 0.06em; text-transform: uppercase; cursor: pointer; }
  .seg button:hover { color: var(--text-strong); }
  .seg button.on { background: var(--control); color: var(--on-control); font-weight: var(--ef-fw-bold); }

  .code-block { display: flex; flex-direction: column; gap: 4px; border-left: var(--ef-accent-bar) solid var(--trace); padding-left: var(--ef-space-3); }
  .code { font-family: var(--ef-font-ui); font-stretch: var(--ef-wider); font-size: 44px; font-weight: var(--ef-fw-xbold); color: var(--text-strong); letter-spacing: 0.08em; line-height: 1; }

  .kv { display: grid; grid-template-columns: auto 1fr; gap: 6px var(--ef-space-4); margin: 0; font-size: var(--ef-fs-caption); }
  .kv dt { color: var(--text-muted); }
  .kv dd { margin: 0; text-align: right; color: var(--text); overflow-wrap: anywhere; }

  /* Sender list: record rows, not cards — hairline separation, the picked
     one gets the trace edge bar and shifts right */
  .peers { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
  .peers li + li { border-top: 1px solid var(--line); }
  .peers li:first-child { border-top: 1px solid var(--line); }
  .peers li:last-child { border-bottom: 1px solid var(--line); }
  .peers button {
    width: 100%;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding: var(--ef-space-2) var(--ef-space-3);
    border: 0;
    background: transparent;
    text-align: left;
    cursor: pointer;
    box-shadow: inset 0 0 0 0 var(--trace);
    transition: box-shadow var(--ef-dur-micro) var(--ef-snap), transform var(--ef-dur-micro) var(--ef-snap), background var(--ef-dur-micro) var(--ef-ease);
  }
  .peers button:hover { background: var(--texture); box-shadow: inset var(--ef-accent-bar) 0 0 var(--trace); }
  .peers button.sel { box-shadow: inset var(--ef-accent-bar) 0 0 var(--trace); transform: translateX(6px); }
  .pname { color: var(--text-strong); }
  .pmeta { font-size: var(--ef-fs-micro); color: var(--text-muted); }
  .link { border: 0; background: none; color: var(--text); text-decoration: underline; cursor: pointer; font-size: var(--ef-fs-caption); padding: 0; }
  .link:disabled { color: var(--text-muted); text-decoration: none; cursor: progress; }
  .text { height: 36px; padding: 0 10px; border: 1px solid var(--line-strong); background: var(--surface-base); color: var(--text-strong); min-width: 0; }
  .text:focus-visible { outline: none; border-color: var(--text-strong); box-shadow: inset 0 -2px 0 var(--trace); }
  .code-in { font-size: 22px; letter-spacing: 0.2em; height: 48px; text-align: center; }

  .muted { color: var(--text-muted); font-size: var(--ef-fs-micro); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .extras { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
  .extras li { display: flex; align-items: center; gap: var(--ef-space-2); padding: var(--ef-space-2) 0; border-top: 1px solid var(--line); }
  .extras li:last-child { border-bottom: 1px solid var(--line); }
  .extras .dot { width: 8px; height: 8px; background: var(--locked); flex: none; }
  .extras .dot.off { background: var(--warn); }
  .x-name { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .x-name .pname { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .hint { margin: 0; font-size: var(--ef-fs-caption); color: var(--text); line-height: 1.5; white-space: normal; overflow-wrap: anywhere; border-left: var(--ef-accent-bar) solid var(--warn); padding-left: var(--ef-space-2); }

  .primary-bar { margin-top: auto; }
  .primary { width: 100%; }
  /* On a phone the button stays in reach, on an opaque bar so it never
     sits over the text it scrolls past. */
  :global(.compact) .primary-bar {
    position: sticky;
    bottom: 0;
    z-index: 1;
    margin-inline: calc(-1 * var(--ef-space-4));
    padding: var(--ef-space-3) var(--ef-space-4);
    background: var(--surface-panel);
    border-top: 1px solid var(--line);
  }
  :global(.compact.landscape) .primary-bar { padding-bottom: max(var(--ef-space-3), env(safe-area-inset-bottom)); }
</style>
