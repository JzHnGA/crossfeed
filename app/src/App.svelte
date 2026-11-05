<script lang="ts">
  import { onMount } from "svelte";
  import Session from "./screens/Session.svelte";
  import Calibration from "./screens/Calibration.svelte";
  import { t, crumb, i18n, setLocale } from "./lib/i18n.svelte";
  import { appInfo, type AppInfo } from "./lib/api";
  import { session } from "./lib/session.svelte";

  type Screen = "session" | "calibration";
  type Theme = "system" | "dark" | "light";

  let screen = $state<Screen>("session");
  let info = $state<AppInfo | null>(null);
  let notice = $state<string | null>(null);
  let theme = $state<Theme>((localStorage.getItem("crossfeed.theme") as Theme) ?? "system");
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;

  $effect(() => {
    const root = document.documentElement;
    if (theme === "system") root.removeAttribute("data-theme");
    else root.setAttribute("data-theme", theme);
    localStorage.setItem("crossfeed.theme", theme);
  });

  onMount(async () => {
    setLocale(i18n.locale);
    info = await appInfo().catch(() => null);
  });

  const tabs: { id: Screen; key: "nav.session" | "nav.calibration"; locked?: boolean }[] = [
    { id: "session", key: "nav.session" },
    { id: "calibration", key: "nav.calibration" },
  ];

  function go(id: (typeof tabs)[number]["id"], locked?: boolean) {
    if (locked) {
      notice = t("nav.lockedReason");
      clearTimeout(noticeTimer);
      noticeTimer = setTimeout(() => (notice = null), 4000);
      return;
    }
    screen = id as Screen;
  }

  const nextTheme: Record<Theme, Theme> = { system: "dark", dark: "light", light: "system" };
  const themeKey = { system: "theme.system", dark: "theme.dark", light: "theme.light" } as const;
</script>

<div class="app">
  <header class="bar">
    <div class="brand">
      <span class="mark" aria-hidden="true"></span>
      <span class="word">CROSSFEED</span>
    </div>
    <span class="crumb where">{crumb("nav.session")}</span>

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

    <div class="tools">
      <button class="tool" onclick={() => setLocale(i18n.locale === "en" ? "zh" : "en")} aria-label="Language / 语言">
        <span class:on={i18n.locale === "en"}>EN</span><span class="sep">/</span><span class:on={i18n.locale === "zh"}>中</span>
      </button>
      <button class="tool" onclick={() => (theme = nextTheme[theme])} aria-label={t(themeKey[theme])} title={t(themeKey[theme])}>
        <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden="true">
          <circle cx="7" cy="7" r="6" fill="none" stroke="currentColor" stroke-width="1.5" />
          {#if theme === "system"}<path d="M7 1a6 6 0 0 1 0 12z" fill="currentColor" />{/if}
          {#if theme === "dark"}<circle cx="7" cy="7" r="6" fill="currentColor" />{/if}
        </svg>
      </button>
    </div>
  </header>

  {#if notice}
    <div class="notice" role="status">{notice}</div>
  {/if}

  <main>
    {#if screen === "session"}
      <Session />
    {:else}
      <Calibration />
    {/if}
  </main>

  <footer class="sys">
    {#if info}
      <span class="mono">v{info.version}</span>
      <span class="mono">{info.os}/{info.arch}</span>
    {/if}
    <span class="micro">{session.mode === "live" ? t("mode.live") : t("mode.simulation")}</span>
  </footer>
</div>

<style>
  .app {
    display: grid;
    grid-template-rows: auto auto 1fr auto;
    height: 100%;
    background: var(--surface-base);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: var(--ef-space-6);
    height: 52px;
    padding: 0 var(--ef-space-4);
    border-bottom: 1px solid var(--line);
    background: var(--surface-void);
  }
  .brand { display: flex; align-items: center; gap: var(--ef-space-2); }
  .mark {
    width: 10px;
    height: 22px;
    background: var(--action);
  }
  .word {
    font-weight: var(--ef-fw-bold);
    letter-spacing: 0.2em;
    color: var(--text-strong);
    font-size: var(--ef-fs-body);
  }
  .where { white-space: nowrap; }

  nav { display: flex; gap: 2px; margin-left: auto; height: 100%; }
  .tab {
    position: relative;
    display: flex;
    align-items: center;
    gap: 6px;
    height: 100%;
    padding: 0 var(--ef-space-4);
    border: 0;
    background: transparent;
    color: var(--text-muted);
    font-weight: var(--ef-fw-medium);
    cursor: pointer;
    transition: color var(--ef-dur-micro) var(--ef-ease-out);
  }
  .tab:hover { color: var(--text-strong); }
  /* Selected tab: bottom bar in the selection colour */
  .tab.active { color: var(--text-strong); }
  .tab.active::after {
    content: "";
    position: absolute;
    left: var(--ef-space-4);
    right: var(--ef-space-4);
    bottom: 0;
    height: var(--ef-accent-bar);
    background: var(--selected);
  }
  .tab.locked { color: var(--text-disabled); cursor: not-allowed; }

  .tools { display: flex; gap: var(--ef-space-2); }
  .tool {
    display: flex;
    align-items: center;
    gap: 2px;
    height: 30px;
    padding: 0 10px;
    border: 0;
    border-radius: var(--ef-radius-pill);
    background: var(--control-dark);
    color: var(--text-muted);
    font-size: var(--ef-fs-caption);
    cursor: pointer;
  }
  .tool .on { color: var(--text-strong); font-weight: var(--ef-fw-bold); }
  .tool .sep { opacity: 0.5; }
  .tool:active { transform: scale(var(--ef-scale-press)); }

  .notice {
    padding: var(--ef-space-2) var(--ef-space-4);
    background: var(--surface-raised);
    border-left: var(--ef-accent-bar) solid var(--text-muted);
    font-size: var(--ef-fs-caption);
    color: var(--text);
  }

  .bar { grid-row: 1; }
  .notice { grid-row: 2; }
  main { grid-row: 3; min-height: 0; overflow: hidden; }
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
    font-size: var(--ef-fs-micro);
    color: var(--text-muted);
  }

  @media (max-width: 900px) {
    .where { display: none; }
  }
  @media (max-width: 680px) {
    .bar { gap: var(--ef-space-2); padding: 0 var(--ef-space-2); }
    .word { display: none; }
    nav { margin-left: 0; overflow-x: auto; }
    .tab { padding: 0 var(--ef-space-2); }
    .tab.locked { display: none; }
    main { overflow-y: auto; }
  }
</style>
