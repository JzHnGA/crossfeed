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

/// Spacing between clicks. Long enough that a Bluetooth device up to
/// ~640 ms later than its driver reports is still matched to the right click.
pub const CLICK_INTERVAL_S: f64 = 0.8;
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
/// Strategy: the global correlation peak resolves the comb phase. Extra
/// latency (what a driver under-reports) is almost always positive —
/// Bluetooth is typically 100–400 ms — so the phase is searched in
/// [-[`EARLY_FRACTION`], 1 − `EARLY_FRACTION`) of the click interval rather
/// than symmetrically. Each click is then measured by [`refine_apex`] at
/// fractional-sample resolution (≈1 µs at 48 kHz), and the median is taken
/// over the clicks that stand out of the noise and agree.
///
/// Detection is **relative to the recording's own noise floor**, not an
/// absolute level: a Bluetooth speaker across the room reaches the mic far
/// quieter than the laptop's own speaker beside it, yet is just as clearly
/// audible. Returns `None` if the clicks are not found (silence / no mic /
/// nothing playing / too few consistent clicks above the floor).
///
/// On success returns `(delay, spread)`: the delay in seconds, and the
/// max-min spread of the agreeing clicks — a small spread means a clean
/// measurement; a large one means noise or movement during the train, and
/// the delay should not be trusted to better than the spread.
pub fn detect_delay(mic: &[f32], rate: u32, template: &[f32], expected_first: f64, n_clicks: usize) -> Option<(f64, f64)> {
    let env_signed: Vec<f32> = envelope(mic, template);
    let env: Vec<f32> = env_signed.iter().map(|v| v.abs()).collect();
    let hop = (CLICK_INTERVAL_S * rate as f64).round() as usize;
    let level: f32 = mic.iter().map(|v| v * v).sum::<f32>() / mic.len().max(1) as f32;
    if level < 1e-12 || env.is_empty() || n_clicks == 0 {
        return None; // silence
    }
    let floor = noise_floor(&env);
    let (p_max, peak) = env.iter().enumerate().fold((0usize, f32::MIN), |(a, av), (i, &v)| if v > av { (i, v) } else { (a, av) });
    if p_max == 0 || peak < MIN_ABS_PEAK || peak < floor * MIN_SNR {
        return None;
    }
    // Phase in [-early, hop - early) around the expected comb.
    let early = hop as f64 * EARLY_FRACTION;
    let phase = (p_max as f64 - expected_first + early).rem_euclid(hop as f64) - early;
    let mut errors: Vec<f64> = Vec::new();
    for k in 0..n_clicks {
        let c = expected_first + k as f64 * hop as f64 + phase;
        let lo = ((c - hop as f64 * 0.4).max(0.0)) as usize;
        let hi = ((c + hop as f64 * 0.4).min(env.len() as f64)) as usize;
        if lo >= hi {
            continue;
        }
        let mut best = (f32::MIN, lo);
        for (i, &v) in env[lo..hi].iter().enumerate() {
            if v > best.0 {
                best = (v, lo + i);
            }
        }
        // Only clicks that clearly stand out count: a click missing from the
        // recording would otherwise contribute a random noise position.
        if best.0 >= floor * CLICK_SNR && best.0 >= MIN_ABS_PEAK {
            if let Some(pos) = refine_apex(mic, &env_signed, lo, hi) {
                errors.push(pos - (expected_first + k as f64 * hop as f64));
            }
        }
    }
    let need = (n_clicks / 3).max(2).min(n_clicks);
    if errors.len() < need {
        return None;
    }
    errors.sort_by(f64::total_cmp);
    let median = errors[errors.len() / 2];
    // Real clicks agree to well under a millisecond; noise peaks scatter.
    let tol = AGREE_S * rate as f64;
    let agreeing: Vec<f64> = errors.iter().copied().filter(|e| (*e - median).abs() <= tol).collect();
    if agreeing.len() < need {
        return None;
    }
    let spread = agreeing.last().unwrap() - agreeing.first().unwrap();
    Some((median / rate as f64, spread / rate as f64))
}

