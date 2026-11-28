<script lang="ts">
  // Session stage. Real connections only: sender → each receiver, drawn as
  // right-angle runs (industrial flow). A link's treatment is that receiver's
  // measured state. Every node can be dragged to where the device physically
  // is; the listener marker shows where you sit. In room mode each device
  // plays its share of a four-way surround mix, by angle and distance from
  // the listener (see room.svelte.ts).
  import type { DeviceView } from "../lib/view";
  import { level, formatUs, SYNC_TOLERANCE_US, type Level } from "../lib/levels";
  import { t } from "../lib/i18n.svelte";
  import { room, setPos, setListener, surround, targetShort, SENDER_KEY, type Placement } from "../lib/room.svelte";
  import Readout from "./Readout.svelte";
  import SpectrumBars from "./SpectrumBars.svelte";

  interface Props {
    devices: DeviceView[];
    /** Session devices this screen has no live data for (e.g. the sender's
     * own outputs, seen from a receiver): drawn as read-only cards. */
    ghosts?: string[];
    selected: string | null;
    stale: boolean;
    senderName: string;
    /** This device is a receiver: the sender node is remote. */
    remoteSender?: boolean;
    showSender?: boolean;
    /** Live spectrum ids: draw level bars. */
    liveBars?: boolean;
    /** Sender node can be selected (it holds this device's own speakers). */
    senderKey?: string | null;
    emptyTitle: string;
    emptyHelp: string;
    /** First run: numbered steps shown under the empty-stage text. */
    emptySteps?: string[];
    onselect: (key: string) => void;
    /** What each device would play from its position (by device name). */
    onplacements?: (byName: Record<string, Placement>) => void;
  }
  let { devices, ghosts = [], selected, stale, senderName, remoteSender = false, showSender = true, liveBars = false, senderKey = null, emptyTitle, emptyHelp, emptySteps = [], onselect, onplacements }: Props = $props();
  let selIndex = $derived(devices.findIndex((d) => d.key === selected));

  /** Every card on stage: live devices first, then read-only ghosts. */
  let cards = $derived.by(() => [
    ...devices.map((d) => ({ name: d.name, key: d.key, ghost: false as const })),
    ...ghosts.map((n) => ({ name: n, key: `ghost:${n}`, ghost: true as const })),
  ]);

  let w = $state(800);
  let h = $state(480);

  const NODE = 22; // receiver node radius
  // Default (tree) placement.
  let dsx = $derived(Math.max(56, w * 0.14));
  let rxDefault = $derived(Math.min(w * 0.52, w - 260));

  // Live drag positions (pixels) override the saved fractions while dragging.
  let drag = $state<{ name: string; x: number; y: number } | null>(null);

  function at(name: string, fx: number, fy: number) {
    if (drag?.name === name) return { x: drag.x, y: drag.y };
    const p = room.pos[name];
    return p ? { x: p.x * w, y: p.y * h } : { x: fx, y: fy };
  }
  const LISTENER = "\u0000listener";
  let sender = $derived(at(SENDER_KEY, dsx, h / 2));
  let listener = $derived(
    drag?.name === LISTENER ? { x: drag.x, y: drag.y } : room.listener ? { x: room.listener.x * w, y: room.listener.y * h } : { x: w * 0.36, y: h * 0.84 },
  );
  // ── Automatic layout: cards never overlap ──
  // A receiver card is the node plus its labels to the right. Default
  // placement stacks them in one column; when they no longer fit, they shrink
  // (down to 60 %) and wrap into further columns. Saved (dragged) positions
  // are kept but nudged apart from any card they would cover.
  const CARD_W = 270;
  const GAP = 10;
  let cardH = $derived(liveBars ? 78 : 60);
  let fit = $derived.by(() => {
    const n = Math.max(1, cards.length);
    const usableH = Math.max(80, h - 40);
    let scale = 1;
    for (;;) {
      const perCol = Math.max(1, Math.floor(usableH / ((cardH + GAP) * scale)));
      const cols = Math.ceil(n / perCol);
      const room = w - Math.max(sender.x + 70, 0) - 10;
      if (cols * CARD_W * scale <= room || scale <= 0.6) return { scale, perCol, cols };
      scale = Math.round((scale - 0.05) * 100) / 100;
    }
  });
  let scale = $derived(fit.scale);
  let defaults = $derived.by(() => {
    const n = cards.length;
    const { perCol, cols } = fit;
    const colW = CARD_W * scale;
    const x0 = Math.max(Math.min(rxDefault, w - cols * colW - 10), Math.min(sender.x + 80, w - colW - 10));
    return cards.map((_, i) => {
      const col = Math.floor(i / perCol);
      const row = i % perCol;
      const inCol = Math.min(perCol, n - col * perCol);
      // Further columns sit half a row lower, so their links run through
      // the gaps between the cards of the columns before them.
      const half = col % 2 ? h / (inCol + 1) / 2 : 0;
      return { x: x0 + col * colW, y: (h * (row + 1)) / (inCol + 1) + half };
    });
  });
  let nodes = $derived.by(() => {
    const cw = CARD_W * scale, ch = cardH * scale;
    const r = NODE * scale;
    const maxX = Math.max(30, w - cw + r - 6);
    const pts = cards.map((c, i) => {
      const p = at(c.name, defaults[i].x, defaults[i].y);
      return { x: Math.min(Math.max(p.x, 30), maxX), y: Math.min(Math.max(p.y, ch / 2 + 4), h - ch / 2 - 4), fixed: drag?.name === c.name };
    });
    // Separate overlapping cards: push each overlapping pair apart along the
    // axis that needs the smaller move (vertical preferred). The card being
    // dragged stays under the pointer.
    for (let it = 0; it < 24; it++) {
      let moved = false;
      for (let a = 0; a < pts.length; a++) {
        for (let b = a + 1; b < pts.length; b++) {
          const A = pts[a], B = pts[b];
          const ox = cw + GAP * scale - Math.abs(A.x - B.x);
          const oy = ch + GAP * scale - Math.abs(A.y - B.y);
          if (ox <= 0 || oy <= 0) continue;
          moved = true;
          const vertical = oy <= ox * 1.5;
          const amt = (vertical ? oy : ox) / (A.fixed || B.fixed ? 1 : 2);
          const sgn = vertical ? (A.y <= B.y ? -1 : 1) : (A.x <= B.x ? -1 : 1);
          if (!A.fixed) vertical ? (A.y += sgn * amt) : (A.x += sgn * amt);
          if (!B.fixed) vertical ? (B.y -= sgn * amt) : (B.x -= sgn * amt);
        }
      }
      for (const p of pts) {
        p.x = Math.min(Math.max(p.x, 30), maxX);
        p.y = Math.min(Math.max(p.y, ch / 2 + 4), h - ch / 2 - 4);
      }
      if (!moved) break;
    }
    return pts.map(({ x, y }) => ({ x, y }));
  });

  let fromPos = $derived.by(() => {
    const p: Record<string, { x: number; y: number }> = {};
    devices.forEach((d, i) => (p[d.name] = { x: nodes[i].x / w, y: nodes[i].y / h }));
    if (showSender) p[senderName] = { x: sender.x / w, y: sender.y / h };
    return surround(p, { x: listener.x / w, y: listener.y / h });
  });
  $effect(() => onplacements?.(fromPos));

  function chip(name: string): string | null {
    const c = targetShort(name, fromPos[name]);
    return room.spatial || c !== "ST" ? c : null;
  }

  function devLevel(d: DeviceView): Level {
    return level(d.maxErrorUs, SYNC_TOLERANCE_US);
  }

  /**
   * Right-angle run from the sender to a node, whichever side it is on. A
   * node's labels sit to its right, so a run must never arrive from the
   * right: when the sender is right of the node, the run drops onto the node
   * from above or below instead of crossing its name and readout.
   */
  function linkPath(x: number, y: number) {
    const { x: sx, y: sy } = sender;
    const r = NODE * scale;
    if (Math.abs(x - sx) < 70) {
      const s = y > sy ? 1 : -1;
      const my = (sy + y) / 2;
      return `M${sx} ${sy + s * 32} V${my} H${x} V${y - s * r}`;
    }
    if (x < sx) {
      const s = y >= sy ? 1 : -1;
      return `M${sx - 32} ${sy} H${x} V${y - s * r}`;
    }
    const mx = (sx + x) / 2;
    return `M${sx + 32} ${sy} H${mx} V${y} H${x - r}`;
  }

  function stateText(d: DeviceView): string {
    if (d.state !== "locked" && d.state !== "underrun") return t(`state.${d.state}` as const);
    const lv = devLevel(d);
    if (lv === "critical") return t("state.out");
    if (lv === "warn") return t("state.drifting");
    return d.dropouts ? `${t("state.locked")} · ${t("state.underrun")}` : t("state.locked");
  }

  function onKey(e: KeyboardEvent, i: number) {
    const n = devices.length;
    if (e.key === "ArrowDown" || e.key === "ArrowRight") {
      e.preventDefault();
      onselect(devices[(i + 1) % n].key);
    } else if (e.key === "ArrowUp" || e.key === "ArrowLeft") {
      e.preventDefault();
      onselect(devices[(i - 1 + n) % n].key);
    }
  }

  // ── Dragging: press and move > 4 px drags; otherwise it is a click. ──
  let press: { name: string; ox: number; oy: number; px: number; py: number; moved: boolean; onclick?: () => void } | null = null;
  let stageEl: HTMLDivElement | undefined = $state();
  /** Receivers keep room for their labels on the right. */
  const RX_RIGHT = 270;
  /** FL/FR sit below the room toolbar that overlays the top-left of the stage. */
  const SIDE_TOP = 66;
  let rightLimit = 30;
  const clampX = (x: number) => Math.min(w - rightLimit, Math.max(30, x));
  const clampY = (y: number) => Math.min(h - 30, Math.max(30, y));

  function down(e: PointerEvent, name: string, pos: { x: number; y: number }, onclick?: () => void, right = 30) {
    if (e.button !== 0) return;
    rightLimit = right;
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    press = { name, ox: pos.x, oy: pos.y, px: e.clientX, py: e.clientY, moved: false, onclick };
  }
  function move(e: PointerEvent) {
    if (!press) return;
    const dx = e.clientX - press.px, dy = e.clientY - press.py;
    if (!press.moved && Math.hypot(dx, dy) < 4) return;
    press.moved = true;
    drag = { name: press.name, x: clampX(press.ox + dx), y: clampY(press.oy + dy) };
  }
  function up() {
    if (!press) return;
    if (press.moved && drag) {
      if (press.name === LISTENER) setListener(drag.x / w, drag.y / h);
      else setPos(press.name, drag.x / w, drag.y / h);
    } else press.onclick?.();
    press = null;
    drag = null;
  }
  /** Keyboard / assistive click (pointer clicks are handled in `up`). */
  function keyClick(e: MouseEvent, f: () => void) {
    if (e.detail === 0) f();
  }
