//! Windows system-audio capture: WASAPI loopback of the default render
//! device, which should be VB-Cable ("CABLE Input"), so that apps play into
//! the cable and Crossfeed plays the delayed copy on the real speakers.
//!
//! cpal opens a render device as an input stream in loopback mode, and its
//! input timestamps come from `IAudioCaptureClient::GetBuffer`'s QPC
//! position, i.e. the capture time of the first frame on [`crate::now_ns`]'s
//! timeline.
//!
//! The stream is *managed*: a WASAPI loopback dies on audio-service
//! restarts, driver updates and exclusive-mode grabs, and it silently
//! captures nothing when Windows moves the default output elsewhere. The
//! error callback sets [`Loopback::failed`], and [`Loopback::maintain`]
//! (called every few hundred ms by the session) rebuilds the stream into the
//! same sample channel, so the sender thread never notices.
//!
//! After the machine sleeps, the stream usually neither errors nor delivers
//! again. A [`ResumeWatch`] notices the gap and `maintain` rebuilds then too.
//! A rebuild that fails (the device is often not back yet right after
//! resume) is retried every second until it succeeds.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::capture::ResumeWatch;
use crate::{capture_channel, CaptureRx, CaptureTx, Error};

/// How often `maintain` may poll the default output / failure flag.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// A gap this long between `maintain` calls means the machine slept.
const SLEEP_GAP: Duration = Duration::from_secs(5);

pub struct Loopback {
    state: Mutex<State>,
    /// Every rebuilt stream pushes into this same channel, so the
    /// `CaptureRx` the sender thread holds stays valid across rebuilds.
    tx: Arc<Mutex<CaptureTx>>,
    peak: Arc<AtomicU32>,
    failed: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    last_watch: Mutex<Instant>,
    resume: ResumeWatch,
}

struct State {
    stream: Option<cpal::Stream>,
    name: String,
    rate: u32,
}

// cpal's WASAPI stream handle is only used to keep the stream alive.
unsafe impl Send for Loopback {}

/// True for VB-Audio's virtual cable endpoints.
pub fn is_vb_cable(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("cable input") || n.contains("vb-audio")
}

/// Name of the current default output device, if any.
fn default_output_name() -> Option<String> {
    cpal::default_host().default_output_device().and_then(|d| d.description().ok()).map(|d| d.name().to_string())
}

/// The default output device, or an error when it is not the cable.
fn default_cable() -> Result<(cpal::Device, String), Error> {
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
    Ok((device, name))
}

impl Loopback {
    pub fn start() -> Result<(Self, CaptureRx), Error> {
        let (device, name) = default_cable()?;
        let rate = device.default_output_config()?.config().sample_rate;
        let (tx, rx) = capture_channel(rate, 2);
        let lb = Self {
            state: Mutex::new(State { stream: None, name: name.clone(), rate }),
            tx: Arc::new(Mutex::new(tx)),
            peak: Arc::new(AtomicU32::new(0)),
            failed: Arc::new(AtomicBool::new(false)),
            last_error: Arc::new(Mutex::new(None)),
            last_watch: Mutex::new(Instant::now()),
            resume: ResumeWatch::new(SLEEP_GAP),
        };
        let stream = lb.build(&device)?;
        stream.play()?;
        lb.state.lock().unwrap().stream = Some(stream);
        Ok((lb, rx))
    }

