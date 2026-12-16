//! Receiver session: pair with the sender's code, subscribe, synchronise
//! the clock, play in sync. Everything after pairing is encrypted.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossfeed_audio::sysvol::{self, SavedVolume};
use crossfeed_audio::{now_ns, Route, Transport};
use crossfeed_audio::sleep::{inhibit_sleep, SleepGuard};
use crossfeed_core::loss::{LossStats, LossTracker};
use crossfeed_core::packet::{GroupDevice, Message, Report, REJECT_RATE_LIMIT};
use crossfeed_core::rt::{self, NetSide};
use crossfeed_core::{ClockSample, ReceiverConfig, ReceiverStats, SyncState};

use crate::discovery::{Advert, Role};
use crate::level::{level, Level};
use crate::playback::Playback;
use crate::secure::{normalize_code, start_pairing, Sealer};
use crate::sysmaster::SysMaster;
use crate::{sock, Error};

pub struct ReceiverOptions {
    pub name: String,
    pub sender: SocketAddr,
    pub output: Option<String>,
    /// Play only on `output`: if it is missing (a Bluetooth speaker that
    /// dropped), stay silent and reattach when it returns, instead of
    /// falling back to the system default.
    pub strict_output: bool,
    pub route: Route,
    pub user_offset_ns: i64,
    pub advertise: bool,
    /// Linear output gain (0 = silent, for unattended tests).
    pub gain: f32,
    /// Testing: pretend the network is down for `.1` out of every `.0`
    /// (all inbound datagrams dropped), to exercise loss recovery.
    pub test_outage: Option<(Duration, Duration)>,
    /// Ask the sender to resend lost packets (on by default).
    pub recovery: bool,
    /// The 6-digit code shown by the sender.
    pub code: String,
    /// Initial output volume 0–1 (gain = volume²).
    pub volume: f32,
    /// Record every clock exchange (t1 t2 t3 t4, one per line) for offline
    /// replay / filter tuning (`crossfeed replay-clock`).
    pub record_clock: Option<std::path::PathBuf>,
}

pub struct ReceiverHandle {
    stop: Arc<AtomicBool>,
    net: Arc<Mutex<NetSide>>,
    loss: Arc<Mutex<LossTracker>>,
    sealer: Arc<Sealer>,
    offset_ns: Arc<AtomicI64>,
    /// Set when the sender stops answering; cleared by the next datagram
    /// from it.
    sender_gone: Arc<AtomicBool>,
    /// Every paired device's latest report, relayed by the sender so this
    /// screen can show the whole group, not just itself.
    group: Arc<Mutex<Vec<GroupDevice>>>,
    /// Shared room layout last received from the sender.
    layout: Arc<Mutex<(u32, String)>>,
    level: Arc<Level>,
    /// The volume on this output's OS volume. Held so the original OS
    /// volume is restored only after the threads (and a calibration boost)
    /// have finished.
    _sys: Arc<Mutex<SysMaster>>,
    threads: Vec<JoinHandle<()>>,
    socket: UdpSocket,
    sender: SocketAddr,
    playback: Mutex<Playback>,
    _advert: Option<Advert>,
    /// Keep this machine awake for the lifetime of the session.
    _sleep: SleepGuard,
    pub session: u32,
}

const CLOCK_INTERVAL: Duration = Duration::from_millis(25);
const SUBSCRIBE_INTERVAL: Duration = Duration::from_secs(1);
/// A receiver that hears nothing from the sender for this long assumes it
/// stopped (or the network path died) and reports it via `sender_alive()`.
/// The sender answers clock requests ~40×/s, so silence this long is
/// unambiguous.
const SENDER_TIMEOUT: Duration = Duration::from_secs(5);
/// Reports carry the spectrum display, so 10 Hz keeps it lively.
const REPORT_INTERVAL: Duration = Duration::from_millis(100);
/// Longest a calibration may hold this device's OS volume at 100 %.
const SYS_BOOST_MAX: Duration = Duration::from_secs(90);

