//! Watermark M3: a resident detector that listens for every device's
//! inaudible watermark through the microphone and closes the sync loop with
//! it, instead of the clicks the servo plays.
//!
//! Every few seconds the microphone records a short window. Each device's
//! code is looked for around the delay its current schedule predicts; the
//! distance from that prediction is the device's residual, with the same
//! meaning as the click servo's (+ = heard late). Three readings in a row
//! that agree become one step of the servo rules ([`servo_step`]): bounded
//! nudges, and a confirmed wireless latency jump taken in one go.
//!
//! While the watermark is on the click servo stands down, so the two never
//! fight over the same offset.

use super::*;
use crossfeed_core::watermark::Peak;
use super::servo::servo_step;

/// Microphone window per reading. The code is 8.5 s long; 3 s of it
/// (11 520 chips) gives about 40 dB of processing gain.
const LISTEN: Duration = Duration::from_secs(3);
/// Search half-window around the predicted delay. Wired links do not move
/// much; a Bluetooth/AirPlay re-buffer can move hundreds of ms.
const WINDOW_MS_WIRED: f64 = 40.0;
const WINDOW_MS_WIRELESS: f64 = 250.0;
/// A peak this far over the window's median counts as heard.
const SNR_MIN: f32 = 6.0;
/// Readings that must agree before the offset moves, and by how much.
const AGREE_N: usize = 3;
const AGREE_MS_WIRED: f64 = 2.0;
const AGREE_MS_WIRELESS: f64 = 4.0;
/// After a correction, receivers re-seek and their reports catch up: ignore
/// readings for this long, they would measure against a stale schedule.
const SETTLE: Duration = Duration::from_secs(4);
/// Above this residual (ms) a reading is a latency jump, not drift.
const BIG_MS: f64 = 50.0;

/// What one device's watermark tracking knows.
#[derive(Clone, Default)]
pub(super) struct Track {
    name: String,
    /// Agreeing-reading candidates (ms), oldest first.
    recent: VecDeque<f64>,
    residual_ms: Option<f64>,
    snr: f32,
    heard: Option<Instant>,
    /// Accumulated correction (ms), bounded like the click servo's trim.
    trim_ms: f64,
    last_fix: Option<(f64, Instant)>,
    settle_until: Option<Instant>,
}

impl Track {
    fn new(name: &str) -> Self {
        Self { name: name.to_string(), ..Default::default() }
    }

    /// Record a reading for the status line without correcting anything
    /// (the group has not been calibrated this session).
    pub(super) fn note(&mut self, reading: Option<(f64, f32)>, now: Instant) -> Option<f64> {
        self.recent.clear();
        if let Some((r, snr)) = reading {
            self.heard = Some(now);
            self.snr = snr;
            self.residual_ms = Some(r);
        }
        None
    }

    /// Feed one reading (residual ms and SNR, or `None` = not heard).
    /// Returns the offset change to apply now, if any.
    pub(super) fn observe(&mut self, reading: Option<(f64, f32)>, wireless: bool, now: Instant) -> Option<f64> {
        let Some((r, snr)) = reading else {
            // A miss breaks the run: the next three must agree afresh.
            self.recent.clear();
            return None;
        };
        self.heard = Some(now);
        self.snr = snr;
        if self.settle_until.is_some_and(|t| now < t) {
            return None;
        }
        self.residual_ms = Some(r);
        self.recent.push_back(r);
        while self.recent.len() > AGREE_N {
            self.recent.pop_front();
        }
        if self.recent.len() < AGREE_N {
            return None;
        }
        let (lo, hi) = self.recent.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));
        if hi - lo > if wireless { AGREE_MS_WIRELESS } else { AGREE_MS_WIRED } {
            return None; // still noisy: keep sliding
        }
        let mut v: Vec<f64> = self.recent.drain(..).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        let m = v[v.len() / 2];
        // Three agreeing readings ARE the confirmation a big residual needs.
        let step = servo_step(m, self.trim_ms, wireless, (m.abs() > BIG_MS).then_some(m));
        self.trim_ms = step.trim_ms;
        let d = step.delta_ms?;
        self.last_fix = Some((d, now));
        self.settle_until = Some(now + SETTLE);
        Some(d)
    }
}

