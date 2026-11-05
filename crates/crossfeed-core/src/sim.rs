//! Discrete-event simulation of a Crossfeed session, used to prove sync
//! accuracy without hardware.
//!
//! * Every device has its own clock with an offset and a drift in ppm. Its
//!   ADC/DAC is clocked from that clock, so audio rates drift too.
//! * Packets travel through a network model with base delay, exponential
//!   jitter, spikes and loss; clock exchanges use the same model each way.
//! * The sender captures an analytic multi-tone signal, so the ideal output
//!   at any instant can be computed exactly.
//!
//! **Measurement.** Each receiver's DAC output is compared with the ideal
//! signal in 50 ms windows. A Gauss–Newton fit finds the time shift between
//! them; that shift is the device's true playback error (ground truth, not
//! the receiver's own estimate). The difference between two receivers'
//! errors in the same window is the inter-device sync error you would hear.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::rc::Rc;

use crate::clock::ClockSample;
use crate::packet::{Codec, Message};
use crate::packet::AudioPacket;
use crate::receiver::{Receiver, ReceiverConfig, ReceiverStats};
use crate::rt::{self, AudioSide, NetSide};

/// Either the single-threaded receiver or the real-time split pair, so the
/// simulator can prove both produce identical output.
#[allow(clippy::large_enum_variant)]
enum Rx {
    Single(Receiver),
    Split(Box<(NetSide, AudioSide)>),
}

impl Rx {
    fn on_audio(&mut self, p: &AudioPacket) {
        match self {
            Rx::Single(r) => r.on_audio(p),
            Rx::Split(s) => s.0.on_audio(p),
        }
    }
    fn on_clock_sample(&mut self, c: ClockSample) {
        match self {
            Rx::Single(r) => r.on_clock_sample(c),
            Rx::Split(s) => s.0.on_clock_sample(c),
        }
    }
    fn render(&mut self, out: &mut [f32], t: i64) {
        match self {
            Rx::Single(r) => r.render(out, t),
            Rx::Split(s) => s.1.render(out, t),
        }
    }
    fn stats(&mut self) -> ReceiverStats {
        match self {
            Rx::Single(r) => r.stats(),
            Rx::Split(s) => s.0.stats(),
        }
    }
}
use crate::loss::{LossStats, LossTracker};
use crate::rng::Rng;
use crate::sender::Sender;

#[derive(Clone, Debug)]
pub struct NetConfig {
    pub base_delay_ms: f64,
    /// Mean of the exponential queueing delay added to each packet.
    pub jitter_ms: f64,
    pub spike_probability: f64,
    pub spike_max_ms: f64,
    pub loss: f64,
    /// Average number of link outages per second (Wi-Fi radio dozing or
    /// roaming); every packet in either direction is lost during one.
    pub burst_rate_hz: f64,
    /// Mean outage length (exponentially distributed).
    pub burst_mean_ms: f64,
}

impl NetConfig {
    pub fn wired() -> Self {
        Self { base_delay_ms: 0.4, jitter_ms: 0.15, spike_probability: 0.0, spike_max_ms: 0.0, loss: 0.0, burst_rate_hz: 0.0, burst_mean_ms: 0.0 }
    }

    pub fn wifi() -> Self {
        Self { base_delay_ms: 2.0, jitter_ms: 2.5, spike_probability: 0.01, spike_max_ms: 40.0, loss: 0.0, burst_rate_hz: 0.0, burst_mean_ms: 0.0 }
    }

    fn sample(&self, rng: &mut Rng) -> Option<f64> {
        if rng.chance(self.loss) {
            return None;
        }
        let mut d = self.base_delay_ms + rng.exp(self.jitter_ms);
        if rng.chance(self.spike_probability) {
            d += rng.uniform() * self.spike_max_ms;
        }
        Some(d * 1e6)
    }
}

#[derive(Clone, Debug)]
pub struct DeviceConfig {
    pub name: String,
    pub clock_offset_s: f64,
    pub clock_ppm: f64,
    pub net: NetConfig,
    pub output_rate: u32,
    pub period_frames: usize,
    /// Latency between the reported presentation time and the true DAC time
    /// that the device does *not* know about (what calibration measures).
    pub hidden_latency_ms: f64,
    /// Latency the audio API reports correctly.
    pub output_latency_ms: f64,
    /// Standard deviation of presentation-timestamp noise.
    pub timestamp_jitter_us: f64,
    pub user_offset_ms: f64,
    /// Output underrun at (seconds, ms): from then on every frame reaches
    /// the DAC this much later, and the driver's timestamps say so.
    pub glitch: Option<(f64, f64)>,
}

