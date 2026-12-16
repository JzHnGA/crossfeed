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
/// Log-swept chirp, 3.5 → 8 kHz. Bluetooth codecs (SBC/AAC) smear a
/// single-frequency click's transient across MDCT frames and shift its
/// correlation peak by milliseconds; a chirp's matched-filter peak is sharp
/// and single-lobed, so smearing that is symmetric around the transient
/// does not move it.
const CHIRP_F0_HZ: f64 = 3500.0;
const CHIRP_F1_HZ: f64 = 8000.0;
const CHIRP_AMP: f64 = 0.5;
/// Template length (the cross-correlation needs the full click).
const CLICK_LEN_S: f64 = 0.03;
/// Raised-cosine edge ramps, so the chirp starts and ends without a click
/// of its own (and without spectral splatter the codec would smear).
const EDGE_S: f64 = 0.004;

/// The click waveform (mono), scaled to ±1: a logarithmic sweep from
/// [`CHIRP_F0_HZ`] to [`CHIRP_F1_HZ`] with cosine edge ramps.
pub fn click_template(rate: u32) -> Vec<f32> {
    let n = (CLICK_LEN_S * rate as f64) as usize;
    let dur = CLICK_LEN_S;
    let k = (CHIRP_F1_HZ / CHIRP_F0_HZ).ln() / dur;
    let edge = (EDGE_S * rate as f64) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let phase = 2.0 * std::f64::consts::PI * CHIRP_F0_HZ / k * ((k * t).exp() - 1.0);
            let ramp = if i < edge {
                0.5 - 0.5 * (std::f64::consts::PI * i as f64 / edge as f64).cos()
            } else if i + edge >= n {
                0.5 - 0.5 * (std::f64::consts::PI * (n - 1 - i) as f64 / edge as f64).cos()
            } else {
                1.0
            };
            (CHIRP_AMP * ramp * phase.sin()) as f32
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

/// Wake tone for wireless speakers: [`WAKE_TONE_HZ`] at this amplitude
/// (about -26 dBFS). Low and quiet, far below the chirp band, so it does
/// not disturb detection.
pub const WAKE_TONE_AMP: f64 = 0.05;
pub const WAKE_TONE_HZ: f64 = 220.0;
/// How long the wake tone plays before the first click.
pub const WAKE_LEAD_S: f64 = 1.2;

/// [`click_train`] for a wireless speaker: a quiet low tone fades in for
/// `lead_s`, keeps sounding under the whole train and fades out after it.
/// Many Bluetooth speakers mute their amplifier after a stretch of digital
/// silence (between calibration rounds everything but the measured device
/// is silent) and only unmute on sustained signal, so a lone 30 ms chirp is
/// swallowed. The tone wakes the speaker first and keeps it awake between
/// clicks. The first click starts `lead_s` into the result.
pub fn wake_click_train(rate: u32, n: usize, lead_s: f64) -> Vec<f32> {
    let lead = (lead_s * rate as f64) as usize;
    let clicks = click_train(rate, n);
    let tail = (0.2 * rate as f64) as usize;
    let len = lead + clicks.len() + tail;
    let fade_in = (0.3 * rate as f64) as usize;
    let fade_out = tail;
    let w = 2.0 * std::f64::consts::PI * WAKE_TONE_HZ / rate as f64;
    let mut out: Vec<f32> = (0..len)
        .map(|i| {
            let g = if i < fade_in {
                i as f64 / fade_in as f64
            } else if i + fade_out >= len {
                (len - 1 - i) as f64 / fade_out as f64
            } else {
                1.0
            };
            (WAKE_TONE_AMP * g * (w * i as f64).sin()) as f32
        })
        .collect();
    for (o, c) in out[lead..].iter_mut().zip(clicks) {
        *o += c;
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
    detect(mic, rate, template, expected_first, n_clicks).ok()
}

/// Why [`detect`] found no click train.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Miss {
    /// The recording is (near) digital silence: the microphone delivered
    /// nothing — on macOS and Windows that is what a denied microphone
    /// permission looks like.
    Silent,
    /// The microphone heard sound, but no train of clicks stood out of it.
    NotFound,
}

/// [`detect_delay`], saying why nothing was found.
///
/// The train is located from the recording itself (its strongest click and
/// every click-interval step from it, across the whole recording), and only
/// the *delay* is measured against `expected_first`. A recording whose time
/// anchor is off — the train landing earlier or later than the scheduled
/// window, e.g. a Bluetooth link far slower than it reports or a capture
/// timestamp that is wrong — is still heard instead of being reported as
/// silence.
pub fn detect(mic: &[f32], rate: u32, template: &[f32], expected_first: f64, n_clicks: usize) -> Result<(f64, f64), Miss> {
    let max_abs = mic.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    if max_abs < SILENT_ABS {
        return Err(Miss::Silent);
    }
    let env_signed: Vec<f32> = envelope(mic, template);
    let env: Vec<f32> = env_signed.iter().map(|v| v.abs()).collect();
    let hop = (CLICK_INTERVAL_S * rate as f64).round() as usize;
    if env.is_empty() || n_clicks == 0 || hop == 0 {
        return Err(Miss::NotFound);
    }
    let floor = noise_floor(&env);
    let (p_max, peak) = env.iter().enumerate().fold((0usize, f32::MIN), |(a, av), (i, &v)| if v > av { (i, v) } else { (a, av) });
    if peak < MIN_ABS_PEAK || peak < floor * MIN_SNR {
        return Err(Miss::NotFound);
    }
    // Phase in [-early, hop - early) around the expected comb.
    let early = hop as f64 * EARLY_FRACTION;
    let phase = (p_max as f64 - expected_first + early).rem_euclid(hop as f64) - early;
    let mut errors: Vec<f64> = Vec::new();
    // Every comb tooth through the strongest click, wherever it falls in
    // the recording: p_max - j·hop … p_max + j·hop.
    let first = p_max % hop;
    let mut c = first as f64;
    while c < env.len() as f64 {
        let lo = ((c - hop as f64 * 0.4).max(0.0)) as usize;
        let hi = ((c + hop as f64 * 0.4).min(env.len() as f64)) as usize;
        c += hop as f64;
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
        // recording would otherwise contribute a random noise position. The
        // global-peak fraction catches what the floor misses: correlated
        // noise regularly reaches several times the median within a window,
        // while every real click of a train lands within ~20 dB of the
        // strongest one.
        if best.0 >= floor * CLICK_SNR && best.0 >= MIN_ABS_PEAK && best.0 >= peak * MIN_PEAK_FRACTION {
            if let Some(pos) = refine_apex(&env_signed, best.1) {
                // Error against the nearest scheduled click: the tooth this
                // window belongs to sits at `pos` minus its offset from
                // the comb, plus the phase.
                let tooth = c - hop as f64;
                errors.push(pos - tooth + phase);
            }
        }
    }
    let need = (n_clicks / 3).max(2).min(n_clicks);
    if errors.len() < need {
        return Err(Miss::NotFound);
    }
    errors.sort_by(f64::total_cmp);
    let median = errors[errors.len() / 2];
    // Real clicks agree to well under a millisecond; noise peaks scatter.
    let tol = AGREE_S * rate as f64;
    let agreeing: Vec<f64> = errors.iter().copied().filter(|e| (*e - median).abs() <= tol).collect();
    if agreeing.len() < need {
        return Err(Miss::NotFound);
    }
    let spread = agreeing.last().unwrap() - agreeing.first().unwrap();
    Ok((median / rate as f64, spread / rate as f64))
}

/// Sub-sample apex of a chirp's correlation peak at integer position `p` in
/// the signed envelope. The chirp's matched-filter peak is sharp and
/// single-lobed — no side lobes to avoid — so the peak found by the per-click
/// search IS the apex; parabolic interpolation through the three samples
/// around it refines it to ~0.01 sample ≈ 0.2 µs. The sign of the peak
/// handles an inverted speaker.
fn refine_apex(env_signed: &[f32], p: usize) -> Option<f64> {
    if p == 0 || p + 1 >= env_signed.len() {
        return Some(p as f64);
    }
    let sign = env_signed[p].signum();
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
/// Each counted click must reach this fraction of the train's strongest
/// click: a train's clicks arrive at comparable levels, noise does not.
const MIN_PEAK_FRACTION: f32 = 0.1;
/// Guard against digital silence with numerical dust.
const MIN_ABS_PEAK: f32 = 1e-4;
/// A recording whose loudest sample stays below this (≈ −100 dBFS) is
/// silence: no real microphone is that quiet, even in a silent room.
const SILENT_ABS: f32 = 1e-5;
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
    /// The wake tone under a wireless train must not move or hide the clicks.
    #[test]
    fn detects_clicks_over_wake_tone() {
        let rate = 48_000u32;
        let n = 8;
        let train = wake_click_train(rate, n, WAKE_LEAD_S);
        let lead = (WAKE_LEAD_S * rate as f64) as usize;
        // Quiet and late, as a Bluetooth speaker across the room.
        let delay = (0.250 * rate as f64) as usize;
        let start = (0.3 * rate as f64) as usize;
        let mut mic = vec![0.0f32; start + delay + train.len() + rate as usize];
        let mut seed = 5u64;
        for v in mic.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *v = ((seed >> 33) as f32 / (1u64 << 31) as f32 - 1.0) * 0.002;
        }
        for (i, &s) in train.iter().enumerate() {
            mic[start + delay + i] += s * 0.05;
        }
        let (d, _) = detect_delay(&mic, rate, &click_template(rate), (start + lead) as f64, n).unwrap();
        let want = delay as f64 / rate as f64;
        assert!((d - want).abs() < 2.0 / rate as f64, "got {d}, want {want}");
        // The tone is there from the start and under the clicks.
        assert!(train[lead / 2].abs() <= WAKE_TONE_AMP as f32 + 1e-6);
        assert!(train[..lead / 2].iter().any(|v| v.abs() > 0.02));
    }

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

    /// Analytic chirp identical to [`click_template`], evaluated at
    /// fractional time (for sub-sample test signals).
    fn chirp_at(t: f64) -> f32 {
        if !(0.0..CLICK_LEN_S).contains(&t) {
            return 0.0;
        }
        let k = (CHIRP_F1_HZ / CHIRP_F0_HZ).ln() / CLICK_LEN_S;
        let phase = 2.0 * std::f64::consts::PI * CHIRP_F0_HZ / k * ((k * t).exp() - 1.0);
        let ramp = if t < EDGE_S {
            0.5 - 0.5 * (std::f64::consts::PI * t / EDGE_S).cos()
        } else if t > CLICK_LEN_S - EDGE_S {
            0.5 - 0.5 * (std::f64::consts::PI * (CLICK_LEN_S - t) / EDGE_S).cos()
        } else {
            1.0
        };
        (CHIRP_AMP * ramp * phase.sin()) as f32
    }

    /// Sub-sample precision: the analytic chirp is placed at a fractional
    /// delay (no resampling), and the interpolated peak must recover it far
    /// below one sample (≈1 µs at 48 kHz).
    #[test]
    fn detects_fractional_delay_subsample() {
        let rate = 48_000u32;
        let n = 6;
        let delay_s = 417.4 / rate as f64; // 417.4 samples ≈ 8.7 ms
        let lead = (0.25 * rate as f64) as usize;
        let hop = (CLICK_INTERVAL_S * rate as f64) as usize;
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
                *v += chirp_at(t - k as f64 * CLICK_INTERVAL_S);
            }
        }
        let (d, spread) = detect_delay(&mic, rate, &click_template(rate), lead as f64, n).unwrap();
        assert!((d - delay_s).abs() < 0.15 / rate as f64, "got {d}, want {delay_s}");
        assert!(spread < 1e-4, "identical clicks must agree tightly: {spread}");
    }

    /// Bluetooth codecs smear a transient across MDCT frames: modelled here
    /// as a symmetric spread (pre-echo ≈ post-echo) plus noise and 2 % gain.
    /// The chirp's matched-filter peak must stay within a few samples —
    /// the decaying sine this replaces drifted by whole milliseconds.
    #[test]
    fn survives_codec_smearing() {
        let rate = 48_000u32;
        let n = 6;
        let train = click_train(rate, n);
        let delay = (0.380 * rate as f64) as usize;
        let lead = (0.25 * rate as f64) as usize;
        // Symmetric smear kernel, ~0.7 ms wide (SBC/AAC-like pre/post echo).
        let h = [0.05f32, 0.1, 0.2, 0.35, 0.5, 0.35, 0.2, 0.1, 0.05];
        let mut mic = vec![0.0f32; train.len() + delay + lead + rate as usize];
        let mut seed = 17u64;
        for v in mic.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *v = ((seed >> 33) as f32 / (1u64 << 31) as f32 - 1.0) * 0.002;
        }
        for (i, &s) in train.iter().enumerate() {
            for (k, &g) in h.iter().enumerate() {
                mic[lead + delay + i + k] += s * g * 0.02;
            }
        }
        let (d, spread) = detect_delay(&mic, rate, &click_template(rate), lead as f64, n).unwrap();
        // The kernel's centroid is h.len()/2 samples past the click start.
        let want = (delay + h.len() / 2) as f64 / rate as f64;
        assert!((d - want).abs() < 4.0 / rate as f64, "got {d}, want {want}");
        assert!(spread < 2.0 / rate as f64, "smeared clicks must still agree: {spread}");
    }

    /// The recording's time anchor is wrong by seconds (a bogus capture
    /// timestamp, a link far slower than it reports): the expected window
    /// lies outside the recording. The train is plainly audible, so it must
    /// still be heard rather than reported as "not heard".
    #[test]
    fn hears_train_when_anchor_is_far_off() {
        let rate = 48_000u32;
        let n = 6;
        let train: Vec<f32> = click_train(rate, n).iter().map(|v| v * 0.05).collect();
        let lead = (0.25 * rate as f64) as usize;
        let mut mic = vec![0.0f32; train.len() + lead + rate as usize];
        let mut seed = 19u64;
        for v in mic.iter_mut() {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            *v = ((seed >> 33) as f32 / (1u64 << 31) as f32 - 1.0) * 0.002;
        }
        for (i, &s) in train.iter().enumerate() {
            mic[lead + i] += s;
        }
        for off_s in [-3.0, 7.5] {
            let expected = lead as f64 + off_s * rate as f64;
            let r = detect(&mic, rate, &click_template(rate), expected, n);
            assert!(r.is_ok(), "anchor {off_s:+} s: {r:?}");
            // The delay is still the phase against the expected comb.
            let (d, spread) = r.unwrap();
            assert!((-0.17..0.65).contains(&d), "{d}");
            assert!(spread < 2.0 / rate as f64, "{spread}");
        }
    }

    /// A denied microphone permission delivers digital silence: say so.
    #[test]
    fn silence_is_reported_as_silent() {
        let rate = 48_000u32;
        let mic = vec![0.0f32; rate as usize * 3];
        assert_eq!(detect(&mic, rate, &click_template(rate), 0.25 * rate as f64, 6), Err(Miss::Silent));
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
