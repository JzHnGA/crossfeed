//! Output that survives device changes.
//!
//! Bluetooth headphones come and go, and connecting them usually changes
//! the system default output. [`Playback`] owns the scheduler's audio half
//! behind a mutex so the cpal stream can be torn down and rebuilt on another
//! device (or another sample rate) without touching the session: it rebuilds
//! when the stream reports an error, or — when following the default —
//! when the default device changes.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossfeed_audio::{open_output, Output, Route, Transport};
use crossfeed_core::rt::AudioSide;

use crate::level::LevelWriter;
use crate::Error;

struct Player {
    audio: AudioSide,
    writer: LevelWriter,
}

/// What a report needs to say about the output, readable from any thread.
#[derive(Clone, Default)]
pub struct OutputMeta {
    pub name: String,
    pub transport: Transport,
    latency: Option<Arc<AtomicI64>>,
}

impl OutputMeta {
    pub fn latency_ms(&self) -> f32 {
        self.latency.as_ref().map_or(0.0, |l| l.load(Ordering::Relaxed) as f32 / 1e6)
    }
}

pub struct Playback {
    player: Arc<Mutex<Player>>,
    meta: Arc<Mutex<OutputMeta>>,
    output: Option<Output>,
    /// `None` follows the system default (skipping virtual devices).
    choice: Option<String>,
    route: Route,
    target: Option<String>,
    /// A chosen device that is missing stays silent (and is retried every
    /// second) instead of falling back to the system default — for an output
    /// that must never play somewhere else, like one of several Bluetooth
    /// speakers driven from one computer.
    strict: bool,
    last_check: Instant,
    pub rebuilds: u64,
    pub last_error: Option<String>,
}

const CHECK_EVERY: Duration = Duration::from_millis(1000);

fn resolve(choice: &Option<String>) -> Option<String> {
    choice.clone().or_else(crossfeed_audio::system::suggested_local_output)
}

impl Playback {
    /// `strict`: see the `strict` field. A strict playback whose device is
    /// missing still starts (silent) and attaches when the device appears.
    pub fn start(choice: Option<String>, route: Route, audio: AudioSide, writer: LevelWriter, strict: bool) -> Result<Self, Error> {
        let strict = strict && choice.is_some();
        let mut p = Self {
            player: Arc::new(Mutex::new(Player { audio, writer })),
            meta: Arc::new(Mutex::new(OutputMeta::default())),
            output: None,
            target: resolve(&choice),
            choice,
            route,
            strict,
            last_check: Instant::now(),
            rebuilds: 0,
            last_error: None,
        };
        match p.open() {
            Ok(()) => {}
            Err(e) if strict => p.last_error = Some(e.to_string()),
            Err(e) => return Err(e),
        }
        Ok(p)
    }

    fn open(&mut self) -> Result<(), Error> {
        self.output = None; // stop callbacks before re-pointing the scheduler
        let strict = self.strict;
        let device = open_output(self.target.as_deref()).or_else(|e| {
            // A chosen device that vanished: fall back to the default
            // (unless this output must only ever play on that device).
            if self.target.is_some() && !strict {
                open_output(None)
            } else {
                Err(e)
            }
        })?;
        self.player.lock().unwrap().audio.reset_output(device.sample_rate());
        let p = self.player.clone();
        let out = device.start(self.route, move |buf, t| match p.try_lock() {
            Ok(mut g) => {
                let g = &mut *g;
                g.audio.render(buf, t);
                g.writer.process(buf);
            }
            Err(_) => buf.fill(0.0),
        })?;
        *self.meta.lock().unwrap() = OutputMeta { name: out.name.clone(), transport: out.transport, latency: Some(out.latency_cell()) };
        self.output = Some(out);
        self.last_error = None;
        Ok(())
    }

    /// Call every few hundred ms from the thread that owns the session.
    pub fn maintain(&mut self) {
        if self.last_check.elapsed() < CHECK_EVERY {
            return;
        }
        self.last_check = Instant::now();
        let target = resolve(&self.choice);
        let failed = self.output.as_ref().map_or(true, |o| o.failed());
        // Following the default but opened by name (the fallback in
        // `open_output`, which does not reroute by itself): reopen when the
        // default moves to another device.
        let default_moved = target.is_none()
            && self.output.as_ref().is_some_and(|o| crossfeed_audio::default_output_name().is_some_and(|d| d != o.name));
        if failed || target != self.target || default_moved {
            self.target = target;
            self.rebuilds += 1;
            if let Err(e) = self.open() {
                self.last_error = Some(e.to_string());
            }
        }
    }

    /// Pick an output (`None` = follow the system default).
    pub fn set_choice(&mut self, choice: Option<String>) -> Result<(), Error> {
        if choice.is_none() {
            self.strict = false;
        }
        self.choice = choice;
        self.target = resolve(&self.choice);
        self.rebuilds += 1;
        self.open()
    }

    /// An output stream is open and has not failed.
    pub fn is_playing(&self) -> bool {
        self.output.as_ref().is_some_and(|o| !o.failed())
    }

    pub fn meta(&self) -> Arc<Mutex<OutputMeta>> {
        self.meta.clone()
    }

    pub fn choice(&self) -> Option<&str> {
        self.choice.as_deref()
    }

    pub fn name(&self) -> String {
        self.output.as_ref().map(|o| o.name.clone()).unwrap_or_default()
    }

    pub fn sample_rate(&self) -> u32 {
        self.output.as_ref().map_or(0, |o| o.sample_rate)
    }

    pub fn transport(&self) -> Transport {
        self.output.as_ref().map(|o| o.transport).unwrap_or_default()
    }

    /// Output latency the driver reports, ns.
    pub fn latency_ns(&self) -> i64 {
        self.output.as_ref().map_or(0, |o| o.reported_latency_ns())
    }
}
