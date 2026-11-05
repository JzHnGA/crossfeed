//! Live sessions for the app.
//!
//! cpal streams are not `Send` on every platform, so one actor thread owns
//! the running sender or receiver; Tauri commands talk to it over a channel.
//! The actor also samples every device's sync error four times a second to
//! keep a 60 s history for the diagnostics band.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crossfeed_audio::{capture_channel, Capture, Route, ToneSource};
use crossfeed_core::{ReceiverStats, SyncState};
use crossfeed_net::{device_name, start_receiver, start_sender, ReceiverHandle, ReceiverOptions, SenderHandle, SenderOptions, DEFAULT_PORT};
use serde::{Deserialize, Serialize};

const HISTORY_S: f64 = 60.0;
const MAX_WINDOW_S: f64 = 10.0;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    /// "system" or "tone".
    pub source: String,
    pub delay_ms: f64,
    #[serde(default)]
    pub local_offset_ms: f64,
    /// Silence this machine's own playback (tests).
    #[serde(default)]
    pub mute: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiveRequest {
    pub addr: String,
    pub code: String,
    #[serde(default)]
    pub sender_name: String,
    #[serde(default)]
    pub offset_ms: f64,
    #[serde(default)]
    pub mute: bool,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct LiveDevice {
    pub id: String,
    pub name: String,
    /// "local" (sender's own speakers), "remote" (a paired receiver) or "self".
    pub kind: &'static str,
    pub state: &'static str,
    pub sync_error_us: f64,
    pub max_error_us: f64,
    pub drift_ppm: f64,
    pub buffer_ms: f64,
    pub clock_jitter_us: f64,
    pub rtt_ms: f64,
    pub offset_ms: f64,
    pub recovered: u64,
    pub gaps: u64,
    pub late_packets: u64,
    pub missing_frames: u64,
    pub resyncs: u64,
    pub series: Vec<(f64, f64)>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct LiveStatus {
    /// "idle", "sender" or "receiver".
    pub role: &'static str,
    pub name: String,
    pub code: Option<String>,
    pub port: Option<u16>,
    pub source: Option<String>,
    pub local_output: Option<String>,
    pub target_delay_ms: f64,
    pub sender_name: Option<String>,
    pub sender_addr: Option<String>,
    pub uptime_s: f64,
    pub retransmits: u64,
    pub capture_peak_db: Option<f64>,
    pub devices: Vec<LiveDevice>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Peer {
    pub name: String,
    pub role: &'static str,
    pub os: String,
    pub addr: String,
}

type Reply<T> = mpsc::Sender<T>;

enum Cmd {
    Send(SendRequest, Reply<Result<(), String>>),
    Receive(ReceiveRequest, Reply<Result<(), String>>),
    Stop(Reply<()>),
    Status(Reply<LiveStatus>),
    Offset(String, f64, Reply<Result<(), String>>),
    Delay(f64, Reply<Result<(), String>>),
}

pub struct LiveService {
    tx: Mutex<mpsc::Sender<Cmd>>,
}

impl Default for LiveService {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveService {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("cf-live".into()).spawn(move || Actor::default().run(rx)).expect("spawn live actor");
        Self { tx: Mutex::new(tx) }
    }

    fn call<T>(&self, make: impl FnOnce(Reply<T>) -> Cmd) -> Option<T> {
        let (rtx, rrx) = mpsc::channel();
        self.tx.lock().unwrap().send(make(rtx)).ok()?;
        rrx.recv().ok()
    }

    pub fn start_sender(&self, r: SendRequest) -> Result<(), String> {
        self.call(|t| Cmd::Send(r, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn start_receiver(&self, r: ReceiveRequest) -> Result<(), String> {
        self.call(|t| Cmd::Receive(r, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn stop(&self) {
        self.call(Cmd::Stop);
    }
    pub fn status(&self) -> LiveStatus {
        self.call(Cmd::Status).unwrap_or_default()
    }
    pub fn set_offset(&self, id: String, ms: f64) -> Result<(), String> {
        self.call(|t| Cmd::Offset(id, ms, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn set_delay(&self, ms: f64) -> Result<(), String> {
        self.call(|t| Cmd::Delay(ms, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
}

/// Browse the network for Crossfeed devices (blocking, ~1.5 s).
pub fn devices() -> Result<Vec<Peer>, String> {
    let me = device_name();
    let peers = crossfeed_net::browse(Duration::from_millis(1500)).map_err(|e| e.to_string())?;
    Ok(peers
        .into_iter()
        .filter(|p| !(p.name == me && p.role == crossfeed_net::Role::Receiver))
        .map(|p| Peer {
            name: p.name,
            role: if p.role == crossfeed_net::Role::Sender { "sender" } else { "receiver" },
            os: p.os,
            addr: p.addr.to_string(),
        })
        .collect())
}

enum Session {
    Idle,
    Sender { handle: SenderHandle, capture: Box<dyn Capture>, local_offset_ms: f64 },
    Receiver { handle: ReceiverHandle, sender_name: String, sender_addr: SocketAddr },
}

struct Actor {
    session: Session,
    started: Instant,
    history: HashMap<String, VecDeque<(f64, f64, bool)>>,
    peak: Option<f32>,
}

impl Default for Actor {
    fn default() -> Self {
        Self { session: Session::Idle, started: Instant::now(), history: HashMap::new(), peak: None }
    }
}

fn state_name(s: SyncState) -> &'static str {
    match s {
        SyncState::WaitingClock => "waitingClock",
        SyncState::WaitingStream => "waitingStream",
        SyncState::Buffering => "buffering",
        SyncState::Locked => "locked",
        SyncState::Underrun => "underrun",
    }
}

fn report_state(s: u8) -> &'static str {
    ["waitingClock", "waitingStream", "buffering", "locked", "underrun"].get(s as usize).copied().unwrap_or("waitingClock")
}

fn from_stats(id: &str, name: &str, kind: &'static str, s: &ReceiverStats) -> LiveDevice {
    LiveDevice {
        id: id.into(),
        name: name.into(),
        kind,
        state: state_name(s.state),
        sync_error_us: s.sync_error_us,
        drift_ppm: s.clock.drift_ppm,
        buffer_ms: s.buffer_ms,
        clock_jitter_us: s.clock.jitter_ns / 1e3,
        rtt_ms: s.clock.rtt_min_ns as f64 / 1e6,
        late_packets: s.late_packets,
        missing_frames: s.missing_frames,
        resyncs: s.resyncs,
        ..Default::default()
    }
}

impl Actor {
    fn run(mut self, rx: mpsc::Receiver<Cmd>) {
        let mut last_sample = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(cmd) => self.handle(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if last_sample.elapsed() >= Duration::from_millis(250) {
                last_sample = Instant::now();
                self.sample();
            }
        }
    }

    fn reset(&mut self) {
        // Drop the old session first: releases the capture tap and sockets.
        self.session = Session::Idle;
        self.history.clear();
        self.peak = None;
        self.started = Instant::now();
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Send(r, reply) => {
                self.reset();
                let _ = reply.send(self.start_sender(r).map_err(|e| e.to_string()));
            }
            Cmd::Receive(r, reply) => {
                self.reset();
                let _ = reply.send(self.start_receiver(r).map_err(|e| e.to_string()));
            }
            Cmd::Stop(reply) => {
                self.reset();
                let _ = reply.send(());
            }
            Cmd::Status(reply) => {
                let _ = reply.send(self.status());
            }
            Cmd::Offset(id, ms, reply) => {
                let ns = (ms * 1e6).round() as i64;
                let r = match &mut self.session {
                    Session::Sender { handle, local_offset_ms, .. } if id == "local" => {
                        handle.set_local_offset_ns(ns);
                        *local_offset_ms = ms;
                        Ok(())
                    }
                    Session::Sender { handle, .. } => match id.parse::<SocketAddr>() {
                        Ok(addr) => handle.set_peer_offset_ns(addr, ns).map_err(|e| e.to_string()),
                        Err(_) => Err(format!("unknown device {id}")),
                    },
                    Session::Receiver { handle, .. } => {
                        handle.set_user_offset_ns(ns);
                        Ok(())
                    }
                    Session::Idle => Err("no live session".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Delay(ms, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } => {
                        handle.set_target_delay_ns((ms.clamp(40.0, 1000.0) * 1e6) as i64);
                        Ok(())
                    }
                    _ => Err("only the sender sets the shared latency".into()),
                };
                let _ = reply.send(r);
            }
        }
    }

    fn start_sender(&mut self, r: SendRequest) -> Result<(), crossfeed_net::Error> {
        let (capture, rx): (Box<dyn Capture>, _) = match r.source.as_str() {
            "tone" => {
                let (tx, rx) = capture_channel(48_000, 2);
                (Box::new(ToneSource::start(48_000, tx)), rx)
            }
            _ => crossfeed_audio::system::start_system_capture()?,
        };
        let handle = start_sender(
            SenderOptions {
                name: device_name(),
                port: DEFAULT_PORT,
                target_delay_ns: (r.delay_ms.clamp(40.0, 1000.0) * 1e6) as i64,
                local_output: Some(crossfeed_audio::system::suggested_local_output()),
                local_offset_ns: (r.local_offset_ms * 1e6) as i64,
                local_gain: if r.mute { 0.0 } else { 1.0 },
                advertise: true,
                code: None,
            },
            rx,
        )?;
        self.session = Session::Sender { handle, capture, local_offset_ms: r.local_offset_ms };
        Ok(())
    }

    fn start_receiver(&mut self, r: ReceiveRequest) -> Result<(), crossfeed_net::Error> {
        let sender_addr: SocketAddr = r.addr.parse().map_err(|_| format!("bad address {}", r.addr))?;
        let handle = start_receiver(ReceiverOptions {
            name: device_name(),
            sender: sender_addr,
            output: crossfeed_audio::system::suggested_local_output(),
            route: Route::Stereo,
            user_offset_ns: (r.offset_ms * 1e6) as i64,
            advertise: true,
            gain: if r.mute { 0.0 } else { 1.0 },
            test_outage: None,
            recovery: true,
            code: r.code,
        })?;
        let sender_name = if r.sender_name.is_empty() { sender_addr.to_string() } else { r.sender_name };
        self.session = Session::Receiver { handle, sender_name, sender_addr };
        Ok(())
    }

    fn devices_now(&self) -> Vec<LiveDevice> {
        match &self.session {
            Session::Idle => Vec::new(),
            Session::Sender { handle, local_offset_ms, .. } => {
                let mut v = Vec::new();
                if let Some(s) = handle.local_stats() {
                    let mut d = from_stats("local", &format!("{} (this device)", handle.name), "local", &s);
                    d.offset_ms = *local_offset_ms;
                    v.push(d);
                }
                for p in handle.peers() {
                    let mut d = LiveDevice { id: p.addr.to_string(), name: p.name.clone(), kind: "remote", state: "waitingClock", ..Default::default() };
                    if let Some(r) = p.report {
                        d.state = report_state(r.state);
                        d.sync_error_us = r.sync_error_us as f64;
                        d.drift_ppm = r.drift_ppm as f64;
                        d.buffer_ms = r.buffer_ms as f64;
                        d.clock_jitter_us = r.clock_jitter_us as f64;
                        d.rtt_ms = r.rtt_min_us as f64 / 1e3;
                        d.offset_ms = r.user_offset_ms as f64;
                        d.recovered = r.recovered;
                        d.gaps = r.abandoned;
                        d.late_packets = r.late_packets;
                        d.missing_frames = r.missing_frames;
                        d.resyncs = r.resyncs as u64;
                    }
                    v.push(d);
                }
                v
            }
            Session::Receiver { handle, .. } => {
                let mut d = from_stats("self", &format!("{} (this device)", device_name()), "self", &handle.stats());
                let l = handle.loss_stats();
                d.recovered = l.recovered;
                d.gaps = l.abandoned;
                d.offset_ms = handle.user_offset_ns() as f64 / 1e6;
                vec![d]
            }
        }
    }

    fn sample(&mut self) {
        if let Session::Sender { capture, .. } = &self.session {
            if let Some(p) = capture.take_peak() {
                self.peak = Some(self.peak.map_or(p, |q| q * 0.5 + p * 0.5).max(p));
            }
        }
        let t = self.started.elapsed().as_secs_f64();
        let devices = self.devices_now();
        self.history.retain(|id, _| devices.iter().any(|d| &d.id == id));
        for d in devices {
            let h = self.history.entry(d.id).or_default();
            if d.state == "locked" || d.state == "underrun" {
                h.push_back((t, d.sync_error_us, true));
            }
            while h.front().is_some_and(|f| t - f.0 > HISTORY_S) {
                h.pop_front();
            }
        }
    }

    fn status(&mut self) -> LiveStatus {
        let t = self.started.elapsed().as_secs_f64();
        let mut devices = self.devices_now();
        for d in &mut devices {
            if let Some(h) = self.history.get(&d.id) {
                d.series = h.iter().map(|&(t, e, _)| (t, e)).collect();
                d.max_error_us = h.iter().filter(|x| t - x.0 <= MAX_WINDOW_S && x.2).fold(0.0, |m, x| m.max(x.1.abs()));
            }
        }
        let mut s = LiveStatus { name: device_name(), uptime_s: t, devices, ..Default::default() };
        match &self.session {
            Session::Idle => s.role = "idle",
            Session::Sender { handle, capture, .. } => {
                s.role = "sender";
                s.code = Some(handle.code.clone());
                s.port = Some(handle.port);
                s.source = Some(capture.description());
                s.local_output = handle.local_output_name().map(str::to_string);
                s.target_delay_ms = handle.target_delay_ns() as f64 / 1e6;
                s.retransmits = handle.retransmits();
                s.capture_peak_db = self.peak.map(|p| 20.0 * (p.max(1e-6) as f64).log10());
            }
            Session::Receiver { handle, sender_name, sender_addr } => {
                s.role = "receiver";
                s.sender_name = Some(sender_name.clone());
                s.sender_addr = Some(sender_addr.to_string());
                s.local_output = Some(handle.output_name.clone());
            }
        }
        s
    }
}
