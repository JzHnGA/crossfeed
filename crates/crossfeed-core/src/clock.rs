//! Receiver ↔ sender clock synchronisation.
//!
//! The receiver periodically sends a request stamped `t1` (local clock). The
//! sender stamps receipt `t2` and reply `t3` (sender clock). The receiver
//! stamps arrival `t4`. For each exchange:
//!
//! ```text
//! offset θ = ((t2 - t1) + (t3 - t4)) / 2      (sender − local)
//! delay  δ = (t4 - t1) - (t3 - t2)            (round trip on the wire)
//! ```
//!
//! Queueing delay is one-sided (packets are never early), so instead of
//! averaging we track the *lower envelope* of each direction separately:
//!
//! ```text
//! forward  f = t2 - t1 = θ(t) + d₁      backward  b = t4 - t3 = d₂ - θ(t)
//! ```
//!
//! 1. Exchanges are grouped into 1 s buckets; each bucket keeps the minimum
//!    `f` and, independently, the minimum `b`. A fast forward trip and a fast
//!    return trip need not happen in the same exchange, which matters on
//!    Wi-Fi where both rarely line up.
//! 2. Over a 64 s window a line is fitted to each envelope, the congested
//!    half of the buckets (above the first fit) is discarded and the line
//!    refitted.
//! 3. `θ(t) = (F(t) − B(t)) / 2`, assuming the minimum one-way delays are
//!    equal (any true asymmetry is what the per-device manual trim and
//!    acoustic calibration absorb). The slope is the relative drift.

use std::collections::VecDeque;

use crate::fit::{fit, Line};

/// Largest plausible relative clock drift.
const MAX_DRIFT: f64 = 250e-6;
/// EMA coefficient for the drift estimate, tuned for ~40 exchanges/s.
/// The true drift is constant, so any fast change is measurement noise; a
/// ~1 s time constant suppresses the Wi-Fi-induced startup swing without
/// meaningfully delaying convergence.
const SLOPE_ALPHA: f64 = 0.025;

/// An offset sample further than this from the current fit is treated as a
/// clock step (one side suspended, the network path changed, ...) rather than
/// queueing noise. Single Wi-Fi bursts can reach a few hundred ms, so the
/// step must repeat [`STEP_RUN`] times in a row before the estimate is
/// thrown away.
const STEP_NS: f64 = 100_000_000.0;

/// Consecutive out-of-fit samples with a clean round trip that trigger a
/// full resync.
const STEP_RUN: u32 = 3;

/// A sample whose round trip is within this of the best seen is "clean":
/// queueing can move its offset by at most half of this.
const CLEAN_RTT_NS: i64 = 20_000_000;

/// Consecutive out-of-fit samples of any kind that trigger a resync anyway
/// (~2 s at 20 exchanges per second): a real step on a path that also got
/// slower, so no sample is clean any more.
const SPIKE_RUN: u32 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSample {
    /// Request sent, local clock.
    pub t1: i64,
    /// Request received, remote clock.
    pub t2: i64,
    /// Response sent, remote clock.
    pub t3: i64,
    /// Response received, local clock.
    pub t4: i64,
}

impl ClockSample {
    pub fn offset_ns(&self) -> f64 {
        ((self.t2 - self.t1) as f64 + (self.t3 - self.t4) as f64) / 2.0
    }

    pub fn delay_ns(&self) -> i64 {
        (self.t4 - self.t1) - (self.t3 - self.t2)
    }

    pub fn local_mid(&self) -> i64 {
        self.t1 + (self.t4 - self.t1) / 2
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClockStats {
    /// Current estimated offset, sender − local, in ns.
    pub offset_ns: f64,
    /// Estimated drift of the sender clock relative to the local clock.
    pub drift_ppm: f64,
    /// Smallest round trip in the window.
    pub rtt_min_ns: i64,
    /// RMS residual of the selected exchanges around the fit.
    pub jitter_ns: f64,
    /// Exchanges received since the last reset.
    pub samples: u64,
    /// Whether the estimate is good enough to schedule playback.
    pub ready: bool,
}

/// A snapshot of the clock estimate: a plain value that can be copied to the
/// audio thread (see [`crate::rt::ClockSlot`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClockMap {
    /// `offset(local) = sender − local`; `None` until the first fit.
    pub line: Option<Line>,
    pub ready: bool,
}

impl ClockMap {
    pub fn identity() -> Self {
        Self { line: Some(Line { x0: 0, y0: 0.0, slope: 0.0 }), ready: true }
    }

