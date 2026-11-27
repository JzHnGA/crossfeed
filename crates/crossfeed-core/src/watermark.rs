//! Inaudible watermark, milestone M1 of `docs/inaudible-watermark.md`:
//! the code, the modulator and the detector, offline only. Nothing here is
//! wired into playback yet.
//!
//! Every device plays the same long m-sequence, each at its own cyclic
//! shift, BPSK-modulated onto a 12 kHz carrier at 3.84 kchip/s (energy in
//! about 8.2–15.8 kHz). One microphone recording then holds all devices at
//! once: correlating it against the code at a device's shift gives a peak
//! at that device's delay, and the other devices' shifts fall far outside
//! the search window, so they do not interfere (like GPS C/A ranging).
//!
//! The detector works at baseband: the mic signal is mixed down by the
//! carrier and averaged over `decim` samples (≈ 8 kHz complex), which cuts
//! the correlation cost about 36× and makes it independent of the carrier
//! phase the room adds. The chip correlation is a triangle, so the peak is
//! refined with a V fit, which is exact for a triangle (a parabola is biased
//! by up to a tenth of a grid step).

use std::f64::consts::TAU;

/// Length of the code: a 15-bit maximal-length sequence.
pub const CODE_LEN: usize = (1 << 15) - 1;
/// Carrier frequency (Hz).
pub const CARRIER_HZ: u32 = 12_000;
/// Chip rate (chips per second).
pub const CHIP_RATE: u32 = 3_840;

/// The 15-bit m-sequence (x^15 + x^14 + 1) as ±1.
pub fn m_sequence() -> Vec<f32> {
    let mut state: u16 = 1;
    (0..CODE_LEN)
        .map(|_| {
            let out = state & 1;
            let fb = (state ^ (state >> 1)) & 1;
            state = (state >> 1) | (fb << 14);
            if out == 1 { 1.0 } else { -1.0 }
        })
        .collect()
}

/// Generator and detector for one sample rate.
#[derive(Clone, Debug)]
pub struct Watermark {
    sample_rate: u32,
    code: Vec<f32>,
}

/// Where one device's code was found in a recording.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    /// Delay in samples from the emitted stream position to the mic.
    pub delay: f64,
    /// Correlation magnitude, in units of the watermark's amplitude / 2.
    pub level: f32,
    /// Peak over the median magnitude in the search window.
    pub snr: f32,
}

impl Watermark {
    pub fn new(sample_rate: u32) -> Self {
        Self { sample_rate, code: m_sequence() }
    }

    /// One full code period, in samples.
    pub fn period_samples(&self) -> f64 {
        CODE_LEN as f64 * self.sample_rate as f64 / CHIP_RATE as f64
    }

    /// Chip shift that spaces `n` devices evenly around the code.
    pub fn shift_for(index: usize, n: usize) -> usize {
        index * CODE_LEN / n.max(1)
    }

    #[inline]
    fn chip(&self, t: f64, shift: usize) -> f32 {
        let i = (t * CHIP_RATE as f64 / self.sample_rate as f64).floor() as i64 + shift as i64;
        self.code[i.rem_euclid(CODE_LEN as i64) as usize]
    }

    #[inline]
    fn carrier_phase(&self, n: i64) -> f64 {
        // Integer phase so it never loses precision over a long session.
        let fs = self.sample_rate as i64;
        TAU * (n * CARRIER_HZ as i64).rem_euclid(fs) as f64 / fs as f64
    }

    /// The watermark at (possibly fractional) stream time `t` samples, unit
    /// amplitude.
    pub fn sample_at(&self, t: f64, shift: usize) -> f32 {
        let fs = self.sample_rate as f64;
        self.chip(t, shift) * (TAU * CARRIER_HZ as f64 * t / fs).cos() as f32
    }

    /// Fill `out` with the watermark for stream positions `pos..`, unit
    /// amplitude. The caller scales it and adds it to the music.
    pub fn render(&self, pos: u64, shift: usize, out: &mut [f32]) {
        for (i, o) in out.iter_mut().enumerate() {
            let n = pos as i64 + i as i64;
            *o = self.chip(n as f64, shift) * self.carrier_phase(n).cos() as f32;
        }
    }

    /// Baseband decimation factor: the largest that still keeps the
    /// two-sided chip bandwidth (2 × chip rate) under the baseband rate.
    pub fn decim(&self) -> usize {
        (self.sample_rate / (2 * CHIP_RATE)).max(1) as usize
    }

    /// Mix a recording down to complex baseband. `start` is the stream
    /// position of `mic[0]` (the position whose watermark would be heard
    /// there with zero delay).
    pub fn baseband(&self, mic: &[f32], start: i64) -> Vec<[f32; 2]> {
        let d = self.decim();
        mic.chunks_exact(d)
            .enumerate()
            .map(|(k, block)| {
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (j, &x) in block.iter().enumerate() {
                    let ph = self.carrier_phase(start + (k * d + j) as i64);
                    re += x as f64 * ph.cos();
                    im -= x as f64 * ph.sin();
                }
                [(re / d as f64) as f32, (im / d as f64) as f32]
            })
            .collect()
    }

