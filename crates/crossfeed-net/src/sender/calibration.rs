//! Microphone calibration: measure each device's real acoustic delay with
//! click trains and set offsets so every speaker is heard at once.

use super::*;

/// A device to calibrate: `None` is this machine's own speakers.
#[derive(Clone, Debug)]
pub struct CalibrationDevice {
    pub addr: Option<SocketAddr>,
    pub name: String,
}

pub struct CalibrationOutcome {
    pub name: String,
    pub addr: Option<SocketAddr>,
    pub measured_delay_ms: f64,
    pub offset_ms: f64,
    pub status: String,
    /// Max-min spread of the agreeing clicks (ms): a small spread means a
    /// clean measurement; don't trust the delay to better than this.
    pub spread_ms: f64,
}

/// Status of a device whose clicks were heard.
pub const STATUS_OK: &str = "ok";
/// The microphone recorded digital silence: almost always a denied
/// microphone permission (macOS Privacy & Security → Microphone, Windows
/// Privacy → Microphone → desktop apps), or a muted/disconnected input.
pub const STATUS_MIC_SILENT: &str = "micSilent";
/// Not heard, and the microphone runs below 32 kHz: a Bluetooth headset or
/// speakerphone mic (hands-free profile) that cuts off the 3.5–8 kHz chirp.
pub const STATUS_MIC_LOW_RATE: &str = "micLowRate";
/// The microphone heard sound, but not this device's clicks.
pub const STATUS_NOT_HEARD: &str = "notHeard";

/// What one round heard: `(delay, spread)` seconds, or why not.
type Round = Result<(f64, f64), &'static str>;

impl SenderHandle {
    /// Measure each device's real acoustic delay with a microphone and set
    /// offsets so everything is heard at once. Blocks while the mic records.
    /// The device with the largest delay becomes the reference (offset 0).
    pub fn run_calibration(&self, devices: &[CalibrationDevice], mic: Option<&str>) -> Result<Vec<CalibrationOutcome>, Error> {
        let results = self.measure_isolated(devices, mic)?;

        // Align to the slowest measured device.
        let max_delay = results.iter().filter_map(|(_, r)| r.ok()).map(|(d, _)| d).fold(f64::MIN, f64::max);
        // Once aligned, every device is heard `max_delay` behind its
        // schedule: that, not 0, is what the trackers must hold.
        if max_delay > f64::MIN {
            self.shared.acoustic_target_ns.store((max_delay * 1e9).round() as i64, Ordering::Relaxed);
        }
        let mut out = Vec::new();
        for (dev, r) in results {
            let (delay, spread) = match r {
                Ok(m) => m,
                Err(status) => {
                    out.push(CalibrationOutcome {
                        name: dev.name.clone(),
                        addr: dev.addr,
                        measured_delay_ms: f64::NAN,
                        offset_ms: 0.0,
                        status: status.into(),
                        spread_ms: 0.0,
                    });
                    continue;
                }
            };
            let offset_ms = (max_delay - delay) * 1e3;
            let offset_ns = (offset_ms * 1e6).round() as i64;
            match dev.addr {
                None => self.set_local_offset_ns(offset_ns),
                Some(a) => self.set_peer_offset_ns(a, offset_ns)?,
            }
            out.push(CalibrationOutcome {
                name: dev.name.clone(),
                addr: dev.addr,
                measured_delay_ms: delay * 1e3,
                offset_ms,
                status: STATUS_OK.into(),
                spread_ms: spread * 1e3,
            });
        }
        Ok(out)
    }

