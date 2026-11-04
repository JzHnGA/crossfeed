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
  /** dB values, column-major: columns × bins. */
  db: Float32Array;
  columns: number;
  bins: number;
  /** Time (s, relative to the signal start) at the centre of column c is c·hop/rate. */
  hop: number;
  binHz: number;
}

/**
 * STFT with a Hann window. Columns are centred on sample c·hop (zero-padded
 * at the edges) so column c lines up with time c·hop / rate exactly.
 */
export function spectrogram(x: ArrayLike<number>, rate: number, size = 128, hop = 8, maxHz = 8000): Spectrogram {
  const columns = Math.floor(x.length / hop);
  const bins = Math.min(size / 2, Math.ceil(maxHz / (rate / size)) + 1);
  const db = new Float32Array(columns * bins);
  const win = new Float64Array(size).map((_, i) => 0.5 - 0.5 * Math.cos((2 * Math.PI * i) / (size - 1)));
  const norm = size / 4; // Hann coherent gain × N/2 → unit sine ≈ 0 dB
  const re = new Float64Array(size);
  const im = new Float64Array(size);
  for (let c = 0; c < columns; c++) {
    const centre = c * hop;
    for (let i = 0; i < size; i++) {
      const k = centre - size / 2 + i;
      re[i] = k >= 0 && k < x.length ? x[k] * win[i] : 0;
      im[i] = 0;
    }
    fftInPlace(re, im);
    for (let b = 0; b < bins; b++) {
      const mag = Math.hypot(re[b], im[b]) / norm;
      db[c * bins + b] = 20 * Math.log10(mag + 1e-9);
    }
  }
  return { db, columns, bins, hop, binHz: rate / size };
}
