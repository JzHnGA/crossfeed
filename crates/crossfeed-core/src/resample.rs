//! Band-limited fractional-delay interpolation (Kaiser-windowed sinc).
//!
//! The playback scheduler reads the stream at an arbitrary fractional
//! position whose step is ~1.0 ± a few ppm (or e.g. 48000/44100 when the
//! output device runs at another rate). Those tiny rate changes are how drift
//! is absorbed without clicks.

/// Taps on each side of the interpolation point.
pub const HALF_TAPS: usize = 16;
const TAPS: usize = 2 * HALF_TAPS;
const PHASES: usize = 512;
const KAISER_BETA: f64 = 8.6;

#[derive(Clone, Debug)]
pub struct SincInterpolator {
    /// `(PHASES + 1)` rows of `TAPS` coefficients.
    table: Vec<f32>,
    cutoff: f64,
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..64 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

impl SincInterpolator {
    /// `cutoff` is relative to the input Nyquist frequency (0 < cutoff ≤ 1).
    pub fn new(cutoff: f64) -> Self {
        let cutoff = cutoff.clamp(0.05, 1.0);
        let i0b = bessel_i0(KAISER_BETA);
        let mut table = vec![0.0f32; (PHASES + 1) * TAPS];
        for p in 0..=PHASES {
            let frac = p as f64 / PHASES as f64;
            let row = &mut table[p * TAPS..(p + 1) * TAPS];
            let mut sum = 0.0;
            let mut tmp = [0.0f64; TAPS];
            for (j, c) in tmp.iter_mut().enumerate() {
                // Tap j multiplies x[i0 + k] with k = j - (HALF_TAPS - 1).
                let k = j as f64 - (HALF_TAPS as f64 - 1.0);
                let t = k - frac;
                let x = t * cutoff;
                let sinc = if x.abs() < 1e-12 { 1.0 } else { (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x) };
                let r = t / HALF_TAPS as f64;
                let w = if r.abs() >= 1.0 { 0.0 } else { bessel_i0(KAISER_BETA * (1.0 - r * r).sqrt()) / i0b };
                *c = cutoff * sinc * w;
                sum += *c;
            }
            // Unity DC gain for every phase.
            for (dst, c) in row.iter_mut().zip(tmp) {
                *dst = (c / sum) as f32;
            }
        }
        Self { table, cutoff }
    }

    /// Cutoff appropriate for reading the input `step` frames per output frame.
    pub fn for_step(step: f64) -> Self {
        Self::new(if step > 1.0 { 0.92 / step } else { 0.92 })
    }

    pub fn cutoff(&self) -> f64 {
        self.cutoff
    }

    /// Interpolate all channels at fractional position `pos` into `out`.
    /// Returns `false` if the centre frame was missing (an underrun / loss).
    #[inline]
    pub fn interpolate<'a, F>(&self, pos: f64, out: &mut [f32], fetch: F) -> bool
    where
        F: Fn(i64) -> Option<&'a [f32]>,
    {
        let i0 = pos.floor();
        let frac = pos - i0;
        let i0 = i0 as i64;
        let pf = frac * PHASES as f64;
        let p = (pf as usize).min(PHASES - 1);
        let w = (pf - p as f64) as f32;
        let row_a = &self.table[p * TAPS..(p + 1) * TAPS];
        let row_b = &self.table[(p + 1) * TAPS..(p + 2) * TAPS];

        out.fill(0.0);
        let base = i0 - (HALF_TAPS as i64 - 1);
        for j in 0..TAPS {
            if let Some(frame) = fetch(base + j as i64) {
                let c = row_a[j] + (row_b[j] - row_a[j]) * w;
                for (o, s) in out.iter_mut().zip(frame) {
                    *o += c * s;
                }
            }
        }
        fetch(i0).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_positions_reproduce_input() {
        let r = SincInterpolator::new(0.92);
        let x: Vec<f32> = (0..200).map(|i| (i as f32 * 0.05).sin()).collect();
        let mut out = [0.0f32];
        for i in 40..160 {
            r.interpolate(i as f64, &mut out, |k| x.get(k as usize..k as usize + 1));
            assert!((out[0] - x[i]).abs() < 2e-3, "{} vs {}", out[0], x[i]);
        }
    }

    #[test]
    fn fractional_delay_of_sine_is_accurate() {
        let r = SincInterpolator::new(0.92);
        let f = 3000.0 / 48000.0;
        let x: Vec<f32> = (0..400).map(|i| (2.0 * std::f64::consts::PI * f * i as f64).sin() as f32).collect();
        let mut out = [0.0f32];
        let mut worst = 0.0f64;
        let mut pos = 100.0;
        while pos < 300.0 {
            r.interpolate(pos, &mut out, |k| x.get(k as usize..k as usize + 1));
            let want = (2.0 * std::f64::consts::PI * f * pos).sin();
            worst = worst.max((out[0] as f64 - want).abs());
            pos += 0.3173;
        }
        // Better than -60 dB at 3 kHz.
        assert!(worst < 1e-3, "worst error {worst}");
    }
}