    #[inline]
    pub fn local_to_remote(&self, local: f64) -> Option<f64> {
        if !self.ready {
            return None;
        }
        self.line.map(|l| local + l.eval(local))
    }
}

#[derive(Clone, Copy, Debug)]
struct Bucket {
    id: i64,
    /// (t1, t2 - t1) with the smallest forward value.
    fwd: (i64, i64),
    /// (t4, t4 - t3) with the smallest backward value.
    bwd: (i64, i64),
    min_rtt: i64,
    count: u32,
}

impl Bucket {
    fn new(id: i64, s: &ClockSample) -> Self {
        Self { id, fwd: (s.t1, s.t2 - s.t1), bwd: (s.t4, s.t4 - s.t3), min_rtt: s.delay_ns(), count: 1 }
    }

    fn update(&mut self, s: &ClockSample) {
        self.count += 1;
        if s.t2 - s.t1 < self.fwd.1 {
            self.fwd = (s.t1, s.t2 - s.t1);
        }
        if s.t4 - s.t3 < self.bwd.1 {
            self.bwd = (s.t4, s.t4 - s.t3);
        }
        self.min_rtt = self.min_rtt.min(s.delay_ns());
    }
}

/// Fit the lower envelope: fit, keep the points at or below the median
/// residual (at least 3), refit.
fn envelope(points: &[(i64, f64)], min_span: i64) -> Option<(Line, f64)> {
    let first = fit(points, min_span, 0.0)?;
    let res: Vec<f64> = points.iter().map(|&(x, y)| y - first.eval_i(x)).collect();
    let mut sorted = res.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let keep = points.len().div_ceil(2).max(3).min(points.len());
    let threshold = sorted[keep - 1];
    let kept: Vec<(i64, f64)> =
        points.iter().zip(&res).filter(|(_, &r)| r <= threshold).map(|(&p, _)| p).collect();
    // If the kept subset is too short to estimate a slope on its own, keep
    // the slope from the full fit rather than falling back to zero drift
    // (which would make the intercept lag by drift × window / 2).
    let line = fit(&kept, min_span, first.slope)?;
    let rms = (kept.iter().map(|&(x, y)| (y - line.eval_i(x)).powi(2)).sum::<f64>() / kept.len() as f64).sqrt();
    Some((line, rms))
}

#[derive(Clone, Debug)]
pub struct ClockSync {
    bucket_ns: i64,
    buckets: VecDeque<Bucket>,
    max_buckets: usize,
    min_ready: u64,
    min_bucket_count: u32,
    min_span_ns: i64,
    line: Option<Line>,
    stats: ClockStats,
    identity: bool,
    /// Smoothed drift (fraction); the scheduler consumes this.
    slope: f64,
    /// Consecutive samples that disagreed with the fitted line by more than
    /// [`STEP_NS`]; at [`SPIKE_RUN`] the estimate is reset.
    step_run: u32,
    /// Of those, consecutive ones with a near-minimal round trip; at
    /// [`STEP_RUN`] the estimate is reset.
    clean_step_run: u32,
}

impl Default for ClockSync {
    fn default() -> Self {
        Self::new()
    }
}

impl ClockSync {
    /// Defaults tuned for ~20 exchanges per second.
    pub fn new() -> Self {
        Self {
            bucket_ns: 1_000_000_000,
            buckets: VecDeque::with_capacity(65),
            max_buckets: 64,
            min_ready: 16,
            min_bucket_count: 8,
            min_span_ns: 1_200_000_000,
            line: None,
            stats: ClockStats::default(),
            identity: false,
            slope: 0.0,
            step_run: 0,
            clean_step_run: 0,
        }
    }

    /// A clock that is the local clock (used by the sender's own playback).
    pub fn identity() -> Self {
        let mut c = Self::new();
        c.identity = true;
        c.line = Some(Line { x0: 0, y0: 0.0, slope: 0.0 });
        c.stats.ready = true;
        c
    }

    pub fn reset(&mut self) {
        if !self.identity {
            self.buckets.clear();
            self.line = None;
            self.stats = ClockStats::default();
            self.slope = 0.0;
            self.step_run = 0;
            self.clean_step_run = 0;
        }
    }

