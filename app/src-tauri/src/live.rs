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
use crossfeed_core::packet::Channel;
use crossfeed_core::{ReceiverStats, SyncState};
use crossfeed_net::{device_name, start_receiver, start_sender, ReceiverHandle, ReceiverOptions, SenderHandle, SenderOptions, DEFAULT_PORT};
use serde::{Deserialize, Serialize};

const HISTORY_S: f64 = 60.0;
const MAX_WINDOW_S: f64 = 10.0;

#[derive(Deserialize, Clone)]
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
    #[serde(default = "one")]
    pub local_volume: f32,
    /// Pairing code receivers must enter; `None` generates a random one
    /// for this session only. The app passes a persisted code so receivers
    /// with auto-connect can rejoin across sender restarts.
    #[serde(default)]
    pub code: Option<String>,
}

fn one() -> f32 {
    1.0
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
    #[serde(default = "one")]
    pub volume: f32,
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
    pub volume: f32,
    pub muted: bool,
    /// What this device is playing, 24 log bands, 0–255.
    pub spectrum: Vec<u8>,
    /// 0 stereo, 1 left, 2 right, 3 mono.
    pub channel: u8,
    /// Output device this device plays on, its link type and reported latency.
    pub output: String,
    pub transport: &'static str,
    pub output_latency_ms: f64,
    /// Chosen output (`None` = following the system default). Local devices only.
    pub output_choice: Option<String>,
    /// Why this device's output is silent (speaker disconnected, …).
    pub output_error: Option<String>,
    pub series: Vec<(f64, f64)>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SpectrumFrame {
    pub id: String,
    pub bands: Vec<u8>,
    pub muted: bool,
}

/// Lightweight, polled ~15×/s for smooth spectrum display.
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Spectra {
    pub source: Option<Vec<u8>>,
    pub devices: Vec<SpectrumFrame>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CalibrationResult {
    /// The device's id in the status list ("local" or its address), so the
    /// UI matches results to devices even when two share a name.
    pub id: String,
    pub name: String,
    pub measured_delay_ms: f64,
    pub offset_ms: f64,
    pub status: String,
    /// Max-min spread of the agreeing clicks (ms): small = clean measurement.
    pub spread_ms: f64,
}

/// Real-time trim servo status (sender side).
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServoStatus {
    pub enabled: bool,
    pub last_round_ago_s: Option<f64>,
    pub devices: Vec<ServoDeviceStatus>,
    pub error: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ServoDeviceStatus {
    pub name: String,
    pub residual_ms: f64,
    pub spread_ms: f64,
    pub trim_ms: f64,
    /// The residual has stayed too large for the servo to converge on:
    /// a full recalibration is advisable.
    pub recalibrate: bool,
}

/// Inaudible watermark status (sender side): its level, and per device
/// whether the microphone hears it and what it last corrected.
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkStatus {
    pub enabled: bool,
    /// `None` while gated off (quiet music).
    pub level_dbfs: Option<f64>,
    pub listening: bool,
    pub last_round_ago_s: Option<f64>,
    pub devices: Vec<WatermarkDeviceStatus>,
    pub error: Option<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct WatermarkDeviceStatus {
    pub name: String,
    pub heard: bool,
    pub residual_ms: Option<f64>,
    pub snr: f64,
    pub trim_ms: f64,
    pub last_fix_ms: Option<f64>,
    pub last_fix_ago_s: Option<f64>,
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
    /// Sender: shared delay follows the slowest device.
    pub auto_delay: bool,
    /// Sender: which device raised the shared delay (empty = none).
    pub delay_reason: String,
    /// Sender: the shared delay the user set (auto mode's minimum).
    pub base_delay_ms: f64,
    pub target_delay_ms: f64,
    /// Sender: how long after capture this computer's own speakers play
    /// (shared delay + local trim + headroom), ms. A video player on this
    /// computer must delay its picture by this much to stay in lip sync.
    pub video_delay_ms: f64,
    /// Sender: `video_delay_ms` is reported to macOS as the Crossfeed
    /// device's output latency, so players compensate on their own.
    pub video_delay_reported: bool,
    pub sender_name: Option<String>,
    pub sender_addr: Option<String>,
    pub uptime_s: f64,
    pub retransmits: u64,
    pub capture_peak_db: Option<f64>,
    /// Sender: capture stream died or the default output left the cable
    /// (Windows). `None` when capture is healthy.
    pub capture_error: Option<String>,
    /// Sender only: real-time trim servo status (enabled, last round,
    /// per-device residuals/trims). `None` when the session is not a sender.
    pub servo: Option<ServoStatus>,
    /// Sender only: inaudible watermark status.
    pub watermark: Option<WatermarkStatus>,
    /// Sender only: this machine's own in-sync speakers.
    pub local: Option<LiveDevice>,
    /// Sender only: spectrum of the captured source.
    pub source_spectrum: Option<Vec<u8>>,
    /// Receivers (sender view) or this device (receiver view).
    pub devices: Vec<LiveDevice>,
    /// Receiver view only: the other devices' live state, relayed by the
    /// sender (`Message::Group`) so every screen shows the whole group.
    /// Kept out of `devices` on purpose: they are not controllable from
    /// here, and the restore loop must not push saved levels at them.
    pub peers: Vec<LiveDevice>,
    /// Shared room layout (JSON) and its version; 0 = none yet.
    pub layout: Option<String>,
    pub layout_version: u32,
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

/// Devices a calibration/verification pass measures: the sender's own
/// speakers first, then every paired receiver.
fn calib_targets(handle: &crossfeed_net::sender::SenderHandle) -> Vec<crossfeed_net::sender::CalibrationDevice> {
    let mut targets = Vec::new();
    if handle.local_output_name().is_some() {
        targets.push(crossfeed_net::sender::CalibrationDevice { addr: None, name: handle.name.clone() });
    }
    for p in handle.peers() {
        targets.push(crossfeed_net::sender::CalibrationDevice { addr: Some(p.addr), name: p.name.clone() });
    }
    targets
}

enum Cmd {
    Send(SendRequest, Reply<Result<(), String>>),
    Receive(ReceiveRequest, Reply<Result<(), String>>),
    Stop(Reply<()>),
    Status(Reply<LiveStatus>),
    Offset(String, f64, Reply<Result<(), String>>),
    Delay(f64, Reply<Result<(), String>>),
    Volume(String, f32, bool, Reply<Result<(), String>>),
    SysVolume(String, f32, Reply<Result<(), String>>),
    Channel(String, u8, Reply<Result<(), String>>),
    Mix(String, [f32; 4], Reply<Result<(), String>>),
    Spectra(Reply<Spectra>),
    Output(String, Option<String>, Reply<Result<(), String>>),
    AutoDelay(bool, Reply<Result<(), String>>),
    /// Enable/disable the real-time trim servo.
    Servo(bool, Reply<Result<(), String>>),
    /// Turn the inaudible watermark (and its mic tracking) on or off.
    Watermark(bool, Reply<Result<(), String>>),
    /// Microphone to listen with (`None` = the default input).
    Calibrate(Option<String>, Reply<Result<Vec<CalibrationResult>, String>>),
    /// Re-measure with current offsets: `measured_delay_ms` is the residual.
    Verify(Option<String>, Reply<Result<Vec<CalibrationResult>, String>>),
    Layout(String, Reply<Result<(), String>>),
    AddOutput(String, Reply<Result<(), String>>),
    RemoveOutput(String, Reply<Result<(), String>>),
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
    pub fn set_volume(&self, id: String, volume: f32, muted: bool) -> Result<(), String> {
        self.call(|t| Cmd::Volume(id, volume, muted, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn set_sys_volume(&self, id: String, level: f32) -> Result<(), String> {
        self.call(|t| Cmd::SysVolume(id, level, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn set_channel(&self, id: String, channel: u8) -> Result<(), String> {
        self.call(|t| Cmd::Channel(id, channel, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn set_mix(&self, id: String, m: [f32; 4]) -> Result<(), String> {
        self.call(|t| Cmd::Mix(id, m, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn set_output(&self, id: String, name: Option<String>) -> Result<(), String> {
        self.call(|t| Cmd::Output(id, name, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn calibrate(&self, mic: Option<String>) -> Result<Vec<CalibrationResult>, String> {
        self.call(|t| Cmd::Calibrate(mic, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn verify_calibration(&self, mic: Option<String>) -> Result<Vec<CalibrationResult>, String> {
        self.call(|t| Cmd::Verify(mic, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn set_auto_delay(&self, on: bool) -> Result<(), String> {
        self.call(|t| Cmd::AutoDelay(on, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn set_servo(&self, on: bool) -> Result<(), String> {
        self.call(|t| Cmd::Servo(on, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }

    pub fn set_watermark(&self, on: bool) -> Result<(), String> {
        self.call(|t| Cmd::Watermark(on, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn spectra(&self) -> Spectra {
        self.call(Cmd::Spectra).unwrap_or_default()
    }
    /// Share a room-layout edit: the sender adopts it and sends it to every
    /// device; a receiver forwards it to the sender.
    pub fn set_layout(&self, json: String) -> Result<(), String> {
        self.call(|t| Cmd::Layout(json, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    /// Receiver: also play on another output of this computer (e.g. a
    /// second Bluetooth speaker), in sync, as a device of its own.
    pub fn add_output(&self, name: String) -> Result<(), String> {
        self.call(|t| Cmd::AddOutput(name, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn remove_output(&self, id: String) -> Result<(), String> {
        self.call(|t| Cmd::RemoveOutput(id, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
    pub fn set_delay(&self, ms: f64) -> Result<(), String> {
        self.call(|t| Cmd::Delay(ms, t)).unwrap_or_else(|| Err("live service stopped".into()))
    }
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct OutputItem {
    pub name: String,
    pub transport: &'static str,
    pub is_default: bool,
}

/// This machine's output devices (virtual cables and streaming drivers hidden).
pub fn outputs() -> Result<Vec<OutputItem>, String> {
    Ok(crossfeed_audio::list_outputs_detailed()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|o| !crossfeed_audio::system::is_virtual_output(&o.name))
        .map(|o| OutputItem { name: o.name, transport: o.transport.label(), is_default: o.is_default })
        .collect())
}

/// How long a device missing from a scan stays listed. One browse is a
/// short snapshot, and on iOS (Wi-Fi power save, a resolve that runs out of
/// its budget) it regularly misses a device that is still there; dropping it
/// at once made the list flicker on every 5 s rescan. Two missed scans in a
/// row take it off. A device that really left also sends an mDNS goodbye,
/// so the next browse does not return it and it ages out within this window.
const PEER_GRACE: Duration = Duration::from_secs(12);

/// Devices seen by recent scans, keyed by (name, role), with when each was
/// last seen.
static SEEN: std::sync::Mutex<Vec<(Peer, Instant)>> = std::sync::Mutex::new(Vec::new());

/// Browse the network for Crossfeed devices (blocking, ~1.5 s).
pub fn devices() -> Result<Vec<Peer>, String> {
    let me = device_name();
    let found = crossfeed_net::browse(Duration::from_millis(1500)).map_err(|e| e.to_string())?;
    let now = Instant::now();
    let mut seen = SEEN.lock().unwrap();
    for p in found.into_iter().filter(|p| !(p.name == me && p.role == crossfeed_net::Role::Receiver)) {
        let p = Peer {
            name: p.name,
            role: if p.role == crossfeed_net::Role::Sender { "sender" } else { "receiver" },
            os: p.os,
            addr: p.addr.to_string(),
        };
        // Same device on a new address or port (it restarted): replace.
        seen.retain(|(q, _)| !(q.name == p.name && q.role == p.role));
        seen.push((p, now));
    }
    seen.retain(|(_, at)| now.duration_since(*at) <= PEER_GRACE);
    let mut out: Vec<Peer> = seen.iter().map(|(p, _)| p.clone()).collect();
    out.sort_by(|a, b| (a.name.as_str(), a.role).cmp(&(b.name.as_str(), b.role)));
    Ok(out)
}

enum Session {
    Idle,
    /// `extras` are this computer's further outputs (e.g. a Bluetooth
    /// speaker), each run as a receiver of its own — on a receiving
    /// computer they pair with the remote sender; on the sending computer
    /// they loop back to its own session over localhost.
    Sender { handle: SenderHandle, capture: Box<dyn Capture>, local_offset_ms: f64, extras: Vec<Extra> },
    Receiver { handle: ReceiverHandle, sender_name: String, sender_addr: SocketAddr, code: String, extras: Vec<Extra> },
}

/// A further output of this receiving computer (another Bluetooth speaker),
/// run as a receiver of its own so the sender syncs and calibrates it like
/// any other device. Id `out:N`.
struct Extra {
    id: String,
    output: String,
    handle: ReceiverHandle,
}

impl Session {
    /// Receiver session: the handle for device `id` ("self" or an extra
    /// output's `out:N`).
    fn receiver_for(&self, id: &str) -> Result<&ReceiverHandle, String> {
        match self {
            Session::Receiver { handle, extras, .. } => {
                if id.starts_with("out:") {
                    extras.iter().find(|e| e.id == id).map(|e| &e.handle).ok_or_else(|| format!("unknown device {id}"))
                } else {
                    Ok(handle)
                }
            }
            _ => Err("not receiving".into()),
        }
    }
}

/// Network name of an extra output's receiver: "<this computer> · <speaker>".
fn extra_name(output: &str) -> String {
    format!("{} · {}", device_name(), short_output(output))
}

/// Short label for an output: Windows names look like "Headphones (iHome
/// iBT29)", where the part in parentheses is the device.
fn short_output(name: &str) -> &str {
    match (name.rfind('('), name.ends_with(')')) {
        (Some(i), true) if i + 1 < name.len() - 1 => name[i + 1..name.len() - 1].trim(),
        _ => name.trim(),
    }
}

struct Actor {
    session: Session,
    started: Instant,
    history: HashMap<String, VecDeque<(f64, f64, bool)>>,
    peak: Option<f32>,
    next_extra: u32,
    /// The running sender's request, to restart it on another capture path.
    last_send: Option<SendRequest>,
    /// Since when the Mac's output and the capture path disagree.
    route_mismatch: Option<Instant>,
}

impl Default for Actor {
    fn default() -> Self {
        Self {
            session: Session::Idle,
            started: Instant::now(),
            history: HashMap::new(),
            peak: None,
            next_extra: 1,
            last_send: None,
            route_mismatch: None,
        }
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

/// A device row built from a relayed report (sender's peers, or the group
/// digest a receiver gets): live data, but this screen cannot control it.
fn live_device_from_report(id: String, name: String, r: &crossfeed_core::packet::Report) -> LiveDevice {
    let mut d = LiveDevice { id, name, kind: "remote", state: report_state(r.state), volume: r.volume, muted: r.muted, ..Default::default() };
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
    d.spectrum = r.spectrum.to_vec();
    d.channel = r.channel as u8;
    d.output = r.output.clone();
    d.transport = crossfeed_audio::Transport::from_u8(r.transport).label();
    d.output_latency_ms = r.output_latency_ms as f64;
    d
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
                    s @ Session::Receiver { .. } => s.receiver_for(&id).map(|h| h.set_user_offset_ns(ns)),
                    Session::Idle => Err("no live session".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Volume(id, volume, muted, reply) => {
                let volume = volume.clamp(0.0, 1.0);
                let r = match &self.session {
                    Session::Sender { handle, .. } if id == "local" => {
                        handle.set_local_volume(volume, muted);
                        Ok(())
                    }
                    Session::Sender { handle, .. } => match id.parse::<SocketAddr>() {
                        Ok(addr) => handle.set_peer_volume(addr, volume, muted).map_err(|e| e.to_string()),
                        Err(_) => Err(format!("unknown device {id}")),
                    },
                    s @ Session::Receiver { .. } => s.receiver_for(&id).map(|h| h.set_volume(volume, muted)),
                    Session::Idle => Err("no live session".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::SysVolume(id, level, reply) => {
                let level = level.clamp(0.0, 1.0);
                let r = match &self.session {
                    Session::Sender { handle, .. } if id == "local" => {
                        handle.set_local_sys_volume(level);
                        Ok(())
                    }
                    Session::Sender { handle, .. } => match id.parse::<SocketAddr>() {
                        Ok(addr) => handle.set_peer_sys_volume(addr, level).map_err(|e| e.to_string()),
                        Err(_) => Err(format!("unknown device {id}")),
                    },
                    s @ Session::Receiver { .. } => s.receiver_for(&id).map(|h| h.set_sys_volume(level)),
                    Session::Idle => Err("no live session".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Mix(id, m, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } if id == "local" => {
                        handle.set_local_mix(m);
                        Ok(())
                    }
                    Session::Sender { handle, .. } => match id.parse::<SocketAddr>() {
                        Ok(addr) => handle.set_peer_mix(addr, m).map_err(|e| e.to_string()),
                        Err(_) => Err(format!("unknown device {id}")),
                    },
                    s @ Session::Receiver { .. } => s.receiver_for(&id).map(|h| h.set_mix(m)),
                    Session::Idle => Err("no live session".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Channel(id, c, reply) => {
                let c = Channel::from_u8(c);
                let r = match &self.session {
                    Session::Sender { handle, .. } if id == "local" => {
                        handle.set_local_channel(c);
                        Ok(())
                    }
                    Session::Sender { handle, .. } => match id.parse::<SocketAddr>() {
                        Ok(addr) => handle.set_peer_channel(addr, c).map_err(|e| e.to_string()),
                        Err(_) => Err(format!("unknown device {id}")),
                    },
                    s @ Session::Receiver { .. } => s.receiver_for(&id).map(|h| h.set_channel(c)),
                    Session::Idle => Err("no live session".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Output(id, name, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } if id == "local" => handle.set_local_output(name).map_err(|e| e.to_string()),
                    Session::Receiver { .. } if id.starts_with("out:") => {
                        Err("remove this speaker and add the other one instead".into())
                    }
                    Session::Receiver { handle, .. } => handle.set_output(name).map_err(|e| e.to_string()),
                    Session::Idle => Err("no live session".into()),
                    _ => Err("a remote device's output can only be chosen on that device".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::AutoDelay(on, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } => {
                        handle.set_auto_delay(on);
                        Ok(())
                    }
                    _ => Err("only the sender sets the shared latency".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Servo(on, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } => {
                        handle.set_servo(on);
                        Ok(())
                    }
                    _ => Err("the servo runs on the sender".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Watermark(on, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } => {
                        handle.set_watermark(on);
                        Ok(())
                    }
                    _ => Err("the watermark runs on the sender".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Spectra(reply) => {
                let s = match &self.session {
                    Session::Idle => Spectra::default(),
                    Session::Sender { handle, .. } => {
                        let mut devices: Vec<SpectrumFrame> = handle
                            .peers()
                            .into_iter()
                            .filter_map(|p| p.report.map(|r| SpectrumFrame { id: p.addr.to_string(), bands: r.spectrum.to_vec(), muted: r.muted }))
                            .collect();
                        if let (Some(b), Some((_, m))) = (handle.local_spectrum(), handle.local_volume()) {
                            devices.push(SpectrumFrame { id: "local".into(), bands: b.to_vec(), muted: m });
                        }
                        Spectra { source: Some(handle.source_spectrum().to_vec()), devices }
                    }
                    Session::Receiver { handle, extras, .. } => {
                        let mut devices: Vec<SpectrumFrame> = std::iter::once(SpectrumFrame { id: "self".into(), bands: handle.spectrum().to_vec(), muted: handle.volume().1 })
                            .chain(extras.iter().map(|e| SpectrumFrame { id: e.id.clone(), bands: e.handle.spectrum().to_vec(), muted: e.handle.volume().1 }))
                            .collect();
                        // The rest of the group, relayed by the sender.
                        devices.extend(handle.group().into_iter().map(|g| SpectrumFrame {
                            id: format!("peer:{}", g.name),
                            bands: g.report.spectrum.to_vec(),
                            muted: g.report.muted,
                        }));
                        Spectra { source: None, devices }
                    },
                };
                let _ = reply.send(s);
            }
            Cmd::Calibrate(mic, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } => {
                        let targets = calib_targets(handle);
                        if targets.is_empty() {
                            Err("no devices to calibrate".into())
                        } else {
                            handle.run_calibration(&targets, mic.as_deref()).map(|o| {
                                o.into_iter()
                                    .map(|x| CalibrationResult { id: x.addr.map(|a| a.to_string()).unwrap_or_else(|| "local".into()), name: x.name, measured_delay_ms: if x.measured_delay_ms.is_finite() { x.measured_delay_ms } else { 0.0 }, offset_ms: x.offset_ms, status: x.status, spread_ms: x.spread_ms })
                                    .collect()
                            }).map_err(|e| e.to_string())
                        }
                    }
                    _ => Err("calibration runs on the sender".into()),
                };
                let _ = reply.send(r);
            }
            Cmd::Verify(mic, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } => {
                        let targets = calib_targets(handle);
                        if targets.is_empty() {
                            Err("no devices to calibrate".into())
                        } else {
                            handle.verify_calibration(&targets, mic.as_deref()).map(|o| {
                                o.into_iter()
                                    .map(|x| CalibrationResult { id: x.addr.map(|a| a.to_string()).unwrap_or_else(|| "local".into()), name: x.name, measured_delay_ms: if x.measured_delay_ms.is_finite() { x.measured_delay_ms } else { 0.0 }, offset_ms: x.offset_ms, status: x.status, spread_ms: x.spread_ms })
                                    .collect()
                            }).map_err(|e| e.to_string())
                        }
                    }
                    _ => Err("calibration runs on the sender".into()),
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
            Cmd::Layout(json, reply) => {
                let r = match &self.session {
                    Session::Sender { handle, .. } => handle.set_layout(json).map_err(|e| e.to_string()),
                    Session::Receiver { handle, .. } => handle.propose_layout(json).map_err(|e| e.to_string()),
                    Session::Idle => Ok(()),
                };
                let _ = reply.send(r);
            }
            Cmd::AddOutput(output, reply) => {
                let id = format!("out:{}", self.next_extra);
                let r = match &mut self.session {
                    Session::Sender { handle, extras, .. } => {
                        if handle.local_output_name().as_deref() == Some(output.as_str()) || extras.iter().any(|e| e.output == output) {
                            Err(format!("already playing on {output}"))
                        } else {
                            // A further output of the sending computer runs
                            // as a receiver of its own, looped back to this
                            // session over localhost: the sender schedules,
                            // displays and calibrates it like any other
                            // device, in sync with its own speakers.
                            let addr = SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, handle.port));
                            start_receiver(ReceiverOptions {
                                name: extra_name(&output),
                                sender: addr,
                                output: Some(output.clone()),
                                strict_output: true,
                                route: Route::Stereo,
                                user_offset_ns: 0,
                                advertise: false,
                                gain: 1.0,
                                test_outage: None,
                                recovery: true,
                                code: handle.code.clone(),
                                volume: 1.0,
                                record_clock: None,
                            })
                            .map(|h| extras.push(Extra { id, output, handle: h }))
                            .map_err(|e| e.to_string())
                        }
                    }
                    Session::Receiver { handle, sender_addr, code, extras, .. } => {
                        if output == handle.output_name() || extras.iter().any(|e| e.output == output) {
                            Err(format!("already playing on {output}"))
                        } else {
                            start_receiver(ReceiverOptions {
                                name: extra_name(&output),
                                sender: *sender_addr,
                                output: Some(output.clone()),
                                strict_output: true,
                                route: Route::Stereo,
                                user_offset_ns: 0,
                                advertise: false,
                                gain: 1.0,
                                test_outage: None,
                                recovery: true,
                                code: code.clone(),
                                volume: 1.0,
                                record_clock: None,
                            })
                            .map(|h| extras.push(Extra { id, output, handle: h }))
                            .map_err(|e| e.to_string())
                        }
                    }
                    _ => Err("start a session first".into()),
                };
                if r.is_ok() {
                    self.next_extra += 1;
                }
                let _ = reply.send(r);
            }
            Cmd::RemoveOutput(id, reply) => {
                let r = match &mut self.session {
                    // Sender-side extras reach the sender as loopback peers;
                    // find them by their socket address.
                    Session::Sender { extras, .. } => match extras.iter().position(|e| e.handle.local_addr() == id) {
                        // Dropping the handle stops it and leaves the sender.
                        Some(i) => {
                            extras.remove(i);
                            Ok(())
                        }
                        None => Err(format!("unknown device {id}")),
                    },
                    Session::Receiver { extras, .. } => match extras.iter().position(|e| e.id == id) {
                        // Dropping the handle stops it and leaves the sender.
                        Some(i) => {
                            extras.remove(i);
                            Ok(())
                        }
                        None => Err(format!("unknown device {id}")),
                    },
                    Session::Idle => Err("no live session".into()),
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
            #[cfg(target_os = "macos")]
            "hal" => crossfeed_audio::system::start_hal_capture()?,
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
                local_volume: r.local_volume,
                advertise: true,
                code: r.code.clone(),
            },
            rx,
        )?;
        let mut again = r.clone();
        again.code = Some(handle.code.clone());
        self.last_send = Some(again);
        self.route_mismatch = None;
        self.session = Session::Sender { handle, capture, local_offset_ms: r.local_offset_ms, extras: Vec::new() };
        Ok(())
    }

    fn start_receiver(&mut self, r: ReceiveRequest) -> Result<(), crossfeed_net::Error> {
        let sender_addr: SocketAddr = r.addr.parse().map_err(|_| format!("bad address {}", r.addr))?;
        let handle = start_receiver(ReceiverOptions {
            name: device_name(),
            sender: sender_addr,
            output: crossfeed_audio::system::suggested_local_output(),
            strict_output: false,
            route: Route::Stereo,
            user_offset_ns: (r.offset_ms * 1e6) as i64,
            advertise: true,
            gain: if r.mute { 0.0 } else { 1.0 },
            test_outage: None,
            recovery: true,
            code: r.code.clone(),
            volume: r.volume,
            record_clock: None,
        })?;
        let sender_name = if r.sender_name.is_empty() { sender_addr.to_string() } else { r.sender_name };
        self.session = Session::Receiver { handle, sender_name, sender_addr, code: r.code, extras: Vec::new() };
        Ok(())
    }

    /// (sender's own speakers, receivers / this receiver, the group's other
    /// devices as relayed by the sender — receiver role only).
    fn devices_now(&self) -> (Option<LiveDevice>, Vec<LiveDevice>, Vec<LiveDevice>) {
        match &self.session {
            Session::Idle => (None, Vec::new(), Vec::new()),
            Session::Sender { handle, local_offset_ms, .. } => {
                let local = handle.local_stats().map(|s| {
                    let mut d = from_stats("local", &handle.name, "local", &s);
                    d.offset_ms = *local_offset_ms;
                    (d.volume, d.muted) = handle.local_volume().unwrap_or((1.0, false));
                    d.spectrum = handle.local_spectrum().map(|b| b.to_vec()).unwrap_or_default();
                    d.channel = handle.local_channel() as u8;
                    d.output = handle.local_output_name().unwrap_or_default();
                    let (tr, lat) = handle.local_output_info().unwrap_or_default();
                    d.transport = tr.label();
                    d.output_latency_ms = lat;
                    d.output_choice = handle.local_output_choice();
                    d
                });
                let mut v = Vec::new();
                for p in handle.peers() {
                    // A loopback peer is this computer's own extra output
                    // (see Cmd::AddOutput), not a remote receiver.
                    let kind: &'static str = if p.addr.ip().is_loopback() { "extra" } else { "remote" };
                    let mut d = match &p.report {
                        Some(r) => live_device_from_report(p.addr.to_string(), p.name.clone(), r),
                        None => LiveDevice { id: p.addr.to_string(), name: p.name.clone(), kind, state: "waitingClock", volume: 1.0, ..Default::default() },
                    };
                    d.kind = kind;
                    v.push(d);
                }
                (local, v, Vec::new())
            }
            Session::Receiver { handle, extras, .. } => {
                let one = |id: &str, name: &str, kind: &'static str, h: &ReceiverHandle| {
                    let mut d = from_stats(id, name, kind, &h.stats());
                    let l = h.loss_stats();
                    d.recovered = l.recovered;
                    d.gaps = l.abandoned;
                    d.offset_ms = h.user_offset_ns() as f64 / 1e6;
                    (d.volume, d.muted) = h.volume();
                    d.spectrum = h.spectrum().to_vec();
                    d.channel = h.channel() as u8;
                    d.output = h.output_name();
                    d.transport = h.output_transport().label();
                    d.output_latency_ms = h.output_latency_ms();
                    d.output_choice = h.output_choice();
                    d.output_error = h.output_error();
                    d
                };
                let mut v = vec![one("self", &device_name(), "self", handle)];
                for e in extras {
                    // Same name the sender sees, so layouts and per-device
                    // settings line up on both machines.
                    let mut d = one(&e.id, &extra_name(&e.output), "extra", &e.handle);
                    if d.output.is_empty() {
                        d.output = e.output.clone();
                    }
                    v.push(d);
                }
                // The sender relays every peer's report — including this
                // receiver's own (it is one of the sender's peers). Entries
                // this screen already shows as its own devices would
                // duplicate, so skip them. A device listed twice by the
                // sender (a re-paired receiver's stale entry, dropped by
                // senders running this fix) is shown once as well.
                let mut seen: std::collections::HashSet<String> = v.iter().map(|d| d.name.clone()).collect();
                // Sorted here too: senders before this fix relay the group
                // freshest-first, an order that changes with every report.
                let mut group = handle.group();
                group.sort_by(|a, b| a.name.cmp(&b.name));
                let peers = group
                    .into_iter()
                    .filter(|g| seen.insert(g.name.clone()))
                    .map(|g| live_device_from_report(format!("peer:{}", g.name), g.name, &g.report))
                    .collect();
                (None, v, peers)
            }
        }
    }

    /// "System audio" on a Mac captures from the Crossfeed device while it
    /// is the output and with a process tap otherwise (see
    /// `start_system_capture`). That choice is made when the session starts;
    /// when the user switches the Mac's output mid-session, restart the
    /// sender on the matching path (same code, so receivers rejoin).
    /// Otherwise the tap captures a device nobody hears, or the driver's
    /// audio goes nowhere, and the device reports no delay to video players.
    #[cfg(target_os = "macos")]
    fn follow_output_route(&mut self) {
        let Session::Sender { handle, capture, .. } = &self.session else {
            self.route_mismatch = None;
            return;
        };
        let Some(req) = self.last_send.as_ref().filter(|r| r.source == "system") else { return };
        let want_hal = crossfeed_audio::default_output_name().is_some_and(|n| crossfeed_audio::system::is_crossfeed_device(&n));
        if want_hal == capture.reports_presentation_latency() {
            self.route_mismatch = None;
            return;
        }
        // Wait a second: the output may still be switching.
        let since = *self.route_mismatch.get_or_insert_with(Instant::now);
        if since.elapsed() < Duration::from_secs(1) {
            return;
        }
        let mut req = req.clone();
        req.delay_ms = handle.base_delay_ns() as f64 / 1e6;
        req.local_offset_ms = handle.local_offset_ns() as f64 / 1e6;
        self.reset();
        if let Err(e) = self.start_sender(req) {
            eprintln!("restarting the sender for the new output failed: {e}");
        }
    }

    fn sample(&mut self) {
        #[cfg(target_os = "macos")]
        self.follow_output_route();
        // A receiver whose sender vanished (stopped, or the path died)
        // returns to idle on its own: the UI stops showing a dead session
        // and auto-connect is free to rejoin.
        let gone = match &self.session {
            Session::Receiver { handle, sender_name, .. } if !handle.sender_alive() => Some(sender_name.clone()),
            _ => None,
        };
        if let Some(name) = gone {
            eprintln!("- sender {name} stopped answering; leaving the session");
            self.reset();
            return;
        }
        match &self.session {
            Session::Sender { handle, extras, .. } => {
                handle.maintain();
                for e in extras {
                    e.handle.maintain();
                }
            }
            Session::Receiver { handle, extras, .. } => {
                handle.maintain();
                for e in extras {
                    e.handle.maintain();
                }
            }
            Session::Idle => {}
        }
        if let Session::Sender { handle, capture, .. } = &self.session {
            capture.maintain();
            capture.set_presentation_latency_ns(handle.local_presentation_delay_ns());
            if let Some(p) = capture.take_peak() {
                self.peak = Some(self.peak.map_or(p, |q| q * 0.5 + p * 0.5).max(p));
            }
        }
        let t = self.started.elapsed().as_secs_f64();
        let (local, mut devices, _peers) = self.devices_now();
        devices.extend(local);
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
        let (mut local, mut devices, peers) = self.devices_now();
        for d in devices.iter_mut().chain(local.iter_mut()) {
            if let Some(h) = self.history.get(&d.id) {
                // Per-callback estimates over Wi-Fi with noisy driver
                // timestamps jitter by ±100 µs; show a 1 s average so the
                // readout reflects real offsets rather than flickering.
                let v: Vec<(f64, f64)> = h.iter().map(|&(t, e, _)| (t, e)).collect();
                let smooth: Vec<(f64, f64)> = (0..v.len())
                    .map(|i| {
                        let w = &v[i.saturating_sub(3)..=i];
                        (v[i].0, w.iter().map(|x| x.1).sum::<f64>() / w.len() as f64)
                    })
                    .collect();
                if let Some(&(_, last)) = smooth.last() {
                    d.sync_error_us = last;
                }
                d.max_error_us = smooth.iter().filter(|x| t - x.0 <= MAX_WINDOW_S).fold(0.0, |m, x| m.max(x.1.abs()));
                d.series = smooth;
            }
        }
        let mut s = LiveStatus { name: device_name(), uptime_s: t, devices, peers, local, ..Default::default() };
        match &self.session {
            Session::Idle => s.role = "idle",
            Session::Sender { handle, capture, .. } => {
                s.role = "sender";
                s.code = Some(handle.code.clone());
                s.port = Some(handle.port);
                s.source = Some(capture.description());
                s.local_output = handle.local_output_name();
                s.auto_delay = handle.auto_delay();
                s.delay_reason = handle.delay_reason();
                s.base_delay_ms = handle.base_delay_ns() as f64 / 1e6;
                s.target_delay_ms = handle.target_delay_ns() as f64 / 1e6;
                s.video_delay_ms = handle.local_presentation_delay_ns() as f64 / 1e6;
                s.video_delay_reported = capture.reports_presentation_latency();
                s.retransmits = handle.retransmits();
                s.capture_peak_db = self.peak.map(|p| 20.0 * (p.max(1e-6) as f64).log10());
                s.capture_error = capture.last_error();
                s.source_spectrum = Some(handle.source_spectrum().to_vec());
                let st = handle.servo_status();
                s.servo = Some(ServoStatus {
                    enabled: st.enabled,
                    last_round_ago_s: st.last_round_ago_s,
                    devices: st
                        .devices
                        .into_iter()
                        .map(|d| ServoDeviceStatus {
                            name: d.name,
                            residual_ms: d.residual_ms,
                            spread_ms: d.spread_ms,
                            trim_ms: d.trim_ms,
                            recalibrate: d.recalibrate,
                        })
                        .collect(),
                    error: st.error,
                });
                let w = handle.watermark_status();
                s.watermark = Some(WatermarkStatus {
                    enabled: w.enabled,
                    level_dbfs: w.level_dbfs,
                    listening: w.listening,
                    last_round_ago_s: w.last_round_ago_s,
                    devices: w
                        .devices
                        .into_iter()
                        .map(|d| WatermarkDeviceStatus {
                            name: d.name,
                            heard: d.heard,
                            residual_ms: d.residual_ms,
                            snr: d.snr,
                            trim_ms: d.trim_ms,
                            last_fix_ms: d.last_fix_ms,
                            last_fix_ago_s: d.last_fix_ago_s,
                        })
                        .collect(),
                    error: w.error,
                });
                let (v, json) = handle.layout();
                (s.layout_version, s.layout) = (v, (v > 0).then_some(json));
            }
            Session::Receiver { handle, sender_name, sender_addr, .. } => {
                s.role = "receiver";
                s.sender_name = Some(sender_name.clone());
                s.sender_addr = Some(sender_addr.to_string());
                s.local_output = Some(handle.output_name());
                let (v, json) = handle.layout();
                (s.layout_version, s.layout) = (v, (v > 0).then_some(json));
            }
        }
        s
    }
}
