//! Receiver: turns timestamped packets into sample-accurate playback.
//!
//! Three clock estimators feed the scheduler:
//!
//! | estimator | maps | why |
//! |---|---|---|
//! | [`ClockSync`] | local ns → sender ns | devices' clocks differ and drift |
//! | stream fit | stream frame → sender ns | sender capture timestamps jitter |
//! | output fit | output frame → local ns | output callback timestamps jitter |
//!
//! On every output callback the scheduler asks: *which stream frame should be
//! leaving the speaker at this buffer's presentation time?* It compares the
//! answer with its read head and steers the read rate (feed-forward rate plus
//! a bounded proportional correction). Errors beyond
//! [`ReceiverConfig::resync_threshold_ns`] cause a hard re-seek instead.

use crate::clock::{ClockMap, ClockSample, ClockStats, ClockSync};
use crate::fit::WindowFit;
use crate::jitter::{Insert, JitterBuffer};
use crate::packet::AudioPacket;
use crate::resample::{SincInterpolator, HALF_TAPS};

#[derive(Clone, Debug, PartialEq)]
pub struct ReceiverConfig {
    pub stream_rate: u32,
    pub channels: usize,
    pub output_rate: u32,
    /// Sender-clock delay from capture to playback, shared by every device
    /// in a session. Must exceed network delay + jitter.
    pub target_delay_ns: i64,
    /// Manual per-device trim. Positive plays later.
    pub user_offset_ns: i64,
    /// Latency after the presentation timestamp reported by the audio API
    /// (e.g. Bluetooth codecs, external DSP). Added to presentation times.
    pub extra_output_latency_ns: i64,
    /// Time over which a sync error is corrected.
    pub correction_horizon_s: f64,
    /// Largest rate deviation used for correction (1000 ppm ≈ 1.7 cents).
    pub max_correction_ppm: f64,
    /// Errors larger than this re-seek instead of slewing.
    pub resync_threshold_ns: i64,
    /// A re-seek while playing crossfades from the old to the new position
    /// over this long, so the jump is inaudible.
    pub crossfade_ns: i64,
    /// Fade-in after a start or re-seek.
    pub fade_in_ns: i64,
}