    pub fn add(&mut self, s: ClockSample) {
        if self.identity || s.t4 < s.t1 || s.t3 < s.t2 || s.delay_ns() < 0 {
            return;
        }
        // Detect a step: if either side suspended, every new sample is off
        // the fitted line by roughly the suspended duration. Old buckets
        // would otherwise poison the envelope for up to the full 64 s window
        // while the scheduler keeps playing to the stale estimate.
        //
        // A burst of queueing (Wi-Fi sharing the 2.4 GHz radio with
        // Bluetooth audio, power save) also throws the *offset* of a sample
        // off by up to half its round trip, for several exchanges in a row.
        // Resetting on that silences playback for seconds while the sync
        // reconverges. So only a deviating sample whose round trip is close
        // to the best seen counts as evidence of a step — its offset cannot
        // be more than a few ms off from queueing. Deviating samples with an
        // inflated round trip only reset after a much longer run (a real
        // step on a path that also got slower).
        if let Some(l) = self.line {
            if (s.offset_ns() - l.eval(s.local_mid() as f64)).abs() > STEP_NS {
                let clean = self.stats.rtt_min_ns > 0 && s.delay_ns() <= self.stats.rtt_min_ns + CLEAN_RTT_NS;
                self.step_run += 1;
                if clean {
                    self.clean_step_run += 1;
                }
                if self.clean_step_run >= STEP_RUN || self.step_run >= SPIKE_RUN {
                    self.reset();
                } else {
                    // Not a confirmed step yet; don't feed it into the
                    // buckets either, or a real step would pollute the
                    // envelope before the counter trips.
                    return;
                }
            } else {
                self.step_run = 0;
                self.clean_step_run = 0;
            }
        }
        self.stats.samples += 1;
        let id = s.local_mid().div_euclid(self.bucket_ns);
        match self.buckets.back_mut() {
            Some(b) if b.id == id => b.update(&s),
            Some(b) if id < b.id => return, // local clock went backwards
            _ => {
                self.buckets.push_back(Bucket::new(id, &s));
                while self.buckets.len() > self.max_buckets {
                    self.buckets.pop_front();
                }
            }
        }
        self.refit(s.local_mid());
    }

    fn refit(&mut self, latest: i64) {
        // A bucket's minimum is only meaningful once it holds enough
        // exchanges; a lone exchange can carry milliseconds of queueing.
        let full: Vec<&Bucket> = self.buckets.iter().filter(|b| b.count >= self.min_bucket_count).collect();
        if full.is_empty() {
            return;
        }
        let fwd: Vec<(i64, f64)> = full.iter().map(|b| (b.fwd.0, b.fwd.1 as f64)).collect();
        let bwd: Vec<(i64, f64)> = full.iter().map(|b| (b.bwd.0, b.bwd.1 as f64)).collect();
        let (Some((f, f_rms)), Some((b, b_rms))) = (envelope(&fwd, self.min_span_ns), envelope(&bwd, self.min_span_ns))
        else {
            return;
        };
        // θ(t) = (F(t) − B(t)) / 2 as one line anchored at the latest exchange.
        // Real crystal oscillators differ by well under ±250 ppm; a larger
        // slope is noise from a short or congested window (seen in the
        // first seconds over Wi-Fi), so cap it — and smooth it, because the
        // true drift is constant while the per-window estimate swings.
        let raw = ((f.slope - b.slope) / 2.0).clamp(-MAX_DRIFT, MAX_DRIFT);
        self.slope += (raw - self.slope) * SLOPE_ALPHA;
        let slope = self.slope;
        let y0 = (f.eval_i(latest) - b.eval_i(latest)) / 2.0;
        let l = Line { x0: latest, y0, slope };
        self.line = Some(l);
        self.stats.offset_ns = y0;
        self.stats.drift_ppm = slope * 1e6;
        self.stats.rtt_min_ns = self.buckets.iter().map(|b| b.min_rtt).min().unwrap_or(0);
        self.stats.jitter_ns = (f_rms.powi(2) + b_rms.powi(2)).sqrt() / 2.0;
        // Only schedule playback once drift can be estimated: starting on a
        // zero-drift guess means audibly converging for several seconds.
        let span = match (full.first(), full.last()) {
            (Some(a), Some(b)) => b.fwd.0.min(b.bwd.0) - a.fwd.0.max(a.bwd.0),
            _ => 0,
        };
        self.stats.ready = self.stats.samples >= self.min_ready && span >= self.min_span_ns;
    }

    pub fn is_ready(&self) -> bool {
        self.stats.ready
    }

    pub fn map(&self) -> ClockMap {
        ClockMap { line: self.line, ready: self.stats.ready }
    }

    pub fn stats(&self) -> ClockStats {
        self.stats
    }

    /// Convert a local timestamp to the sender's clock.
    #[inline]
    pub fn local_to_remote(&self, local: f64) -> Option<f64> {
        if !self.stats.ready {
            return None;
        }
        self.line.map(|l| local + l.eval(local))
    }