/// One device to look for in a recording.
pub(super) struct Probe {
    pub shift: usize,
    /// This device's schedule beyond the shared delay: manual trim plus
    /// adaptive network headroom (ns).
    pub extra_ns: i64,
    pub window_ms: f64,
}

/// Find each probe's watermark in `mic` and return its residual (ms, + =
/// late) and SNR. `anchor` is (stream position, its capture time ns): a
/// device plays stream position p at `capture(p) + target + extra`.
/// `mic_start_ns` is the capture time of `mic[0]` on the same clock. The
/// microphone may run at another rate than the stream: positions are
/// mapped through time, which is what the speakers reproduce.
pub(super) fn measure(
    stream_rate: u32,
    anchor: (u64, i64),
    target_ns: i64,
    mic: &[f32],
    mic_rate: u32,
    mic_start_ns: i64,
    probes: &[Probe],
) -> Vec<Option<(f64, f32)>> {
    let wm = Watermark::new(mic_rate);
    let mr = mic_rate as f64;
    // Stream position (in mic samples) a zero-extra device plays at mic[0].
    let pos_stream = anchor.0 as f64 + (mic_start_ns - target_ns - anchor.1) as f64 * stream_rate as f64 / 1e9;
    let s_f = pos_stream * mr / stream_rate as f64;
    let start = s_f.floor() as i64;
    let bb = wm.baseband(mic, start);
    probes
        .iter()
        .map(|p| {
            // The detector reports D with mic[k] carrying position start+k−D.
            let expected = (start as f64 - s_f) + p.extra_ns as f64 * mr / 1e9;
            let w = p.window_ms * mr / 1e3;
            let Peak { delay, snr, .. } = wm.detect(&bb, start, p.shift, expected - w, expected + w)?;
            (snr >= SNR_MIN).then_some(((delay - expected) / mr * 1e3, snr))
        })
        .collect()
}

/// Shared between the tracker thread and the status calls.
#[derive(Default)]
pub struct TrackShared {
    state: Mutex<TrackState>,
}

#[derive(Default)]
struct TrackState {
    tracks: Vec<Track>,
    listening: bool,
    last_round: Option<Instant>,
    error: Option<String>,
}

pub struct WatermarkDeviceStatus {
    pub name: String,
    /// Heard in the last few readings.
    pub heard: bool,
    pub residual_ms: Option<f64>,
    pub snr: f64,
    pub heard_ago_s: Option<f64>,
    /// Accumulated watermark correction (ms).
    pub trim_ms: f64,
    /// Last offset change the watermark made (ms) and how long ago (s).
    pub last_fix_ms: Option<f64>,
    pub last_fix_ago_s: Option<f64>,
}

pub struct WatermarkStatus {
    pub enabled: bool,
    /// Current watermark level; `None` while it is gated off (silence or
    /// no high-frequency content to hide in).
    pub level_dbfs: Option<f64>,
    /// The microphone is listening for the watermark.
    pub listening: bool,
    pub last_round_ago_s: Option<f64>,
    pub devices: Vec<WatermarkDeviceStatus>,
    pub error: Option<String>,
}

/// Change one device's offset by `delta_ms` (peer via SetOffset, or this
/// machine's own speakers).
pub(super) fn apply_offset_delta(shared: &Shared, socket: &UdpSocket, addr: Option<SocketAddr>, cur_ms: f64, delta_ms: f64) {
    let new_ns = ((cur_ms + delta_ms) * 1e6).round() as i64;
    match addr {
        None => {
            shared.local_offset_ns.store(new_ns, Ordering::Relaxed);
            if let Some(n) = &shared.local_net {
                n.lock().unwrap().set_user_offset_ns(new_ns);
            }
        }
        Some(addr) => {
            let (mut out, mut sealed) = (Vec::new(), Vec::new());
            Message::SetOffset { session: shared.session, offset_ns: new_ns }.encode(&mut out);
            let peers = shared.peers.lock().unwrap();
            if let Some(peer) = peers.get(&addr) {
                peer.sealer.seal(&out, &mut sealed);
                let _ = socket.send_to(&sealed, addr);
            }
        }
    }
}

/// Current watermark amplitude, as written by the audio thread.
pub(super) fn level(shared: &Shared) -> f32 {
    f32::from_bits(shared.wm_level.load(Ordering::Relaxed))
}

