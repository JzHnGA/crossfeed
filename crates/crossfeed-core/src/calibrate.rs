//! Microphone auto-calibration.
//!
//! Bluetooth and AirPlay drivers report output latency only approximately,
//! so a device can be tens or hundreds of milliseconds late without the
//! engine knowing. Calibration measures the real acoustic delay:
//!
//! 1. The sender plays a short click train through **one** device at a time
//!    (the others are muted), at known scheduled times.
//! 2. A microphone at the listening position records what it hears.
//! 3. [`detect_delay`] cross-correlates the recording with the click template
//!    and measures how late each click actually arrived.
//! 4. The extra delay (driver latency + speaker + air travel) is turned into
//!    a manual offset so every device is heard at the same time.

pub const CLICK_INTERVAL_S: f64 = 0.4;
const CLICK_FREQ_HZ: f64 = 5200.0;
const CLICK_DECAY_S: f64 = 0.006;
const CLICK_AMP: f64 = 0.5;
/// Template length (the cross-correlation needs the full click).
const CLICK_LEN_S: f64 = 0.03;

/// The click waveform (mono), scaled to ±1.
pub fn click_template(rate: u32) -> Vec<f32> {
    let n = (CLICK_LEN_S * rate as f64) as usize;
    let w = 2.0 * std::f64::consts::PI * CLICK_FREQ_HZ;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            (CLICK_AMP * (-t / CLICK_DECAY_S).exp() * (w * t).sin()) as f32
        })
        .collect()
}

/// A click train of `n` clicks at [`CLICK_INTERVAL_S`] spacing (mono).
pub fn click_train(rate: u32, n: usize) -> Vec<f32> {
    let len = ((n as f64 * CLICK_INTERVAL_S + CLICK_LEN_S) * rate as f64) as usize;
    let mut out = vec![0.0f32; len];
    let tpl = click_template(rate);
    let hop = (CLICK_INTERVAL_S * rate as f64) as usize;
    for k in 0..n {
        let at = k * hop;
        for (i, &v) in tpl.iter().enumerate() {
            out[at + i] = v;
        }
    }
    out
}

/// Envelope of `signal` matched against `template` (normalised cross-correlation).
fn envelope(signal: &[f32], template: &[f32]) -> Vec<f32> {
    let t = template.len();
    if signal.len() < t {
        return Vec::new();
    }
    let tn: f32 = template.iter().map(|v| v * v).sum::<f32>().sqrt().max(1e-6);
    let n = signal.len() - t + 1;
    let mut out = vec![0.0f32; n];
    for i in 0..n {
        let mut acc = 0.0f32;
        for (j, &tv) in template.iter().enumerate() {
            acc += signal[i + j] * tv;
        }
        out[i] = acc / tn;
    }
    out
}

/// Delay (seconds) of the click train in `mic` relative to where the first
/// click was *scheduled* to appear. `expected_first` is the sample index in
/// `mic` where the first click would land with zero extra delay; `n_clicks`
/// is how many clicks were sent.
///
/// Strategy: the click interval is longer than any realistic *extra* latency
/// (the amount a driver under-reports — Bluetooth is usually 0–300 ms), so the
/// global correlation peak unambiguously resolves the phase; each click is
/// then refined to its true peak and the median taken. Returns `None` if the
/// clicks are not found (too quiet / no mic / nothing playing).
pub fn detect_delay(mic: &[f32], rate: u32, template: &[f32], expected_first: f64, n_clicks: usize) -> Option<f64> {
    let env = envelope(mic, template);
    let hop = (CLICK_INTERVAL_S * rate as f64).round() as usize;
    let level: f32 = mic.iter().map(|v| v * v).sum::<f32>() / mic.len().max(1) as f32;
    if level < 1e-6 || env.is_empty() {
        return None; // silence
    }
    let (p_max, _) = env.iter().enumerate().fold((0usize, f32::MIN), |(a, av), (i, &v)| if v > av { (i, v) } else { (a, av) });
    if p_max == 0 || env[p_max] < 0.3 {
        return None;
    }
    // Phase in (-hop/2, hop/2] around the expected comb.
    let mut phase = (p_max as f64 - expected_first).rem_euclid(hop as f64);
    if phase > hop as f64 / 2.0 {
        phase -= hop as f64;
    }
    let mut errors: Vec<f64> = Vec::new();
    for k in 0..n_clicks {
        let c = expected_first + k as f64 * hop as f64 + phase;
        let lo = ((c - hop as f64 * 0.4).max(0.0)) as usize;
        let hi = ((c + hop as f64 * 0.4).min(env.len() as f64)) as usize;
        if lo >= hi {
            continue;
        }
        let mut best = (f64::MIN, lo);
        for (i, &v) in env[lo..hi].iter().enumerate() {
            if v as f64 > best.0 {
                best = (v as f64, lo + i);
            }
        }
        errors.push(best.1 as f64 - (expected_first + k as f64 * hop as f64));
    }
    if errors.is_empty() {
        return None;
    }
    errors.sort_by(f64::total_cmp);
    Some(errors[errors.len() / 2] / rate as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_known_delay_through_noise() {
        let rate = 48_000u32;
        let n = 6;
        let train = click_train(rate, n);
        let delay = 417usize; // ~8.7 ms
        let expected_first = 0.25 * rate as f64; // clicks "should" start here
        let mut mic = vec![0.0f32; train.len() + delay + (0.25 * rate as f64) as usize];
        // Insert the delayed train plus broadband noise.
        let mut seed = 7u64;
        for v in mic.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *v = ((seed >> 33) as f32 / (1u64 << 31) as f32 - 1.0) * 0.05;
        }
        for (i, &s) in train.iter().enumerate() {
            mic[delay + i + (0.25 * rate as f64) as usize] += s;
        }
        let d = detect_delay(&mic, rate, &click_template(rate), expected_first, n).unwrap();
        let expected_s = delay as f64 / rate as f64;
        assert!((d - expected_s).abs() < 1.0 / rate as f64, "got {d}, want {expected_s}");
    }

    #[test]
    fn silence_yields_none() {
        let rate = 48_000;
        let mic = vec![0.0f32; rate as usize];
        assert!(detect_delay(&mic, rate, &click_template(rate), 0.0, 4).is_none());
    }

    #[test]
    fn template_energy_is_sane() {
        let tpl = click_template(48_000);
        let rms = (tpl.iter().map(|v| v * v).sum::<f32>() / tpl.len() as f32).sqrt();
        assert!(rms > 0.1 && rms < 0.5, "{rms}");
    }
}
