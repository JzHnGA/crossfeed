//! Receiver session: subscribe, synchronise the clock, play in sync.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossfeed_audio::{now_ns, open_output, Output, Route};
use crossfeed_core::loss::{LossStats, LossTracker};
use crossfeed_core::packet::{Message, Report};
use crossfeed_core::rt::{self, NetSide};
use crossfeed_core::{ClockSample, ReceiverConfig, ReceiverStats, SyncState};

use crate::discovery::{Advert, Role};
use crate::{sock, Error};

pub struct ReceiverOptions {
    pub name: String,
    pub sender: SocketAddr,
    pub output: Option<String>,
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
}

pub struct ReceiverHandle {
    stop: Arc<AtomicBool>,
    net: Arc<Mutex<NetSide>>,
    loss: Arc<Mutex<LossTracker>>,
    threads: Vec<JoinHandle<()>>,
    socket: UdpSocket,
    sender: SocketAddr,
    _output: Output,
    _advert: Option<Advert>,
    pub output_name: String,
    pub output_rate: u32,
    pub session: u32,
}

const CLOCK_INTERVAL: Duration = Duration::from_millis(25);
const SUBSCRIBE_INTERVAL: Duration = Duration::from_secs(1);
const REPORT_INTERVAL: Duration = Duration::from_millis(200);

pub fn start_receiver(opts: ReceiverOptions) -> Result<ReceiverHandle, Error> {
    let socket = sock::udp(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))?;
    let mut buf = [0u8; 2048];
    let mut out = Vec::with_capacity(128);

    // Handshake: subscribe until the sender welcomes us (≤ 5 s).
    let deadline = Instant::now() + Duration::from_secs(5);
    let (session, rate, channels, delay) = loop {
        if Instant::now() > deadline {
            return Err(format!("no answer from sender at {}", opts.sender).into());
        }
        Message::Subscribe { name: opts.name.clone() }.encode(&mut out);
        socket.send_to(&out, opts.sender)?;
        let t = Instant::now();
        let mut got = None;
        while t.elapsed() < Duration::from_millis(500) {
            if let Ok((n, from)) = socket.recv_from(&mut buf) {
                if from == opts.sender {
                    if let Ok(Message::Welcome { session, sample_rate, channels, target_delay_ns }) = Message::decode(&buf[..n]) {
                        got = Some((session, sample_rate, channels, target_delay_ns));
                        break;
                    }
                }
            }
        }
        if let Some(g) = got {
            break g;
        }
    };

    let device = open_output(opts.output.as_deref())?;
    let output_name = device.name().to_string();
    let output_rate = device.sample_rate();
    let mut cfg = ReceiverConfig::new(rate, channels as usize, output_rate);
    cfg.target_delay_ns = delay;
    cfg.user_offset_ns = opts.user_offset_ns;
    let (net, mut audio) = rt::split(cfg, false);
    let gain = opts.gain;
    let output = device.start(opts.route, move |b, t| {
        audio.render(b, t);
        if gain != 1.0 {
            b.iter_mut().for_each(|x| *x *= gain);
        }
    })?;
    let net = Arc::new(Mutex::new(net));
    // Lost packets stay playable for about the shared delay; stop asking
    // 20 ms before they would be due.
    let loss = Arc::new(Mutex::new(LossTracker::new(delay - 20_000_000)));
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();

    // Inbound: audio, clock replies, welcome updates.
    {
        let socket = socket.try_clone()?;
        let (net, loss, stop, sender) = (net.clone(), loss.clone(), stop.clone(), opts.sender);
        let (test_outage, recovery) = (opts.test_outage, opts.recovery);
        threads.push(std::thread::Builder::new().name("cf-recv-in".into()).spawn(move || {
            let mut buf = [0u8; 2048];
            let mut seqs = Vec::new();
            let mut out = Vec::with_capacity(300);
            let started = now_ns();
            while !stop.load(Ordering::Relaxed) {
                let Ok((n, from)) = socket.recv_from(&mut buf) else { continue };
                let t4 = now_ns();
                if from != sender {
                    continue;
                }
                if let Some((every, len)) = test_outage {
                    if (t4 - started) % (every.as_nanos() as i64) < (len.as_nanos() as i64) {
                        continue;
                    }
                }
                match Message::decode(&buf[..n]) {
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
                            let _ = socket.send_to(&out, sender);
                        }
                    }
                    Ok(Message::ClockResponse { t1, t2, t3, .. }) => {
                        net.lock().unwrap().on_clock_sample(ClockSample { t1, t2, t3, t4 })
                    }
                    Ok(Message::Welcome { target_delay_ns, .. }) => net.lock().unwrap().set_target_delay_ns(target_delay_ns),
                    _ => {}
                }
            }
        })?);
    }

    // Outbound: clock requests, keepalive, reports.
    {
        let socket = socket.try_clone()?;
        let (net, loss, stop, sender, name) = (net.clone(), loss.clone(), stop.clone(), opts.sender, opts.name.clone());
        let recovery = opts.recovery;
        let user_offset_ms = opts.user_offset_ns as f32 / 1e6;
        threads.push(std::thread::Builder::new().name("cf-recv-out".into()).spawn(move || {
            let mut out = Vec::with_capacity(128);
            let mut id = 0u32;
            let mut seqs = Vec::new();
            let (mut last_sub, mut last_report) = (Instant::now(), Instant::now());
            while !stop.load(Ordering::Relaxed) {
                id = id.wrapping_add(1);
                Message::ClockRequest { session, id, t1: now_ns() }.encode(&mut out);
                let _ = socket.send_to(&out, sender);
                seqs.clear();
                loss.lock().unwrap().due(now_ns(), &mut seqs);
                if recovery && !seqs.is_empty() {
                    Message::Nack { session, seqs: seqs.clone() }.encode(&mut out);
                    let _ = socket.send_to(&out, sender);
                }
                if last_sub.elapsed() >= SUBSCRIBE_INTERVAL {
                    last_sub = Instant::now();
                    Message::Subscribe { name: name.clone() }.encode(&mut out);
                    let _ = socket.send_to(&out, sender);
                }
                if last_report.elapsed() >= REPORT_INTERVAL {
                    last_report = Instant::now();
                    let s = net.lock().unwrap().stats();
                    let report = to_report(&s, &loss.lock().unwrap().stats(), user_offset_ms);
                    Message::Report { session, report }.encode(&mut out);
                    let _ = socket.send_to(&out, sender);
                }
                std::thread::sleep(CLOCK_INTERVAL);
            }
        })?);
    }

    let advert = if opts.advertise { Advert::register(&opts.name, Role::Receiver, socket.local_addr()?.port()).ok() } else { None };
    Ok(ReceiverHandle { stop, net, loss, threads, socket, sender: opts.sender, _output: output, _advert: advert, output_name, output_rate, session })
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
    }
}

impl ReceiverHandle {
    pub fn stats(&self) -> ReceiverStats {
        self.net.lock().unwrap().stats()
    }

    pub fn loss_stats(&self) -> LossStats {
        self.loss.lock().unwrap().stats()
    }

    pub fn set_user_offset_ns(&self, ns: i64) {
        self.net.lock().unwrap().set_user_offset_ns(ns);
    }
}

impl Drop for ReceiverHandle {
    fn drop(&mut self) {
        let mut out = Vec::new();
        Message::Leave.encode(&mut out);
        let _ = self.socket.send_to(&out, self.sender);
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}