</script>

<div class="stage" bind:this={stageEl} bind:clientWidth={w} bind:clientHeight={h} onpointermove={move} onpointerup={up} onpointercancel={up} role="presentation">
  <svg class="wires" width={w} height={h} aria-hidden="true">
    {#if room.spatial}
      <line x1={listener.x} x2={listener.x} y1="0" y2={h} class="divide" />
      <line x1="0" x2={w} y1={listener.y} y2={listener.y} class="divide" />
      <text x={listener.x - 14} y={SIDE_TOP} text-anchor="end" class="side">FL</text>
      <text x={listener.x + 14} y={SIDE_TOP} class="side">FR</text>
      <text x={listener.x - 14} y={h - 12} text-anchor="end" class="side">RL</text>
      <text x={listener.x + 14} y={h - 12} class="side">RR</text>
      <text x={w - 10} y={listener.y - 8} text-anchor="end" class="side">{room.size.w} × {room.size.d} m</text>
    {/if}
    {#each cards as c, i (c.key)}
      {@const p = nodes[i]}
      <path d={linkPath(p.x, p.y)} class="link base" />
      {#if !c.ghost}
        {@const d = devices[i]}
        {@const lv = devLevel(d)}
        <path d={linkPath(p.x, p.y)} class="link {stale ? 'stale' : lv}" class:flow={!stale && lv === "normal"} class:sel={selected === d.key} />
      {/if}
    {/each}
  </svg>

  <!-- Listener: where you sit -->
  <div
    class="listener"
    class:dragging={drag?.name === LISTENER}
    style:left="{listener.x}px"
    style:top="{listener.y}px"
    onpointerdown={(e) => down(e, LISTENER, listener)}
    role="img"
    aria-label={t("room.listener")}
    title={t("room.listenerHelp")}
  >
    <svg width="34" height="34" viewBox="0 0 34 34" aria-hidden="true">
      <path d="M17 3 L21 9 H13 Z" fill="currentColor" />
      <circle cx="17" cy="19" r="9" fill="none" stroke="currentColor" stroke-width="2" />
      <rect x="5" y="16" width="3" height="7" fill="currentColor" />
      <rect x="26" y="16" width="3" height="7" fill="currentColor" />
    </svg>
    <span class="micro">{t("room.you")}</span>
  </div>

  <!-- Sender -->
  {#if showSender}
    {@const sc = chip(senderName)}
    <svelte:element
      this={senderKey ? "button" : "div"}
      class="sender"
      class:pick={!!senderKey}
      class:sel={!!senderKey && selected === senderKey}
      class:dragging={drag?.name === SENDER_KEY}
      style:left="{sender.x}px"
      style:top="{sender.y}px"
      onpointerdown={(e: PointerEvent) => down(e, SENDER_KEY, sender, () => senderKey && onselect(senderKey))}
      onclick={(e: MouseEvent) => keyClick(e, () => senderKey && onselect(senderKey))}
      aria-pressed={senderKey ? selected === senderKey : undefined}
      aria-label={senderKey ? `${t("stage.sender")} ${senderName}` : undefined}
      role={senderKey ? undefined : "group"}
    >
      <span class="sender-node" aria-hidden="true">{#if sc}<span class="ch">{sc}</span>{/if}</span>
      <span class="sender-label">
        <span class="micro">{t("stage.sender")}{remoteSender ? "" : " · " + t("live.thisDevice")}</span>
        <span class="sender-name">{senderName}</span>
        {#if liveBars && !remoteSender}
          <span class="sender-bars"><SpectrumBars id="source" width={96} height={18} label={t("live.sourceSpectrum")} /></span>
        {/if}
      </span>
    </svelte:element>
  {/if}

  {#if devices.length === 0 && ghosts.length === 0}
    <div class="empty hatch" style:left="{rxDefault - NODE}px">
      <p class="empty-title">{emptyTitle}</p>
      <p class="empty-help">{emptyHelp}</p>
      {#if emptySteps.length}
        <ol class="empty-steps">
          {#each emptySteps as step}<li>{step}</li>{/each}
        </ol>
      {/if}
    </div>
  {/if}

  <div class="receivers" role="radiogroup" aria-label={t("device.title")}>
    {#each devices as d, i (d.key)}
      {@const lv = devLevel(d)}
      {@const err = formatUs(d.errorUs, true)}
      {@const p = nodes[i]}
      {@const c = chip(d.name)}
      <button
        class="rx {lv}"
        class:sel={selected === d.key}
        class:stale
        class:dragging={drag?.name === d.name}
        style:left="{p.x - NODE * scale}px"
        style:top="{p.y}px"
        style:--s={scale}
        role="radio"
        aria-checked={selected === d.key}
        tabindex={selected === d.key || (selIndex < 0 && i === 0) ? 0 : -1}
        onpointerdown={(e) => down(e, d.name, p, () => onselect(d.key), RX_RIGHT * scale)}
        onclick={(e) => keyClick(e, () => onselect(d.key))}
        onkeydown={(e) => onKey(e, i)}
      >
        <span class="node num">{String(i + 1).padStart(2, "0")}{#if c}<span class="ch">{c}</span>{/if}</span>
        <span class="info">
          <span class="name mono">{d.name}</span>
          <span class="meta">
            {#if d.output}<span class="out" title={d.output}>{d.output}</span>{/if}
            <span class="chip">{d.link}</span>
            <span class="state">{stateText(d)}</span>
          </span>
          {#if liveBars}
            <span class="rx-bars"><SpectrumBars id={d.key} width={132} height={16} label="{d.name} {t('live.spectrum')}" /></span>
          {/if}
        </span>
        <span class="err">
          <Readout value={err.value} unit={err.unit} level={stale ? "normal" : lv} size="md" />
        </span>
      </button>
    {/each}
    <!-- Read-only session devices (e.g. the sender's own outputs, seen from
         a receiver): no live data here, but they take a position and a
         link, and dragging one moves it on every screen. -->
    {#each ghosts as g, gi (g)}
      {@const i = devices.length + gi}
      {@const p = nodes[i]}
      <div
        class="rx distant"
        class:dragging={drag?.name === g}
        style:left="{p.x - NODE * scale}px"
        style:top="{p.y}px"
        style:--s={scale}
        role="note"
        aria-label={g}
      >
        <span class="node num">{String(i + 1).padStart(2, "0")}</span>
        <span class="info">
          <span class="name mono">{g}</span>
          <span class="meta"><span class="chip">{t("stage.viewOnly")}</span></span>
        </span>
      </div>
    {/each}
  </div>

  {#if selIndex >= 0}
    <span class="ghost num" aria-hidden="true">{String(selIndex + 1).padStart(2, "0")}</span>
  {/if}
</div>

<style>
  .stage {
    position: relative;
    width: 100%;
    height: 100%;
    min-height: 320px;
    overflow: hidden;
  }
  svg.wires {
    position: absolute;
    inset: 0;
  }
  .link {
    fill: none;
    stroke-width: 2;
    stroke-linejoin: miter;
    transition: stroke var(--ef-dur-panel) var(--ef-ease-out);
  }
  .link.base { stroke: var(--line); }
  .link.trunk { stroke: var(--text-muted); stroke-width: 3; }
  .link.normal { stroke: var(--locked); }
  .link.warn { stroke: var(--warn); }
  .link.critical { stroke: var(--critical); stroke-width: 2.5; }
  .link.stale { stroke: var(--text-muted); stroke-dasharray: 1 5; }
  .link.sel { stroke-width: 3; }
  .link.flow {
    stroke-dasharray: 10 6;
    animation: flow 900ms var(--ef-ease-linear-flow) infinite;
  }
  @keyframes flow {
    to { stroke-dashoffset: -16; }
  }
  @media (prefers-reduced-motion: reduce) {
    .link.flow { animation: none; stroke-dasharray: none; }
  }

  .sender {
    cursor: grab;
    position: absolute;
    transform: translate(-50%, -50%);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--ef-space-2);
  }
  button.sender { border: 0; background: none; padding: 0; color: inherit; font: inherit; cursor: pointer; }
  .sender.pick:hover .sender-node { filter: brightness(1.06); }
  /* Selected sender: same yellow ring language as a selected receiver */
  .sender.sel .sender-node { box-shadow: inset 0 0 0 6px var(--surface-base), inset 0 0 0 8px var(--action), 0 0 0 3px var(--surface-base), 0 0 0 6px var(--selected); }
  .sender.pick:active .sender-node { transform: scale(var(--ef-scale-press)); }
  .sender-bars { margin-top: 6px; display: block; }
  .rx-bars { margin-top: 4px; display: block; line-height: 0; }
  .rx, .sender, .listener { touch-action: none; }
  .rx.dragging, .sender.dragging, .listener.dragging { cursor: grabbing; z-index: 5; transition: none; }
  /* Channel badge on a node: which side of the stereo image it plays */
  .ch {
    position: absolute;
    right: -6px;
    top: -6px;
    min-width: 20px;
    height: 18px;
    padding: 0 4px;
    display: grid;
    place-items: center;
    background: var(--control);
    color: var(--on-control);
    font-family: var(--ef-font-ui);
    font-size: 10px;
    font-weight: var(--ef-fw-bold);
    letter-spacing: 0.04em;
    -webkit-text-stroke: 0;
  }
  .node, .sender-node { position: relative; }
  .listener {
    position: absolute;
    transform: translate(-50%, -50%);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    color: var(--text-muted);
    cursor: grab;
    user-select: none;
  }
  .listener:hover { color: var(--text-strong); }
  .divide { stroke: var(--line-strong); stroke-dasharray: 2 6; stroke-width: 1; }
  .side { fill: var(--text-muted); font-family: var(--ef-font-latin); font-size: 16px; font-weight: 700; opacity: 0.7; }
  .sender-node {
    width: 60px;
    height: 60px;
    background: var(--action);
    /* square = the device that owns the clock; receivers are round */
    box-shadow: inset 0 0 0 6px var(--surface-base), inset 0 0 0 8px var(--action);
  }
  .sender-label {
    position: absolute;
    top: calc(100% + 10px);
    display: flex;
    flex-direction: column;
    align-items: center;
    white-space: nowrap;
  }
  .sender-name {
    font-family: var(--ef-font-mono);
    font-size: var(--ef-fs-caption);
    color: var(--text);
  }

  .receivers { position: absolute; inset: 0; pointer-events: none; }
  .rx {
    --s: 1;
    pointer-events: auto;
    position: absolute;
    /* Crowded stages shrink every card (see `fit`); the node stays on its point. */
    transform: translateY(-50%) scale(var(--s));
    transform-origin: left center;
    display: grid;
    grid-template-columns: auto minmax(0, 1fr) auto;
    align-items: center;
    gap: var(--ef-space-3);
    min-width: 260px;
    max-width: calc(100% - 16px);
    padding: var(--ef-space-2) var(--ef-space-3) var(--ef-space-2) 0;
    border: 0;
    background: transparent;
    text-align: left;
    cursor: grab;
    transition: background var(--ef-dur-micro) var(--ef-ease), transform var(--ef-dur-micro) var(--ef-ease);
  }
  .rx:hover { background: var(--texture); }
  .rx:active { transform: translateY(-50%) scale(calc(var(--s) * var(--ef-scale-press))); }
  .node {
    display: grid;
    place-items: center;
    width: 44px;
    height: 44px;
    border-radius: 50%; /* receivers are round nodes; the sender is a square */
    background: var(--surface-raised);
    color: var(--text-strong);
    font-weight: var(--ef-fw-bold);
    font-size: var(--ef-fs-body);
    box-shadow: 0 0 0 2px var(--line-strong);
    transition: box-shadow var(--ef-dur-micro) var(--ef-ease-out);
  }
  .rx.normal .node { box-shadow: 0 0 0 2px var(--locked); }
  .rx.warn .node { box-shadow: 0 0 0 2px var(--warn); }
  .rx.critical .node { box-shadow: 0 0 0 2px var(--critical); }
  .rx.stale .node { box-shadow: 0 0 0 2px var(--line-strong); }
  /* Selection = inversion + yellow ring, not a glow */
  .rx.sel .node {
    background: var(--text-strong);
    color: var(--surface-base);
    box-shadow: 0 0 0 2px var(--surface-base), 0 0 0 5px var(--selected);
  }
  .info { display: flex; flex-direction: column; min-width: 0; }
  .name {
    font-size: var(--ef-fs-body);
    color: var(--text-strong);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meta { display: flex; gap: var(--ef-space-2); align-items: center; font-size: var(--ef-fs-caption); color: var(--text-muted); flex-wrap: wrap; }
  /* The output device disambiguates same-name devices (e.g. a receiver on
     the same machine as the sender) */
  .out { max-width: 160px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .chip {
    padding: 0 6px;
    border: 1px solid var(--line-strong);
    font-size: var(--ef-fs-micro);
    letter-spacing: 0.08em;
    text-transform: uppercase;
  }
  .rx.critical .state { color: var(--critical-text); }
  .err { padding-left: var(--ef-space-2); }
  /* Read-only cards: no live data behind them, quieter node. */
  .rx.distant { cursor: grab; }
  .rx.distant .node { box-shadow: 0 0 0 2px var(--line-strong); color: var(--text-muted); }
  .rx.distant .name { color: var(--text); }
  /* Labels sit on paper islands: a link passing behind a card (to a device
     in a further column) never runs through its text. */
  .name, .meta, .err { background: var(--surface-base); }
  .name, .meta { align-self: flex-start; max-width: 100%; padding: 0 4px; margin-left: -4px; }

  .empty {
    position: absolute;
    top: 50%;
    transform: translateY(-50%);
    max-width: 320px;
    padding: var(--ef-space-6);
    border: 1px solid var(--line);
  }
  .empty-title, .empty-help { background: var(--surface-base); padding: 2px 6px; }
  .empty-title { display: inline-block; margin: 0 0 4px; color: var(--text-strong); font-size: var(--ef-fs-title); font-weight: var(--ef-fw-bold); }
  .empty-help { margin: 0; color: var(--text-muted); }
  .empty-steps { margin: var(--ef-space-3) 0 0; padding: 6px 6px 6px 26px; background: var(--surface-base); color: var(--text); font-size: var(--ef-fs-caption); line-height: 1.5; display: flex; flex-direction: column; gap: 4px; }
  .empty-steps li::marker { color: var(--text-strong); font-weight: var(--ef-fw-bold); }

  .ghost {
    position: absolute;
    right: var(--ef-space-4);
    bottom: -0.18em;
    font-family: var(--ef-font-latin);
    font-size: 180px;
    font-weight: var(--ef-fw-bold);
    line-height: 1;
    color: transparent;
    -webkit-text-stroke: 1px var(--line);
    pointer-events: none;
    user-select: none;
  }

  @media (max-width: 640px) {
    /* No room beside the branch lines; the relay and diagnostics name it. */
    .sender-label { display: none; }
    .rx { min-width: 0; }
    .err { display: none; }
    .ghost { font-size: 120px; }
  }
</style>
