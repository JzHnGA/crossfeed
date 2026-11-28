//! Capture from the Crossfeed virtual output device (AudioServerPlugIn).
//!
//! The plugin (`hal/`) streams interleaved float32 stereo over a localhost
//! UDP socket: `magic(4) | host_ns(8) | frame_count(4) | samples…`, one
//! datagram per IO cycle. This module receives those datagrams and feeds them
//! into a capture channel with sample-accurate timestamps.
//!
//! It also talks back: `magic(4) | latency_frames(4)` to the driver's
//! address, once a second and whenever the value moves. The driver reports
//! that as the device's `kAudioDevicePropertyLatency`, so video players
//! (AVFoundation, browsers, IINA…) delay their picture by Crossfeed's
//! end-to-end delay — the way they already do for AirPlay.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{capture_channel, CaptureRx, Error};

pub const HAL_PORT: u16 = 47801;
const MAGIC: u32 = 0x4C48_4658; // "XFHL" little-endian
const HEADER: usize = 16;
const CONTROL_MAGIC: u32 = 0x4348_4658; // "XFHC" little-endian
const RATE: f64 = 48_000.0;
/// Resend period for the latency report (the driver forgets it after 5 s).
const CONTROL_EVERY: Duration = Duration::from_secs(1);

/// Control datagram telling the driver which latency to report.
fn control_packet(latency_ns: i64) -> [u8; 8] {
    let frames = ((latency_ns.max(0) as f64 / 1e9) * RATE).round().min(u32::MAX as f64) as u32;
    let mut p = [0u8; 8];
    p[..4].copy_from_slice(&CONTROL_MAGIC.to_ne_bytes());
    p[4..].copy_from_slice(&frames.to_ne_bytes());
    p
}

/// Receiver that sits until the HAL source is dropped.
pub struct HalSource {
    stop: Arc<AtomicBool>,
    /// Latency to report to the system, ns (-1 = not set yet).
    latency_ns: Arc<AtomicI64>,
}

impl crate::Capture for HalSource {
    fn description(&self) -> String {
        "Crossfeed virtual output device (HAL)".into()
    }

    fn set_presentation_latency_ns(&self, ns: i64) {
        self.latency_ns.store(ns.max(0), Ordering::Relaxed);
    }

    fn reports_presentation_latency(&self) -> bool {
        true
    }
}

impl Drop for HalSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Start capturing from the HAL device. Errors if the port is already bound
/// (another capture source is running) or no plugin is installed yet; the
/// latter just means silence until an app plays to the device.
pub fn start_hal_capture() -> Result<(HalSource, CaptureRx), Error> {
    let socket = UdpSocket::bind(("127.0.0.1", HAL_PORT))
        .map_err(|e| format!("cannot bind HAL source on 127.0.0.1:{HAL_PORT}: {e} (is the Crossfeed driver installed?)"))?;
    socket.set_read_timeout(Some(Duration::from_millis(400)))?;

    let (tx, rx) = capture_channel(48_000, 2);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_cb = stop.clone();
    let latency_ns = Arc::new(AtomicI64::new(-1));
    let latency_cb = latency_ns.clone();
    std::thread::Builder::new()
        .name("cf-hal-source".into())
        .spawn(move || {
            let mut buf = vec![0u8; 65536];
            let mut tx = tx;
            let mut block = Vec::new();
            // The driver's address (its ephemeral port), learned from the
            // audio it sends or its once-a-second hello while idle (a
            // 4-byte datagram, ignored below); the latency report goes back
            // there, so a player sees it before its first IO cycle.
            let mut driver: Option<SocketAddr> = None;
            let mut sent: Option<(i64, Instant)> = None;
            while !stop_cb.load(Ordering::Relaxed) {
                let got = socket.recv_from(&mut buf);
                if let Ok((_, from)) = &got {
                    if driver != Some(*from) {
                        driver = Some(*from);
                        sent = None;
                    }
                }
                // Whole 5 ms steps: the delay's headroom term moves by
                // fractions of a millisecond all the time, and the driver
                // ignores changes that small anyway.
                let want = latency_cb.load(Ordering::Relaxed);
                let want = if want > 0 { (want + 2_500_000) / 5_000_000 * 5_000_000 } else { want };
                if let (Some(to), true) = (driver, want >= 0) {
                    let due = sent.map_or(true, |(v, at)| v != want || at.elapsed() >= CONTROL_EVERY);
                    if due {
                        let _ = socket.send_to(&control_packet(want), to);
                        sent = Some((want, Instant::now()));
                    }
                }
                let Ok((n, _)) = got else { continue };
                if n < HEADER {
                    continue;
                }
                let magic = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
                if magic != MAGIC {
                    continue;
                }
                let host_ns = i64::from_ne_bytes(buf[4..12].try_into().unwrap());
                let frames = u32::from_ne_bytes(buf[12..16].try_into().unwrap()) as usize;
                let want = frames * 2 * 4;
                if n < HEADER + want {
                    continue;
                }
                block.clear();
                block.reserve(frames * 2);
                for b in buf[HEADER..HEADER + want].chunks_exact(4) {
                    block.push(f32::from_ne_bytes([b[0], b[1], b[2], b[3]]));
                }
                tx.push(&block, host_ns);
            }
            // Stopped: players should stop holding their video back.
            if let Some(to) = driver {
                let _ = socket.send_to(&control_packet(0), to);
            }
        })
        .map_err(|e| e.to_string())?;

    Ok((HalSource { stop, latency_ns }, rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_packet_encodes_frames() {
        let p = control_packet(250_000_000); // 250 ms
        assert_eq!(u32::from_ne_bytes(p[..4].try_into().unwrap()), CONTROL_MAGIC);
        assert_eq!(u32::from_ne_bytes(p[4..].try_into().unwrap()), 12_000);
        assert_eq!(u32::from_ne_bytes(control_packet(-5)[4..].try_into().unwrap()), 0);
    }
}