struct Target {
    addr: Option<SocketAddr>,
    name: String,
    shift: usize,
    offset_ms: f64,
    adaptive_ms: f64,
    wireless: bool,
}

fn targets(shared: &Shared, local_name: &str, has_local: bool) -> Vec<Target> {
    let mut v = Vec::new();
    if has_local {
        v.push(Target {
            addr: None,
            name: local_name.to_string(),
            shift: wm_shift(0),
            offset_ms: shared.local_offset_ns.load(Ordering::Relaxed) as f64 / 1e6,
            adaptive_ms: shared.local_net.as_ref().map(|n| n.lock().unwrap().stats().adaptive_delay_ms).unwrap_or(0.0),
            wireless: Transport::from_u8(shared.local_transport.load(Ordering::Relaxed)).is_wireless(),
        });
    }
    for (a, p) in shared.peers.lock().unwrap().iter().filter(|(_, p)| p.subscribed) {
        let r = p.report.as_ref();
        v.push(Target {
            addr: Some(*a),
            name: p.name.clone(),
            shift: wm_shift(p.wm_slot),
            offset_ms: r.map(|r| r.user_offset_ms as f64).unwrap_or(0.0),
            adaptive_ms: r.map(|r| r.adaptive_delay_ms as f64).unwrap_or(0.0),
            wireless: r.map(|r| Transport::from_u8(r.transport).is_wireless()).unwrap_or(false),
        });
    }
    v
}

