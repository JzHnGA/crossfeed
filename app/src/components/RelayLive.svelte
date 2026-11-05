<script lang="ts">
  // Live relay rail: choose Send or Receive, pair with a 6-digit code,
  // and run the session. The one action available at any moment is the
  // yellow button.
  import Readout from "./Readout.svelte";
  import { live, scan, startSend, join, stop, setDelay, setAutoDelay, delaySync, setAutoConnect, forgetSender } from "../lib/live.svelte";
  import { session } from "../lib/session.svelte";
  import { t, crumb } from "../lib/i18n.svelte";

  let role = $derived(live.status?.role ?? "idle");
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
    <span class="code num" aria-live="polite">{code.slice(0, 3)}<span class="gap"></span>{code.slice(3)}</span>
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
{:else if role === "receiver" && live.status}
  <dl class="kv">
    <dt>{t("live.receivingFrom")}</dt><dd>{live.status.senderName}</dd>
    <dt>{t("live.address")}</dt><dd class="mono">{live.status.senderAddr}</dd>
    <dt>{t("live.output")}</dt><dd>{live.status.localOutput ?? "—"}</dd>
  </dl>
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
  {#if role === "idle"}
    {#if live.tab === "send"}
      <button class="primary" onclick={() => startSend(session.targetDelayMs)} disabled={live.busy} aria-busy={live.busy}>
        <span class="icon" aria-hidden="true">{#if live.busy}<span class="spin"></span>{:else}▶{/if}</span>
        {live.busy ? t("live.starting") : t("live.start")}
      </button>
    {:else}
      <button class="primary" onclick={join} disabled={live.busy || !canJoin} aria-busy={live.busy}>
        <span class="icon" aria-hidden="true">{#if live.busy}<span class="spin"></span>{:else}▶{/if}</span>
        {live.busy ? t("live.joining") : t("live.join")}
      </button>
    {/if}
  {:else}
    <button class="primary" onclick={stop} disabled={live.busy}>
      <span class="icon" aria-hidden="true">■</span>
      {role === "sender" ? t("live.stop") : t("live.leave")}
    </button>
  {/if}
{/if}

<style>
  h2.crumb { margin: 0; }
  .label { display: block; margin: 0 0 var(--ef-space-2); font-size: var(--ef-fs-caption); font-weight: var(--ef-fw-medium); color: var(--text-muted); letter-spacing: 0.04em; padding: 0; }
  .label.row { display: flex; justify-content: space-between; align-items: baseline; }
  .help, .note { margin: 0; font-size: var(--ef-fs-caption); color: var(--text-muted); line-height: 1.5; }
  .field { display: flex; flex-direction: column; gap: var(--ef-space-2); border: 0; margin: 0; padding: 0; min-width: 0; }
  .field input[type="range"] { width: 100%; accent-color: var(--text-strong); }
  .ends { display: flex; justify-content: space-between; font-size: var(--ef-fs-micro); letter-spacing: var(--ef-tracking-label); text-transform: uppercase; color: var(--text-muted); }
  .auto { display: inline-flex; align-items: center; gap: 4px; cursor: pointer; color: var(--text); }
  .auto input { accent-color: var(--text-strong); margin: 0; }
  .remembered { display: flex; align-items: center; gap: var(--ef-space-2); padding: var(--ef-space-2) var(--ef-space-3); background: var(--surface-base); border-radius: var(--ef-radius-pill); font-size: var(--ef-fs-caption); }
  .remembered .dot { width: 8px; height: 8px; border-radius: 50%; background: var(--locked); flex: none; }
  .remembered .r-name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .remembered .link { text-decoration: underline; }
  .raised { margin: 0; font-size: var(--ef-fs-caption); color: var(--text); border-left: var(--ef-accent-bar) solid var(--warn); padding-left: var(--ef-space-2); overflow-wrap: anywhere; }
  .radio { display: flex; align-items: center; gap: var(--ef-space-2); min-height: 32px; cursor: pointer; }
  .radio input { accent-color: var(--text-strong); }

  .seg { display: grid; grid-template-columns: 1fr 1fr; background: var(--surface-base); border-radius: var(--ef-radius-pill); padding: 3px; }
  .seg button { height: 32px; border: 0; border-radius: var(--ef-radius-pill); background: transparent; color: var(--text-muted); font-weight: var(--ef-fw-medium); cursor: pointer; }
  .seg button.on { background: var(--control); color: var(--on-control); }

  .code-block { display: flex; flex-direction: column; gap: 4px; border-left: var(--ef-accent-bar) solid var(--selected); padding-left: var(--ef-space-3); }
  .code { font-family: var(--ef-font-latin); font-size: 44px; font-weight: var(--ef-fw-bold); color: var(--text-strong); letter-spacing: 0.08em; line-height: 1; }
  .code .gap { display: inline-block; width: 0.35em; }

  .kv { display: grid; grid-template-columns: auto 1fr; gap: 6px var(--ef-space-4); margin: 0; font-size: var(--ef-fs-caption); }
  .kv dt { color: var(--text-muted); }
  .kv dd { margin: 0; text-align: right; color: var(--text); overflow-wrap: anywhere; }

  .peers { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .peers button { width: 100%; display: flex; flex-direction: column; align-items: flex-start; gap: 2px; padding: var(--ef-space-2) var(--ef-space-3); border: 0; background: var(--surface-base); border-radius: var(--ef-radius-panel); text-align: left; cursor: pointer; box-shadow: inset 0 0 0 1px transparent; }
  .peers button:hover { box-shadow: inset 0 0 0 1px var(--line-strong); }
  .peers button.sel { box-shadow: inset var(--ef-accent-bar) 0 0 var(--selected), inset 0 0 0 1px var(--line-strong); }
  .pname { color: var(--text-strong); }
  .pmeta { font-size: var(--ef-fs-micro); color: var(--text-muted); }
  .link { border: 0; background: none; color: var(--text); text-decoration: underline; cursor: pointer; font-size: var(--ef-fs-caption); padding: 0; }
  .link:disabled { color: var(--text-muted); text-decoration: none; cursor: progress; }
  .text { height: 36px; padding: 0 10px; border: 1px solid var(--line-strong); border-radius: var(--ef-radius-panel); background: var(--surface-base); color: var(--text-strong); min-width: 0; }
  .code-in { font-size: 22px; letter-spacing: 0.2em; height: 48px; text-align: center; }

  .error { margin: 0; padding: var(--ef-space-3); border-left: var(--ef-accent-bar) solid var(--critical); background: var(--critical-tint); font-size: var(--ef-fs-caption); overflow-wrap: anywhere; }
  .error strong { display: block; color: var(--critical-text); }

  .primary { margin-top: auto; display: flex; align-items: center; gap: var(--ef-space-3); height: 48px; padding: 0 var(--ef-space-6) 0 6px; border: 0; border-radius: var(--ef-radius-pill); background: var(--action); color: var(--on-action); font-size: var(--ef-fs-body); font-weight: var(--ef-fw-bold); letter-spacing: 0.04em; cursor: pointer; transition: transform var(--ef-dur-micro) var(--ef-ease-out), box-shadow var(--ef-dur-micro) var(--ef-ease-out); }
  .primary:hover:not(:disabled) { filter: brightness(1.05); }
  .primary:active:not(:disabled) { transform: scale(var(--ef-scale-press)); box-shadow: 0 0 0 2px var(--surface-panel), 0 0 0 4px var(--action); }
  .primary:disabled { cursor: not-allowed; opacity: 0.55; }
  .primary[aria-busy="true"] { cursor: progress; opacity: 0.85; }
  .icon { display: grid; place-items: center; width: 36px; height: 36px; border-radius: var(--ef-radius-round); background: var(--on-action); color: var(--action); font-size: 12px; }
  .spin { width: 14px; height: 14px; border: 2px solid var(--action); border-right-color: transparent; border-radius: 50%; animation: spin 0.8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (max-width: 760px) { .primary { position: sticky; bottom: var(--ef-space-3); } }
</style>