pub fn start_receiver(opts: ReceiverOptions) -> Result<ReceiverHandle, Error> {
    let socket = sock::udp(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))?;
    let mut buf = [0u8; 2048];
    let mut out = Vec::with_capacity(128);

    let code = normalize_code(&opts.code).ok_or("the pairing code must be 6 digits")?;
    let mut plain = Vec::with_capacity(2048);

    // 1. Pair: prove we know the code (SPAKE2), get per-direction keys.
    let pairing = start_pairing(&code);
    let (nonce, spake) = (pairing.nonce, pairing.message.clone());
    let deadline = Instant::now() + Duration::from_secs(5);
    let (sender_spake, confirm) = 'pair: loop {
        if Instant::now() > deadline {
            return Err(format!("no answer from sender at {} (is it running, and is UDP allowed through the firewall?)", opts.sender).into());
        }
        Message::PairRequest { nonce, name: opts.name.clone(), spake: spake.clone() }.encode(&mut out);
        socket.send_to(&out, opts.sender)?;
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(500) {
            let Ok((n, from)) = socket.recv_from(&mut buf) else { continue };
            if from != opts.sender {
                continue;
            }
            match Message::decode(&buf[..n]) {
                Ok(Message::PairResponse { nonce: r, spake, confirm }) if r == nonce => break 'pair (spake, confirm),
                Ok(Message::PairReject { nonce: r, reason }) if r == nonce => {
                    return Err(if reason == REJECT_RATE_LIMIT {
                        "the sender refused: too many pairing attempts from this address, wait a minute".into()
                    } else {
                        "the sender refused to pair".into()
                    });
                }
                _ => {}
            }
        }
    };
    let (sealer, mut opener) = pairing.finish(&sender_spake, &confirm)?;
    let sealer = Arc::new(sealer);
    let mut sealed = Vec::with_capacity(1600);

    // 2. Subscribe (encrypted) until the sender welcomes us.
    let deadline = Instant::now() + Duration::from_secs(3);
    let (session, rate, channels, delay) = 'sub: loop {
        if Instant::now() > deadline {
            return Err("paired, but the sender did not answer the subscription".into());
        }
        Message::Subscribe { name: opts.name.clone() }.encode(&mut out);
        sealer.seal(&out, &mut sealed);
        socket.send_to(&sealed, opts.sender)?;
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(300) {
            let Ok((n, from)) = socket.recv_from(&mut buf) else { continue };
            if from == opts.sender && opener.open(&buf[..n], &mut plain) {
                if let Ok(Message::Welcome { session, sample_rate, channels, target_delay_ns }) = Message::decode(&plain) {
                    break 'sub (session, sample_rate, channels, target_delay_ns);
                }
            }
        }
    };

    let mut cfg = ReceiverConfig::new(rate, channels as usize, 48_000);
    cfg.target_delay_ns = delay;
    cfg.user_offset_ns = opts.user_offset_ns;
    let (net, audio) = rt::split(cfg, false);
    let (lvl, writer) = level(48_000, opts.volume, false, opts.gain);
    let playback = Playback::start(opts.output.clone(), opts.route, audio, writer, opts.strict_output)?;
    let meta = playback.meta();
    let net = Arc::new(Mutex::new(net));
    // Lost packets stay playable for about the shared delay; stop asking
    // 20 ms before they would be due.
    let loss = Arc::new(Mutex::new(LossTracker::new(delay - 20_000_000)));
    let stop = Arc::new(AtomicBool::new(false));
    let last_rx = Arc::new(AtomicI64::new(now_ns()));
    let sender_gone = Arc::new(AtomicBool::new(false));
    let group = Arc::new(Mutex::new(Vec::new()));
    let offset_ns = Arc::new(AtomicI64::new(opts.user_offset_ns));
    // Shared room layout from the sender: (version, JSON); version 0 = none yet.
    let layout = Arc::new(Mutex::new((0u32, String::new())));
    let sys = Arc::new(Mutex::new(SysMaster::default()));
    let mut threads = Vec::new();

    // Inbound: audio, clock replies, welcome updates.
    {
        let socket = socket.try_clone()?;
        let (net, loss, stop, sender) = (net.clone(), loss.clone(), stop.clone(), opts.sender);
        let (test_outage, recovery) = (opts.test_outage, opts.recovery);
        let (sealer, offset_ns, lvl) = (sealer.clone(), offset_ns.clone(), lvl.clone());
        let (last_rx, sender_gone, group) = (last_rx.clone(), sender_gone.clone(), group.clone());
        let meta = meta.clone();
        let layout = layout.clone();
        let sys = sys.clone();
        let recorder = opts.record_clock.map(|p| {
            let mut f = std::fs::File::create(&p).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
            use std::io::Write;
            writeln!(f, "# t1 t2 t3 t4 (ns)").map_err(|e| e.to_string())?;
            Ok::<_, String>(std::io::BufWriter::new(f))
        }).transpose()?;
        threads.push(std::thread::Builder::new().name("cf-recv-in".into()).spawn(move || {
            let mut recorder = recorder;
            let mut buf = [0u8; 2048];
            let mut seqs = Vec::new();
            let mut out = Vec::with_capacity(300);
            let (mut plain, mut sealed) = (Vec::with_capacity(2048), Vec::with_capacity(400));
            let started = now_ns();
            // OS volume raised for calibration, to put back afterwards.
            let mut boosted: Option<(SavedVolume, Instant)> = None;
            while !stop.load(Ordering::Relaxed) {
                // Never leave a speaker at 100 % if the sender vanished
                // mid-calibration (a full run takes well under a minute).
                if boosted.as_ref().is_some_and(|(_, at)| at.elapsed() >= SYS_BOOST_MAX) {
                    if let Some((saved, _)) = boosted.take() {
                        saved.restore();
                    }
                    sys.lock().unwrap().pause(false);
                }
                let (n, from, t4) = match crate::sock::recv_stamped(&socket, &mut buf) {
                    Ok(v) => v,
                    Err(e) => {
                        if e.kind() == std::io::ErrorKind::ConnectionReset {
                            // The sender's port is closed (ICMP port
                            // unreachable): it is gone for good.
                            sender_gone.store(true, Ordering::Relaxed);
                        } else if now_ns() - last_rx.load(Ordering::Relaxed) > SENDER_TIMEOUT.as_nanos() as i64 {
                            // Read timeout with no sender traffic for too long.
                            sender_gone.store(true, Ordering::Relaxed);
                        }
                        continue;
                    }
                };
                if from != sender {
                    continue;
                }
                last_rx.store(t4, Ordering::Relaxed);
                sender_gone.store(false, Ordering::Relaxed);
                if let Some((every, len)) = test_outage {
                    if (t4 - started) % (every.as_nanos() as i64) < (len.as_nanos() as i64) {
                        continue;
                    }
                }
                if !opener.open(&buf[..n], &mut plain) {
                    continue;
                }
                match Message::decode(&plain) {
                    Ok(Message::Audio(p)) => {
                        net.lock().unwrap().on_audio(&p);
                        // Ask for any gap right away; retries happen in the
                        // outbound loop.
                        seqs.clear();
                        {
                            let mut l = loss.lock().unwrap();
                            l.on_packet(p.seq, t4);
                            l.due(t4, &mut seqs);
                        }
                        if recovery && !seqs.is_empty() {
                            Message::Nack { session, seqs: seqs.clone() }.encode(&mut out);
                            sealer.seal(&out, &mut sealed);
                            let _ = socket.send_to(&sealed, sender);
                        }
                    }
                    Ok(Message::SetVolume { volume, muted, .. }) => lvl.set(volume, muted),
                    Ok(Message::SetChannel { channel, .. }) => lvl.set_channel(channel),
                    Ok(Message::SetMix { m, .. }) => lvl.set_mix(m),
                    Ok(Message::Layout { version, json, .. }) => {
                        // Ignore an older copy that arrived late.
                        let mut l = layout.lock().unwrap();
                        if version >= l.0 {
                            *l = (version, json);
                        }
                    }
                    Ok(Message::SysBoost { on: true, .. }) if boosted.is_none() => {
                        sys.lock().unwrap().pause(true);
                        let name = meta.lock().unwrap().name.clone();
                        let name = if name.is_empty() { crossfeed_audio::default_output_name().unwrap_or_default() } else { name };
                        boosted = sysvol::boost(&name).map(|s| (s, Instant::now()));
                    }
                    Ok(Message::SysBoost { on: false, .. }) => {
                        if let Some((saved, _)) = boosted.take() {
                            saved.restore();
                        }
                        sys.lock().unwrap().pause(false);
                    }
                    Ok(Message::SetOffset { offset_ns: ns, .. }) => {
                        offset_ns.store(ns, Ordering::Relaxed);
                        net.lock().unwrap().set_user_offset_ns(ns);
                    }
                    Ok(Message::ClockResponse { t1, t2, t3, .. }) => {
                        net.lock().unwrap().on_clock_sample(ClockSample { t1, t2, t3, t4 });
                        if let Some(w) = recorder.as_mut() {
                            use std::io::Write;
                            let _ = writeln!(w, "{t1} {t2} {t3} {t4}");
                        }
                    }
                    Ok(Message::Welcome { target_delay_ns, .. }) => {
                        net.lock().unwrap().set_target_delay_ns(target_delay_ns);
                        // The sender may raise the shared delay for a slow
                        // (Bluetooth) device: lost packets stay playable longer.
                        loss.lock().unwrap().max_age_ns = (target_delay_ns - 20_000_000).max(10_000_000);
                    }
                    Ok(Message::Group { devices, .. }) => {
                        *group.lock().unwrap() = devices;
                    }
                    _ => {}
                }
            }
            if let Some((saved, _)) = boosted.take() {
                saved.restore();
            }
        })?);
    }

    // Outbound: clock requests, keepalive, reports.
    {
        let socket = socket.try_clone()?;
        let (net, loss, stop, sender, name) = (net.clone(), loss.clone(), stop.clone(), opts.sender, opts.name.clone());
        let meta = meta.clone();
        let recovery = opts.recovery;
        let (sealer, offset_ns, lvl, sys) = (sealer.clone(), offset_ns.clone(), lvl.clone(), sys.clone());
        threads.push(std::thread::Builder::new().name("cf-recv-out".into()).spawn(move || {
            let mut out = Vec::with_capacity(128);
            let mut sealed = Vec::with_capacity(400);
            let mut send = |m: Message, out: &mut Vec<u8>| {
                m.encode(out);
                sealer.seal(out, &mut sealed);
                let _ = socket.send_to(&sealed, sender);
            };
            let mut id = 0u32;
            let mut seqs = Vec::new();
            let (mut last_sub, mut last_report) = (Instant::now(), Instant::now());
            let mut last_tick = now_ns();
            let mut last_probe = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                // During a calibration boost, log what this device actually
                // handed its speaker every 100 ms: tells a round whose clicks
                // never reached the output from one the speaker swallowed.
                if last_probe.elapsed() >= Duration::from_millis(100) {
                    last_probe = Instant::now();
                    let (peak, callbacks) = lvl.take_output_peak();
                    if sys.lock().unwrap().paused() {
                        let st = net.lock().unwrap().stats();
                        eprintln!(
                            "cal-out {name} → {:?}: peak {:.0} dBFS, {callbacks} callbacks, {:?}, volume {:.2}{}",
                            meta.lock().unwrap().name,
                            20.0 * peak.max(1e-6).log10(),
                            st.state,
                            lvl.volume(),
                            if lvl.muted() { " muted" } else { "" },
                        );
                    }
                }
                // Detect a local suspend: this loop wakes every 25 ms, so a
                // multi-second gap means the machine slept. The clock fit is
                // now off by the slept duration and the loss tracker's
                // picture of "due" packets is stale — reset both at once
                // instead of waiting for the step detector to trip.
                let now = now_ns();
                if now - last_tick > 2_000_000_000 {
                    net.lock().unwrap().reset_clock();
                    loss.lock().unwrap().reset();
                    last_sub = Instant::now() - SUBSCRIBE_INTERVAL;
                }
                last_tick = now;
                // Volume onto the OS volume of whatever output plays now
                // (re-applied when it changes or the output changes).
                {
                    let output = meta.lock().unwrap().name.clone();
                    sys.lock().unwrap().sync(&output, &lvl);
                }
                id = id.wrapping_add(1);
                send(Message::ClockRequest { session, id, t1: now_ns() }, &mut out);
                seqs.clear();
                loss.lock().unwrap().due(now_ns(), &mut seqs);
                if recovery && !seqs.is_empty() {
                    send(Message::Nack { session, seqs: seqs.clone() }, &mut out);
                }
                if last_sub.elapsed() >= SUBSCRIBE_INTERVAL {
                    last_sub = Instant::now();
                    send(Message::Subscribe { name: name.clone() }, &mut out);
                }
                if last_report.elapsed() >= REPORT_INTERVAL {
                    last_report = Instant::now();
                    let s = net.lock().unwrap().stats();
                    let user_offset_ms = offset_ns.load(Ordering::Relaxed) as f32 / 1e6;
                    let mut report = to_report(&s, &loss.lock().unwrap().stats(), user_offset_ms);
                    report.volume = lvl.volume();
                    report.muted = lvl.muted();
                    report.spectrum = lvl.bands();
                    report.channel = lvl.channel();
                    let m = meta.lock().unwrap().clone();
                    report.output_latency_ms = m.latency_ms();
                    report.transport = m.transport as u8;
                    report.output = m.name;
                    send(Message::Report { session, report }, &mut out);
                }
                std::thread::sleep(CLOCK_INTERVAL);
            }
        })?);
    }

    let advert = if opts.advertise { Advert::register(&opts.name, Role::Receiver, socket.local_addr()?.port()).ok() } else { None };
    Ok(ReceiverHandle { stop, net, loss, sealer, offset_ns, sender_gone, group, layout, level: lvl, _sys: sys, threads, socket, sender: opts.sender, playback: Mutex::new(playback), _advert: advert, _sleep: inhibit_sleep(), session })
}

