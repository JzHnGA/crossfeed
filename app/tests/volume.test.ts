// Run with: npm test  (node --test, TypeScript stripped by Node)
import { test } from "node:test";
import assert from "node:assert/strict";
import { clamp01, gainDb, levelDiffers, playLevel, trimFromLevel } from "../src/lib/volume.ts";

const close = (a: number, b: number, eps = 1e-9) => assert.ok(Math.abs(a - b) < eps, `${a} ≉ ${b}`);

test("a device plays at trim × master", () => {
  close(playLevel(0.5, 0.19), 0.095);
  close(playLevel(1, 0.19), 0.19);
  close(playLevel(0.8, 1), 0.8);
  assert.equal(playLevel(0.5, 0), 0);
});

test("levels stay within 0–1", () => {
  assert.equal(playLevel(2, 2), 1);
  assert.equal(playLevel(-1, 0.5), 0);
  assert.equal(clamp01(NaN), 0);
});

test("the master keeps the dB difference between devices at every level", () => {
  // A loud speaker trimmed to 0.6 next to a quiet one left at 1.
  const loud = 0.6, quiet = 1;
  const diffAtFull = gainDb(playLevel(quiet, 1)) - gainDb(playLevel(loud, 1));
  for (const m of [1, 0.75, 0.5, 0.19, 0.05, 0.01]) {
    const diff = gainDb(playLevel(quiet, m)) - gainDb(playLevel(loud, m));
    close(diff, diffAtFull, 1e-9);
  }
});

test("the master moves every device by the same number of dB", () => {
  const trims = [1, 0.7, 0.45, 0.2];
  const shift = (t: number) => gainDb(playLevel(t, 0.3)) - gainDb(playLevel(t, 0.9));
  for (const t of trims) close(shift(t), shift(trims[0]), 1e-9);
});

test("trims are untouched by master changes", () => {
  // The sender's model: trims are stored per device and only the slider
  // of that device changes them; the master only changes what is played.
  const trims = new Map([["Mac", 1], ["JBL", 0.55], ["iPhone", 0.8]]);
  let master = 1;
  const played = () => [...trims].map(([n, t]) => [n, playLevel(t, master)] as const);
  for (const m of [0.19, 0.6, 0, 1]) {
    master = m;
    played();
  }
  assert.deepEqual([...trims], [["Mac", 1], ["JBL", 0.55], ["iPhone", 0.8]]);
  master = 0.19;
  close(Object.fromEntries(played()).JBL, 0.55 * 0.19);
});

test("a level changed on the device itself becomes its trim", () => {
  close(trimFromLevel(0.095, 0.19, 1), 0.5);
  // Round trip: adopting a reported level reproduces it at this master.
  const t = trimFromLevel(0.12, 0.4, 1);
  close(playLevel(t, 0.4), 0.12);
});

test("a device raised above what the master allows caps its trim at 100 %", () => {
  assert.equal(trimFromLevel(0.5, 0.19, 0.3), 1);
});

test("with the master near zero a report keeps the old trim", () => {
  assert.equal(trimFromLevel(0, 0, 0.7), 0.7);
  assert.equal(trimFromLevel(0.01, 0.01, 0.7), 0.7);
});

test("small report jitter is not a change", () => {
  assert.equal(levelDiffers(0.1902, 0.19), false);
  assert.equal(levelDiffers(0.25, 0.19), true);
});
