//! Playback through cpal (CoreAudio on Apple, WASAPI on Windows).

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::{now_ns, output_transport, Error, Transport};

/// Which device channels the stereo stream goes to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// L → ch 0, R → ch 1 (other channels silent).
    Stereo,
    /// Mono sum → ch 0 only (used by `crossfeed measure`).
    LeftOnly,
    /// Mono sum → ch 1 only.
    RightOnly,
}

pub struct OutputDevice {
    device: cpal::Device,
    config: cpal::StreamConfig,
    name: String,
}

#[derive(Clone, Debug)]
pub struct OutputEntry {
    pub name: String,
    pub transport: Transport,
    pub is_default: bool,
}

/// Every output device with its link type; the system default first.
pub fn list_outputs_detailed() -> Result<Vec<OutputEntry>, Error> {
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.description().ok()).map(|d| d.name().to_string());
    let mut v: Vec<OutputEntry> = list_outputs()?
        .into_iter()
        .map(|name| OutputEntry { transport: output_transport(&name), is_default: Some(&name) == default.as_ref(), name })
        .collect();
    v.sort_by_key(|e| !e.is_default);
    Ok(v)
}

/// Name of the current system default output.
pub fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device().and_then(|d| d.description().ok()).map(|d| d.name().to_string())
}

/// Names of all output devices on the default host.
pub fn list_outputs() -> Result<Vec<String>, Error> {
    let host = cpal::default_host();
    Ok(host.output_devices()?.filter_map(|d| d.description().ok().map(|x| x.name().to_string())).collect())
}

/// Open the default output, or the first whose name contains `name`
/// (case-insensitive).
pub fn open_output(name: Option<&str>) -> Result<OutputDevice, Error> {
    #[cfg(target_os = "ios")]
    crate::ios_session::activate()?;
    let host = cpal::default_host();
    let device = match name {
        None => host.default_output_device().ok_or("no default output device")?,
        Some(want) => {
            let want = want.to_lowercase();
            host.output_devices()?
                .find(|d| d.description().map(|x| x.name().to_lowercase().contains(&want)).unwrap_or(false))
                .ok_or_else(|| format!("no output device matching \"{want}\""))?
        }
    };
    let name = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "unknown".into());
    let config = device.default_output_config()?.config();
    Ok(OutputDevice { device, config, name })
}

impl OutputDevice {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.config.channels as usize
    }

    /// Start playback. `render(stereo, presentation_ns)` must fill
    /// `stereo` (interleaved L/R) with audio whose first frame reaches the
    /// DAC at `presentation_ns` on [`crate::now_ns`]'s timeline. It runs on
    /// the real-time audio thread.
    pub fn start<F>(self, route: Route, mut render: F) -> Result<Output, Error>
    where
        F: FnMut(&mut [f32], i64) + Send + 'static,
    {
        const CHUNK: usize = 4096;
        let ch = self.channels();
        let rate = self.sample_rate() as f64;
        let mut stereo = vec![0.0f32; CHUNK * 2];
        let failed = Arc::new(AtomicBool::new(false));
        let failed_cb = failed.clone();
        let lead = Arc::new(AtomicI64::new(0));
        let lead_cb = lead.clone();
        let transport = output_transport(&self.name);

        let stream = self.device.build_output_stream::<f32, _, _>(
            self.config,
            move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
                let playback = info.timestamp().playback.as_nanos() as i64;
                // What the driver says: time from now until this buffer is heard.
                lead_cb.store(playback - now_ns(), Ordering::Relaxed);
                let frames = data.len() / ch;
                let mut done = 0;
                while done < frames {
                    let n = (frames - done).min(CHUNK);
                    let t = playback + (done as f64 * 1e9 / rate) as i64;
                    let buf = &mut stereo[..n * 2];
                    render(buf, t);
                    let out = &mut data[done * ch..(done + n) * ch];
                    for (o, s) in out.chunks_exact_mut(ch).zip(buf.chunks_exact(2)) {
                        o.fill(0.0);
                        match route {
                            Route::Stereo => {
                                o[0] = s[0];
                                if ch > 1 {
                                    o[1] = s[1];
                                }
                            }
                            Route::LeftOnly => o[0] = 0.5 * (s[0] + s[1]),
                            Route::RightOnly => o[ch.min(2) - 1] = 0.5 * (s[0] + s[1]),
                        }
                    }
                    done += n;
                }
            },
            move |err| {
                eprintln!("output stream error: {err}");
                failed_cb.store(true, Ordering::Relaxed);
            },
            None,
        )?;
        stream.play()?;
        Ok(Output { _stream: stream, failed, lead, transport, name: self.name, sample_rate: self.config.sample_rate })
    }
}

/// A running output stream; playback stops when dropped.
pub struct Output {
    _stream: cpal::Stream,
    failed: Arc<AtomicBool>,
    lead: Arc<AtomicI64>,
    pub transport: Transport,
    pub name: String,
    pub sample_rate: u32,
}

impl Output {
    /// The device reported an error (unplugged, format change). Rebuild.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    /// Shared cell holding [`Output::reported_latency_ns`], readable from other threads.
    pub fn latency_cell(&self) -> Arc<AtomicI64> {
        self.lead.clone()
    }

    /// Output latency the driver reports (buffer + device + safety offset).
    pub fn reported_latency_ns(&self) -> i64 {
        self.lead.load(Ordering::Relaxed)
    }
}
