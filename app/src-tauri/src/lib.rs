//! Tauri shell for Crossfeed (macOS, Windows, iOS).
//!
//! Two modes: **Live** drives real sessions through [`live::LiveService`];
//! **Simulation** runs the engine against simulated clocks and networks,
//! where ground truth is known.

pub mod live;
#[cfg(target_os = "macos")]
mod driver;
#[cfg(desktop)]
mod tray;

use crossfeed_core::sim::{self, DeviceConfig, NetConfig, SimConfig};
use crossfeed_core::SyncState;
use std::sync::Arc;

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

#[tauri::command]
async fn live_devices() -> Result<Vec<live::Peer>, String> {
    tauri::async_runtime::spawn_blocking(live::devices).await.map_err(|e| e.to_string())?
}

macro_rules! blocking {
    ($state:expr, |$svc:ident| $body:expr) => {{
        let svc: Arc<live::LiveService> = $state.inner().clone();
        tauri::async_runtime::spawn_blocking(move || {
            let $svc = &svc;
            $body
        })
        .await
        .map_err(|e| e.to_string())
    }};
}

type Live<'a> = tauri::State<'a, Arc<live::LiveService>>;

#[tauri::command]
async fn live_start_sender(app: tauri::AppHandle, state: Live<'_>, request: live::SendRequest) -> Result<(), String> {
    // The "Crossfeed device" source needs the virtual device: install it
    // now if the launch prompt was cancelled.
    #[cfg(target_os = "macos")]
    if request.source == "hal" {
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || driver::ensure(&app, true))
            .await
            .map_err(|e| e.to_string())??;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = &app;
    blocking!(state, |s| s.start_sender(request))?
}

#[tauri::command]
async fn live_start_receiver(state: Live<'_>, request: live::ReceiveRequest) -> Result<(), String> {
    blocking!(state, |s| s.start_receiver(request))?
}

#[tauri::command]
async fn live_stop(state: Live<'_>) -> Result<(), String> {
    blocking!(state, |s| s.stop())
}

#[tauri::command]
async fn live_status(state: Live<'_>) -> Result<live::LiveStatus, String> {
    blocking!(state, |s| s.status())
}

#[tauri::command]
async fn live_set_offset(state: Live<'_>, id: String, ms: f64) -> Result<(), String> {
    blocking!(state, |s| s.set_offset(id, ms))?
}

#[tauri::command]
async fn live_set_volume(state: Live<'_>, id: String, volume: f32, muted: bool) -> Result<(), String> {
    blocking!(state, |s| s.set_volume(id, volume, muted))?
}

/// Master volume: the device's OS output volume (0–1).
#[tauri::command]
async fn live_set_sys_volume(state: Live<'_>, id: String, level: f32) -> Result<(), String> {
    blocking!(state, |s| s.set_sys_volume(id, level))?
}

#[tauri::command]
fn live_set_av_trim(ms: f64) {
    live::set_av_trim_ms(ms);
}

#[tauri::command]
async fn live_set_mix(state: Live<'_>, id: String, mix: [f32; 4]) -> Result<(), String> {
    blocking!(state, |s| s.set_mix(id, mix))?
}

#[tauri::command]
async fn live_set_channel(state: Live<'_>, id: String, channel: u8) -> Result<(), String> {
    blocking!(state, |s| s.set_channel(id, channel))?
}

#[tauri::command]
async fn live_spectra(state: Live<'_>) -> Result<live::Spectra, String> {
    blocking!(state, |s| s.spectra())
}