#[derive(Clone, Debug)]
pub struct SimConfig {
    pub seed: u64,
    pub duration_s: f64,
    pub warmup_s: f64,
    pub sample_rate: u32,
    pub target_delay_ms: f64,
    pub codec: Codec,
    pub sender_clock_ppm: f64,
    pub sender_clock_offset_s: f64,
    pub capture_period_frames: usize,
    pub capture_timestamp_jitter_us: f64,
    pub clock_exchange_interval_ms: f64,
    pub receivers: Vec<DeviceConfig>,
    /// Run receivers through [`crate::rt::split`] instead of [`Receiver`].
    pub threaded: bool,
    /// Receivers NACK lost packets and the sender retransmits them.
    pub recovery: bool,
}

impl SimConfig {
    /// One wired receiver at 48 kHz and one Wi-Fi receiver at 44.1 kHz with
    /// opposite drifts.
    pub fn two_room_default() -> Self {
        Self {
            seed: 1,
            duration_s: 40.0,
            warmup_s: 10.0,
            sample_rate: 48_000,
            target_delay_ms: 150.0,
            codec: Codec::PcmS16,
            sender_clock_ppm: 12.0,
            sender_clock_offset_s: 86_400.0,
            capture_period_frames: 480,
            capture_timestamp_jitter_us: 20.0,
            threaded: false,
            recovery: false,
            clock_exchange_interval_ms: 25.0,
            receivers: vec![
                DeviceConfig {
                    name: "wired-48k".into(),
                    clock_offset_s: 1_234.5,
                    clock_ppm: -38.0,
                    net: NetConfig::wired(),
                    output_rate: 48_000,
                    period_frames: 256,
                    hidden_latency_ms: 0.0,
                    output_latency_ms: 6.0,
                    timestamp_jitter_us: 20.0,
                    user_offset_ms: 0.0,
                    glitch: None,
                },
                DeviceConfig {
                    name: "wifi-44k1".into(),
                    clock_offset_s: 98_765.4,
                    clock_ppm: 61.0,
                    net: NetConfig::wifi(),
                    output_rate: 44_100,
                    period_frames: 441,
                    hidden_latency_ms: 0.0,
                    output_latency_ms: 14.0,
                    timestamp_jitter_us: 50.0,
                    user_offset_ms: 0.0,
                    glitch: None,
                },
            ],
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ErrorStats {
    pub windows: usize,
    pub mean_us: f64,
    pub rms_us: f64,
    pub max_abs_us: f64,
}

impl ErrorStats {
    fn from(values: &[f64]) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        let n = values.len() as f64;
        Self {
            windows: values.len(),
            mean_us: values.iter().sum::<f64>() / n,
            rms_us: (values.iter().map(|v| v * v).sum::<f64>() / n).sqrt(),
            max_abs_us: values.iter().fold(0.0, |m, v| m.max(v.abs())),
        }
    }
}

#[derive(Clone, Debug)]
pub struct DeviceReport {
    pub name: String,
    /// True playback error vs the ideal schedule (positive = early).
    pub error: ErrorStats,
    pub true_drift_ppm: f64,
    pub estimated_drift_ppm: f64,
    pub stats: crate::receiver::ReceiverStats,
    pub loss: LossStats,
    /// (seconds, true error µs) for every measured window, warm-up included.
    pub series: Vec<(f64, f64)>,
    /// True error measured on the snapshot window alone (µs, positive = early).
    pub snapshot_error_us: Option<f64>,
}

/// What every speaker actually emitted over one shared window of true time,
/// aligned so that t = 0 is where a burst onset *should* be heard.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// Start of the window relative to the ideal onset, in seconds (negative).
    pub start_s: f64,
    pub sample_rate: u32,
    /// The ideal output (what perfect sync sounds like).
    pub reference: Vec<f32>,
    /// One trace per device, same grid as `reference`.
    pub devices: Vec<Vec<f32>>,
}

#[derive(Clone, Debug)]
pub struct PairReport {
    pub a: String,
    pub b: String,
    /// Difference of true errors, a − b, per window.
    pub error: ErrorStats,
}

#[derive(Clone, Debug)]
pub struct SimReport {
    pub devices: Vec<DeviceReport>,
    pub pairs: Vec<PairReport>,
    pub snapshot: Snapshot,
}

impl std::fmt::Display for SimReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{:<12} {:>9} {:>9} {:>9} {:>11} {:>11} {:>8} {:>7}", "device", "mean µs", "rms µs", "max µs", "drift ppm", "est. ppm", "missing", "resync")?;
        for d in &self.devices {
            writeln!(
                f,
                "{:<12} {:>9.2} {:>9.2} {:>9.2} {:>11.2} {:>11.2} {:>8} {:>7}",
                d.name, d.error.mean_us, d.error.rms_us, d.error.max_abs_us, d.true_drift_ppm, d.estimated_drift_ppm, d.stats.missing_frames, d.stats.resyncs
            )?;
        }
        for p in &self.pairs {
            writeln!(
                f,
                "sync {} ↔ {}: rms {:.2} µs, max {:.2} µs over {} windows",
                p.a, p.b, p.error.rms_us, p.error.max_abs_us, p.error.windows
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct DeviceClock {
    offset_ns: f64,
    rate: f64,
}

impl DeviceClock {
    fn new(offset_s: f64, ppm: f64) -> Self {
        Self { offset_ns: offset_s * 1e9, rate: 1.0 + ppm * 1e-6 }
    }
    fn local(&self, t: f64) -> f64 {
        self.offset_ns + t * self.rate
    }
    fn true_at(&self, local: f64) -> f64 {
        (local - self.offset_ns) / self.rate
    }
}

/// Analytic test signal: incommensurate tones, 97 Hz – 3.1 kHz.
const TONES: [(f64, f64); 8] = [
    (97.0, 0.3),
    (211.0, 1.1),
    (389.0, 2.0),
    (601.0, 0.7),
    (997.0, 2.9),
    (1499.0, 4.1),
    (2203.0, 5.3),
    (3109.0, 0.2),
];
const AMP: f64 = 0.1;

/// Transient "hi-hat": a decaying 5.2 kHz burst every [`BEAT_S`]. It sits
/// above every tone, so it stands out in a spectrogram and makes timing
/// differences between devices visible. It starts at sin(0) = 0, so the
/// signal stays continuous.
pub const BEAT_S: f64 = 0.25;
const BURST_HZ: f64 = 5200.0;
const BURST_AMP: f64 = 0.2;
const BURST_DECAY_S: f64 = 0.005;

fn burst(t: f64) -> (f64, f64) {
    let tau = t.rem_euclid(BEAT_S);
    let w = 2.0 * std::f64::consts::PI * BURST_HZ;
    let e = BURST_AMP * (-tau / BURST_DECAY_S).exp();
    let (s, c) = (w * tau).sin_cos();
    (e * s, e * (w * c - s / BURST_DECAY_S))
}

/// Exact ideal output at stream time `t` seconds.
pub fn signal(t: f64) -> f64 {
    TONES.iter().map(|&(f, ph)| (2.0 * std::f64::consts::PI * f * t + ph).sin()).sum::<f64>() * AMP + burst(t).0
}

fn signal_deriv(t: f64) -> f64 {
    TONES
        .iter()
        .map(|&(f, ph)| 2.0 * std::f64::consts::PI * f * (2.0 * std::f64::consts::PI * f * t + ph).cos())
        .sum::<f64>()
        * AMP
        + burst(t).1
}

/// Estimate shift `d` (seconds) such that `y[k] ≈ signal(u[k] + d)`;
/// `None` if the window does not contain the signal.
pub fn estimate_shift(u: &[f64], y: &[f64], guess: Option<f64>) -> Option<f64> {
    let energy: f64 = y.iter().map(|v| v * v).sum::<f64>() / y.len() as f64;
    if energy < 1e-4 {
        return None;
    }
    let cost = |d: f64| -> f64 { u.iter().zip(y).step_by(4).map(|(&t, &v)| (v - signal(t + d)).powi(2)).sum() };
    let mut d = match guess {
        Some(g) => g,
        None => {
            // Coarse search ±10 ms in 10 µs steps (Newton's basin for the
            // highest tone is ±80 µs).
            let mut best = (f64::MAX, 0.0);
            let mut s = -10e-3;
            while s <= 10e-3 {
                let c = cost(s);
                if c < best.0 {
                    best = (c, s);
                }
                s += 10e-6;
            }
            best.1
        }
    };
    for _ in 0..6 {
        let (mut num, mut den) = (0.0, 0.0);
        for (&t, &v) in u.iter().zip(y) {
            let r = v - signal(t + d);
            let j = signal_deriv(t + d);
            num += r * j;
            den += j * j;
        }
        let step = num / den;
        d += step;
        if step.abs() < 1e-10 {
            break;
        }
    }
    // Reject fits that did not explain the signal (e.g. window with a gap).
    let resid: f64 = u.iter().zip(y).map(|(&t, &v)| (v - signal(t + d)).powi(2)).sum::<f64>() / y.len() as f64;
    (resid < energy * 0.01).then_some(d)
}

enum Event {
    Capture { k: u64 },
    Deliver { r: usize, bytes: Rc<Vec<u8>> },
    NackAtSender { r: usize, seqs: Vec<u32> },
    PingSend { r: usize },
    PingAtSender { r: usize, t1: i64 },
    PongAtReceiver { r: usize, t1: i64, t2: i64, t3: i64 },
    Render { r: usize, k: u64 },
}

struct Queue {
    heap: BinaryHeap<Reverse<(i64, u64)>>,
    events: std::collections::HashMap<u64, Event>,
    seq: u64,
}

impl Queue {
    fn push(&mut self, t: f64, e: Event) {
        self.seq += 1;
        self.heap.push(Reverse((t.round() as i64, self.seq)));
        self.events.insert(self.seq, e);
    }
    fn pop(&mut self) -> Option<(i64, Event)> {
        let Reverse((t, id)) = self.heap.pop()?;
        Some((t, self.events.remove(&id).unwrap()))
    }
}

struct SimDevice {
    cfg: DeviceConfig,
    clock: DeviceClock,
    rx: Rx,
    render_start_local: f64,
    ping_id: u32,
    // analysis
    win_u: Vec<f64>,
    win_y: Vec<f64>,
    win_t: f64,
    last_shift: Option<f64>,
    shifts: Vec<(i64, f64)>,
    buf: Vec<f32>,
    /// (true time ns, stream time s, output sample) inside the snapshot window.
    snap: Vec<(f64, f64, f64)>,
    tracker: LossTracker,
    next_outage: f64,
    outage_end: f64,
    /// Separate stream so outages fall at the same times whether or not
    /// recovery traffic consumes random numbers (fair A/B comparisons).
    outage_rng: Rng,
}

impl SimDevice {
    /// One trip over this device's link at true time `t`: delay in ns, or
    /// `None` if the packet is lost.
    fn link(&mut self, t: f64, rng: &mut Rng) -> Option<f64> {
        let n = &self.cfg.net;
        if n.burst_rate_hz > 0.0 && t >= self.next_outage {
            self.outage_end = self.next_outage + self.outage_rng.exp(n.burst_mean_ms * 1e6);
            self.next_outage = self.outage_end + self.outage_rng.exp(1e9 / n.burst_rate_hz);
        }
        if t < self.outage_end {
            return None;
        }
        n.sample(rng)
    }

    fn nacks(&mut self, r: usize, t: f64, rng: &mut Rng, q: &mut Queue) {
        let mut seqs = Vec::new();
        self.tracker.due(self.clock.local(t) as i64, &mut seqs);
        if !seqs.is_empty() {
            if let Some(delay) = self.link(t, rng) {
                q.push(t + delay, Event::NackAtSender { r, seqs });
            }
        }
    }
}

const SNAP_PRE_S: f64 = 0.008;
const SNAP_POST_S: f64 = 0.032;
const SNAP_RATE: u32 = 48_000;

const WINDOW_NS: f64 = 50e6;

pub fn run(cfg: &SimConfig) -> SimReport {
    let mut rng = Rng::new(cfg.seed);
    let rate = cfg.sample_rate as f64;
    let ch = 2usize;
    let sender_clock = DeviceClock::new(cfg.sender_clock_offset_s, cfg.sender_clock_ppm);
    let mut sender = Sender::new(0xC0FFEE, cfg.sample_rate, ch as u8, cfg.codec);
    let capture_start_local = sender_clock.local(0.0);
    let target_delay_ns = (cfg.target_delay_ms * 1e6) as i64;

    let mut q = Queue { heap: BinaryHeap::new(), events: Default::default(), seq: 0 };
    let mut devices: Vec<SimDevice> = cfg
        .receivers
        .iter()
        .enumerate()
        .map(|(r, d)| {
            let clock = DeviceClock::new(d.clock_offset_s, d.clock_ppm);
            let mut rc = ReceiverConfig::new(cfg.sample_rate, ch, d.output_rate);
            rc.target_delay_ns = target_delay_ns;
            rc.user_offset_ns = (d.user_offset_ms * 1e6) as i64;
            // Start receivers at staggered moments.
            let start = 3e6 * r as f64 + 1e6;
            q.push(start, Event::PingSend { r });
            q.push(start, Event::Render { r, k: 0 });
            SimDevice {
                cfg: d.clone(),
                clock,
                rx: if cfg.threaded { Rx::Split(Box::new(rt::split(rc, false))) } else { Rx::Single(Receiver::new(rc)) },
                render_start_local: clock.local(start),
                ping_id: 0,
                win_u: Vec::new(),
                win_y: Vec::new(),
                win_t: 0.0,
                last_shift: None,
                shifts: Vec::new(),
                buf: vec![0.0; d.period_frames * ch],
                snap: Vec::new(),
                tracker: LossTracker::new(target_delay_ns - 20_000_000),
                next_outage: f64::INFINITY,
                outage_end: 0.0,
                outage_rng: Rng::new(cfg.seed ^ (0x5EED_0000 + r as u64)),
            }
        })
        .collect();
    q.push(sender_clock.true_at(capture_start_local + cfg.capture_period_frames as f64 * 1e9 / rate), Event::Capture { k: 0 });

    for d in devices.iter_mut() {
        if d.cfg.net.burst_rate_hz > 0.0 {
            d.next_outage = d.outage_rng.exp(1e9 / d.cfg.net.burst_rate_hz);
        }
    }
    let end_ns = cfg.duration_s * 1e9;
    // Sender's retransmission history, indexed by seq.
    const HISTORY: usize = 1024;
    let mut history: Vec<Option<(u32, Rc<Vec<u8>>)>> = vec![None; HISTORY];
    // Snapshot: the last burst whose window ends ≥ 0.5 s before the end.
    let u_of = |tau: f64| (sender_clock.local(tau) - target_delay_ns as f64 - capture_start_local) / 1e9;
    let onset_u = ((u_of(end_ns - 0.5e9) - SNAP_POST_S) / BEAT_S).floor() * BEAT_S;
    let onset_tau = sender_clock.true_at(onset_u * 1e9 + target_delay_ns as f64 + capture_start_local);
    let (snap_lo, snap_hi) = (onset_tau - SNAP_PRE_S * 1e9 - 1e6, onset_tau + SNAP_POST_S * 1e9 + 1e6);
    let mut packets = Vec::new();
    let mut wire = Vec::new();
    let mut capture_buf = vec![0.0f32; cfg.capture_period_frames * ch];

    while let Some((t, ev)) = q.pop() {
        let t = t as f64;
        if t > end_ns {
            break;
        }
        match ev {
            Event::Capture { k } => {
                let p = cfg.capture_period_frames as u64;
                let first = k * p;
                for i in 0..p as usize {
                    let v = signal((first + i as u64) as f64 / rate) as f32;
                    capture_buf[i * ch] = v;
                    capture_buf[i * ch + 1] = v;
                }
                let first_local = capture_start_local + first as f64 * 1e9 / rate;
                let ts = first_local + rng.normal(cfg.capture_timestamp_jitter_us * 1e3);
                packets.clear();
                sender.push(&capture_buf, ts.round() as i64, &mut packets);
                for pkt in &packets {
                    Message::Audio(pkt.clone()).encode(&mut wire);
                    let bytes = Rc::new(wire.clone());
                    history[pkt.seq as usize % HISTORY] = Some((pkt.seq, bytes.clone()));
                    for (r, d) in devices.iter_mut().enumerate() {
                        if let Some(delay) = d.link(t, &mut rng) {
                            q.push(t + delay, Event::Deliver { r, bytes: bytes.clone() });
                        }
                    }
                }
                let next_local = capture_start_local + ((k + 2) * p) as f64 * 1e9 / rate;
                q.push(sender_clock.true_at(next_local), Event::Capture { k: k + 1 });
            }
            Event::Deliver { r, bytes } => {
                if let Ok(Message::Audio(p)) = Message::decode(&bytes) {
                    let d = &mut devices[r];
                    d.rx.on_audio(&p);
                    if cfg.recovery {
                        d.tracker.on_packet(p.seq, d.clock.local(t) as i64);
                        d.nacks(r, t, &mut rng, &mut q);
                    }
                }
            }
            Event::NackAtSender { r, seqs } => {
                for s in seqs {
                    if let Some((seq, bytes)) = &history[s as usize % HISTORY] {
                        if *seq == s {
                            if let Some(delay) = devices[r].link(t, &mut rng) {
                                q.push(t + delay, Event::Deliver { r, bytes: bytes.clone() });
                            }
                        }
                    }
                }
            }
            Event::PingSend { r } => {
                let d = &mut devices[r];
                let t1 = d.clock.local(t).round() as i64;
                d.ping_id += 1;
                if cfg.recovery {
                    d.nacks(r, t, &mut rng, &mut q);
                }
                if let Some(delay) = d.link(t, &mut rng) {
                    q.push(t + delay, Event::PingAtSender { r, t1 });
                }
                q.push(t + cfg.clock_exchange_interval_ms * 1e6, Event::PingSend { r });
            }
            Event::PingAtSender { r, t1 } => {
                let proc_ns = 20_000.0 + rng.exp(10_000.0);
                let t2 = sender_clock.local(t).round() as i64;
                let t3 = sender_clock.local(t + proc_ns).round() as i64;
                if let Some(delay) = devices[r].link(t, &mut rng) {
                    q.push(t + proc_ns + delay, Event::PongAtReceiver { r, t1, t2, t3 });
                }
            }
            Event::PongAtReceiver { r, t1, t2, t3 } => {
                let d = &mut devices[r];
                let t4 = d.clock.local(t).round() as i64;
                d.rx.on_clock_sample(ClockSample { t1, t2, t3, t4 });
            }
            Event::Render { r, k } => {
                let d = &mut devices[r];
                let out_rate = d.cfg.output_rate as f64;
                let period = d.cfg.period_frames;
                let req_local = d.render_start_local + (k * period as u64) as f64 * 1e9 / out_rate;
                let shift = match d.cfg.glitch {
                    Some((at, ms)) if t >= at * 1e9 => ms * 1e6,
                    _ => 0.0,
                };
                let reported = req_local + shift + d.cfg.output_latency_ms * 1e6 + rng.normal(d.cfg.timestamp_jitter_us * 1e3);
                d.rx.render(&mut d.buf, reported.round() as i64);

                // True DAC emission of each frame.
                let dac_local0 = req_local + shift + (d.cfg.output_latency_ms + d.cfg.hidden_latency_ms) * 1e6;
                for j in 0..period {
                    let tau = d.clock.true_at(dac_local0 + j as f64 * 1e9 / out_rate);
                    // Stream time that should be audible at tau (the shared
                    // schedule; user trims are expected to cancel hidden
                    // latency, so they are deliberately not included).
                    let u = (sender_clock.local(tau) - target_delay_ns as f64 - capture_start_local) / 1e9;
                    if d.win_u.is_empty() {
                        d.win_t = tau;
                    }
                    d.win_u.push(u);
                    d.win_y.push(d.buf[j * ch] as f64);
                    if (snap_lo..snap_hi).contains(&tau) {
                        d.snap.push((tau, u, d.buf[j * ch] as f64));
                    }
                    if tau - d.win_t >= WINDOW_NS {
                        // Track from the previous window; if that fails (e.g.
                        // the device moved by more than Newton's basin),
                        // fall back to a full coarse search.
                        let shift = estimate_shift(&d.win_u, &d.win_y, d.last_shift)
                            .or_else(|| d.last_shift.and_then(|_| estimate_shift(&d.win_u, &d.win_y, None)));
                        d.last_shift = shift.or(d.last_shift);
                        if let Some(s) = shift {
                            d.shifts.push(((d.win_t / WINDOW_NS) as i64, s * 1e6));
                        }
                        d.win_u.clear();
                        d.win_y.clear();
                    }
                }
                let next_local = d.render_start_local + ((k + 1) * period as u64) as f64 * 1e9 / out_rate;
                q.push(d.clock.true_at(next_local), Event::Render { r, k: k + 1 });
            }
        }
    }

    let warm = (cfg.warmup_s * 1e9 / WINDOW_NS) as i64;
    let reports: Vec<DeviceReport> = devices
        .iter_mut()
        .map(|d| {
            let vals: Vec<f64> = d.shifts.iter().filter(|(w, _)| *w >= warm).map(|&(_, v)| v).collect();
            let stats = d.rx.stats();
            DeviceReport {
                name: d.cfg.name.clone(),
                error: ErrorStats::from(&vals),
                true_drift_ppm: (sender_clock.rate / d.clock.rate - 1.0) * 1e6,
                estimated_drift_ppm: stats.clock.drift_ppm,
                stats,
                loss: d.tracker.stats(),
                series: d.shifts.iter().map(|&(w, v)| (w as f64 * WINDOW_NS / 1e9, v)).collect(),
                snapshot_error_us: {
                    let u: Vec<f64> = d.snap.iter().map(|s| s.1).collect();
                    let y: Vec<f64> = d.snap.iter().map(|s| s.2).collect();
                    (y.len() > 100).then(|| estimate_shift(&u, &y, None)).flatten().map(|v| v * 1e6)
                },
            }
        })
        .collect();

    let mut pairs = Vec::new();
    for a in 0..devices.len() {
        for b in a + 1..devices.len() {
            let mut diffs = Vec::new();
            for &(w, ea) in devices[a].shifts.iter().filter(|(w, _)| *w >= warm) {
                if let Some(&(_, eb)) = devices[b].shifts.iter().find(|(wb, _)| *wb == w) {
                    diffs.push(ea - eb);
                }
            }
            pairs.push(PairReport { a: devices[a].cfg.name.clone(), b: devices[b].cfg.name.clone(), error: ErrorStats::from(&diffs) });
        }
    }
    // Resample every device's emitted audio onto one true-time grid.
    let n = ((SNAP_PRE_S + SNAP_POST_S) * SNAP_RATE as f64) as usize;
    let grid = |k: usize| onset_tau + (k as f64 / SNAP_RATE as f64 - SNAP_PRE_S) * 1e9;
    let reference = (0..n).map(|k| signal(u_of(grid(k))) as f32).collect();
    let traces = devices
        .iter()
        .map(|d| {
            let mut j = 0;
            (0..n)
                .map(|k| {
                    let t = grid(k);
                    while j + 2 < d.snap.len() && d.snap[j + 1].0 < t {
                        j += 1;
                    }
                    match (d.snap.get(j), d.snap.get(j + 1)) {
                        (Some(a), Some(b)) if b.0 > a.0 && (a.0..=b.0).contains(&t) => {
                            (a.2 + (b.2 - a.2) * (t - a.0) / (b.0 - a.0)) as f32
                        }
                        _ => 0.0,
                    }
                })
                .collect()
        })
        .collect();
    let snapshot = Snapshot { start_s: -SNAP_PRE_S, sample_rate: SNAP_RATE, reference, devices: traces };
    SimReport { devices: reports, pairs, snapshot }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_estimator_recovers_known_offset() {
        let u: Vec<f64> = (0..2400).map(|k| 10.0 + k as f64 / 48_000.0).collect();
        let y: Vec<f64> = u.iter().map(|&t| signal(t + 137e-6)).collect();
        let d = estimate_shift(&u, &y, None).unwrap();
        assert!((d - 137e-6).abs() < 1e-8, "{d}");
    }

    /// The headline requirement: two receivers with different clocks,
    /// networks and output rates stay within 0.1 ms of each other.
    #[test]
    fn two_rooms_stay_within_100us() {
        let report = run(&SimConfig::two_room_default());
        println!("{report}");
        for d in &report.devices {
            assert!(d.error.windows > 400, "{} measured only {} windows", d.name, d.error.windows);
            assert!(d.error.max_abs_us < 100.0, "{} absolute error {:.1} µs", d.name, d.error.max_abs_us);
            assert!((d.estimated_drift_ppm - d.true_drift_ppm).abs() < 3.0, "{} drift estimate off", d.name);
            assert_eq!(d.stats.missing_frames, 0, "{} had dropouts", d.name);
        }
        for p in &report.pairs {
            assert!(p.error.max_abs_us < 100.0, "pair error {:.1} µs", p.error.max_abs_us);
        }
    }

    /// Joining must not mean audibly converging: from the first audible
    /// window, wired stays tight and Wi-Fi stays well under a millisecond.
    #[test]
    fn starts_close_to_sync() {
        for seed in 1..=4 {
            let mut cfg = SimConfig::two_room_default();
            cfg.seed = seed;
            cfg.duration_s = 12.0;
            cfg.warmup_s = 0.0;
            let r = run(&cfg);
            assert!(r.devices[0].error.max_abs_us < 50.0, "seed {seed} wired startup\n{r}");
            assert!(r.devices[1].error.max_abs_us < 400.0, "seed {seed} wifi startup\n{r}");
            // Playback waits for the clock: about 2–4 s after joining.
            let first = r.devices[1].series.first().unwrap().0;
            assert!((1.5..5.0).contains(&first), "seed {seed} first audio at {first} s");
        }
    }

    /// The lock-free two-thread receiver is bit-identical to the
    /// single-threaded one.
    #[test]
    fn threaded_split_is_equivalent() {
        let mut cfg = SimConfig::two_room_default();
        cfg.duration_s = 12.0;
        cfg.receivers[1].net.loss = 0.01;
        let a = run(&cfg);
        cfg.threaded = true;
        let b = run(&cfg);
        assert_eq!(a.snapshot.devices, b.snapshot.devices);
        for (x, y) in a.devices.iter().zip(&b.devices) {
            assert_eq!(x.series, y.series);
            assert_eq!(x.stats.missing_frames, y.stats.missing_frames);
        }
    }

    /// Wi-Fi-style outages (every ~2 s, mean 40 ms) are recovered by NACK
    /// retransmission: almost no audible loss, no re-seeks, sync unchanged.
    #[test]
    fn nack_recovers_burst_loss() {
        let mut cfg = SimConfig::two_room_default();
        cfg.duration_s = 40.0;
        cfg.receivers[1].net.burst_rate_hz = 0.5;
        cfg.receivers[1].net.burst_mean_ms = 40.0;
        let lossy = run(&cfg);
        cfg.recovery = true;
        let fixed = run(&cfg);
        let (a, b) = (&lossy.devices[1], &fixed.devices[1]);
        println!("without recovery: {} frames missing\nwith recovery: {} missing, {:?}\n{fixed}", a.stats.missing_frames, b.stats.missing_frames, b.loss);
        assert!(a.stats.missing_frames > 5_000, "test needs real outages");
        assert!(b.stats.missing_frames * 20 < a.stats.missing_frames, "recovery must remove ≥95 % of loss");
        assert!(b.loss.recovered > 0);
        assert_eq!(b.stats.resyncs, 0);
        assert!(b.error.max_abs_us < 100.0, "{fixed}");
    }

    /// A 14.5 ms output underrun (seen on Windows/Realtek) must be corrected
    /// within half a second, not slewed out over many seconds.
    #[test]
    fn recovers_quickly_from_output_glitch() {
        let mut cfg = SimConfig::two_room_default();
        cfg.duration_s = 25.0;
        cfg.receivers[0].glitch = Some((12.0, 14.5));
        let r = run(&cfg);
        let d = &r.devices[0];
        let after: Vec<f64> = d.series.iter().filter(|(t, _)| *t >= 12.5).map(|&(_, v)| v).collect();
        let expected = ((25.0 - 12.5) / 0.05) as usize;
        assert!(after.len() * 10 >= expected * 9, "only {} of ~{expected} windows measurable after the glitch", after.len());
        let worst = after.iter().fold(0.0f64, |m, v| m.max(v.abs()));
        assert!(worst < 100.0, "error {worst:.0} µs after recovery\n{r}");
    }

    /// The snapshot shows the hidden 3 ms as a real shift of the emitted audio.
    #[test]
    fn snapshot_shows_late_device() {
        let mut cfg = SimConfig::two_room_default();
        cfg.duration_s = 15.0;
        cfg.receivers[1].hidden_latency_ms = 3.0;
        let r = run(&cfg);
        assert_eq!(r.snapshot.devices.len(), 2);
        assert_eq!(r.snapshot.reference.len(), r.snapshot.devices[0].len());
        let wired = r.devices[0].snapshot_error_us.unwrap();
        let late = r.devices[1].snapshot_error_us.unwrap();
        assert!(wired.abs() < 100.0, "{wired}");
        assert!((late + 3000.0).abs() < 150.0, "{late}");
        // Reference burst onset at t = 0: energy right after it, quiet just before.
        let at = |s: f64| ((s - r.snapshot.start_s) * r.snapshot.sample_rate as f64) as usize;
        let hi = |v: &[f32], a: usize, b: usize| v[a..b].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        let refr = &r.snapshot.reference;
        assert!(hi(refr, at(0.0), at(0.002)) > 2.0 * hi(refr, at(-0.004), at(-0.0005)));
    }

    /// A device whose DAC is 3 ms later than its driver admits (think
    /// Bluetooth) plays late; a −3 ms manual trim puts it back in sync.
    #[test]
    fn user_offset_cancels_hidden_latency() {
        let mut cfg = SimConfig::two_room_default();
        cfg.duration_s = 20.0;
        cfg.receivers[1].hidden_latency_ms = 3.0;
        let uncorrected = run(&cfg);
        assert!((uncorrected.devices[1].error.mean_us + 3000.0).abs() < 100.0, "{uncorrected}");

        cfg.receivers[1].user_offset_ms = -3.0;
        let corrected = run(&cfg);
        assert!(corrected.pairs[0].error.max_abs_us < 100.0, "{corrected}");
    }

    #[test]
    fn survives_packet_loss() {
        let mut cfg = SimConfig::two_room_default();
        cfg.duration_s = 20.0;
        cfg.receivers[1].net.loss = 0.01;
        let report = run(&cfg);
        let d = &report.devices[1];
        assert!(d.stats.missing_frames > 0);
        assert_eq!(d.stats.resyncs, 0, "loss must not cause re-seeks");
        // Windows hit by a gap are rejected; the rest are still in sync.
        assert!(d.error.max_abs_us < 100.0, "{report}");
    }
}