/// The resident detector. Idles while the watermark is off, during a
/// manual calibration, and while the watermark is gated off by silence.
pub(super) fn track_loop(shared: Arc<Shared>, socket: UdpSocket, local_name: String, has_local: bool) {
    let set = |f: &dyn Fn(&mut TrackState)| f(&mut shared.wm_track.state.lock().unwrap());
    while !shared.stop.load(Ordering::Relaxed) {
        let on = shared.watermark.load(Ordering::Relaxed);
        let calibrating = || shared.measure_lock.try_lock().is_err() || shared.calibration_source.lock().unwrap().is_some();
        if !on || calibrating() || level(&shared) < 1e-4 {
            set(&|s| s.listening = false);
            if !on {
                set(&|s| *s = TrackState::default());
            }
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        set(&|s| s.listening = true);
        let mic = match crossfeed_audio::mic::capture_from(None, LISTEN) {
            Ok(m) => m,
            Err(e) => {
                set(&|s| s.error = Some(format!("microphone: {e}")));
                std::thread::sleep(Duration::from_secs(10));
                continue;
            }
        };
        // A calibration (or servo round) started while we listened: what we
        // heard is its clicks and mutes, not the watermark. Drop it.
        if calibrating() {
            continue;
        }
        let Some(anchor) = *shared.wm_anchor.lock().unwrap() else { continue };
        let devices = targets(&shared, &local_name, has_local);
        if devices.is_empty() {
            continue;
        }
        let probes: Vec<Probe> = devices
            .iter()
            .map(|d| Probe {
                shift: d.shift,
                extra_ns: ((d.offset_ms + d.adaptive_ms) * 1e6).round() as i64,
                window_ms: if d.wireless { WINDOW_MS_WIRELESS } else { WINDOW_MS_WIRED },
            })
            .collect();
        let target_ns = shared.target_delay_ns.load(Ordering::Relaxed);
        let readings = measure(shared.rate, anchor, target_ns, &mic.samples, mic.sample_rate, mic.start_ns, &probes);
        // Residuals count from what calibration aligned the group to (every
        // device heard that far behind its schedule), not from 0.
        let calibrated = acoustic_target_ms(&shared);
        let readings = readings.into_iter().map(|r| r.map(|(ms, snr)| (ms - calibrated.unwrap_or(0.0), snr)));
        let now = Instant::now();
        let mut st = shared.wm_track.state.lock().unwrap();
        let old = std::mem::take(&mut st.tracks);
        for (d, reading) in devices.iter().zip(readings) {
            let mut t = old.iter().find(|t| t.name == d.name).cloned().unwrap_or_else(|| Track::new(&d.name));
            let fix = if calibrated.is_some() { t.observe(reading, d.wireless, now) } else { t.note(reading, now) };
            if let Some(delta) = fix {
                let r = t.residual_ms.unwrap_or(0.0);
                eprintln!("watermark: {} heard {r:+.1} ms off, offset {delta:+.2} ms", d.name);
                apply_offset_delta(&shared, &socket, d.addr, d.offset_ms, delta);
            }
            st.tracks.push(t);
        }
        st.last_round = Some(now);
        st.error = None;
    }
}

impl SenderHandle {
    /// What the watermark is doing: its level, and per device whether the
    /// microphone hears it and what it last corrected.
    pub fn watermark_status(&self) -> WatermarkStatus {
        let shared = &self.shared;
        let amp = level(shared);
        let s = shared.wm_track.state.lock().unwrap();
        let fresh = LISTEN * (AGREE_N as u32 + 1) + Duration::from_secs(2);
        WatermarkStatus {
            enabled: self.watermark_enabled(),
            level_dbfs: (amp >= 1e-4).then(|| 20.0 * (amp as f64).log10()),
            listening: s.listening,
            last_round_ago_s: s.last_round.map(|t| t.elapsed().as_secs_f64()),
            devices: s
                .tracks
                .iter()
                .map(|t| WatermarkDeviceStatus {
                    name: t.name.clone(),
                    heard: t.heard.is_some_and(|h| h.elapsed() < fresh),
                    residual_ms: t.residual_ms,
                    snr: t.snr as f64,
                    heard_ago_s: t.heard.map(|h| h.elapsed().as_secs_f64()),
                    trim_ms: t.trim_ms,
                    last_fix_ms: t.last_fix.map(|f| f.0),
                    last_fix_ago_s: t.last_fix.map(|f| f.1.elapsed().as_secs_f64()),
                })
                .collect(),
            error: s.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossfeed_core::rng::Rng;

    /// A recording of devices playing the watermarked stream: each device
    /// (shift, extra ns, true residual ms, amplitude) plays stream position
    /// p at capture(p) + target + extra + residual.
    fn record(stream_rate: u32, anchor: (u64, i64), target_ns: i64, mic_rate: u32, mic_start_ns: i64, len: usize, devices: &[(usize, i64, f64, f32)]) -> Vec<f32> {
        let wm = Watermark::new(stream_rate);
        let mut rng = Rng::new(11);
        (0..len)
            .map(|k| {
                let t_ns = mic_start_ns as f64 + k as f64 * 1e9 / mic_rate as f64;
                let w: f32 = devices
                    .iter()
                    .map(|&(shift, extra, resid_ms, amp)| {
                        let play_ns = t_ns - (target_ns + extra) as f64 - resid_ms * 1e6;
                        let pos = anchor.0 as f64 + (play_ns - anchor.1 as f64) * stream_rate as f64 / 1e9;
                        amp * wm.sample_at(pos, shift)
                    })
                    .sum();
                w + rng.normal(0.05) as f32
            })
            .collect()
    }

    fn finds_residuals(mic_rate: u32) {
        let stream_rate = 48_000;
        let anchor = (12_345_678u64, 900_000_000_000i64);
        let target = 200_000_000;
        let mic_start = anchor.1 + 3_000_000_000;
        // Local speakers on time, a wired peer 3.2 ms late with a 15 ms
        // trim, a Bluetooth speaker 120 ms late (a codec switch).
        let devices = [(wm_shift(0), 0, 0.0, 0.02), (wm_shift(1), 15_000_000, 3.2, 0.015), (wm_shift(2), 40_000_000, 120.0, 0.02)];
        let mic = record(stream_rate, anchor, target, mic_rate, mic_start, (mic_rate as f64 * 1.5) as usize, &devices);
        let probes: Vec<Probe> = devices
            .iter()
            .enumerate()
            .map(|(i, &(shift, extra, _, _))| Probe { shift, extra_ns: extra, window_ms: if i == 2 { 200.0 } else { 20.0 } })
            .collect();
        let got = measure(stream_rate, anchor, target, &mic, mic_rate, mic_start, &probes);
        for ((_, _, want, _), g) in devices.iter().zip(&got) {
            let (r, snr) = g.expect("heard");
            assert!((r - want).abs() < 0.15, "{mic_rate} Hz: residual {r:.3} ms, want {want}");
            assert!(snr >= SNR_MIN, "{snr}");
        }
        // A device that is not playing is not heard.
        let ghost = measure(stream_rate, anchor, target, &mic, mic_rate, mic_start, &[Probe { shift: wm_shift(5), extra_ns: 0, window_ms: 20.0 }]);
        assert_eq!(ghost, vec![None]);
    }

    #[test]
    fn finds_residuals_mic_at_stream_rate() {
        finds_residuals(48_000);
    }

    #[test]
    fn finds_residuals_mic_at_44k1() {
        finds_residuals(44_100);
    }

    #[test]
    fn three_agreeing_readings_make_one_step() {
        let t0 = Instant::now();
        let s = Duration::from_secs(3);
        let mut t = Track::new("Kitchen");
        // Wired, 1.6 ms late: nothing moves until three readings agree.
        assert_eq!(t.observe(Some((1.6, 20.0)), false, t0), None);
        assert_eq!(t.observe(Some((1.5, 20.0)), false, t0 + s), None);
        let d = t.observe(Some((1.7, 20.0)), false, t0 + 2 * s).expect("step");
        assert!((d - servo_correction(1.6, 0.0, false).unwrap()).abs() < 1e-9, "{d}");
        assert!(t.last_fix.is_some());
        // Settling: readings right after the step are ignored.
        assert_eq!(t.observe(Some((1.0, 20.0)), false, t0 + 2 * s + Duration::from_secs(1)), None);
        assert!(t.recent.is_empty());
        // Disagreeing readings never move it; a miss restarts the run.
        let t1 = t0 + Duration::from_secs(30);
        t.observe(Some((1.2, 20.0)), false, t1);
        t.observe(Some((4.0, 20.0)), false, t1 + s);
        assert_eq!(t.observe(Some((1.3, 20.0)), false, t1 + 2 * s), None);
        t.observe(None, false, t1 + 3 * s);
        assert!(t.recent.is_empty());
    }

    /// After calibration every speaker is heard together, `max` behind
    /// schedule. Simulate 20 minutes of readings: counted from that target
    /// the group stays put; counted from 0 (the old behaviour) each device
    /// walks toward its own absolute latency at its own pace and limit, and
    /// the group falls apart — what was heard on real devices.
    #[test]
    fn calibrated_group_stays_together() {
        // (absolute latency beyond schedule ms, wireless): built-in
        // speakers, an iPhone, a Bluetooth speaker.
        let devs = [(4.0, false), (22.0, false), (140.0, true)];
        let max = devs.iter().map(|d| d.0).fold(f64::MIN, f64::max);
        let spread_after = |target: f64| -> f64 {
            // Calibration: line everyone up with the slowest.
            let mut offset: Vec<f64> = devs.iter().map(|d| max - d.0).collect();
            let mut tracks: Vec<Track> = devs.iter().map(|_| Track::new("d")).collect();
            let t0 = Instant::now();
            for k in 0..400 {
                let now = t0 + Duration::from_secs(3 * k);
                for (i, &(lat, wireless)) in devs.iter().enumerate() {
                    let heard = lat + offset[i];
                    let r = heard - target + if k % 2 == 0 { 0.3 } else { -0.3 };
                    if let Some(d) = tracks[i].observe(Some((r, 20.0)), wireless, now) {
                        offset[i] += d;
                    }
                }
            }
            let heard: Vec<f64> = devs.iter().zip(&offset).map(|(d, o)| d.0 + o).collect();
            heard.iter().cloned().fold(f64::MIN, f64::max) - heard.iter().cloned().fold(f64::MAX, f64::min)
        };
        assert!(spread_after(max) < 1.0, "calibrated target: {}", spread_after(max));
        assert!(spread_after(0.0) > 50.0, "absolute target should tear the group apart: {}", spread_after(0.0));
    }

    #[test]
    fn wireless_jump_is_taken_whole() {
        let t0 = Instant::now();
        let s = Duration::from_secs(3);
        let mut t = Track::new("AirPods");
        t.observe(Some((181.0, 12.0)), true, t0);
        t.observe(Some((178.5, 12.0)), true, t0 + s);
        let d = t.observe(Some((180.2, 12.0)), true, t0 + 2 * s).expect("jump");
        assert!((d - -180.2).abs() < 1e-9, "{d}");
        assert_eq!(t.trim_ms, 0.0);
    }
}
