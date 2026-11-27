//! Compact level spectrum for display: [`BANDS`] log-spaced bands from
//! 40 Hz to 16 kHz, each encoded as one byte (0 = −72 dBFS or quieter,
//! 255 = 0 dBFS). Small enough to ride along in every receiver report.

pub const BANDS: usize = 24;
const N: usize = 2048;
const FLOOR_DB: f64 = -72.0;
const LO_HZ: f64 = 40.0;
const HI_HZ: f64 = 16_000.0;

pub type Bands = [u8; BANDS];

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f64::consts::PI / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        for i in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a, b) = (i + k, i + k + len / 2);
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let ncr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = ncr;
            }
        }
        len <<= 1;
    }
}

/// Keeps the most recent [`N`] mono samples and turns them into bands.
#[derive(Clone, Debug)]
pub struct Analyzer {
    ring: Vec<f32>,
    pos: usize,
    filled: usize,
    rate: f64,
    window: Vec<f64>,
}

/// Frequency range `(lo, hi)` in Hz of band `b` at this sample rate (the
/// same split [`Analyzer::bands`] uses).
pub fn band_range_hz(b: usize, sample_rate: u32) -> (f64, f64) {
    let hi = HI_HZ.min(sample_rate as f64 / 2.0 * 0.95);
    let ratio = (hi / LO_HZ).powf(1.0 / BANDS as f64);
    let f0 = LO_HZ * ratio.powi(b as i32);
    (f0, f0 * ratio)
}

/// A band byte back to its peak level in dBFS (0 = floor or quieter).
pub fn band_db(v: u8) -> f64 {
    FLOOR_DB + v as f64 / 255.0 * -FLOOR_DB
}

impl Analyzer {
    pub fn new(sample_rate: u32) -> Self {
        let window = (0..N).map(|i| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (N - 1) as f64).cos()).collect();
        Self { ring: vec![0.0; N], pos: 0, filled: 0, rate: sample_rate as f64, window }
    }

    pub fn push(&mut self, mono: &[f32]) {
        for &v in mono {
            self.ring[self.pos] = v;
            self.pos = (self.pos + 1) % N;
        }
        self.filled = (self.filled + mono.len()).min(N);
    }

    /// Interleaved stereo convenience.
    pub fn push_stereo(&mut self, lr: &[f32]) {
        for f in lr.chunks_exact(2) {
            self.ring[self.pos] = 0.5 * (f[0] + f[1]);
            self.pos = (self.pos + 1) % N;
        }
        self.filled = (self.filled + lr.len() / 2).min(N);
    }

    pub fn bands(&self) -> Bands {
        let mut out = [0u8; BANDS];
        if self.filled < N / 4 {
            return out;
        }
        let mut re = vec![0.0f64; N];
        let mut im = vec![0.0f64; N];
        for (i, r) in re.iter_mut().enumerate() {
            *r = self.ring[(self.pos + i) % N] as f64 * self.window[i];
        }
        fft(&mut re, &mut im);
        let bin_hz = self.rate / N as f64;
        let hi = HI_HZ.min(self.rate / 2.0 * 0.95);
        let ratio = (hi / LO_HZ).powf(1.0 / BANDS as f64);
        // Hann coherent gain is 0.5: a full-scale sine reads ≈ 0 dBFS.
        let norm = N as f64 / 4.0;
        for (b, o) in out.iter_mut().enumerate() {
            let f0 = LO_HZ * ratio.powi(b as i32);
            let f1 = f0 * ratio;
            let k0 = (f0 / bin_hz).round() as usize;
            let k1 = ((f1 / bin_hz).round() as usize).max(k0 + 1).min(N / 2);
            let peak = (k0..k1).map(|k| re[k].hypot(im[k])).fold(0.0f64, f64::max) / norm;
            let db = 20.0 * (peak + 1e-12).log10();
            *o = (((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_lights_its_band_only() {
        let mut a = Analyzer::new(48_000);
        let x: Vec<f32> = (0..N).map(|i| (2.0 * std::f64::consts::PI * 1000.0 * i as f64 / 48_000.0).sin() as f32 * 0.5).collect();
        a.push(&x);
        let b = a.bands();
        let peak = (0..BANDS).max_by_key(|&i| b[i]).unwrap();
        let ratio = (HI_HZ / LO_HZ).powf(1.0 / BANDS as f64);
        let lo = LO_HZ * ratio.powi(peak as i32);
        assert!(lo <= 1000.0 && 1000.0 < lo * ratio, "1 kHz landed in band {peak} ({lo:.0} Hz)");
        // −6 dBFS sine → about (72 − 6) / 72 of full scale.
        assert!((b[peak] as i32 - 234).abs() < 12, "{}", b[peak]);
        assert!(b[0] < 60 && b[BANDS - 1] < 60, "{b:?}");
    }

    #[test]
    fn silence_is_zero() {
        let mut a = Analyzer::new(44_100);
        a.push(&[0.0; N]);
        assert_eq!(a.bands(), [0; BANDS]);
    }
}