    /// Re-measure with the offsets already applied: the returned delay IS
    /// the residual error (≈ 0 when calibration worked; a large residual
    /// means the device's latency changed — e.g. a Bluetooth codec
    /// re-buffered — and calibration should be redone). Nothing is changed.
    pub fn verify_calibration(&self, devices: &[CalibrationDevice], mic: Option<&str>) -> Result<Vec<CalibrationOutcome>, Error> {
        let results = self.measure_isolated(devices, mic)?;
        // Relative to what calibration aligned everyone to, so a calibrated
        // group reads ≈ 0 (devices are heard together, not at 0 ms).
        let target_ms = acoustic_target_ms(&self.shared).unwrap_or(0.0);
        Ok(results
            .into_iter()
            .map(|(dev, r)| CalibrationOutcome {
                name: dev.name.clone(),
                addr: dev.addr,
                measured_delay_ms: r.map(|m| m.0 * 1e3 - target_ms).unwrap_or(f64::NAN),
                offset_ms: 0.0,
                status: match r {
                    Ok(_) => STATUS_OK,
                    Err(s) => s,
                }
                .into(),
                spread_ms: r.map(|m| m.1 * 1e3).unwrap_or(0.0),
            })
            .collect())
    }

    /// The measurement half of calibration/verification: refresh the shared
    /// delay, mute everything, measure each device in turn with boosted OS
    /// volumes, restore everything (even on error). Returns per-device
    /// (delay, spread) in seconds, or why the device was not heard.
    fn measure_isolated(&self, devices: &[CalibrationDevice], mic: Option<&str>) -> Result<Vec<(CalibrationDevice, Round)>, Error> {
        const CLICKS: usize = 6;
        const LEAD_NS: i64 = 300_000_000;

        // No servo round (or watermark listening) may run inside this one:
        // wait for a running round to finish, then keep them out.
        let _measuring = self.shared.measure_lock.lock().unwrap_or_else(|e| e.into_inner());

        // Ask for (or check) microphone permission before muting anything:
        // on macOS the first answer comes from a prompt the user must see.
        crossfeed_audio::mic_permission::ensure()?;

        // A device that just joined may not have raised the shared delay
        // yet (auto delay ticks, and its first measurement would be
        // scheduled against a delay too small for its real latency,
        // starving its buffer mid-train). Refresh it from the latest
        // reports before scheduling anything.
        if self.auto_delay() {
            self.adapt_delay();
        }

        // Remember current volumes (and offsets) to restore afterwards.
        let local_vol = self.local_volume();
        let peer_vols: Vec<(SocketAddr, Option<(f32, bool)>)> = self
            .shared
            .peers
            .lock()
            .unwrap()
            .iter()
            .map(|(a, p)| (*a, p.report.as_ref().map(|r| (r.volume, r.muted))))
            .collect();

        // Mute everything.
        self.set_local_volume(0.0, true);
        for (a, _) in &peer_vols {
            let _ = self.set_peer_volume(*a, 0.0, true);
        }

        // Raise every device's OS volume to 100 % so quiet or distant
        // speakers still reach the microphone (Crossfeed's own gain is muted
        // above, so nothing gets louder until a device is measured). Sent
        // twice: it is a single UDP datagram.
        let local_boost = self
            .local_output_name()
            .map(|n| if n.is_empty() { crossfeed_audio::default_output_name().unwrap_or_default() } else { n })
            .and_then(|n| crossfeed_audio::sysvol::boost(&n));
        for _ in 0..2 {
            for (a, _) in &peer_vols {
                let _ = self.set_peer_sys_boost(*a, true);
            }
        }
        std::thread::sleep(Duration::from_millis(200));

        // Measure each device in turn. Volumes are restored no matter how
        // this returns (e.g. no microphone).
        let measured = self.measure_devices(devices, CLICKS, LEAD_NS, mic);

        // Restore OS volumes, then Crossfeed volumes.
        for _ in 0..2 {
            for (a, _) in &peer_vols {
                let _ = self.set_peer_sys_boost(*a, false);
            }
        }
        if let Some(saved) = local_boost {
            saved.restore();
        }
        if let Some((v, m)) = local_vol {
            self.set_local_volume(v, m);
        }
        for (a, v) in &peer_vols {
            if let Some((vol, m)) = v {
                let _ = self.set_peer_volume(*a, *vol, *m);
            }
        }

        measured
    }

