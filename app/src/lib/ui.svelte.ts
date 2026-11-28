// Phone layout state. "Compact" is the iPhone layout: a bottom tab bar
// with one section on screen at a time, used whenever the window is
// narrow (portrait) or short (landscape). One media query decides it, so
// CSS and script never disagree.
export type Pane = "room" | "devices" | "relay";

const COMPACT = "(max-width: 760px), (max-height: 520px)";

export const ui = $state({
  compact: false,
  /** Compact and wider than tall: iPhone held sideways. */
  landscape: false,
  pane: "room" as Pane,
  version: "",
});

export function watchLayout(): () => void {
  const mq = matchMedia(COMPACT);
  const update = () => {
    ui.compact = mq.matches;
    ui.landscape = mq.matches && innerWidth > innerHeight;
    const root = document.documentElement;
    root.classList.toggle("compact", ui.compact);
    root.classList.toggle("landscape", ui.landscape);
  };
  update();
  mq.addEventListener("change", update);
  addEventListener("resize", update);
  return () => {
    mq.removeEventListener("change", update);
    removeEventListener("resize", update);
  };
}