pub fn to_report(s: &ReceiverStats, l: &LossStats, user_offset_ms: f32) -> Report {
    Report {
        sync_error_us: s.sync_error_us as f32,
        correction_ppm: s.correction_ppm as f32,
        drift_ppm: s.clock.drift_ppm as f32,
        buffer_ms: s.buffer_ms as f32,
        clock_jitter_us: (s.clock.jitter_ns / 1e3) as f32,
        rtt_min_us: (s.clock.rtt_min_ns as f64 / 1e3) as f32,
        user_offset_ms,
        packets: s.packets,
        late_packets: s.late_packets,
        dropped_packets: s.dropped_packets,
        missing_frames: s.missing_frames,
        resyncs: s.resyncs as u32,
        state: match s.state {
            SyncState::WaitingClock => 0,
            SyncState::WaitingStream => 1,
            SyncState::Buffering => 2,
            SyncState::Locked => 3,
            SyncState::Underrun => 4,
        },
        recovered: l.recovered,
        abandoned: l.abandoned,
        volume: 1.0,
        muted: false,
        spectrum: [0; crossfeed_core::spectrum::BANDS],
        channel: Default::default(),
        output_latency_ms: 0.0,
        transport: 0,
        output: String::new(),
        adaptive_delay_ms: s.adaptive_delay_ms as f32,
        headroom_need_ms: s.headroom_need_ms as f32,
    }
}

