// Audio-reactive drive for the RISO ground. Reads the live spectrum frames
// (already polled outside Svelte's reactivity, see spectra.ts) and writes
// two CSS variables so the halftone inks breathe with what is playing:
//   --riso-lvl  magenta field, driven by the bass-mid average
//   --riso-hi   mint field, driven by the treble peak
// Data-driven like the spectrum displays — not a time-based decoration.
// Reduced motion freezes both at the resting level.
import { frames } from "./spectra";

const reduce = matchMedia("(prefers-reduced-motion: reduce)");

/** Per-ink levels 0–1 across every playing device. */
function aggregate(): { lo: number; hi: number } {
  let lo = 0;
  let hi = 0;
  for (const f of frames.values()) {
    if (f.muted) continue;
    let bass = 0;
    for (let i = 0; i < 8; i++) bass += f.bands[i];
    let top = 0;
    for (let i = 10; i < 24; i++) top = Math.max(top, f.bands[i]);
    lo = Math.max(lo, bass / 8);
    hi = Math.max(hi, top);
  }
  // Treble peaks run lower than bass: give them their own gain so the mint
  // field still dances on cymbals and clicks.
  return { lo: Math.min(1, lo * 2.2), hi: Math.min(1, hi * 2.6) };
}

/** Run the driver until the returned stop function is called. */
export function startRiso(): () => void {
  let raf = 0;
  let last = performance.now();
  let lo = 0;
  let hi = 0;
  const root = document.documentElement.style;

  const tick = (now: number) => {
    const dt = Math.min(0.25, (now - last) / 1000);
    last = now;
    const target = reduce.matches ? { lo: 0, hi: 0 } : aggregate();
    // Fast attack, slower release: pumps with the music, settles softly.
    const klo = 1 - Math.exp(-dt / (target.lo > lo ? 0.04 : 0.3));
    const khi = 1 - Math.exp(-dt / (target.hi > hi ? 0.03 : 0.22));
    lo += (target.lo - lo) * klo;
    hi += (target.hi - hi) * khi;
    root.setProperty("--riso-lvl", lo.toFixed(3));
    root.setProperty("--riso-hi", hi.toFixed(3));
    raf = requestAnimationFrame(tick);
  };

  const onReduce = () => {
    if (reduce.matches) {
      root.setProperty("--riso-lvl", "0");
      root.setProperty("--riso-hi", "0");
    }
  };
  reduce.addEventListener("change", onReduce);
  raf = requestAnimationFrame(tick);

  return () => {
    cancelAnimationFrame(raf);
    reduce.removeEventListener("change", onReduce);
    root.removeProperty("--riso-lvl");
    root.removeProperty("--riso-hi");
  };
}