    /// The output link type of a device (its receiver's latest report, or the
    /// local output's driver).
    fn device_transport(&self, dev: &CalibrationDevice) -> Transport {
        match dev.addr {
            None => self.local_output_info().map(|(t, _)| t).unwrap_or_default(),
            Some(addr) => self
                .shared
                .peers
                .lock()
                .unwrap()
                .get(&addr)
                .and_then(|p| p.report.as_ref())
                .map(|r| Transport::from_u8(r.transport))
                .unwrap_or_default(),
        }
    }

    /// Play the click train through one device at a time and listen. Every
    /// other device is (re)muted for each measurement, the train is fed in
    /// real time so the clicks are actually playing while the mic records,
    /// and detection runs at the microphone's own sample rate.
    ///
    /// Wireless links (Bluetooth, AirPlay) get more clicks and a repeat
    /// measurement: codec smearing and link blips make a single round
    /// unreliable. Two rounds must agree within 2 ms, else a third is taken
    /// and the median wins.
    fn measure_devices(
        &self,
        devices: &[CalibrationDevice],
        clicks: usize,
        lead_ns: i64,
        mic: Option<&str>,
    ) -> Result<Vec<(CalibrationDevice, Round)>, Error> {
        /// Wireless rounds must agree to this (seconds) or a third runs.
        const WIRELESS_AGREE_S: f64 = 0.002;
        let mut results = Vec::new();
        for dev in devices {
            // Unmute only this device (everything else stays silent).
            // Sent twice: each is a single UDP datagram, and a lost one
            // would leave the device silent for its whole measurement.
            match dev.addr {
                None => {
                    self.set_local_volume(1.0, false);
                    self.set_local_volume(1.0, false);
                }
                Some(a) => {
                    let _ = self.set_peer_volume(a, 1.0, false);
                    let _ = self.set_peer_volume(a, 1.0, false);
                }
            }
            std::thread::sleep(Duration::from_millis(150));

            let wireless = self.device_transport(dev).is_wireless();
            let clicks = if wireless { clicks.max(8) } else { clicks };
            let mut r = self.measure_one(dev, clicks, lead_ns, mic)?;
            if !wireless && r == Err(STATUS_NOT_HEARD) {
                // One retry: a single missed train (a link blip, a door
                // slam masking the clicks) should not fail the device.
                r = self.measure_one(dev, clicks, lead_ns, mic)?;
            }
            if let (true, Ok(m)) = (wireless, r) {
                let r2 = self.measure_one(dev, clicks, lead_ns, mic)?;
                if let Ok(m2) = r2 {
                    if (m.0 - m2.0).abs() <= WIRELESS_AGREE_S {
                        // Agreement: average, and fold the round difference
                        // into the reported spread (it bounds the error).
                        r = Ok(((m.0 + m2.0) / 2.0, m.1.max(m2.1) + (m.0 - m2.0).abs() / 2.0));
                    } else {
                        let r3 = self.measure_one(dev, clicks, lead_ns, mic)?;
                        let all: Vec<(f64, f64)> = [Ok(m), Ok(m2), r3].into_iter().filter_map(|x| x.ok()).collect();
                        let mut ds: Vec<f64> = all.iter().map(|x| x.0).collect();
                        ds.sort_by(f64::total_cmp);
                        let spread = all.iter().map(|x| x.1).fold(0.0, f64::max) + (ds[ds.len() - 1] - ds[0]) / 2.0;
                        r = Ok((ds[ds.len() / 2], spread));
                    }
                }
            } else if wireless && r == Err(STATUS_NOT_HEARD) {
                // Wireless links drop out more: retry a miss once too.
                r = self.measure_one(dev, clicks, lead_ns, mic)?;
            }
            results.push((dev.clone(), r));

            // Mute this device again before measuring the next one.
            match dev.addr {
                None => self.set_local_volume(0.0, true),
                Some(a) => {
                    let _ = self.set_peer_volume(a, 0.0, true);
                }
            }
        }
        Ok(results)
    }