/// Sub-sample position of a click's apex within the per-click window
/// `[lo, hi)` of the recording.
///
/// The correlation of a decaying sine oscillates: its absolute envelope
/// has side lobes every half period (≈ ±4.6 samples at 5.2 kHz) within
/// ~0.2 % of the apex, so any |max| search — on raw, smoothed, or
/// fractional-interpolated envelopes — can lock onto the wrong lobe and
/// bias the result by ~96 µs. The apex is found instead in three steps:
///
/// 1. Coarse: the click's *energy* bump (moving energy of the raw signal).
///    A single unambiguous maximum, but only good to a couple of samples.
/// 2. Polarity: the sign of the click's first strong excursion, so an
///    inverted speaker is handled.
/// 3. Fine: within `[coarse − 8, coarse + 2]` the correlation has exactly
///    one lobe of the detected polarity (the next one is a full period
///    away); its apex is refined by parabolic interpolation through the
///    three samples around it — accurate to ~0.01 sample ≈ 0.2 µs.
fn refine_apex(mic: &[f32], env_signed: &[f32], lo: usize, hi: usize) -> Option<f64> {
    if hi <= lo + 16 || hi + 8 > mic.len() {
        return None;
    }
    let mut e = (0.0f32, lo + 4);
    for i in (lo + 4)..=(hi - 4) {
        let s: f32 = mic[i - 4..=i + 4].iter().map(|v| v * v).sum();
        if s > e.0 {
            e = (s, i);
        }
    }
    let coarse = e.1;
    let peak = mic[coarse.saturating_sub(6)..=coarse + 3].iter().fold(0.0f32, |a, v| a.max(v.abs()));
    if peak <= 0.0 {
        return None;
    }
    let mut polarity = 0.0f32;
    for i in coarse.saturating_sub(6)..=coarse + 2 {
        if mic[i].abs() >= 0.25 * peak {
            polarity = mic[i] + mic[i + 1];
            break;
        }
    }
    if polarity == 0.0 {
        return None;
    }
    let sign = polarity.signum();
    let wlo = coarse.saturating_sub(8);
    let whi = (coarse + 2).min(env_signed.len() - 1);
    let mut apex = (f32::MIN, coarse);
    for (i, &v) in env_signed[wlo..=whi].iter().enumerate() {
        let sv = v * sign;
        if sv > apex.0 {
            apex = (sv, wlo + i);
        }
    }
    let p = apex.1;
    if p == 0 || p + 1 >= env_signed.len() {
        return Some(p as f64);
    }
    let (y0, y1, y2) = (env_signed[p - 1] * sign, env_signed[p] * sign, env_signed[p + 1] * sign);
    let denom = y0 - 2.0 * y1 + y2;
    if denom.abs() < 1e-12 {
        return Some(p as f64);
    }
    let d = 0.5 * (y0 - y2) / denom;
    if !(-1.0..=1.0).contains(&d) {
        return Some(p as f64);
    }
    Some(p as f64 + d as f64)
}

/// Fraction of the click interval allowed for a device being *early*; the
/// rest is allowed for being late.
const EARLY_FRACTION: f64 = 0.2;
/// The strongest peak must be this many times the envelope's noise floor.
const MIN_SNR: f32 = 8.0;
/// Each counted click must be this many times the noise floor.
const CLICK_SNR: f32 = 5.0;
/// Guard against digital silence with numerical dust.
const MIN_ABS_PEAK: f32 = 1e-4;
/// Counted clicks must agree with the median to within this (seconds).
const AGREE_S: f64 = 0.005;

