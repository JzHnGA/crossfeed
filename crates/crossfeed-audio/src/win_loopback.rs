//! Windows system-audio capture: WASAPI loopback of the default render
//! device, which should be VB-Cable ("CABLE Input"), so that apps play into
//! the cable and Crossfeed plays the delayed copy on the real speakers.
//!
//! cpal opens a render device as an input stream in loopback mode, and its
//! input timestamps come from `IAudioCaptureClient::GetBuffer`'s QPC
//! position, i.e. the capture time of the first frame on [`crate::now_ns`]'s
//! timeline.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::{capture_channel, CaptureRx, Error};

pub struct Loopback {
    _stream: cpal::Stream,
    name: String,
    rate: u32,
    peak: Arc<AtomicU32>,
}

// cpal's WASAPI stream handle is only used to keep the stream alive.
unsafe impl Send for Loopback {}

/// True for VB-Audio's virtual cable endpoints.
pub fn is_vb_cable(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("cable input") || n.contains("vb-audio")
}

impl Loopback {
    pub fn start() -> Result<(Self, CaptureRx), Error> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("no default output device")?;
        let name = device.description().map(|d| d.name().to_string()).unwrap_or_default();
        if !is_vb_cable(&name) {
            return Err(format!(
                "the default output is \"{name}\", not VB-Cable. Set \"CABLE Input\" as the default \
                 playback device so Crossfeed can capture it and keep your speakers in sync \
                 (run `crossfeed doctor`)."
            )
            .into());
        }
        let config = device.default_output_config()?.config();
        let ch = config.channels as usize;
        let rate = config.sample_rate;
        let (mut tx, rx) = capture_channel(rate, 2);
        let peak = Arc::new(AtomicU32::new(0));
        let peak_cb = peak.clone();
        let mut stereo = vec![0.0f32; 48_000 * 2];
        let stream = device.build_input_stream::<f32, _, _>(
            config,
            move |data: &[f32], info: &cpal::InputCallbackInfo| {
                let ts = info.timestamp().capture.as_nanos() as i64;
                let frames = (data.len() / ch).min(stereo.len() / 2);
                let mut p = 0.0f32;
                for f in 0..frames {
                    let l = data[f * ch];
                    let r = if ch > 1 { data[f * ch + 1] } else { l };
                    stereo[2 * f] = l;
                    stereo[2 * f + 1] = r;
                    p = p.max(l.abs()).max(r.abs());
                }
                peak_cb.fetch_max(p.to_bits(), Ordering::Relaxed);
                tx.push(&stereo[..frames * 2], ts);
            },
            |err| eprintln!("loopback capture error: {err}"),
            None,
        )?;
        stream.play()?;
        Ok((Self { _stream: stream, name, rate, peak }, rx))
    }
}

impl crate::Capture for Loopback {
    fn description(&self) -> String {
        format!("system audio (WASAPI loopback of {}) · {} Hz", self.name, self.rate)
    }

    fn take_peak(&self) -> Option<f32> {
        Some(f32::from_bits(self.peak.swap(0, Ordering::Relaxed)))
    }
}
