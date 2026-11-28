//! Microphone capture for calibration. Blocks until `duration` has elapsed,
//! returning a mono signal plus the capture start time on [`crate::now_ns`]'s
//! clock (so the calibration can place the click schedule precisely).

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{mpsc, Arc};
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
    // Without permission the OS records silence; fail with where to fix it.
    crate::mic_permission::ensure()?;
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
    let fallback_start = now_ns();
    // Anchor the recording to the hardware capture timestamp of the first
    // delivered buffer: stream build + play take a variable few-to-tens of
    // milliseconds, so sample 0 is NOT captured at `fallback_start`. Every
    // device is measured with its own recording, and a per-recording anchor
    // error turns directly into a device-to-device sync error.
    // `StreamInstant` shares now_ns()'s clock on every platform we support.
    let first_capture = Arc::new(AtomicI64::new(i64::MIN));
    // Frames delivered before the anchored buffer (drivers that report a
    // zero timestamp for their first buffers): the anchor is moved back by
    // them so it still marks sample 0.
    let frames_before = Arc::new(AtomicI64::new(0));
    let (fc, fb) = (first_capture.clone(), frames_before.clone());
    let stream = device.build_input_stream::<f32, _, _>(
        config,
        move |data: &[f32], info: &cpal::InputCallbackInfo| {
            let capture_ns = info.timestamp().capture.as_nanos() as i64;
            if fc.load(Ordering::SeqCst) == i64::MIN {
                if capture_ns > 0 {
                    fc.store(capture_ns, Ordering::SeqCst);
                } else {
                    fb.fetch_add((data.len() / ch) as i64, Ordering::SeqCst);
                }
            }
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
    let anchored = first_capture.load(Ordering::SeqCst);
    let anchored = (anchored != i64::MIN).then(|| anchored - frames_before.load(Ordering::SeqCst) * 1_000_000_000 / rate as i64);
    let start_ns = plausible_anchor(anchored, fallback_start, now_ns());
    Ok(MicCapture { samples, sample_rate: rate, start_ns })
}

/// The recording's start time: the driver's capture timestamp when it is
/// believable, else the time just before the stream was opened. Some input
/// drivers (USB and Bluetooth ones on Windows in particular) report capture
/// positions on a different or broken clock; trusting one that is seconds
/// off moved the whole expected click window out of the recording.
fn plausible_anchor(anchored: Option<i64>, opened_ns: i64, now: i64) -> i64 {
    match anchored {
        // Sample 0 is captured at most a little before the stream was asked
        // for (driver buffering) and well before now.
        Some(a) if a >= opened_ns - 500_000_000 && a <= opened_ns + 3_000_000_000 && a <= now => a,
        Some(a) => {
            eprintln!("mic: capture timestamp {:+.0} ms from stream start, ignored", (a - opened_ns) as f64 / 1e6);
            opened_ns
        }
        None => opened_ns,
    }
}

#[cfg(test)]
mod tests {
    use super::plausible_anchor;

    #[test]
    fn anchor_sanity() {
        let opened = 10_000_000_000i64;
        let now = opened + 5_000_000_000;
        assert_eq!(plausible_anchor(Some(opened + 40_000_000), opened, now), opened + 40_000_000);
        assert_eq!(plausible_anchor(Some(opened - 100_000_000), opened, now), opened - 100_000_000);
        assert_eq!(plausible_anchor(Some(opened + 60_000_000_000), opened, now), opened);
        assert_eq!(plausible_anchor(Some(1), opened, now), opened);
        assert_eq!(plausible_anchor(None, opened, now), opened);
    }
}
