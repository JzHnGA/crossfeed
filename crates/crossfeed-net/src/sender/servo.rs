//! Real-time trim servo: while music plays, each device in turn plays a few
//! faint clicks, the microphone measures how late it was heard, and a
//! bounded step of the residual goes into that device's offset.

use super::*;

/// State shared between the servo toggle, the worker thread and the UI.
#[derive(Default)]
pub struct ServoShared {
    enabled: AtomicBool,
    state: Mutex<ServoState>,
}

#[derive(Default)]
struct ServoState {
    last_round: Option<Instant>,
    /// Per device: name, last residual (ms), that round's click spread (ms),
    /// accumulated servo trim (ms).
    devices: Vec<ServoDevice>,
    error: Option<String>,
}

#[derive(Clone)]
struct ServoDevice {
    name: String,
    residual_ms: f64,
    spread_ms: f64,
    trim_ms: f64,
    /// When this device was last measured (None = never).
    measured: Option<Instant>,
    /// Consecutive rounds with a residual beyond [`SERVO_BIG_RESIDUAL_MS`].
    big_rounds: u32,
}

pub struct ServoDeviceStatus {
    pub name: String,
    pub residual_ms: f64,
    pub spread_ms: f64,
    pub trim_ms: f64,
    /// The residual has been too large for the servo to converge on for
    /// several rounds — a full recalibration is advisable.
    pub recalibrate: bool,
}

pub struct ServoStatus {
    pub enabled: bool,
    /// Seconds since the last servo round (None = none yet).
    pub last_round_ago_s: Option<f64>,
    pub devices: Vec<ServoDeviceStatus>,
    pub error: Option<String>,
}

// ── Real-time trim servo ────────────────────────────────────────────────

/// How often the servo measures each wired device. Wireless links
/// (Bluetooth, AirPlay) re-buffer without warning, so they are checked
/// more often.
const SERVO_INTERVAL: Duration = Duration::from_secs(90);
const SERVO_INTERVAL_WIRELESS: Duration = Duration::from_secs(30);
/// Minimum source energy for a round: in silence the clicks are audible and
/// there is nothing to keep in sync.
const SERVO_MIN_ENERGY: f32 = 0.05;
/// Clicks per device per round: two agreeing clicks are the minimum the
/// detector accepts. Wireless rounds use more so codec smear averages out.
const SERVO_CLICKS: usize = 2;
const SERVO_CLICKS_WIRELESS: usize = 4;
/// Click level relative to the calibration template: audible faintly, masked
/// by music at normal listening levels.
const SERVO_CLICK_SCALE: f32 = 0.6;
/// A residual beyond this (ms) is not drift but a re-buffer or codec
/// renegotiation. Reported as "recalibrate" after it repeats, since the
/// servo's bounded steps would take too long to converge on it.
const SERVO_BIG_RESIDUAL_MS: f64 = 50.0;
/// After a big residual on a wireless link, measure that device again this
/// soon to confirm it (instead of waiting a full wireless interval).
const SERVO_CONFIRM_INTERVAL: Duration = Duration::from_secs(5);
/// Two big residuals within this of each other are the same latency jump.
const JUMP_AGREE_MS: f64 = 15.0;
/// Largest jump the servo takes in one go.
const JUMP_MAX_MS: f64 = 400.0;

/// What one measurement does to a device's trim.
#[derive(Debug, PartialEq)]
pub struct ServoStep {
    /// Change to the device offset (ms), if any.
    pub delta_ms: Option<f64>,
    /// Accumulated servo trim after this step (ms).
    pub trim_ms: f64,
    /// Consecutive big-residual rounds after this step.
    pub big_rounds: u32,
    /// The whole residual was taken at once (a confirmed latency jump).
    pub jumped: bool,
}