    /// One measurement round: play the click train through `dev` while the
    /// microphone records, return the measured `(delay, spread)` in seconds,
    /// or why the clicks were not heard.
    fn measure_one(&self, dev: &CalibrationDevice, clicks: usize, lead_ns: i64, mic: Option<&str>) -> Result<Round, Error> {
        // A device that adds network headroom mid-round re-seeks: the clicks
        // after it land up to 300 ms later than the expectation computed at
        // the start, and the round reads that much too late. Throw such a
        // round away and measure again (at most twice more).
        const HEADROOM_TOLERANCE_NS: i64 = 5_000_000;
        let mut attempt = 0;
        loop {
            let before = self.device_timing(dev).1;
            let r = self.measure_round(dev, clicks, lead_ns, mic)?;
            let after = self.device_timing(dev).1;
            if (after - before).abs() <= HEADROOM_TOLERANCE_NS || attempt == 2 {
                return Ok(r);
            }
            attempt += 1;
            let line = format!(
                "calibration: {} — network headroom changed during the round ({:.0} → {:.0} ms); measuring again",
                dev.name,
                before as f64 / 1e6,
                after as f64 / 1e6
            );
            eprintln!("{line}");
            append_log(&line);
        }
    }

    /// (trim, adaptive network headroom) of a device right now, ns.
    fn device_timing(&self, dev: &CalibrationDevice) -> (i64, i64) {
        match dev.addr {
            None => (
                self.shared.local_offset_ns.load(Ordering::Relaxed),
                self.shared
                    .local_net
                    .as_ref()
                    .map(|n| (n.lock().unwrap().stats().adaptive_delay_ms * 1e6) as i64)
                    .unwrap_or(0),
            ),
            Some(addr) => {
                let peers = self.shared.peers.lock().unwrap();
                let r = peers.get(&addr).and_then(|p| p.report.as_ref());
                (
                    r.map(|r| r.user_offset_ms as f64 * 1e6).unwrap_or(0.0) as i64,
                    r.map(|r| r.adaptive_delay_ms as f64 * 1e6).unwrap_or(0.0) as i64,
                )
            }
        }
    }