    /// Find the device playing at `shift` with a delay in `lo..=hi` samples.
    /// `bb` comes from [`Watermark::baseband`] with the same `start`.
    pub fn detect(&self, bb: &[[f32; 2]], start: i64, shift: usize, lo: f64, hi: f64) -> Option<Peak> {
        let d = self.decim();
        let df = d as f64;
        let (first, last) = ((lo / df).ceil() as i64, (hi / df).floor() as i64);
        if last - first < 2 || bb.is_empty() {
            return None;
        }
        let centre = (d as f64 - 1.0) / 2.0;
        let mags: Vec<f32> = (first..=last)
            .map(|lag| {
                let (mut re, mut im) = (0.0f32, 0.0f32);
                for (k, s) in bb.iter().enumerate() {
                    let t = start as f64 + k as f64 * df + centre - lag as f64 * df;
                    let c = self.chip(t, shift);
                    re += s[0] * c;
                    im += s[1] * c;
                }
                // |C| for a unit watermark is 1/2 per sample (cos·cos mix).
                2.0 * (re * re + im * im).sqrt() / bb.len() as f32
            })
            .collect();
        let (p, &peak) = mags.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
        let frac = if p == 0 || p + 1 == mags.len() {
            0.0
        } else {
            let (y0, y1, y2) = (mags[p - 1], peak, mags[p + 1]);
            // V fit: the two sides share one slope; exact for a triangle.
            let lower = y0.min(y2);
            if y1 - lower > 0.0 { 0.5 * (y2 - y0) / (y1 - lower) } else { 0.0 }
        };
        let mut sorted = mags.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let median = sorted[sorted.len() / 2].max(f32::MIN_POSITIVE);
        Some(Peak { delay: (first as f64 + p as f64 + frac as f64) * df, level: peak, snr: peak / median })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn code_is_maximal_length() {
        let c = m_sequence();
        assert_eq!(c.len(), CODE_LEN);
        // An m-sequence has one more +1 than −1 ...
        assert_eq!(c.iter().filter(|&&x| x > 0.0).count(), CODE_LEN.div_ceil(2));
        // ... and a two-valued cyclic autocorrelation: L at 0, −1 elsewhere.
        for shift in [1, 7, 1000, CODE_LEN / 2] {
            let r: f32 = (0..CODE_LEN).map(|i| c[i] * c[(i + shift) % CODE_LEN]).sum();
            assert_eq!(r, -1.0, "shift {shift}");
        }
    }

    /// `devices`: (shift, delay in samples, amplitude). Returns the mic
    /// recording of `len` samples starting at stream position `start`,
    /// with music-like noise `noise_sd` added.
    fn record(wm: &Watermark, devices: &[(usize, f64, f32)], start: i64, len: usize, noise_sd: f64, seed: u64) -> Vec<f32> {
        let mut rng = Rng::new(seed);
        (0..len)
            .map(|i| {
                let n = (start + i as i64) as f64;
                let w: f32 = devices.iter().map(|&(s, d, a)| a * wm.sample_at(n - d, s)).sum();
                w + rng.normal(noise_sd) as f32
            })
            .collect()
    }

    fn three_devices(rate: u32) {
        let wm = Watermark::new(rate);
        let shifts: Vec<usize> = (0..3).map(|i| Watermark::shift_for(i, 3)).collect();
        // Watermark 14–20 dB under the "music" (noise sd 0.1).
        let devices = [(shifts[0], 417.4, 0.02f32), (shifts[1], 1203.9, 0.015), (shifts[2], 2950.25, 0.03)];
        let start = 500_000;
        let mic = record(&wm, &devices, start, rate as usize, 0.1, 7);
        let bb = wm.baseband(&mic, start);
        let window = 0.1 * rate as f64; // 0–100 ms
        for &(shift, delay, amp) in &devices {
            let p = wm.detect(&bb, start, shift, 0.0, window).expect("peak");
            let err_us = (p.delay - delay) / rate as f64 * 1e6;
            assert!(err_us.abs() < 50.0, "{rate} Hz shift {shift}: {p:?} want {delay} ({err_us:.1} µs)");
            assert!(p.snr > 8.0, "{p:?}");
            assert!((p.level / amp - 1.0).abs() < 0.3, "level {p:?} for amplitude {amp}");
        }
        // Crosstalk, without the noise: a shift nobody plays picks up only
        // the code's sidelobes from the real devices. Over a 1 s window
        // (3840 of 32767 chips) they sit about 26 dB under the strongest
        // device, and about 20 dB under the quietest one here.
        let clean = record(&wm, &devices, start, rate as usize, 0.0, 7);
        let bb = wm.baseband(&clean, start);
        let ghost = wm.detect(&bb, start, Watermark::shift_for(1, 6), 0.0, window).unwrap();
        let db = 20.0 * (ghost.level / 0.03).log10();
        assert!(db < -20.0, "crosstalk {db:.1} dB: {ghost:?}");
    }

    #[test]
    fn three_devices_at_48k() {
        three_devices(48_000);
    }

    #[test]
    fn three_devices_at_44k1() {
        three_devices(44_100);
    }

    #[test]
    fn render_matches_sample_at() {
        let wm = Watermark::new(48_000);
        let mut out = vec![0.0; 64];
        wm.render(1_000_003, 123, &mut out);
        for (i, &o) in out.iter().enumerate() {
            assert!((o - wm.sample_at((1_000_003 + i) as f64, 123)).abs() < 1e-4);
        }
    }
}