/// Robust noise level of an (absolute) envelope: its median. Clicks occupy a
/// few tens of ms out of every interval, so the median sits in the background.
fn noise_floor(env: &[f32]) -> f32 {
    let mut v: Vec<f32> = env.iter().step_by(4).copied().collect();
    if v.is_empty() {
        return 0.0;
    }
    let mid = v.len() / 2;
    v.select_nth_unstable_by(mid, f32::total_cmp);
    v[mid].max(1e-9)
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
        let (d, _) = detect_delay(&mic, rate, &click_template(rate), expected_first, n).unwrap();
        let expected_s = delay as f64 / rate as f64;
        assert!((d - expected_s).abs() < 1.0 / rate as f64, "got {d}, want {expected_s}");
    }

    /// A speaker across the room: clicks at 2 % of full level (far below the
    /// old absolute threshold of 0.3) and late by a Bluetooth-like 380 ms.
    #[test]
    fn detects_quiet_late_bluetooth_click() {
        let rate = 48_000u32;
        let n = 6;
        let train: Vec<f32> = click_train(rate, n).iter().map(|v| v * 0.02).collect();
        let delay = (0.380 * rate as f64) as usize;
        let lead = (0.25 * rate as f64) as usize;
        let mut mic = vec![0.0f32; train.len() + delay + lead + rate as usize];
        let mut seed = 11u64;
        for v in mic.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *v = ((seed >> 33) as f32 / (1u64 << 31) as f32 - 1.0) * 0.002;
        }
        for (i, &s) in train.iter().enumerate() {
            mic[lead + delay + i] += s;
        }
        let (d, _) = detect_delay(&mic, rate, &click_template(rate), lead as f64, n).unwrap();
        let want = delay as f64 / rate as f64;
        assert!((d - want).abs() < 2.0 / rate as f64, "got {d}, want {want}");
    }

    /// A speaker that drops out mid-train (buffer starving on a delay that
    /// was too small, a link blip): only some clicks reach the mic. The
    /// delay must still measure from the clicks that did arrive.
    #[test]
    fn detects_partially_heard_train() {
        let rate = 48_000u32;
        let n = 6;
        let train = click_train(rate, n);
        let lead = (0.25 * rate as f64) as usize;
        // Only clicks 1 and 2 (0-based) play; the rest is silence.
        let mut partial = vec![0.0f32; train.len() + lead];
        let hop = (CLICK_INTERVAL_S * rate as f64) as usize;
        partial[lead..lead + hop * 2].copy_from_slice(&train[..hop * 2]);
        let delay = (0.380 * rate as f64) as usize;
        let mut mic = vec![0.0f32; partial.len() + delay];
        let mut seed = 13u64;
        for v in mic.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *v = ((seed >> 33) as f32 / (1u64 << 31) as f32 - 1.0) * 0.002;
        }
        for (i, &s) in partial.iter().enumerate() {
            mic[delay + i] += s;
        }
        let (d, _) = detect_delay(&mic, rate, &click_template(rate), lead as f64, n).unwrap();
        let want = delay as f64 / rate as f64;
        assert!((d - want).abs() < 2.0 / rate as f64, "got {d}, want {want}");
    }

    /// Sub-sample precision: the analytic click waveform is placed at a
    /// fractional delay (no resampling), and the interpolated peak must
    /// recover it far below one sample (≈1 µs at 48 kHz).
    #[test]
    fn detects_fractional_delay_subsample() {
        let rate = 48_000u32;
        let n = 6;
        let delay_s = 417.4 / rate as f64; // 417.4 samples ≈ 8.7 ms
        let lead = (0.25 * rate as f64) as usize;
        let hop = (CLICK_INTERVAL_S * rate as f64) as usize;
        let w = 2.0 * std::f64::consts::PI * CLICK_FREQ_HZ;
        let click = |t: f64| -> f32 {
            if !(0.0..CLICK_LEN_S).contains(&t) {
                return 0.0;
            }
            (CLICK_AMP * (-t / CLICK_DECAY_S).exp() * (w * t).sin()) as f32
        };
        let mut mic = vec![0.0f32; lead + n * hop + rate as usize / 2];
        let mut seed = 5u64;
        for v in mic.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *v = ((seed >> 33) as f32 / (1u64 << 31) as f32 - 1.0) * 0.01;
        }
        let start = 0.25 + delay_s;
        for (i, v) in mic.iter_mut().enumerate() {
            let t = i as f64 / rate as f64 - start;
            for k in 0..n {
                *v += click(t - k as f64 * CLICK_INTERVAL_S);
            }
        }
        let (d, spread) = detect_delay(&mic, rate, &click_template(rate), lead as f64, n).unwrap();
        assert!((d - delay_s).abs() < 0.15 / rate as f64, "got {d}, want {delay_s}");
        assert!(spread < 1e-4, "identical clicks must agree tightly: {spread}");
    }

    #[test]
    fn noise_only_yields_none() {
        let rate = 48_000u32;
        let mut seed = 3u64;
        let mic: Vec<f32> = (0..rate as usize * 4)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                ((seed >> 33) as f32 / (1u64 << 31) as f32 - 1.0) * 0.05
            })
            .collect();
        assert!(detect_delay(&mic, rate, &click_template(rate), 0.25 * rate as f64, 4).is_none());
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