/// Decide one servo step. A Bluetooth/AirPlay link moves its latency in
/// one go when it re-buffers or switches codec (often 50–250 ms), which the
/// bounded per-round steps would take tens of minutes to follow. So on a
/// wireless link, a big residual that a quick second measurement confirms
/// (same within [`JUMP_AGREE_MS`]) is corrected in full at once, and the
/// trim restarts from there. Wired links keep the bounded steps (a big
/// residual there is a fault worth a recalibration, not a jump to follow).
pub fn servo_step(residual_ms: f64, trim_ms: f64, wireless: bool, prev_big: Option<f64>) -> ServoStep {
    let big = residual_ms.abs() > SERVO_BIG_RESIDUAL_MS;
    if wireless && big {
        if let Some(prev) = prev_big {
            if (residual_ms - prev).abs() <= JUMP_AGREE_MS {
                let delta = (-residual_ms).clamp(-JUMP_MAX_MS, JUMP_MAX_MS);
                return ServoStep { delta_ms: Some(delta), trim_ms: 0.0, big_rounds: 0, jumped: true };
            }
        }
        // First sighting (or the two disagree): confirm before moving.
        return ServoStep { delta_ms: None, trim_ms, big_rounds: 1, jumped: false };
    }
    let delta = servo_correction(residual_ms, trim_ms, wireless);
    let big_rounds = if big { prev_big.map_or(1, |_| 2) } else { 0 };
    ServoStep { delta_ms: delta, trim_ms: trim_ms + delta.unwrap_or(0.0), big_rounds, jumped: false }
}

/// [`servo_step`], or no correction at all before the group has been
/// calibrated this session: without calibration's alignment there is no
/// shared residual to hold, and nudging every device toward its own
/// absolute 0 is exactly what tore a calibrated group apart.
pub(super) fn held_step(residual_ms: f64, trim_ms: f64, wireless: bool, prev_big: Option<f64>, calibrated: bool) -> ServoStep {
    if calibrated {
        servo_step(residual_ms, trim_ms, wireless, prev_big)
    } else {
        ServoStep { delta_ms: None, trim_ms, big_rounds: 0, jumped: false }
    }
}

/// One servo step: correct a fraction of the residual, clamped per step and
/// in total, with a dead zone so jitter is not chased. `residual_ms` is the
/// measured minus expected delay (+ = late); the returned trim DELTA is added
/// to the device offset (offset is "positive plays later", so a late device
/// gets a negative trim). `trim_ms` is the accumulated trim so far. Wireless
/// links get more authority: a Bluetooth re-buffer can move the latency by
/// 100+ ms at once, which the wired limits would never catch up with.
pub fn servo_correction(residual_ms: f64, trim_ms: f64, wireless: bool) -> Option<f64> {
    const FRACTION: f64 = 0.35;
    let (step_max, total_max) = if wireless { (2.0, 150.0) } else { (0.5, 30.0) };
    const DEADZONE_MS: f64 = 1.0;
    if residual_ms.abs() < DEADZONE_MS {
        return None;
    }
    let step = (-residual_ms * FRACTION).clamp(-step_max, step_max);
    let new_trim = (trim_ms + step).clamp(-total_max, total_max);
    let delta = new_trim - trim_ms;
    (delta.abs() > 1e-9).then_some(delta)
}

/// Measure one device's residual with quiet clicks mixed into the music.
/// `offset_ns` is the device's current manual trim and `adaptive_ns` its
/// adaptive network headroom (both included in the expectation, so the
/// result IS the residual). Returns (delay, spread) s.
fn servo_measure(shared: &Shared, offset_ns: i64, adaptive_ns: i64, clicks: usize) -> Option<(f64, f64)> {
    use crossfeed_core::calibrate;
    let rate = shared.rate;
    let channels = shared.channels as usize;
    let target_delay_ns = shared.target_delay_ns.load(Ordering::Relaxed);
    let lead_ns: i64 = 300_000_000;
    let scheduled_s = (lead_ns + target_delay_ns + offset_ns.max(0)) as f64 / 1e9;
    let mic_duration = Duration::from_secs_f64(scheduled_s + clicks as f64 * calibrate::CLICK_INTERVAL_S + 0.6);

    let (cal_tx, cal_rx) = capture_channel(rate, channels);
    let first_capture_ns = now_ns() + lead_ns;
    *shared.calibration_source.lock().unwrap() = Some((cal_rx, true));
    let train: Vec<f32> = calibrate::click_train(rate, clicks)
        .iter()
        .map(|v| v * SERVO_CLICK_SCALE)
        .flat_map(|v| std::iter::repeat(v).take(channels))
        .collect();
    let feeder = std::thread::Builder::new()
        .name("cf-servo-feed".into())
        .spawn(move || feed_clicks(rate, channels, &train, first_capture_ns, cal_tx))
        .ok()?;
    // The system default microphone listens, at the listening position.
    let mic_res = crossfeed_audio::mic::capture_from(None, mic_duration);
    *shared.calibration_source.lock().unwrap() = None;
    let _ = feeder.join();
    let mic = mic_res.ok()?;
    let mic_rate = mic.sample_rate;
    let expected_first_ns = first_capture_ns + target_delay_ns + offset_ns + adaptive_ns;
    let expected_first = (expected_first_ns - mic.start_ns) as f64 * mic_rate as f64 / 1e9;
    let template = calibrate::click_template(mic_rate);
    calibrate::detect_delay(&mic.samples, mic_rate, &template, expected_first, clicks)
}

