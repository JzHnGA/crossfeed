//! `send --sync-test S`: measure real cross-device sync with a microphone.
//!
//! Every S seconds the sender runs a verification pass (the calibration
//! machinery with offsets left as they are): each device in turn plays a
//! short chirp train and the microphone measures how far from its schedule
//! it was heard. One pass = one *round*. Across devices, a round gives:
//!
//! * **spread** — latest minus earliest device in that round: the
//!   inter-device error as heard at the microphone. It includes the
//!   difference in acoustic path (≈ 2.9 ms per metre), so put the mic about
//!   equally far from every speaker, or read the drift instead.
//! * **drift** — each device's residual relative to its own first round:
//!   how much its timing moved during the run, independent of where the
//!   mic is. The worst drift between two devices is what a listener hears
//!   change over time.
//!
//! The music is muted for a few seconds per round, so this is a test mode,
//! not something to leave on.

use std::collections::BTreeMap;
use std::io::Write;

/// One device's residual (ms) in one round; `None` = not heard.
pub type Round = Vec<(String, Option<f64>)>;

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub rounds: usize,
    /// Rounds in which at least two devices were heard.
    pub compared: usize,
    pub spread_p50_ms: f64,
    pub spread_p95_ms: f64,
    pub spread_max_ms: f64,
    /// Per round, max − min of the devices' drift from their first round.
    pub drift_spread_p95_ms: f64,
    pub drift_spread_max_ms: f64,
    /// Per device: (rounds heard, rounds total, largest |drift| ms).
    pub devices: BTreeMap<String, (usize, usize, f64)>,
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let i = ((v.len() - 1) as f64 * p).round() as usize;
    v[i]
}

pub fn summarize(rounds: &[Round]) -> Summary {
    let mut first: BTreeMap<&str, f64> = BTreeMap::new();
    let mut s = Summary { rounds: rounds.len(), ..Default::default() };
    let (mut spreads, mut drift_spreads) = (Vec::new(), Vec::new());
    for round in rounds {
        let mut heard = Vec::new();
        let mut drifts = Vec::new();
        for (name, r) in round {
            let e = s.devices.entry(name.clone()).or_insert((0, 0, 0.0));
            e.1 += 1;
            let Some(r) = r.filter(|r| r.is_finite()) else { continue };
            e.0 += 1;
            let d = r - *first.entry(name.as_str()).or_insert(r);
            e.2 = e.2.max(d.abs());
            heard.push(r);
            drifts.push(d);
        }
        if heard.len() >= 2 {
            let spread = |v: &[f64]| v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min);
            spreads.push(spread(&heard));
            drift_spreads.push(spread(&drifts));
        }
    }
    s.compared = spreads.len();
    s.spread_p50_ms = percentile(&mut spreads, 0.5);
    s.spread_p95_ms = percentile(&mut spreads, 0.95);
    s.spread_max_ms = spreads.last().copied().unwrap_or(0.0);
    s.drift_spread_p95_ms = percentile(&mut drift_spreads, 0.95);
    s.drift_spread_max_ms = drift_spreads.last().copied().unwrap_or(0.0);
    s
}

impl std::fmt::Display for Summary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "sync test: {} rounds, {} with two or more devices heard", self.rounds, self.compared)?;
        writeln!(
            f,
            "  inter-device spread at the mic   p50 {:.2} ms   p95 {:.2} ms   max {:.2} ms",
            self.spread_p50_ms, self.spread_p95_ms, self.spread_max_ms
        )?;
        writeln!(f, "  change over the run (drift)      p95 {:.2} ms   max {:.2} ms", self.drift_spread_p95_ms, self.drift_spread_max_ms)?;
        for (name, (heard, total, drift)) in &self.devices {
            writeln!(f, "  {name:<32} heard {heard}/{total}   largest drift {drift:.2} ms")?;
        }
        Ok(())
    }
}

/// Appends rounds to a CSV file: `t_s,device,residual_ms` (empty = not heard).
pub struct Log(Option<std::fs::File>);

impl Log {
    pub fn open(path: Option<String>) -> Result<Self, crossfeed_audio::Error> {
        let Some(path) = path else { return Ok(Self(None)) };
        let mut f = std::fs::File::create(&path).map_err(|e| format!("--sync-log {path}: {e}"))?;
        let _ = writeln!(f, "t_s,device,residual_ms");
        Ok(Self(Some(f)))
    }

    pub fn write(&mut self, t: f64, round: &Round) {
        let Some(f) = self.0.as_mut() else { return };
        for (name, r) in round {
            let r = r.map(|r| format!("{r:.3}")).unwrap_or_default();
            let _ = writeln!(f, "{t:.1},\"{}\",{r}", name.replace('"', "'"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(v: &[(&str, Option<f64>)]) -> Round {
        v.iter().map(|(n, r)| (n.to_string(), *r)).collect()
    }

    #[test]
    fn spread_and_drift() {
        // A sits 3 ms later than B at the mic (path difference); B drifts
        // by +1 ms in round 2 and is not heard in round 3.
        let rounds = vec![
            round(&[("a", Some(3.0)), ("b", Some(0.0))]),
            round(&[("a", Some(3.0)), ("b", Some(1.0))]),
            round(&[("a", Some(3.2)), ("b", None)]),
        ];
        let s = summarize(&rounds);
        assert_eq!((s.rounds, s.compared), (3, 2));
        assert!((s.spread_max_ms - 3.0).abs() < 1e-9, "{s:?}");
        assert!((s.spread_p50_ms - 2.0).abs() < 1e-9 || (s.spread_p50_ms - 3.0).abs() < 1e-9, "{s:?}");
        // Drift is relative to each device's first round, so the fixed 3 ms
        // path difference drops out: only B's 1 ms move remains.
        assert!((s.drift_spread_max_ms - 1.0).abs() < 1e-9, "{s:?}");
        assert_eq!(s.devices["b"].0, 2);
        assert_eq!(s.devices["b"].1, 3);
        assert!((s.devices["a"].2 - 0.2).abs() < 1e-9);
    }

    #[test]
    fn nothing_heard() {
        let s = summarize(&[round(&[("a", None), ("b", Some(f64::NAN))])]);
        assert_eq!(s.compared, 0);
        assert_eq!(s.spread_max_ms, 0.0);
    }
}