impl ReceiverHandle {
    pub fn stats(&self) -> ReceiverStats {
        self.net.lock().unwrap().stats()
    }

    /// Whether the sender still answers. Goes false a few seconds after its
    /// traffic stops (immediately if its port reports unreachable) and true
    /// again when a datagram from it arrives.
    pub fn sender_alive(&self) -> bool {
        !self.sender_gone.load(Ordering::Relaxed)
    }

    /// This session's local socket address, as the sender sees it. A
    /// sender-side extra output is a receiver session aimed at the local
    /// sender; matching this against a peer's address finds it there.
    pub fn local_addr(&self) -> String {
        self.socket.local_addr().map(|a| a.to_string()).unwrap_or_default()
    }

    /// Every paired device's latest report, relayed by the sender (the
    /// sender's own speakers are not included — they are the sender).
    pub fn group(&self) -> Vec<GroupDevice> {
        self.group.lock().unwrap().clone()
    }

    pub fn loss_stats(&self) -> LossStats {
        self.loss.lock().unwrap().stats()
    }

    pub fn set_user_offset_ns(&self, ns: i64) {
        self.offset_ns.store(ns, Ordering::Relaxed);
        self.net.lock().unwrap().set_user_offset_ns(ns);
    }

    pub fn set_volume(&self, volume: f32, muted: bool) {
        self.level.set(volume, muted);
    }