/// Clicks per servo round for this link type.
fn servo_clicks(wireless: bool) -> usize {
    if wireless { SERVO_CLICKS_WIRELESS } else { SERVO_CLICKS }
}

/// One servo round: measure every due device and nudge its offset a bounded
/// step toward zero residual. Music keeps playing throughout — the clicks
/// are mixed in additively, nothing is muted. Wired devices are due every
/// [`SERVO_INTERVAL`], wireless ones every [`SERVO_INTERVAL_WIRELESS`]; a
/// device not yet due is carried over unmeasured.
fn run_servo_round(shared: &Shared, socket: &UdpSocket, local_name: &str, has_local: bool) {
    // Manual calibration wins: never stomp an in-progress measurement, and
    // hold the lock for the round so a calibration waits for it to finish.
    let Ok(_measuring) = shared.measure_lock.try_lock() else { return };
    if shared.calibration_source.lock().unwrap().is_some() {
        return;
    }
    let peers: Vec<(SocketAddr, String, f64, f64, bool)> = {
        shared
            .peers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.subscribed)
            .map(|(a, p)| {
                let r = p.report.as_ref();
                (
                    *a,
                    p.name.clone(),
                    r.map(|r| r.user_offset_ms as f64).unwrap_or(0.0),
                    r.map(|r| r.adaptive_delay_ms as f64).unwrap_or(0.0),
                    r.map(|r| Transport::from_u8(r.transport).is_wireless()).unwrap_or(false),
                )
            })
            .collect()
    };

    // What calibration aligned the group to; residuals are measured from it.
    let target_ms = acoustic_target_ms(shared);
    let mut entries: Vec<ServoDevice> = Vec::new();
    let mut error: Option<String> = None;
    let mut prev = shared.servo.state.lock().unwrap();
    let mut measured_any = false;
    // A device not measured for its interval is due again.
    let due = |name: &str, wireless: bool, prev: &ServoState| -> bool {
        let d = prev.devices.iter().find(|d| d.name == name);
        let confirming = wireless && d.is_some_and(|d| d.big_rounds > 0);
        let interval = if confirming {
            SERVO_CONFIRM_INTERVAL
        } else if wireless {
            SERVO_INTERVAL_WIRELESS
        } else {
            SERVO_INTERVAL
        };
        match d.and_then(|d| d.measured) {
            Some(t) => t.elapsed() >= interval,
            None => true,
        }
    };
    // Not due or not heard: keep the previous status entry as-is.
    let carry = |name: &str, prev: &ServoState, entries: &mut Vec<ServoDevice>| {
        if let Some(d) = prev.devices.iter().find(|d| d.name == name) {
            entries.push(d.clone());
        }
    };
    // Accumulated trim, and the last residual if it was a big one.
    let prior = |name: &str, prev: &ServoState| -> (f64, Option<f64>) {
        prev.devices
            .iter()
            .find(|d| d.name == name)
            .map(|d| (d.trim_ms, (d.big_rounds > 0).then_some(d.residual_ms)))
            .unwrap_or((0.0, None))
    };

    if has_local {
        let wireless = Transport::from_u8(shared.local_transport.load(Ordering::Relaxed)).is_wireless();
        if !due(local_name, wireless, &prev) {
            carry(local_name, &prev, &mut entries);
        } else {
            measured_any = true;
            let cur_ms = shared.local_offset_ns.load(Ordering::Relaxed) as f64 / 1e6;
            let adaptive_ns = shared
                .local_net
                .as_ref()
                .map(|n| (n.lock().unwrap().stats().adaptive_delay_ms * 1e6) as i64)
                .unwrap_or(0);
            match servo_measure(shared, (cur_ms * 1e6).round() as i64, adaptive_ns, servo_clicks(wireless)) {
                Some((residual_s, spread_s)) => {
                    let residual_ms = residual_s * 1e3 - target_ms.unwrap_or(0.0);
                    let (trim, prev_big) = prior(local_name, &prev);
                    let step = held_step(residual_ms, trim, wireless, prev_big, target_ms.is_some());
                    if step.jumped {
                        eprintln!("servo: {local_name} latency jumped {residual_ms:+.1} ms (confirmed), corrected at once");
                    }
                    if let Some(d) = step.delta_ms {
                        let new_ns = ((cur_ms + d) * 1e6).round() as i64;
                        shared.local_offset_ns.store(new_ns, Ordering::Relaxed);
                        if let Some(n) = &shared.local_net {
                            n.lock().unwrap().set_user_offset_ns(new_ns);
                        }
                    }
                    entries.push(ServoDevice {
                        name: local_name.to_string(),
                        residual_ms,
                        spread_ms: spread_s * 1e3,
                        trim_ms: step.trim_ms,
                        measured: Some(Instant::now()),
                        big_rounds: step.big_rounds,
                    });
                }
                None => {
                    carry(local_name, &prev, &mut entries);
                    error = Some(format!("{local_name}: clicks not heard"));
                }
            }
        }
    }

    for (addr, name, offset_ms, adaptive_ms, wireless) in peers {
        if !due(&name, wireless, &prev) {
            carry(&name, &prev, &mut entries);
            continue;
        }
        measured_any = true;
        match servo_measure(shared, (offset_ms * 1e6) as i64, (adaptive_ms * 1e6) as i64, servo_clicks(wireless)) {
            Some((residual_s, spread_s)) => {
                let residual_ms = residual_s * 1e3 - target_ms.unwrap_or(0.0);
                let (trim, prev_big) = prior(&name, &prev);
                let step = held_step(residual_ms, trim, wireless, prev_big, target_ms.is_some());
                if step.jumped {
                    eprintln!("servo: {name} latency jumped {residual_ms:+.1} ms (confirmed), corrected at once");
                }
                if let Some(d) = step.delta_ms {
                    let new_offset_ns = ((offset_ms + d) * 1e6).round() as i64;
                    let (mut out, mut sealed) = (Vec::new(), Vec::new());
                    Message::SetOffset { session: shared.session, offset_ns: new_offset_ns }.encode(&mut out);
                    let peers = shared.peers.lock().unwrap();
                    if let Some(peer) = peers.get(&addr) {
                        peer.sealer.seal(&out, &mut sealed);
                        let _ = socket.send_to(&sealed, addr);
                    }
                }
                entries.push(ServoDevice {
                    name,
                    residual_ms,
                    spread_ms: spread_s * 1e3,
                    trim_ms: step.trim_ms,
                    measured: Some(Instant::now()),
                    big_rounds: step.big_rounds,
                });
            }
            None => {
                carry(&name, &prev, &mut entries);
                error = Some(format!("{name}: clicks not heard"));
            }
        }
    }

    prev.devices = entries;
    if measured_any {
        prev.last_round = Some(Instant::now());
    }
    prev.error = error;
}

