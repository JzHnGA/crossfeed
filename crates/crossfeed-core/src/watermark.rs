//! Inaudible watermark (`docs/inaudible-watermark.md`). M1: the code, the
//! modulator and the detector. M2: the level that keeps it masked by the
//! music ([`masking_amplitude`], [`Gain`]) and [`Watermark::add`], which
//! the sender uses to mark each device's stream with its own shift.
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

use crate::spectrum::{band_db, band_range_hz, Bands, BANDS};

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

/// Hard ceiling for the watermark's amplitude, whatever the music does
/// (−24 dBFS): the last wall if the masking estimate is wrong.
pub const MAX_AMPLITUDE: f32 = 0.063;
/// How far under the music's strongest high-band component the whole
/// watermark sits. Conservative on purpose: the watermark's energy is
/// spread over ~7.7 kHz while the music peak is one component, so the real
/// margin per frequency is far larger. M4's listening tests tune this.
pub const MASK_MARGIN_DB: f64 = 10.0;
/// Below this music level in the watermark's band (dBFS peak) there is
/// nothing to hide behind: the watermark switches off and silence stays
/// silent.
pub const GATE_DB: f64 = -55.0;

/// Allowed watermark amplitude for music with this spectrum: the strongest
/// band overlapping 8–16 kHz, minus [`MASK_MARGIN_DB`], capped at
/// [`MAX_AMPLITUDE`]; 0 when that band is under [`GATE_DB`].
pub fn masking_amplitude(bands: &Bands, sample_rate: u32) -> f32 {
    let (lo, hi) = ((CARRIER_HZ - 2 * CHIP_RATE) as f64, (CARRIER_HZ + 2 * CHIP_RATE) as f64);
    let peak_db = (0..BANDS)
        .filter(|&b| {
            let (f0, f1) = band_range_hz(b, sample_rate);
            f1 > lo && f0 < hi
        })
        .map(|b| band_db(bands[b]))
        .fold(f64::NEG_INFINITY, f64::max);
    if peak_db.is_nan() || peak_db < GATE_DB {
        return 0.0;
    }
    (10f64.powf((peak_db - MASK_MARGIN_DB) / 20.0) as f32).min(MAX_AMPLITUDE)
}

/// Smooths the allowed amplitude so the watermark fades instead of
/// stepping (a step is an audible click). Falls fast, rises slowly.
#[derive(Clone, Debug, Default)]
pub struct Gain {
    current: f32,
}

impl Gain {
    /// Time constants: rising (s) and falling (s).
    const RISE_S: f32 = 0.5;
    const FALL_S: f32 = 0.05;

    /// Advance by `frames` toward `target`; returns the gain at the start
    /// and end of those frames, for a linear ramp across them.
    pub fn step(&mut self, target: f32, frames: usize, sample_rate: u32) -> (f32, f32) {
        let start = self.current;
        let tau = if target > start { Self::RISE_S } else { Self::FALL_S };
        let k = (frames as f32 / (tau * sample_rate as f32)).min(1.0);
        self.current = start + (target - start) * k;
        if self.current < 1e-6 {
            self.current = 0.0;
        }
        (start, self.current)
    }

    pub fn current(&self) -> f32 {
        self.current
    }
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

