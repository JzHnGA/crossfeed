//! Microphone capture for calibration. Blocks until `duration` has elapsed,
//! returning a mono signal plus the capture start time on [`crate::now_ns`]'s
//! clock (so the calibration can place the click schedule precisely).

use std::sync::mpsc;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::{now_ns, Error};

pub struct MicCapture {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    /// [`crate::now_ns`] at the moment the stream started delivering.
    pub start_ns: i64,
}

/// Record `duration` of the default microphone, down-mixed to mono.
pub fn capture(duration: Duration) -> Result<MicCapture, Error> {
    capture_from(None, duration)
}

/// This machine's input devices (microphones), default first.
pub fn list_inputs() -> Result<Vec<String>, Error> {
    let host = cpal::default_host();
    let default = host.default_input_device().and_then(|d| d.description().ok()).map(|d| d.name().to_string());
    let mut names: Vec<String> = host
        .input_devices()?
        .filter_map(|d| d.description().ok().map(|x| x.name().to_string()))
        .filter(|n| !crate::system::is_virtual_output(n))
        .collect();
    names.dedup();
    if let Some(d) = default {
        if let Some(i) = names.iter().position(|n| *n == d) {
            let n = names.remove(i);
            names.insert(0, n);
        }
    }
    Ok(names)
}

/// Record `duration` from the input device whose name contains `name`
/// (case-insensitive), or the default microphone for `None`.
pub fn capture_from(name: Option<&str>, duration: Duration) -> Result<MicCapture, Error> {
    let host = cpal::default_host();
    let device = match name {
        None => host.default_input_device().ok_or("no microphone / input device found")?,
        Some(want) => {
            let want = want.to_lowercase();
            host.input_devices()?
                .find(|d| d.description().map(|x| x.name().to_lowercase().contains(&want)).unwrap_or(false))
                .ok_or_else(|| format!("microphone \"{want}\" not found"))?
        }
    };
    let config = device.default_input_config()?.config();
    let rate = config.sample_rate;
    let ch = config.channels.max(1) as usize;
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let start = now_ns();
    let stream = device.build_input_stream::<f32, _, _>(
        config,
        move |data: &[f32], _| {
            let mono: Vec<f32> = data.chunks(ch).map(|f| f.iter().sum::<f32>() / ch as f32).collect();
            let _ = tx.send(mono);
        },
        |err| eprintln!("mic capture error: {err}"),
        None,
    )?;
    stream.play()?;
    let started = Instant::now();
    let mut samples = Vec::with_capacity((rate as f64 * duration.as_secs_f64()) as usize + rate as usize);
    while started.elapsed() < duration {
        while let Ok(chunk) = rx.try_recv() {
            samples.extend_from_slice(&chunk);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(stream);
    // Drain whatever is left.
    while let Ok(chunk) = rx.try_recv() {
        samples.extend_from_slice(&chunk);
    }
    samples.truncate((rate as f64 * duration.as_secs_f64() * 1.05) as usize);
    Ok(MicCapture { samples, sample_rate: rate, start_ns: start })
}