/// Servo worker: while music plays, measure due devices and nudge. Each
/// device is due on its own cadence (wireless links more often). Cheap to
/// keep running: sleeps almost all the time.
pub(super) fn servo_loop(shared: Arc<Shared>, socket: UdpSocket, local_name: String, has_local: bool) {
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(2));
        // The watermark tracker closes the same loop without clicks.
        if !shared.servo.enabled.load(Ordering::Relaxed) || shared.watermark.load(Ordering::Relaxed) {
            continue;
        }
        let energy = {
            let a = shared.source.lock().unwrap();
            a.bands().iter().map(|&v| v as f32).sum::<f32>()
        };
        if energy < SERVO_MIN_ENERGY {
            continue; // silence: clicks would be audible, nothing to sync
        }
        run_servo_round(&shared, &socket, &local_name, has_local);
    }
}

impl SenderHandle {
    /// Enable/disable the real-time trim servo (quiet periodic clicks keep
    /// every device's offset on target as its latency drifts).
    pub fn set_servo(&self, on: bool) {
        self.shared.servo.enabled.store(on, Ordering::Relaxed);
        if !on {
            self.shared.servo.state.lock().unwrap().error = None;
        }
    }

    pub fn servo_enabled(&self) -> bool {
        self.shared.servo.enabled.load(Ordering::Relaxed)
    }