    /// Add the watermark at `shift` to interleaved `samples` (every
    /// channel gets the same signal), stream position `pos` of the first
    /// frame, with the amplitude ramping linearly from `g0` to `g1`.
    pub fn add(&self, samples: &mut [f32], channels: usize, pos: u64, shift: usize, g0: f32, g1: f32) {
        let ch = channels.max(1);
        let frames = samples.len() / ch;
        if frames == 0 || (g0 == 0.0 && g1 == 0.0) {
            return;
        }
        let step = (g1 - g0) / frames as f32;
        for (i, frame) in samples.chunks_exact_mut(ch).enumerate() {
            let n = pos as i64 + i as i64;
            let w = (g0 + step * i as f32) * self.chip(n as f64, shift) * self.carrier_phase(n).cos() as f32;
            for x in frame {
                *x += w;
            }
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

    #[test]
    fn masking_follows_the_high_band() {
        let mut bands = [0u8; BANDS];
        assert_eq!(masking_amplitude(&bands, 48_000), 0.0, "silence stays silent");
        // Loud bass only: nothing up high to hide behind.
        bands[3] = 250;
        assert_eq!(masking_amplitude(&bands, 48_000), 0.0);
        // Cymbals at −30 dBFS peak around 10 kHz: −40 dBFS allowed.
        let b10k = (0..BANDS).find(|&b| band_range_hz(b, 48_000).1 > 10_000.0).unwrap();
        bands[b10k] = ((72.0 - 30.0) / 72.0 * 255.0f64).round() as u8;
        let a = masking_amplitude(&bands, 48_000);
        assert!((20.0 * a.log10() - -40.0).abs() < 0.5, "{a}");
        // Very loud high band: capped at −24 dBFS.
        bands[b10k] = 255;
        assert_eq!(masking_amplitude(&bands, 48_000), MAX_AMPLITUDE);
    }

    #[test]
    fn gain_ramps_without_steps() {
        let mut g = Gain::default();
        let mut last = 0.0;
        // 1.5 s of 5 ms packets: three rise time constants.
        for _ in 0..300 {
            let (a, b) = g.step(0.05, 240, 48_000);
            assert_eq!(a, last, "each ramp starts where the last ended");
            assert!(b >= a && b <= 0.05);
            last = b;
        }
        assert!(g.current() > 0.04, "{}", g.current());
        // Music stops: the watermark is gone within ~0.2 s.
        for _ in 0..40 {
            let (a, _) = g.step(0.0, 240, 48_000);
            last = a;
        }
        assert!(g.current() < 1e-3 && last < 0.005, "{}", g.current());
    }

    #[test]
    fn add_matches_render_and_respects_zero_gain() {
        let wm = Watermark::new(48_000);
        let mut stereo = vec![0.25f32; 2 * 100];
        wm.add(&mut stereo, 2, 777, 9, 0.0, 0.0);
        assert!(stereo.iter().all(|&x| x == 0.25));
        wm.add(&mut stereo, 2, 777, 9, 0.5, 0.5);
        let mut mono = vec![0.0; 100];
        wm.render(777, 9, &mut mono);
        for (i, f) in stereo.chunks_exact(2).enumerate() {
            assert!((f[0] - 0.25 - 0.5 * mono[i]).abs() < 1e-5 && f[0] == f[1]);
        }
    }

    /// The sender's path end to end: music with real high-frequency
    /// content, the level from its spectrum, two devices marked with their
    /// own shifts via `add`, heard through one mic at different delays.
    #[test]
    fn embedded_at_masked_level_is_still_found() {
        let rate = 48_000u32;
        let wm = Watermark::new(rate);
        let mut rng = Rng::new(3);
        // "Music": white noise, −20 dBFS rms, so its high band is busy.
        let len = 2 * rate as usize;
        let music: Vec<f32> = (0..len).map(|_| rng.normal(0.1) as f32).collect();
        let mut an = crate::spectrum::Analyzer::new(rate);
        an.push(&music[..4096]);
        let amp = masking_amplitude(&an.bands(), rate);
        assert!(amp > 0.0 && amp <= MAX_AMPLITUDE, "{amp}");
        let shifts = [Watermark::shift_for(1, 8), Watermark::shift_for(2, 8)];
        let delays = [300usize, 1700usize];
        let mut mic = vec![0.0f32; len];
        for (k, (&shift, &d)) in shifts.iter().zip(&delays).enumerate() {
            let mut dev = music.clone();
            let mut gain = Gain { current: amp };
            for (c, chunk) in dev.chunks_mut(240).enumerate() {
                let (g0, g1) = gain.step(amp, chunk.len(), rate);
                wm.add(chunk, 1, (c * 240) as u64, shift, g0, g1);
            }
            // Each device reaches the mic at its own delay, half level.
            for i in d..len {
                mic[i] += 0.5 * dev[i - d] * if k == 0 { 1.0 } else { 0.8 };
            }
        }
        let start = rate as i64 / 2; // skip the first half second
        let bb = wm.baseband(&mic[start as usize..start as usize + rate as usize], start);
        for (&shift, &d) in shifts.iter().zip(&delays) {
            let p = wm.detect(&bb, start, shift, 0.0, 0.1 * rate as f64).unwrap();
            assert!((p.delay - d as f64).abs() < 2.4, "shift {shift}: {p:?} want {d}");
        }
    }
}
