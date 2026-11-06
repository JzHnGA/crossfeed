// Scramble-then-settle (kit motion.md "乱码后落定"): random glyphs lock into
// the final text left→right, linear, ≤ 40 ms per character, done by 600 ms.
// Runs once per trigger; reduced motion shows the final text immediately.
const GLYPHS = "0123456789ABCDEF";

/** Svelte action: `use:scramble` on an element whose content is plain text.
 *  Re-runs when the action parameter changes. */
export function scramble(node: HTMLElement, _param?: unknown) {
  let raf = 0;

  function run() {
    cancelAnimationFrame(raf);
    const final = node.textContent ?? "";
    if (final.length === 0 || matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    const step = Math.min(40, 600 / final.length);
    const t0 = performance.now();
    const tick = (now: number) => {
      const t = now - t0;
      let out = "";
      for (let i = 0; i < final.length; i++) {
        const ch = final[i];
        out += t >= (i + 1) * step || ch === " " ? ch : GLYPHS[(Math.random() * GLYPHS.length) | 0];
      }
      node.textContent = out;
      if (t < 600) raf = requestAnimationFrame(tick);
      else node.textContent = final;
    };
    raf = requestAnimationFrame(tick);
  }

  run();
  return { update: run, destroy: () => cancelAnimationFrame(raf) };
}
