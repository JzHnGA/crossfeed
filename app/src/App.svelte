<script lang="ts">
  import { onMount } from "svelte";
  import Session from "./screens/Session.svelte";
  import Calibration from "./screens/Calibration.svelte";
  import { t, crumb, i18n, setLocale } from "./lib/i18n.svelte";
  import { appInfo, type AppInfo } from "./lib/api";
  import { session } from "./lib/session.svelte";
  import { live } from "./lib/live.svelte";
  import { startRiso } from "./lib/riso.svelte";
  import { ui, watchLayout, type Pane } from "./lib/ui.svelte";

  type Screen = "session" | "calibration";
  type Theme = "system" | "dark" | "light";

  let screen = $state<Screen>("session");
  let info = $state<AppInfo | null>(null);
  let notice = $state<string | null>(null);
  let noticeOut = $state(false);
  let theme = $state<Theme>((localStorage.getItem("crossfeed.theme") as Theme) ?? "system");
  let reveal = $state<{ x: number; y: number; color: string } | null>(null);
  let timers: ReturnType<typeof setTimeout>[] = [];

  $effect(() => {
    const root = document.documentElement;
    if (theme === "system") root.removeAttribute("data-theme");
    else root.setAttribute("data-theme", theme);
    localStorage.setItem("crossfeed.theme", theme);
  });

  onMount(() => {
    setLocale(i18n.locale);
    appInfo().then((i) => { info = i; ui.version = i ? `v${i.version}` : ""; }).catch(() => {});
    const unwatch = watchLayout();
    // The RISO ground breathes with the room's audio level.
    const stopRiso = startRiso();
    return () => { unwatch(); stopRiso?.(); };
  });

  // Phone: one tab bar for the session's three sections (and Calibration
  // where this device can send). Tabs only navigate.
  type CompactTab = { id: Pane | "calibration"; key: "tab.room" | "tab.devices" | "tab.connect" | "nav.calibration" };
  let compactTabs = $derived<CompactTab[]>([
    { id: "room", key: "tab.room" },
    { id: "devices", key: "tab.devices" },
    { id: "relay", key: "tab.connect" },
    ...(live.canSend ? [{ id: "calibration", key: "nav.calibration" } as CompactTab] : []),
  ]);
  let compactCurrent = $derived(screen === "calibration" ? "calibration" : ui.pane);
  let compactTitle = $derived(t(compactTabs.find((x) => x.id === compactCurrent)?.key ?? "nav.session"));
  function goCompact(id: CompactTab["id"]) {
    if (id === "calibration") screen = "calibration";
    else {
      screen = "session";
      ui.pane = id;
    }
  }

  const allTabs: { id: Screen; key: "nav.session" | "nav.calibration"; locked?: boolean }[] = [
    { id: "session", key: "nav.session" },
    { id: "calibration", key: "nav.calibration" },
  ];
  // Calibration is run by the sender, so a receive-only device (iOS) does
  // not show it.
  let tabs = $derived(live.canSend ? allTabs : allTabs.filter((tab) => tab.id !== "calibration"));
  $effect(() => {
    if (!live.canSend && screen === "calibration") screen = "session";
  });

  function toast(msg: string) {
    timers.forEach(clearTimeout);
    notice = msg;
    noticeOut = false;
    // In 280 ms, hold 2 s, out 160 ms (kit toast timing)
    timers = [setTimeout(() => (noticeOut = true), 280 + 2000), setTimeout(() => (notice = null), 280 + 2000 + 160)];
  }

  function go(id: Screen, locked?: boolean) {
    if (locked) {
      toast(t("nav.lockedReason"));
      return;
    }
    screen = id as Screen;
  }

  const nextTheme: Record<Theme, Theme> = { system: "dark", dark: "light", light: "system" };
  const themeKey = { system: "theme.system", dark: "theme.dark", light: "theme.light" } as const;

  function resolveBase(th: Theme): string {
    const sys = matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
    return (th === "system" ? sys : th) === "light" ? "#f4f4f2" : "#191919";
  }

  function cycleTheme(e: MouseEvent) {
    const next = nextTheme[theme];
    if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
      theme = next;
      return;
    }
    // The new theme spreads from the button as a circle; swap underneath
    // once the circle covers most of the window, then drop the overlay.
    reveal = { x: e.clientX, y: e.clientY, color: resolveBase(next) };
    setTimeout(() => (theme = next), 200);
    setTimeout(() => (reveal = null), 470);
  }