impl ReceiverConfig {
    pub fn new(stream_rate: u32, channels: usize, output_rate: u32) -> Self {
        Self {
            stream_rate,
            channels,
            output_rate,
            target_delay_ns: 150_000_000,
            user_offset_ns: 0,
            extra_output_latency_ns: 0,
            correction_horizon_s: 1.0,
            max_correction_ppm: 1000.0,
            // Slewing at ≤1000 ppm fixes 2 ms in ~2 s; anything larger
            // (output underruns, device stalls) is re-seeked with a crossfade.
            resync_threshold_ns: 2_000_000,
            crossfade_ns: 8_000_000,
            fade_in_ns: 10_000_000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncState {
    /// Not enough clock exchanges yet.
    WaitingClock,
    /// No audio packets yet.
    WaitingStream,
    /// Target position is ahead of the data received (delay too small or the
    /// network stalled).
    Buffering,
    /// Playing, sync error inside tolerance.
    Locked,
    /// Playing on schedule, but frames are missing (loss or late packets).
    Underrun,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReceiverStats {
    pub state: SyncState,
    /// Read head minus target at the start of the last callback, in µs.
    /// Positive means this device is playing early.
    pub sync_error_us: f64,
    /// Rate correction applied in the last callback.
    pub correction_ppm: f64,
    /// Audio received ahead of the read head.
    pub buffer_ms: f64,
    pub packets: u64,
    pub late_packets: u64,
    pub dropped_packets: u64,
    pub missing_frames: u64,
    pub resyncs: u64,
    pub clock: ClockStats,
}

impl Default for ReceiverStats {
    fn default() -> Self {
        Self {
            state: SyncState::WaitingClock,
            sync_error_us: 0.0,
            correction_ppm: 0.0,
            buffer_ms: 0.0,
            packets: 0,
            late_packets: 0,
            dropped_packets: 0,
            missing_frames: 0,
            resyncs: 0,
            clock: ClockStats::default(),
        }
    }
}

/// Header of an audio packet without its samples (what crosses the ring
/// buffer to the audio thread alongside the raw samples).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketHeader {
    pub session: u32,
    pub first_sample: u64,
    pub pts_ns: i64,
    pub sample_rate: u32,
    pub channels: u8,
    pub frames: u16,
}

impl From<&AudioPacket> for PacketHeader {
    fn from(p: &AudioPacket) -> Self {
        Self {
            session: p.session,
            first_sample: p.first_sample,
            pts_ns: p.pts_ns,
            sample_rate: p.sample_rate,
            channels: p.channels,
            frames: p.frames() as u16,
        }
    }
}

/// Single-threaded receiver: clock filter + scheduler. Used by the simulator
/// and tests; real devices use [`crate::rt::split`], which runs the same
/// [`Scheduler`] on the audio thread.
pub struct Receiver {
    clock: ClockSync,
    sched: Scheduler,
}

impl Receiver {
    pub fn new(cfg: ReceiverConfig) -> Self {
        Self { clock: ClockSync::new(), sched: Scheduler::new(cfg) }
    }

    /// Receiver driven by the local clock, for the sender's own speakers.
    pub fn local(cfg: ReceiverConfig) -> Self {
        Self { clock: ClockSync::identity(), sched: Scheduler::new(cfg) }
    }

    pub fn config(&self) -> &ReceiverConfig {
        self.sched.config()
    }

    pub fn stats(&self) -> ReceiverStats {
        let mut s = self.sched.stats();
        s.clock = self.clock.stats();
        s
    }

    pub fn clock(&self) -> &ClockSync {
        &self.clock
    }

    pub fn set_user_offset_ns(&mut self, ns: i64) {
        self.sched.cfg.user_offset_ns = ns;
    }

    pub fn set_target_delay_ns(&mut self, ns: i64) {
        self.sched.cfg.target_delay_ns = ns;
    }

    pub fn on_clock_sample(&mut self, s: ClockSample) {
        self.clock.add(s);
    }

    pub fn on_audio(&mut self, p: &AudioPacket) {
        self.sched.on_audio(&PacketHeader::from(p), &p.samples);
    }

    pub fn render(&mut self, out: &mut [f32], presentation_ns: i64) {
        let map = self.clock.map();
        self.sched.render(out, presentation_ns, &map);
    }
}

/// The real-time half: jitter buffer, stream/output timing fits, resampler.
/// Never allocates after construction (except [`Scheduler::reset_output`]).
pub struct Scheduler {
    pub(crate) cfg: ReceiverConfig,
    stream: WindowFit,
    output: WindowFit,
    jb: JitterBuffer,
    interp: SincInterpolator,
    session: Option<u32>,
    pos: Option<f64>,
    frames_rendered: i64,
    fade: f32,
    /// Old read position and frames left while crossfading after a re-seek.
    xfade: Option<(f64, u32)>,
    xfade_scratch: Vec<f32>,
    stats: ReceiverStats,
    frame_scratch: Vec<f32>,
}

impl Scheduler {
    pub fn new(cfg: ReceiverConfig) -> Self {
        let ns_per_stream_frame = 1e9 / cfg.stream_rate as f64;
        let ns_per_out_frame = 1e9 / cfg.output_rate as f64;
        let step = cfg.stream_rate as f64 / cfg.output_rate as f64;
        Self {
            // ~5 s of 5 ms packets; slope only trusted after 1 s of data.
            stream: WindowFit::new(1024, cfg.stream_rate as i64, ns_per_stream_frame),
            // ~5 s of callbacks.
            output: WindowFit::new(512, cfg.output_rate as i64, ns_per_out_frame),
            // ~5.4 s at 48 kHz.
            jb: JitterBuffer::new(cfg.channels, (cfg.stream_rate as usize) * 5),
            interp: SincInterpolator::for_step(step),
            frame_scratch: vec![0.0; cfg.channels],
            xfade_scratch: vec![0.0; cfg.channels],
            xfade: None,
            cfg,
            session: None,
            pos: None,
            frames_rendered: 0,
            fade: 0.0,
            stats: ReceiverStats::default(),
        }
    }

    pub fn config(&self) -> &ReceiverConfig {
        &self.cfg
    }

    pub fn stats(&self) -> ReceiverStats {
        self.stats
    }

    pub fn set_user_offset_ns(&mut self, ns: i64) {
        self.cfg.user_offset_ns = ns;
    }

    pub fn set_target_delay_ns(&mut self, ns: i64) {
        self.cfg.target_delay_ns = ns;
    }

    pub fn set_extra_output_latency_ns(&mut self, ns: i64) {
        self.cfg.extra_output_latency_ns = ns;
    }

    /// Call when the output device or its rate changes.
    pub fn reset_output(&mut self, output_rate: u32) {
        self.xfade = None;
        self.cfg.output_rate = output_rate;
        self.output = WindowFit::new(512, output_rate as i64, 1e9 / output_rate as f64);
        self.interp = SincInterpolator::for_step(self.cfg.stream_rate as f64 / output_rate as f64);
        self.frames_rendered = 0;
        self.pos = None;
    }

    fn reset_stream(&mut self) {
        self.stream.clear();
        self.jb.clear();
        self.pos = None;
        self.xfade = None;
    }

    /// `samples` are interleaved, `p.frames * p.channels` long.
    pub fn on_audio(&mut self, p: &PacketHeader, samples: &[f32]) {
        if p.channels as usize != self.cfg.channels || p.sample_rate != self.cfg.stream_rate {
            self.stats.dropped_packets += 1;
            return;
        }
        if self.session != Some(p.session) {
            self.session = Some(p.session);
            self.reset_stream();
        }
        self.stats.packets += 1;

        // Timestamps are informative even when the audio arrives too late.
        if let Some(res) = self.stream.push(p.first_sample as i64, p.pts_ns as f64) {
            if res.abs() > 50_000_000.0 {
                // Sender clock or stream jumped: start over.
                self.reset_stream();
                self.stream.push(p.first_sample as i64, p.pts_ns as f64);
            }
        }

        let floor = self.pos.map(|pos| (pos.floor() as i64 - HALF_TAPS as i64).max(0) as u64);
        if let Some(floor) = floor {
            if p.first_sample + (p.frames as u64) <= floor {
                self.stats.late_packets += 1;
                return;
            }
        }
        if self.jb.insert(p.first_sample, samples, floor) == Insert::TooFarAhead {
            self.stats.dropped_packets += 1;
        }
    }

    /// Fill `out` (interleaved, `cfg.channels` wide). `presentation_ns` is
    /// the local-clock time at which `out[0]` will reach the DAC, as
    /// reported by the audio API.
    pub fn render(&mut self, out: &mut [f32], presentation_ns: i64, clock: &ClockMap) {
        out.fill(0.0);
        let ch = self.cfg.channels;
        let n = out.len() / ch;
        if n == 0 {
            return;
        }

        let reported = presentation_ns as f64 + self.cfg.extra_output_latency_ns as f64;
        if let Some(res) = self.output.push(self.frames_rendered, reported) {
            if res.abs() > 5_000_000.0 {
                // Device stall / timestamp discontinuity.
                self.output.clear();
                self.output.push(self.frames_rendered, reported);
            }
        }
        let out_line = self.output.line().expect("just pushed");
        let t0 = out_line.eval_i(self.frames_rendered);
        let t1 = out_line.eval_i(self.frames_rendered + n as i64);
        self.frames_rendered += n as i64;

        if !clock.ready {
            self.stats.state = SyncState::WaitingClock;
            return;
        }
        let Some(stream_line) = self.stream.line() else {
            self.stats.state = SyncState::WaitingStream;
            return;
        };

        let delay = (self.cfg.target_delay_ns + self.cfg.user_offset_ns) as f64;
        let target = |t_local: f64| -> f64 {
            let remote = clock.local_to_remote(t_local).unwrap();
            stream_line.inverse(remote - delay)
        };
        let s0 = target(t0);
        let s1 = target(t1);
        let ff_step = (s1 - s0) / n as f64;
        let end = self.jb.end().unwrap_or(0) as f64;
        let rate = self.cfg.stream_rate as f64;

        let resync_frames = self.cfg.resync_threshold_ns as f64 * rate / 1e9;
        let needs_seek = match self.pos {
            None => true,
            Some(p) => (p - s0).abs() > resync_frames,
        };
        if needs_seek {
            let start = self.jb.start().unwrap_or(0) as f64;
            // Waiting only helps while the schedule target is still within
            // reach of the stream: `end` is heading for the live edge, and
            // frames still in flight land at or before it. If the target is
            // already well past the newest frame we hold, the missing audio
            // can never arrive — with the read head frozen, everything
            // coming in is rejected as too far ahead and `end` stops
            // moving, so this branch would wait forever (seen on a real
            // Windows receiver after a ~300 ms Wi-Fi burst forced a ~5 s
            // clock re-fit: once the re-fit outlasted the 5 s jitter buffer
            // the session stalled permanently). Skip the unrecoverable hole
            // and re-seek at the live edge instead. A grace period keeps
            // small holes bufferable: within it, loss-tracker resends can
            // still land and extend `end` past the target.
            let grace = 0.5 * rate;
            let unrecoverable = self.pos.is_some() && s0 > end + grace;
            if !unrecoverable && (s1 + HALF_TAPS as f64 > end || s0 < start + HALF_TAPS as f64) {
                self.stats.state = SyncState::Buffering;
                self.stats.buffer_ms = (end - s0) / rate * 1e3;
                return;
            }
            match self.pos {
                // Already playing: crossfade from where we were.
                Some(old) if self.fade >= 1.0 => {
                    self.stats.resyncs += 1;
                    let frames = (self.cfg.crossfade_ns as f64 * self.cfg.output_rate as f64 / 1e9).max(1.0) as u32;
                    self.xfade = Some((old, frames));
                }
                Some(_) => self.stats.resyncs += 1,
                None => self.fade = 0.0,
            }
            self.pos = Some(s0);
        }
        let mut pos = self.pos.unwrap();

        let err = pos - s0;
        let max_delta = self.cfg.max_correction_ppm * 1e-6 * ff_step;
        let horizon = self.cfg.correction_horizon_s * self.cfg.output_rate as f64;
        let delta = (-err / horizon).clamp(-max_delta, max_delta);
        let step = ff_step + delta;

        let fade_inc = 1e9 / (self.cfg.fade_in_ns.max(1) as f32 * self.cfg.output_rate as f32);
        let mut missing = 0u64;
        let (jb, interp, scratch, xs) = (&self.jb, &self.interp, &mut self.frame_scratch, &mut self.xfade_scratch);
        let xf_total = (self.cfg.crossfade_ns as f64 * self.cfg.output_rate as f64 / 1e9).max(1.0) as f32;
        for frame in out.chunks_exact_mut(ch) {
            if !interp.interpolate(pos, scratch, |k| jb.frame(k)) {
                missing += 1;
            }
            if let Some((old, left)) = self.xfade.as_mut() {
                // Equal-power crossfade: old position out, new position in.
                interp.interpolate(*old, xs, |k| jb.frame(k));
                let x = 1.0 - *left as f32 / xf_total;
                let (g_new, g_old) = ((x * std::f32::consts::FRAC_PI_2).sin(), (x * std::f32::consts::FRAC_PI_2).cos());
                for (s, o) in scratch.iter_mut().zip(xs.iter()) {
                    *s = *s * g_new + o * g_old;
                }
                *old += step;
                *left -= 1;
                if *left == 0 {
                    self.xfade = None;
                }
            }
            if self.fade < 1.0 {
                self.fade = (self.fade + fade_inc).min(1.0);
                for (o, s) in frame.iter_mut().zip(scratch.iter()) {
                    *o = s * self.fade;
                }
            } else {
                frame.copy_from_slice(scratch);
            }
            pos += step;
        }
        self.pos = Some(pos);

        self.stats.sync_error_us = err / rate * 1e6;
        self.stats.correction_ppm = delta / ff_step * 1e6;
        self.stats.buffer_ms = (end - pos) / rate * 1e3;
        self.stats.missing_frames += missing;
        self.stats.state = if missing > 0 { SyncState::Underrun } else { SyncState::Locked };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const FRAMES: usize = 240; // 5 ms

    /// Drive a scheduler the way the net/audio split does: virtual time
    /// `ns` is both the local (presentation) clock and, through an identity
    /// clock map, the sender clock, so a packet captured at `ns` carries
    /// that pts and the first sample the sender has reached by then.
    struct Live {
        sched: Scheduler,
        ns: i64,
        next_sample: u64,
        no_clock: bool,
    }

    impl Live {
        fn new() -> Self {
            let mut cfg = ReceiverConfig::new(RATE, 2, RATE);
            cfg.target_delay_ns = 100_000_000;
            Self { sched: Scheduler::new(cfg), ns: 10_000_000_000, next_sample: 0, no_clock: false }
        }

        /// One 5 ms tick of a live sender: emit a packet captured now, then
        /// render the 5 ms that just passed.
        fn tick(&mut self) -> ReceiverStats {
            let p = PacketHeader {
                session: 1,
                first_sample: self.next_sample,
                pts_ns: self.ns,
                sample_rate: RATE,
                channels: 2,
                frames: FRAMES as u16,
            };
            self.sched.on_audio(&p, &[0.5; FRAMES * 2]);
            self.next_sample += FRAMES as u64;
            let map = if self.no_clock { ClockMap::default() } else { ClockMap::identity() };
            let mut out = [0.0f32; FRAMES * 2];
            self.sched.render(&mut out, self.ns, &map);
            self.ns += 5_000_000;
            self.sched.stats()
        }

        fn run(&mut self, ticks: usize) -> ReceiverStats {
            let mut s = self.sched.stats();
            for _ in 0..ticks {
                s = self.tick();
            }
            s
        }
    }

    /// Regression: a real Windows receiver stalled forever after a ~300 ms
    /// Wi-Fi burst forced a ~5 s clock re-fit. While the clock is not ready
    /// the read head is frozen, so packets arriving more than the jitter
    /// buffer's capacity ahead of it are rejected as TooFarAhead; once the
    /// clock refits, the schedule target is past the newest held frame and
    /// the buffering wait can never end. The scheduler must skip the hole.
    #[test]
    fn skips_unrecoverable_hole_after_long_clock_refit() {
        let mut live = Live::new();
        // Settle into lock.
        let s = live.run(400); // 2 s
        assert_eq!(s.state, SyncState::Locked, "settled: {s:?}");

        // The burst: clock unready for 6.5 s while the sender keeps
        // streaming (stream position advances well past the frozen read
        // head, more than the ~5.5 s jitter buffer, so late arrivals start
        // being dropped).
        live.no_clock = true;
        live.run(1300); // 6.5 s
        live.no_clock = false;
        let s = live.sched.stats();
        assert_eq!(s.state, SyncState::WaitingClock);
        assert!(s.dropped_packets > 0, "frozen head must reject packets: {s:?}");

        // Clock refit: the hole (~0.9 s) exceeds the grace period, so the
        // next tick must skip it rather than wedge in Buffering.
        let s = live.tick();
        assert_ne!(s.state, SyncState::Buffering, "must skip the hole: {s:?}");
        assert!(s.resyncs > 0, "skipping counts as a re-seek: {s:?}");

        // Playback resumes at the live edge within the target delay.
        let s = live.run(80); // 0.4 s
        assert_eq!(s.state, SyncState::Locked, "recovered: {s:?}");
        assert!(s.buffer_ms > 0.0, "buffer refilled: {s:?}");
        assert!(s.sync_error_us.abs() < 500.0, "back on schedule: {s:?}");
    }

    /// A hole inside the grace period is left to the normal buffering wait
    /// (resends can still fill it); it must not be skipped on the spot.
    #[test]
    fn small_hole_still_buffers() {
        let mut live = Live::new();
        live.run(400); // settle, 2 s

        // Clock unready just long enough to freeze `end` with the target
        // only ~0.24 s past it (5.7 s unready, ~5.46 s jitter capacity,
        // 0.1 s delay) — inside the 0.5 s grace.
        live.no_clock = true;
        live.run(1140); // 5.7 s
        live.no_clock = false;

        let s = live.tick();
        assert_eq!(s.state, SyncState::Buffering, "small hole keeps waiting: {s:?}");
        assert_eq!(s.resyncs, 0, "waiting is not a re-seek: {s:?}");

        // Nothing refills a hole the sender will not resend, so once the
        // hole grows past the grace the skip must still fire.
        let s = live.run(120); // 0.6 s
        assert!(s.resyncs > 0, "grace exceeded -> skip: {s:?}");
    }

    /// The unrecoverable-skip must not fire during ordinary startup, where
    /// the target sits past `end` simply because only a few packets have
    /// arrived — there waiting is correct and must stay silent.
    #[test]
    fn still_buffers_during_startup() {
        let mut live = Live::new();
        let s = live.run(3);
        assert_eq!(s.state, SyncState::Buffering, "startup waits: {s:?}");
        assert_eq!(s.resyncs, 0, "waiting is not a re-seek: {s:?}");
    }
}