    /// Build a loopback stream on the device, feeding the shared channel.
    /// Runs on a helper thread with a timeout: some virtual devices never
    /// answer `build_input_stream`, which would otherwise hang the session
    /// (same precaution as the output side).
    fn build(&self, device: &cpal::Device) -> Result<cpal::Stream, Error> {
        let config = device.default_output_config()?.config();
        let ch = config.channels as usize;
        let tx = self.tx.clone();
        let peak = self.peak.clone();
        let failed = self.failed.clone();
        let last_error = self.last_error.clone();
        let device = device.clone();

        let (tx_done, rx_done) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("cf-loopback-build".into()).spawn(move || {
            let mut stereo = vec![0.0f32; 48_000 * 2];
            let r = device.build_input_stream::<f32, _, _>(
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
                    peak.fetch_max(p.to_bits(), Ordering::Relaxed);
                    tx.lock().unwrap().push(&stereo[..frames * 2], ts);
                },
                move |err| {
                    if crate::is_xrun_glitch(&err) {
                        // Transient: the engine dropped some captured frames
                        // but the stream is alive. Keep it (a rebuild's pts
                        // discontinuity re-seeks every receiver, local
                        // speakers included), just say what happened.
                        *last_error.lock().unwrap() = Some(format!("capture overrun: a few frames dropped ({err})"));
                    } else {
                        eprintln!("loopback capture error: {err}");
                        *last_error.lock().unwrap() = Some(format!("capture stream error: {err}"));
                        failed.store(true, Ordering::Relaxed);
                    }
                },
                None,
            );
            let _ = tx_done.send(r.map_err(|e| -> Error { Box::new(e) }));
        })?;
        match rx_done.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(s)) => Ok(s),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("the capture device did not respond in 3 s (virtual device?); giving up".into()),
        }
    }

    /// Tear the current stream down and build a fresh one on the default
    /// cable device. The sample channel stays the same throughout.
    fn rebuild(&self) -> Result<(), Error> {
        let (device, name) = default_cable()?;
        let stream = self.build(&device)?;
        let mut st = self.state.lock().unwrap();
        st.stream = None; // stop the old callbacks before the new stream starts
        stream.play()?;
        eprintln!("capture rebuilt on \"{name}\"");
        st.name = name;
        st.rate = device.default_output_config().map(|c| c.config().sample_rate).unwrap_or(st.rate);
        st.stream = Some(stream);
        Ok(())
    }
}

impl crate::Capture for Loopback {
    fn description(&self) -> String {
        let st = self.state.lock().unwrap();
        format!("system audio (WASAPI loopback of {}) · {} Hz", st.name, st.rate)
    }

    fn take_peak(&self) -> Option<f32> {
        Some(f32::from_bits(self.peak.swap(0, Ordering::Relaxed)))
    }

    fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    fn last_error(&self) -> Option<String> {
        self.last_error.lock().unwrap().clone()
    }

    fn maintain(&self) {
        // Checked on every call, before the throttle, so the gap is measured
        // between real calls.
        let woke = self.resume.check();
        if woke {
            eprintln!("machine resumed from sleep: rebuilding capture");
            self.failed.store(true, Ordering::Relaxed);
        }
        if !woke {
            let mut lw = self.last_watch.lock().unwrap();
            if lw.elapsed() < WATCH_EVERY {
                return;
            }
            *lw = Instant::now();
        }
        let failed = self.failed.swap(false, Ordering::Relaxed);
        let now_default = default_output_name();

        // Windows moved the default output elsewhere: apps no longer play
        // into the cable, so capture is silent no matter how healthy the
        // stream is. Keep the stream (it recovers when the default comes
        // back) and say what happened.
        if let Some(name) = now_default.as_deref().filter(|n| !is_vb_cable(n)) {
            *self.last_error.lock().unwrap() = Some(format!(
                "the default output changed to \"{name}\" — apps no longer play into CABLE Input, \
                 so capture is silent. Set \"CABLE Input\" as the default playback device again."
            ));
            // Keep a pending rebuild (error or resume) for when it comes back.
            if failed {
                self.failed.store(true, Ordering::Relaxed);
            }
            return;
        }

        let current = self.state.lock().unwrap().name.clone();
        let default_changed = now_default.as_deref() != Some(current.as_str());
        if failed || default_changed {
            match self.rebuild() {
                Ok(()) => *self.last_error.lock().unwrap() = None,
                Err(e) => {
                    *self.last_error.lock().unwrap() = Some(e.to_string());
                    // Try again on the next watch tick rather than leaving
                    // a dead stream in place.
                    self.failed.store(true, Ordering::Relaxed);
                }
            }
        } else {
            // Healthy and the default is still the cable: clear any earlier
            // "default switched away" message.
            *self.last_error.lock().unwrap() = None;
        }
    }
}