</script>

<div class="app riso" class:compact={ui.compact} class:landscape={ui.landscape}>
  <header class="bar">
    <div class="brand">
      <span class="mark cut-br" aria-hidden="true">C</span>
      <span class="word drive-in">CROSSFEED</span>
    </div>
    {#if ui.compact}<h1 class="title">{compactTitle}</h1>{/if}
    <span class="crumb where">{crumb(screen === "session" ? "nav.session" : "nav.calibration")}</span>

    {#if !ui.compact}
    <nav aria-label="Main">
      {#each tabs as tab}
        <button
          class="tab"
          class:active={screen === tab.id}
          class:locked={tab.locked}
          aria-current={screen === tab.id ? "page" : undefined}
          aria-disabled={tab.locked ? "true" : undefined}
          title={tab.locked ? t("nav.lockedReason") : undefined}
          onclick={() => go(tab.id, tab.locked)}
        >
          {#if tab.locked}
            <svg width="9" height="11" viewBox="0 0 12 14" aria-hidden="true"><rect x="1" y="6" width="10" height="7" fill="currentColor" /><path d="M3 6V4a3 3 0 0 1 6 0v2" fill="none" stroke="currentColor" stroke-width="1.8" /></svg>
          {/if}
          {t(tab.key)}
          {#if tab.locked}<span class="visually-hidden">— {t("nav.lockedReason")}</span>{/if}
        </button>
      {/each}
    </nav>
    {/if}

    <div class="tools">
      <button class="tool cut-br" onclick={() => setLocale(i18n.locale === "en" ? "zh" : "en")} aria-label="Language / 语言">
        <span class:on={i18n.locale === "en"}>EN</span><span class="sep">/</span><span class:on={i18n.locale === "zh"}>中</span>
      </button>
      <button class="tool cut-br" onclick={cycleTheme} aria-label={t(themeKey[theme])} title={t(themeKey[theme])}>
        <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
          <circle cx="7" cy="7" r="6" fill="none" stroke="currentColor" stroke-width="1.5" />
          {#if theme === "system"}<path d="M7 1a6 6 0 0 1 0 12z" fill="currentColor" />{/if}
          {#if theme === "dark"}<circle cx="7" cy="7" r="6" fill="currentColor" />{/if}
        </svg>
      </button>
    </div>
  </header>
  <div class="tri sweep" aria-hidden="true"><i></i><i></i><i></i></div>

  <main>
    {#key screen}
      <div class="shutter-in">
        {#if screen === "session"}
          <Session />
        {:else}
          <Calibration />
        {/if}
      </div>
    {/key}
  </main>

  {#if ui.compact}
    <nav class="tabbar" aria-label={t("tab.label")}>
      {#if ui.landscape}<span class="mark cut-br rail-mark" aria-hidden="true">C</span>{/if}
      {#each compactTabs as tab (tab.id)}
        <button class="tb" class:active={compactCurrent === tab.id} aria-current={compactCurrent === tab.id ? "page" : undefined} onclick={() => goCompact(tab.id)}>
          <svg class="ico" width="24" height="24" viewBox="0 0 24 24" aria-hidden="true">
            {#if tab.id === "room"}
              <rect x="3" y="4" width="18" height="16" fill="none" stroke="currentColor" stroke-width="1.8" />
              <circle cx="8" cy="9" r="2" fill="currentColor" /><circle cx="16" cy="9" r="2" fill="currentColor" /><circle cx="12" cy="16" r="2.4" fill="currentColor" />
            {:else if tab.id === "devices"}
              <rect x="3" y="4" width="18" height="4" fill="currentColor" /><rect x="3" y="10" width="18" height="4" fill="currentColor" opacity="0.65" /><rect x="3" y="16" width="18" height="4" fill="currentColor" opacity="0.4" />
            {:else if tab.id === "relay"}
              <path d="M4 15a8 8 0 0 1 16 0" fill="none" stroke="currentColor" stroke-width="1.8" /><path d="M8 15a4 4 0 0 1 8 0" fill="none" stroke="currentColor" stroke-width="1.8" /><circle cx="12" cy="16" r="2" fill="currentColor" />
            {:else}
              <circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" stroke-width="1.8" /><circle cx="12" cy="12" r="3" fill="currentColor" /><path d="M12 2v4M12 18v4M2 12h4M18 12h4" stroke="currentColor" stroke-width="1.8" />
            {/if}
          </svg>
          <span class="tl">{t(tab.key)}</span>
        </button>
      {/each}
      {#if ui.landscape}
        <div class="rail-tools">
          <button class="tool" onclick={() => setLocale(i18n.locale === "en" ? "zh" : "en")} aria-label="Language / 语言">{i18n.locale === "en" ? "EN" : "中"}</button>
          <button class="tool" onclick={cycleTheme} aria-label={t(themeKey[theme])} title={t(themeKey[theme])}>
            <svg width="16" height="16" viewBox="0 0 14 14" aria-hidden="true">
              <circle cx="7" cy="7" r="6" fill="none" stroke="currentColor" stroke-width="1.5" />
              {#if theme === "system"}<path d="M7 1a6 6 0 0 1 0 12z" fill="currentColor" />{/if}
              {#if theme === "dark"}<circle cx="7" cy="7" r="6" fill="currentColor" />{/if}
            </svg>
          </button>
        </div>
      {/if}
    </nav>
  {/if}

  <footer class="sys">
    {#if info}
      <span class="mono">v{info.version}</span>
      <span class="mono">{info.os}/{info.arch}</span>
    {/if}
    <span class="micro">{session.mode === "live" ? t("mode.live") : t("mode.simulation")}</span>
  </footer>
</div>

{#if notice}
  <p class="toast" class:out={noticeOut} role="status">{notice}</p>
{/if}
{#if reveal}
  <div class="reveal" style:--x="{reveal.x}px" style:--y="{reveal.y}px" style:background={reveal.color}></div>
{/if}

<style>
  .app {
    display: grid;
    grid-template-rows: auto auto 1fr auto;
    height: 100%;
  }
  /* Command bar: dark in both themes; the current section is one yellow block */
  .bar {
    display: flex;
    align-items: center;
    gap: var(--ef-space-6);
    height: 52px;
    padding: 0 var(--ef-space-4);
    background: var(--surface-void);
    color: #ededed;
  }
  .brand { display: flex; align-items: center; gap: var(--ef-space-2); }
  .mark {
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    background: var(--action);
    color: var(--on-action);
    font-weight: var(--ef-fw-xbold);
    font-stretch: var(--ef-wider);
    font-size: var(--ef-fs-field);
    line-height: 1;
  }
  .word {
    font-weight: var(--ef-fw-bold);
    font-stretch: var(--ef-wider);
    letter-spacing: 0.14em;
    color: #ffffff;
    font-size: var(--ef-fs-body);
  }
  .where { white-space: nowrap; color: #a3a3a3; }

  nav { display: flex; gap: 2px; margin-left: auto; height: 100%; }
  .tab {
    position: relative;
    display: flex;
    align-items: center;
    gap: 6px;
    height: 100%;
    padding: 0 var(--ef-space-3);
    border: 0;
    background: transparent;
    color: #a3a3a3;
    font-weight: var(--ef-fw-medium);
    font-size: var(--ef-fs-caption);
    letter-spacing: 0.04em;
    text-transform: uppercase;
    cursor: pointer;
    transition: color var(--ef-dur-micro) var(--ef-ease);
  }
  .tab:hover { color: #ffffff; }
  /* Current section: one accent block, cut corner, ink text */
  .tab.active {
    color: var(--on-action);
    font-weight: var(--ef-fw-bold);
    background: linear-gradient(-45deg, transparent calc(var(--ef-cut) - 0.5px), var(--action) var(--ef-cut));
    background-color: transparent;
  }
  .tab.locked { color: #5c5c5c; cursor: not-allowed; }

  .tools { display: flex; gap: var(--ef-space-2); }
  .tool {
    display: flex;
    align-items: center;
    gap: 2px;
    height: 30px;
    padding: 0 10px;
    border: 0;
    background: #2e2e2e;
    color: #a3a3a3;
    font-size: var(--ef-fs-caption);
    cursor: pointer;
  }
  .tool .on { color: #ffffff; font-weight: var(--ef-fw-bold); }
  .tool .sep { opacity: 0.5; }
  .tool:active { transform: translateY(1px); }

  .bar { grid-row: 1; }
  .tri { grid-row: 2; }
  main { grid-row: 3; min-height: 0; overflow: hidden; }
  .shutter-in { height: 100%; min-height: 0; }
  .sys { grid-row: 4; }

  .sys {
    display: flex;
    justify-content: flex-end;
    align-items: center;
    gap: var(--ef-space-4);
    height: 24px;
    padding: 0 var(--ef-space-4);
    border-top: 1px solid var(--line);
    background: var(--surface-void);
    color: #a3a3a3;
    font-size: var(--ef-fs-micro);
  }

  /* ── Phone (compact): title bar, one section at a time, tab bar ──
     The bars reach the screen edges; their contents keep clear of the
     notch, Dynamic Island and home indicator. */
  .title {
    margin: 0;
    flex: 1;
    min-width: 0;
    font-size: var(--ef-fs-title);
    font-weight: var(--ef-fw-bold);
    color: #ffffff;
    letter-spacing: 0.02em;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .compact { grid-template-rows: auto auto minmax(0, 1fr) auto; }
  .compact .bar {
    height: auto;
    min-height: 44px;
    gap: var(--ef-space-3);
    padding: env(safe-area-inset-top) max(var(--ef-space-4), env(safe-area-inset-right)) 0 max(var(--ef-space-4), env(safe-area-inset-left));
    box-sizing: border-box;
  }
  .compact .bar > * { min-height: 44px; }
  .compact .word, .compact .where { display: none; }
  .compact .tool { height: 36px; min-width: 44px; justify-content: center; }
  .compact main { overflow: hidden; }
  .compact .sys { display: none; }
  .tabbar {
    grid-row: 4;
    margin: 0;
    height: auto;
    display: flex;
    justify-content: space-around;
    padding: 0 env(safe-area-inset-right) env(safe-area-inset-bottom) env(safe-area-inset-left);
    background: var(--surface-void);
    border-top: 1px solid #2e2e2e;
  }
  .tb {
    flex: 1;
    max-width: 120px;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 2px;
    min-height: 50px;
    padding: 4px 0 2px;
    border: 0;
    background: transparent;
    color: #8f8f8f;
    font-size: var(--ef-fs-micro);
    font-weight: var(--ef-fw-medium);
    letter-spacing: 0.02em;
    cursor: pointer;
    position: relative;
  }
  .tb .ico { flex: none; }
  .tb.active { color: #ffffff; }
  /* Current tab: the accent block sits on the bar's top edge */
  .tb.active::before {
    content: "";
    position: absolute;
    top: -1px;
    left: 30%;
    right: 30%;
    height: 3px;
    background: var(--action);
  }
  .tb:active .ico { transform: scale(0.92); }

  /* Landscape: no title bar; the sections become a rail on the leading
     edge so the room map keeps the full height. */
  .compact.landscape {
    grid-template-columns: auto minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
  }
  .compact.landscape .bar, .compact.landscape .tri { display: none; }
  .compact.landscape main { grid-column: 2; grid-row: 1; padding-right: env(safe-area-inset-right); }
  .compact.landscape .tabbar {
    grid-column: 1;
    grid-row: 1;
    flex-direction: column;
    justify-content: flex-start;
    align-items: stretch;
    gap: 2px;
    width: calc(76px + env(safe-area-inset-left));
    padding: max(var(--ef-space-2), env(safe-area-inset-top)) 0 max(var(--ef-space-2), env(safe-area-inset-bottom)) env(safe-area-inset-left);
    border-top: 0;
    border-right: 1px solid #2e2e2e;
  }
  .compact.landscape .tb { flex: none; max-width: none; min-height: 56px; }
  .compact.landscape .tb.active::before { top: 20%; bottom: 20%; left: 0; right: auto; width: 3px; height: auto; }
  .rail-mark { align-self: center; margin: 4px 0 var(--ef-space-2); }
  .rail-tools { margin-top: auto; display: flex; flex-direction: column; align-items: center; gap: var(--ef-space-2); }
  .rail-tools .tool { width: 44px; height: 44px; justify-content: center; font-weight: var(--ef-fw-bold); color: #ededed; }

  @media (max-width: 900px) {
    .where { display: none; }
  }
  @media (max-width: 680px) {
    .bar { gap: var(--ef-space-2); padding: 0 var(--ef-space-2); }
    .word { display: none; }
    nav { margin-left: 0; overflow-x: auto; }
    .tab { padding: 0 var(--ef-space-2); }
    .tab.locked { display: none; }
  }
</style>