    /// Convert a sender timestamp to the local clock.
    pub fn remote_to_local(&self, remote: f64) -> Option<f64> {
        if !self.stats.ready {
            return None;
        }
        let l = self.line?;
        // remote = local + offset(local); offset changes by ppm, so a few
        // fixed-point iterations are exact to well under a nanosecond.
        let mut local = remote - l.eval(remote);
        for _ in 0..3 {
            local = remote - l.eval(local);
        }
        Some(local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// Remote clock = local * (1 + ppm) + offset; Wi-Fi-like exponential
    /// one-way jitter (mean 2 ms each way).
    #[test]
    fn converges_on_offset_and_drift_through_jitter() {
        let mut rng = Rng::new(7);
        let ppm = 47.0;
        let offset = 3_600_000_000_000.0;
        let remote = |l: f64| l * (1.0 + ppm * 1e-6) + offset;
        let mut c = ClockSync::new();
        let mut local = 10_000_000_000.0f64;
        for _ in 0..1200 {
            let d1 = 1_000_000.0 + rng.exp(2_000_000.0);
            let d2 = 1_000_000.0 + rng.exp(2_000_000.0);
            let t1 = local;
            let t2 = remote(t1 + d1);
            let t3 = t2 + 20_000.0;
            let t4 = t1 + d1 + 20_000.0 / (1.0 + ppm * 1e-6) + d2;
            c.add(ClockSample { t1: t1 as i64, t2: t2 as i64, t3: t3 as i64, t4: t4 as i64 });
            local += 50_000_000.0;
        }
        let s = c.stats();
        assert!(s.ready);
        assert!((s.drift_ppm - ppm).abs() < 1.0, "drift {}", s.drift_ppm);
        let err = c.local_to_remote(local).unwrap() - remote(local);
        assert!(err.abs() < 50_000.0, "offset error {err} ns");
        let back = c.remote_to_local(c.local_to_remote(local).unwrap()).unwrap();
        assert!((back - local).abs() < 1.0);
    }

    /// After a clock step (one side suspended), the stale estimate must be
    /// discarded within a few exchanges and the sync must converge again,
    /// instead of waiting for the whole 64 s window to age out.
    #[test]
    fn recovers_from_clock_step() {
        let mut rng = Rng::new(11);
        let ppm = 30.0;
        let offset = 500_000_000_000.0;
        let step = 5_000_000_000.0; // remote clock jumped +5 s (suspend)
        let mut c = ClockSync::new();
        let mut local = 10_000_000_000.0f64;
        let mut tick = |c: &mut ClockSync, local: f64, extra: f64| {
            let d1 = 1_000_000.0 + rng.exp(2_000_000.0);
            let d2 = 1_000_000.0 + rng.exp(2_000_000.0);
            let remote = |l: f64| l * (1.0 + ppm * 1e-6) + offset + extra;
            let t1 = local;
            let t2 = remote(t1 + d1);
            let t3 = t2 + 20_000.0;
            let t4 = t1 + d1 + 20_000.0 / (1.0 + ppm * 1e-6) + d2;
            c.add(ClockSample { t1: t1 as i64, t2: t2 as i64, t3: t3 as i64, t4: t4 as i64 });
        };
        for _ in 0..1200 {
            tick(&mut c, local, 0.0);
            local += 50_000_000.0;
        }
        assert!(c.is_ready());
        // The step happens; the next exchanges are all off the fit by ~5 s.
        for _ in 0..STEP_RUN {
            tick(&mut c, local, step);
            local += 50_000_000.0;
        }
        assert!(!c.is_ready(), "stale estimate survived a clock step");
        // A lone one-off spike must not reset a good estimate.
        let mut c2 = ClockSync::new();
        let mut local2 = 10_000_000_000.0f64;
        for _ in 0..1200 {
            tick(&mut c2, local2, 0.0);
            local2 += 50_000_000.0;
        }
        tick(&mut c2, local2, step);
        assert!(c2.is_ready(), "single spike wrongly reset the estimate");
        // Nor may a burst of queueing (Wi-Fi + Bluetooth on one radio): one
        // direction held up 300 ms for half a second puts every sample's
        // offset ~150 ms off the fit, but each also has a 300 ms round trip.
        for _ in 0..10 {
            let t1 = local2;
            let remote = |l: f64| l * (1.0 + ppm * 1e-6) + offset;
            let t2 = remote(t1 + 300_000_000.0);
            let t3 = t2 + 20_000.0;
            let t4 = t1 + 300_000_000.0 + 20_000.0 + 1_000_000.0;
            c2.add(ClockSample { t1: t1 as i64, t2: t2 as i64, t3: t3 as i64, t4: t4 as i64 });
            local2 += 50_000_000.0;
        }
        assert!(c2.is_ready(), "a queueing burst wrongly reset the estimate");
        // Reconverge after the step.
        for _ in 0..1200 {
            tick(&mut c, local, step);
            local += 50_000_000.0;
        }
        assert!(c.is_ready());
        let remote_now = |l: f64| l * (1.0 + ppm * 1e-6) + offset + step;
        let err = c.local_to_remote(local).unwrap() - remote_now(local);
        assert!(err.abs() < 50_000.0, "offset error after step {err} ns");
    }
}