#[tauri::command]
async fn live_outputs() -> Result<Vec<live::OutputItem>, String> {
    tauri::async_runtime::spawn_blocking(live::outputs).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn live_set_output(state: Live<'_>, id: String, name: Option<String>) -> Result<(), String> {
    blocking!(state, |s| s.set_output(id, name))?
}

#[tauri::command]
async fn live_set_layout(state: Live<'_>, json: String) -> Result<(), String> {
    blocking!(state, |s| s.set_layout(json))?
}

#[tauri::command]
async fn live_add_output(state: Live<'_>, name: String) -> Result<(), String> {
    blocking!(state, |s| s.add_output(name))?
}

#[tauri::command]
async fn live_remove_output(state: Live<'_>, id: String) -> Result<(), String> {
    blocking!(state, |s| s.remove_output(id))?
}

#[tauri::command]
async fn live_set_auto_delay(state: Live<'_>, on: bool) -> Result<(), String> {
    blocking!(state, |s| s.set_auto_delay(on))?
}

/// Enable/disable the real-time trim servo (sender).
#[tauri::command]
async fn live_set_servo(state: Live<'_>, on: bool) -> Result<(), String> {
    blocking!(state, |s| s.set_servo(on))?
}

/// Turn the inaudible watermark and its microphone tracking on or off
/// (sender, experimental).
#[tauri::command]
async fn live_set_watermark(state: Live<'_>, on: bool) -> Result<(), String> {
    blocking!(state, |s| s.set_watermark(on))?
}

#[tauri::command]
async fn live_calibrate(state: Live<'_>, mic: Option<String>) -> Result<Vec<live::CalibrationResult>, String> {
    blocking!(state, |s| s.calibrate(mic))?
}

/// Re-measure with current offsets: `measured_delay_ms` is the residual.
#[tauri::command]
async fn live_verify_calibration(state: Live<'_>, mic: Option<String>) -> Result<Vec<live::CalibrationResult>, String> {
    blocking!(state, |s| s.verify_calibration(mic))?
}

/// Microphones on this machine, default first (calibration input choice).
#[tauri::command]
async fn live_inputs() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(|| crossfeed_audio::mic::list_inputs().map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn live_set_delay(state: Live<'_>, ms: f64) -> Result<(), String> {
    blocking!(state, |s| s.set_delay(ms))?
}

/// The UI's language, for the menu bar / tray menu.
#[tauri::command]
fn set_locale(locale: String) {
    #[cfg(desktop)]
    tray::set_locale(&locale);
    #[cfg(not(desktop))]
    let _ = locale;
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let service = Arc::new(live::LiveService::new());
    let on_exit = service.clone();
    #[cfg(desktop)]
    let for_tray = service.clone();
    #[cfg(desktop)]
    let on_close = service.clone();
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(service);
    #[cfg(desktop)]
    let builder = builder
        .setup(move |app| {
            tray::install(app.handle(), for_tray.clone())?;
            #[cfg(target_os = "macos")]
            driver::ensure_at_launch(app.handle());
            Ok(())
        })
        .on_window_event(move |window, event| {
            // During a session, closing the window only hides it: the
            // session keeps playing and the menu bar icon brings it back.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if on_close.status().role != "idle" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        });
    builder
        .invoke_handler(tauri::generate_handler![
            app_info,
            run_simulation,
            live_devices,
            live_start_sender,
            live_start_receiver,
            live_stop,
            live_status,
            live_set_offset,
            live_set_delay,
            live_set_volume,
            live_set_sys_volume,
            live_set_channel,
            live_set_mix,
            live_set_av_trim,
            live_spectra,
            live_outputs,
            live_set_output,
            live_add_output,
            live_remove_output,
            live_set_layout,
            live_set_auto_delay,
            live_set_servo,
            live_set_watermark,
            live_calibrate,
            live_verify_calibration,
            live_inputs,
            set_locale
        ])
        .build(tauri::generate_context!())
        .expect("error while building Crossfeed")
        .run(move |_app, event| match event {
            // Release the capture tap so the Mac's own audio is unmuted.
            tauri::RunEvent::Exit => on_exit.stop(),
            // Clicking the Dock icon brings back a window hidden by close.
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { has_visible_windows: false, .. } => tray::show_main(_app),
            _ => {}
        });
}
