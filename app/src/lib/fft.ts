// Short-time spectrum for the snapshot spectrograms. Small and dependency-free.

function fftInPlace(re: Float64Array, im: Float64Array) {
  const n = re.length;
  for (let i = 1, j = 0; i < n; i++) {
    let bit = n >> 1;
    for (; j & bit; bit >>= 1) j ^= bit;
    j ^= bit;
    if (i < j) {
      [re[i], re[j]] = [re[j], re[i]];
      [im[i], im[j]] = [im[j], im[i]];
    }
  }
  for (let len = 2; len <= n; len <<= 1) {
    const ang = (-2 * Math.PI) / len;
    const wr = Math.cos(ang);
    const wi = Math.sin(ang);
    for (let i = 0; i < n; i += len) {
      let cr = 1;
      let ci = 0;
      for (let k = 0; k < len / 2; k++) {
        const a = i + k;
        const b = a + len / 2;
        const tr = re[b] * cr - im[b] * ci;
        const ti = re[b] * ci + im[b] * cr;
        re[b] = re[a] - tr;
        im[b] = im[a] - ti;
        re[a] += tr;
        im[a] += ti;
        const ncr = cr * wr - ci * wi;
        ci = cr * wi + ci * wr;
        cr = ncr;
      }
    }
  }
}

export interface Spectrogram {
  /** 0–1 levels, column-major: columns × rows (row 0 = lowest frequency). */
  v: Float32Array;
  columns: number;
  rows: number;
  /** Time of column 0's centre and column spacing, in samples. */
  firstCentre: number;
  hop: number;
}

/**
 * STFT with a Hann window, only where the window lies fully inside the
 * signal (no zero-padding "wings" at the edges), resampled onto `rows`
 * linear frequency rows from 0 to `hiHz`.
 */
export function spectrogram(
  x: ArrayLike<number>,
  rate: number,
  { size = 256, hop = 4, rows = 48, hiHz = 8000, floorDb = -54, ceilDb = -10 } = {},
): Spectrogram {
  const columns = Math.max(0, Math.floor((x.length - size) / hop) + 1);
  const v = new Float32Array(columns * rows);
  const win = new Float64Array(size).map((_, i) => 0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (size - 1)));
  const norm = size / 4;
  const re = new Float64Array(size);
  const im = new Float64Array(size);
  const binHz = rate / size;
  const mag = new Float64Array(size / 2);
  const rowBin = Array.from({ length: rows }, (_, r) => (((r + 0.5) / rows) * hiHz) / binHz);
  for (let c = 0; c < columns; c++) {
    const o = c * hop;
    for (let i = 0; i < size; i++) {
      re[i] = x[o + i] * win[i];
      im[i] = 0;
    }
    fftInPlace(re, im);
    for (let b = 0; b < size / 2; b++) mag[b] = Math.hypot(re[b], im[b]) / norm;
    for (let r = 0; r < rows; r++) {
      const fb = rowBin[r];
      const b0 = Math.min(size / 2 - 2, Math.floor(fb));
      const m = mag[b0] + (mag[b0 + 1] - mag[b0]) * (fb - b0);
      const db = 20 * Math.log10(m + 1e-9);
      v[c * rows + r] = Math.min(1, Math.max(0, (db - floorDb) / (ceilDb - floorDb)));
    }
  }
  return { v, columns, rows, firstCentre: size / 2, hop };
}