    /// Keep the output alive across device changes; call every few 100 ms.
    pub fn maintain(&self) {
        self.playback.lock().unwrap().maintain();
    }

    /// Choose the output device (`None` = follow the system default).
    pub fn set_output(&self, name: Option<String>) -> Result<(), Error> {
        self.playback.lock().unwrap().set_choice(name)
    }

    pub fn output_choice(&self) -> Option<String> {
        self.playback.lock().unwrap().choice().map(str::to_string)
    }

    pub fn output_name(&self) -> String {
        self.playback.lock().unwrap().name()
    }

    /// The shared room layout `(version, JSON)` from the sender; version 0
    /// until the sender has one.
    pub fn layout(&self) -> (u32, String) {
        self.layout.lock().unwrap().clone()
    }

    /// Send a layout edit made on this device to the sender, which adopts it
    /// and passes it on to every device (including back to this one).
    pub fn propose_layout(&self, json: String) -> Result<(), Error> {
        if json.len() > crossfeed_core::packet::MAX_LAYOUT_BYTES {
            return Err(format!("layout too large ({} bytes)", json.len()).into());
        }
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        Message::Layout { session: self.session, version: 0, json }.encode(&mut out);
        self.sealer.seal(&out, &mut sealed);
        self.socket.send_to(&sealed, self.sender)?;
        Ok(())
    }