    pub fn servo_status(&self) -> ServoStatus {
        let s = self.shared.servo.state.lock().unwrap();
        ServoStatus {
            enabled: self.servo_enabled(),
            last_round_ago_s: s.last_round.map(|t| t.elapsed().as_secs_f64()),
            devices: s.devices.iter().map(|d| ServoDeviceStatus {
                name: d.name.clone(),
                residual_ms: d.residual_ms,
                spread_ms: d.spread_ms,
                trim_ms: d.trim_ms,
                recalibrate: d.big_rounds >= 2,
            }).collect(),
            error: s.error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servo_correction_math() {
        // Dead zone: tiny residuals are not chased.
        assert_eq!(servo_correction(0.5, 0.0, false), None);
        assert_eq!(servo_correction(-0.9, 0.0, false), None);
        // Late device → negative trim (plays earlier), 35% of the residual
        // (within the per-step clamp).
        let d = servo_correction(1.2, 0.0, false).unwrap();
        assert!((d - (-0.42)).abs() < 1e-9);
        // Early device → positive trim.
        let d = servo_correction(-1.2, 0.0, false).unwrap();
        assert!((d - 0.42).abs() < 1e-9);
        // Per-step clamp: large residuals move at most 0.5 ms per round.
        assert_eq!(servo_correction(100.0, 0.0, false), Some(-0.5));
        // Total clamp near the cap: only the remainder fits.
        let d = servo_correction(-100.0, 29.9, false).unwrap();
        assert!((d - (30.0 - 29.9)).abs() < 1e-9);
        // At the cap nothing moves.
        assert_eq!(servo_correction(-100.0, 30.0, false), None);
        // Wireless links get more authority: a Bluetooth re-buffer of
        // 100+ ms must be converged on, at up to 2 ms per round.
        assert_eq!(servo_correction(100.0, 0.0, true), Some(-2.0));
        assert_eq!(servo_correction(-600.0, 0.0, true), Some(2.0));
        let d = servo_correction(-600.0, 149.5, true).unwrap();
        assert!((d - 0.5).abs() < 1e-9);
        assert_eq!(servo_correction(-600.0, 150.0, true), None);
    }

    #[test]
    fn wireless_latency_jump_is_confirmed_then_taken_whole() {
        // AirPods switch codec: 180 ms later than scheduled. First sighting
        // only arms the confirmation.
        let s1 = servo_step(180.0, 3.0, true, None);
        assert_eq!(s1, ServoStep { delta_ms: None, trim_ms: 3.0, big_rounds: 1, jumped: false });
        // A second measurement agrees: the whole residual goes at once and
        // the trim restarts from there.
        let s2 = servo_step(176.0, s1.trim_ms, true, Some(180.0));
        assert_eq!(s2, ServoStep { delta_ms: Some(-176.0), trim_ms: 0.0, big_rounds: 0, jumped: true });
        // Two big readings that disagree (a bad measurement): no jump,
        // re-arm with the newer one.
        let s3 = servo_step(-120.0, 0.0, true, Some(180.0));
        assert!(!s3.jumped && s3.delta_ms.is_none() && s3.big_rounds == 1);
        // Absurd jumps are clamped.
        assert_eq!(servo_step(900.0, 0.0, true, Some(905.0)).delta_ms, Some(-400.0));
        // Wired links never jump: bounded step, counted towards "recalibrate".
        let w = servo_step(180.0, 0.0, false, Some(180.0));
        assert!(!w.jumped && w.delta_ms == Some(-0.5) && w.big_rounds == 2);
        // Small residuals behave as before.
        let n = servo_step(1.2, 0.0, true, None);
        assert_eq!(n.delta_ms, servo_correction(1.2, 0.0, true));
        assert_eq!(n.big_rounds, 0);
    }
}