    fn measure_round(&self, dev: &CalibrationDevice, clicks: usize, lead_ns: i64, mic: Option<&str>) -> Result<Round, Error> {
        use crossfeed_core::calibrate;
        let rate = self.shared.rate;
        let channels = self.shared.channels as usize;
        let (offset_ns, adaptive_ns) = self.device_timing(dev);
        let target_delay_ns = self.shared.target_delay_ns.load(Ordering::Relaxed);

        // Record long enough for the whole train to arrive: it is only
        // heard after the lead, the shared delay (raised for Bluetooth),
        // any positive trim, the receiver's adaptive network headroom and
        // up to a click interval of extra latency.
        // Wireless speakers get a wake tone before (and under) the clicks:
        // many mute their amplifier on digital silence and swallow lone
        // clicks (see `calibrate::wake_click_train`).
        let wake_s = if self.device_transport(dev).is_wireless() { calibrate::WAKE_LEAD_S } else { 0.0 };
        let scheduled_s = (lead_ns + target_delay_ns + offset_ns.max(0) + adaptive_ns.max(0)) as f64 / 1e9 + wake_s;
        let mic_duration = Duration::from_secs_f64(scheduled_s + (clicks as f64 + 1.0) * calibrate::CLICK_INTERVAL_S + 0.5);

        // Schedule the train first, then start the microphone: the
        // clicks must be playing while the mic is recording. The train
        // is mono; the stream is interleaved, so copy it to every channel
        // (fed as-is it would play at `channels`× speed and pitch).
        let (cal_tx, cal_rx) = capture_channel(rate, channels);
        let first_capture_ns = now_ns() + lead_ns;
        *self.shared.calibration_source.lock().unwrap() = Some((cal_rx, false));
        let train = if wake_s > 0.0 { calibrate::wake_click_train(rate, clicks, wake_s) } else { calibrate::click_train(rate, clicks) };
        let train: Vec<f32> = train
            .into_iter()
            .flat_map(|v| std::iter::repeat(v).take(channels))
            .collect();
        let feeder = std::thread::Builder::new()
            .name("cf-cal-feed".into())
            .spawn(move || feed_clicks(rate, channels, &train, first_capture_ns, cal_tx))
            .map_err(|e| Box::new(e) as Error)?;
        // Watch what the measured receiver says it plays while the mic
        // records: tells "the device never played the clicks" apart from
        // "it played them and the mic missed them".
        let probe = dev.addr.map(|addr| {
            let shared = self.shared.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let s2 = stop.clone();
            let t = std::thread::Builder::new().name("cf-cal-probe".into()).spawn(move || probe_peer(&shared, addr, &s2)).ok();
            (stop, t)
        });
        let mic_res = crossfeed_audio::mic::capture_from(mic, mic_duration);
        self.shared.calibration_source.lock().unwrap().take();
        let _ = feeder.join();
        let probe = probe.and_then(|(stop, t)| {
            stop.store(true, Ordering::Relaxed);
            t?.join().ok()
        });
        let mic = mic_res?;
        // Scheduler target = capture + shared_delay + offset. The
        // microphone may run at a different rate than the engine, so
        // both the template and the expected position use its rate.
        let mic_rate = mic.sample_rate;
        let expected_first_ns = first_capture_ns + (wake_s * 1e9) as i64 + target_delay_ns + offset_ns + adaptive_ns;
        let expected_first = (expected_first_ns - mic.start_ns) as f64 * mic_rate as f64 / 1e9;
        let template = calibrate::click_template(mic_rate);
        let found = calibrate::detect(&mic.samples, mic_rate, &template, expected_first, clicks);
        let peak = mic.samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        let peak_db = 20.0 * peak.max(1e-9).log10();
        let round: Round = match found {
            Ok(m) => Ok(m),
            Err(calibrate::Miss::Silent) => Err(STATUS_MIC_SILENT),
            Err(calibrate::Miss::NotFound) if mic_rate < 32_000 => Err(STATUS_MIC_LOW_RATE),
            Err(calibrate::Miss::NotFound) => Err(STATUS_NOT_HEARD),
        };
        let wav = dump_recording(&dev.name, &mic.samples, mic_rate, round.is_err());
        let line = format!(
            "calibration: {} — mic {} Hz, {:.1} s, peak {peak_db:.0} dBFS, expected first click at {:.2} s, shared delay {:.0} ms, trim {:+.1} ms, headroom {:.0} ms: {}{}",
            dev.name,
            mic_rate,
            mic.samples.len() as f64 / mic_rate as f64,
            expected_first / mic_rate as f64,
            target_delay_ns as f64 / 1e6,
            offset_ns as f64 / 1e6,
            adaptive_ns as f64 / 1e6,
            match round {
                Ok((d, sp)) => format!("heard, {:+.1} ms ±{:.1}", d * 1e3, sp * 1e3),
                Err(s) => s.to_string(),
            },
            wav.map(|p| format!(" (recording: {})", p.display())).unwrap_or_default(),
        );
        let line = match probe {
            Some(p) => format!("{line} | device side: {p}"),
            None => line,
        };
        eprintln!("{line}");
        // The app's stderr goes nowhere when launched from Finder: keep the
        // line next to the recordings so a "not heard" can be explained.
        append_log(&line);
        Ok(round)
    }
}

/// What a receiver reported about its own playback during one round.
#[derive(Default)]
struct Probe {
    reports: u32,
    /// Loudest display band seen (0–255): what the device itself rendered,
    /// after its volume.
    max_band: u8,
    /// Reports that said "muted" or volume 0.
    silent_reports: u32,
    /// Sync states seen ([`crossfeed_core::SyncState`] as u8), in order.
    states: Vec<u8>,
    first: Option<Report>,
    last: Option<Report>,
    output: String,
}