    /// Why the output is not playing (device missing, stream failed), or
    /// `None` while it plays.
    pub fn output_error(&self) -> Option<String> {
        let p = self.playback.lock().unwrap();
        if p.is_playing() {
            None
        } else {
            Some(p.last_error.clone().unwrap_or_else(|| "output not available".into()))
        }
    }

    pub fn output_rate(&self) -> u32 {
        self.playback.lock().unwrap().sample_rate()
    }

    pub fn output_transport(&self) -> Transport {
        self.playback.lock().unwrap().transport()
    }

    pub fn output_latency_ms(&self) -> f64 {
        self.playback.lock().unwrap().latency_ns() as f64 / 1e6
    }

    pub fn set_channel(&self, c: crossfeed_core::packet::Channel) {
        self.level.set_channel(c);
    }

    pub fn channel(&self) -> crossfeed_core::packet::Channel {
        self.level.channel()
    }

    /// Play a free 2×2 output matrix (room surround mode).
    pub fn set_mix(&self, m: [f32; 4]) {
        self.level.set_mix(m);
    }

    pub fn volume(&self) -> (f32, bool) {
        (self.level.volume(), self.level.muted())
    }

    /// Spectrum of what this device is playing.
    pub fn spectrum(&self) -> crossfeed_core::spectrum::Bands {
        self.level.bands()
    }

    pub fn user_offset_ns(&self) -> i64 {
        self.offset_ns.load(Ordering::Relaxed)
    }
}

impl Drop for ReceiverHandle {
    fn drop(&mut self) {
        let (mut out, mut sealed) = (Vec::new(), Vec::new());
        Message::Leave.encode(&mut out);
        self.sealer.seal(&out, &mut sealed);
        let _ = self.socket.send_to(&sealed, self.sender);
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
