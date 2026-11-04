//! Tauri shell for Crossfeed (macOS, Windows, iOS).
//!
//! Until the network and capture layers land, the UI is driven by the
//! engine's simulator: every number shown is a real measurement of the real
//! scheduler running against simulated clocks and networks.

use crossfeed_core::sim::{self, DeviceConfig, NetConfig, SimConfig};
use crossfeed_core::SyncState;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: &'static str,
    os: &'static str,
    arch: &'static str,
}

#[tauri::command]
fn app_info() -> AppInfo {
    AppInfo { version: env!("CARGO_PKG_VERSION"), os: std::env::consts::OS, arch: std::env::consts::ARCH }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimDeviceInput {
    /// User trim, ms. Positive plays later.
    pub offset_ms: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimInput {
    pub seed: u64,
    pub duration_s: f64,
    pub target_delay_ms: f64,
    pub devices: Vec<SimDeviceInput>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimDeviceOutput {
    index: usize,
    name: String,
    link: &'static str,
    output_rate: u32,
    reported_latency_ms: f64,
    offset_ms: f64,
    mean_error_us: f64,
    rms_error_us: f64,
    max_error_us: f64,
    true_drift_ppm: f64,
    estimated_drift_ppm: f64,
    clock_jitter_us: f64,
    rtt_min_ms: f64,
    buffer_ms: f64,
    correction_ppm: f64,
    packets: u64,
    late_packets: u64,
    missing_frames: u64,
    resyncs: u64,
    state: &'static str,
    series: Vec<(f64, f64)>,
    snapshot_error_us: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotOutput {
    start_s: f64,
    sample_rate: u32,
    reference: Vec<f32>,
    devices: Vec<Vec<f32>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimOutput {
    devices: Vec<SimDeviceOutput>,
    worst_pair_us: f64,
    snapshot: SnapshotOutput,
    duration_s: f64,
    warmup_s: f64,
    elapsed_ms: f64,
}

/// The three simulated rooms. Hidden latency on the Bluetooth speaker is the
/// part its driver does not report — exactly what the manual trim fixes.
fn rooms() -> Vec<(DeviceConfig, &'static str)> {
    let base = SimConfig::two_room_default().receivers;
    let mut bt = base[1].clone();
    bt.name = "living-room-bt".into();
    bt.clock_offset_s = 4_321.0;
    bt.clock_ppm = -17.0;
    bt.net = NetConfig { base_delay_ms: 1.5, jitter_ms: 1.5, spike_probability: 0.005, spike_max_ms: 25.0, loss: 0.002, ..NetConfig::wifi() };
    bt.output_rate = 48_000;
    bt.period_frames = 480;
    bt.output_latency_ms = 32.0;
    bt.hidden_latency_ms = 4.2;
    let mut wired = base[0].clone();
    wired.name = "studio-mac".into();
    let mut wifi = base[1].clone();
    wifi.name = "kitchen-ipad".into();
    vec![(wired, "wired"), (wifi, "wifi"), (bt, "wifi+bt")]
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

#[tauri::command]
async fn run_simulation(input: SimInput) -> Result<SimOutput, String> {
    tauri::async_runtime::spawn_blocking(move || simulate(input)).await.map_err(|e| e.to_string())
}

/// Run the engine simulator with the UI's settings (blocking, ~1 s).
pub fn simulate(input: SimInput) -> SimOutput {
    let rooms = rooms();
    let mut cfg = SimConfig::two_room_default();
    cfg.seed = input.seed;
    cfg.duration_s = input.duration_s.clamp(10.0, 120.0);
    cfg.warmup_s = (cfg.duration_s / 4.0).min(10.0);
    cfg.target_delay_ms = input.target_delay_ms.clamp(40.0, 500.0);
    cfg.receivers = rooms
        .iter()
        .enumerate()
        .map(|(i, (d, _))| {
            let mut d = d.clone();
            d.user_offset_ms = input.devices.get(i).map_or(0.0, |x| x.offset_ms.clamp(-500.0, 500.0));
            d
        })
        .collect();

    let started = std::time::Instant::now();
    let report = sim::run(&cfg);
    let elapsed_ms = started.elapsed().as_secs_f64() * 1e3;

    let snap = report.snapshot;
    let snapshot = SnapshotOutput {
        start_s: snap.start_s,
        sample_rate: snap.sample_rate,
        reference: snap.reference,
        devices: snap.devices,
    };
    let devices = report
        .devices
        .into_iter()
        .zip(&cfg.receivers)
        .zip(&rooms)
        .enumerate()
        .map(|(index, ((r, d), (_, link)))| SimDeviceOutput {
            index,
            name: r.name,
            link,
            output_rate: d.output_rate,
            reported_latency_ms: d.output_latency_ms,
            offset_ms: d.user_offset_ms,
            mean_error_us: r.error.mean_us,
            rms_error_us: r.error.rms_us,
            max_error_us: r.error.max_abs_us,
            true_drift_ppm: r.true_drift_ppm,
            estimated_drift_ppm: r.estimated_drift_ppm,
            clock_jitter_us: r.stats.clock.jitter_ns / 1e3,
            rtt_min_ms: r.stats.clock.rtt_min_ns as f64 / 1e6,
            buffer_ms: r.stats.buffer_ms,
            correction_ppm: r.stats.correction_ppm,
            packets: r.stats.packets,
            late_packets: r.stats.late_packets,
            missing_frames: r.stats.missing_frames,
            resyncs: r.stats.resyncs,
            state: state_name(r.stats.state),
            series: r.series,
        snapshot_error_us: r.snapshot_error_us,
        })
        .collect();
    let worst_pair_us = report.pairs.iter().map(|p| p.error.max_abs_us).fold(0.0, f64::max);
    SimOutput { devices, worst_pair_us, snapshot, duration_s: cfg.duration_s, warmup_s: cfg.warmup_s, elapsed_ms }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![app_info, run_simulation])
        .run(tauri::generate_context!())
        .expect("error while running Crossfeed");
}