impl std::fmt::Display for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Some(a), Some(b)) = (&self.first, &self.last) else {
            return write!(f, "no reports");
        };
        write!(
            f,
            "output {:?}, {} reports, loudest band {}, muted/zero-volume reports {}, states {:?}, resyncs +{}, late +{}, dropped +{}, missing frames +{}, buffer {:.0} ms, output latency {:.0} ms",
            self.output,
            self.reports,
            self.max_band,
            self.silent_reports,
            self.states,
            b.resyncs.saturating_sub(a.resyncs),
            b.late_packets.saturating_sub(a.late_packets),
            b.dropped_packets.saturating_sub(a.dropped_packets),
            b.missing_frames.saturating_sub(a.missing_frames),
            b.buffer_ms,
            b.output_latency_ms,
        )
    }
}

/// Sample a receiver's latest report every 50 ms until `stop`.
fn probe_peer(shared: &Shared, addr: SocketAddr, stop: &AtomicBool) -> Probe {
    let mut p = Probe::default();
    let mut last_packets = None;
    while !stop.load(Ordering::Relaxed) {
        let r = shared.peers.lock().unwrap().get(&addr).and_then(|x| x.report.clone());
        if let Some(r) = r {
            // Count each report once (they arrive every 100 ms).
            if last_packets != Some(r.packets) {
                last_packets = Some(r.packets);
                p.reports += 1;
                p.max_band = p.max_band.max(r.spectrum.iter().copied().max().unwrap_or(0));
                if r.muted || r.volume <= 0.0 {
                    p.silent_reports += 1;
                }
                if p.states.last() != Some(&r.state) {
                    p.states.push(r.state);
                }
                p.output = r.output.clone();
                if p.first.is_none() {
                    p.first = Some(r.clone());
                }
                p.last = Some(r);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    p
}

/// Folder for calibration recordings and the calibration log.
fn calibration_dir() -> Option<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("crossfeed-calibration");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Misses kept per folder (oldest deleted first).
const KEPT_MISSES: usize = 10;
/// The log is cut back to its newer half past this size.
const LOG_MAX_BYTES: u64 = 256 * 1024;

/// Append one line (with a Unix timestamp) to `calibration.log` in the
/// calibration folder.
fn append_log(line: &str) {
    use std::io::Write;
    let Some(dir) = calibration_dir() else { return };
    let path = dir.join("calibration.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX_BYTES) {
        if let Ok(old) = std::fs::read_to_string(&path) {
            // Cut at a line break past the middle (a byte index there may
            // fall inside a multi-byte character; '\n' never does).
            let mid = old.len() / 2;
            let keep = old.as_bytes()[mid..].iter().position(|&b| b == b'\n').map_or("", |i| &old[mid + i + 1..]);
            let _ = std::fs::write(&path, keep);
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {line}", unix_secs());
    }
}

/// Keep the last calibration recording of each device as a WAV in the temp
/// folder, so a "not heard" can be checked by ear (or sent in a bug report).
/// A missed round is also kept under its own timestamped name, so a later
/// successful round does not overwrite the evidence.
fn dump_recording(device: &str, samples: &[f32], rate: u32, missed: bool) -> Option<std::path::PathBuf> {
    let dir = calibration_dir()?;
    let safe: String = device.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let path = dir.join(format!("{safe}.wav"));
    let mut b = Vec::with_capacity(44 + samples.len() * 2);
    let data_len = (samples.len() * 2) as u32;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for &v in samples {
        b.extend_from_slice(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    std::fs::write(&path, &b).ok()?;
    if missed {
        let miss = dir.join(format!("miss-{}-{safe}.wav", unix_secs()));
        if std::fs::write(&miss, &b).is_ok() {
            prune_misses(&dir);
            return Some(miss);
        }
    }
    Some(path)
}

/// Delete all but the newest [`KEPT_MISSES`] missed-round recordings.
fn prune_misses(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut misses: Vec<String> = rd
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with("miss-") && n.ends_with(".wav"))
        .collect();
    // "miss-<unix secs>-…": the same digit count for centuries, so the
    // name order is the time order.
    misses.sort();
    let extra = misses.len().saturating_sub(KEPT_MISSES);
    for n in &misses[..extra] {
        let _ = std::fs::remove_file(dir.join(n));
    }
}

