//! Capture from the Crossfeed virtual output device (AudioServerPlugIn).
//!
//! The plugin (`hal/`) streams interleaved float32 stereo over a localhost
//! UDP socket: `magic(4) | host_ns(8) | frame_count(4) | samples…`, one
//! datagram per IO cycle. This module receives those datagrams and feeds them
//! into a capture channel with sample-accurate timestamps.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::{capture_channel, CaptureRx, Error};

pub const HAL_PORT: u16 = 47801;
const MAGIC: u32 = 0x4C48_4658; // "XFHL" little-endian
const HEADER: usize = 16;

/// Receiver that sits until the HAL source is dropped.
pub struct HalSource {
    stop: Arc<AtomicBool>,
}

impl crate::Capture for HalSource {
    fn description(&self) -> String {
        "Crossfeed virtual output device (HAL)".into()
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
    std::thread::Builder::new()
        .name("cf-hal-source".into())
        .spawn(move || {
            let mut buf = vec![0u8; 65536];
            let mut tx = tx;
            let mut block = Vec::new();
            while !stop_cb.load(Ordering::Relaxed) {
                let Ok((n, _)) = socket.recv_from(&mut buf) else { continue };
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
        })
        .map_err(|e| e.to_string())?;

    Ok((HalSource { stop }, rx))
}
