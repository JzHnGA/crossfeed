//! Each device plays at full system volume during a session.
//!
//! The volume the app sends a device (its slider × the master) is applied
//! as gain on the stream, which every output obeys. The operating system's
//! volume of the output the device plays on (CoreAudio on macOS, the
//! endpoint volume on Windows) is held at 100 % meanwhile, so master 100 ×
//! slider 100 means the speaker really plays at full volume. (Driving the
//! OS volume itself was unreliable: some Bluetooth speakers accept the new
//! level and ignore it.)
//!
//! The OS volume each output had before Crossfeed first touched it is put
//! back when the session ends.

use crossfeed_audio::sysvol::{self, SavedVolume};

use crate::level::Level;

#[derive(Default)]
pub struct SysMaster {
    /// `(output name as reported by playback, level)` last applied.
    applied: Option<(String, f32)>,
    /// Original OS volume of every output we changed.
    saved: Vec<SavedVolume>,
    /// Calibration holds the OS volume at 100 % meanwhile.
    paused: bool,
}

impl SysMaster {
    /// Hold the OS volume of the output called `output` (empty = system
    /// default) at 100 %. Cheap when nothing changed, so it can run every
    /// tick; a change of output applies it to the new device.
    pub fn sync(&mut self, output: &str, _lvl: &Level) {
        const FULL: f32 = 1.0;
        if self.paused || self.applied.as_ref().is_some_and(|(n, _)| n == output) {
            return;
        }
        let name = if output.is_empty() { crossfeed_audio::default_output_name().unwrap_or_default() } else { output.to_string() };
        if !name.is_empty() && !self.saved.iter().any(|s| s.name() == name) {
            if let Some(s) = sysvol::save(&name) {
                self.saved.push(s);
            }
        }
        let os = sysvol::set_level(&name, FULL);
        eprintln!("- system volume of {name:?}: {}", if os { "100 %" } else { "not settable" });
        self.applied = Some((output.to_string(), FULL));
    }

    /// Calibration boost on (`true`) / off. While on, `sync` leaves the OS
    /// volume alone; afterwards the volume is applied again.
    pub fn pause(&mut self, on: bool) {
        self.paused = on;
        if !on {
            self.applied = None;
        }
    }

    /// A calibration boost is on.
    pub fn paused(&self) -> bool {
        self.paused
    }

    /// Put every output's OS volume back as it was before the session.
    pub fn restore(&mut self) {
        for s in self.saved.drain(..) {
            s.restore();
        }
        self.applied = None;
    }
}

impl Drop for SysMaster {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::level;

    #[test]
    fn volume_is_gain_on_the_stream() {
        let (l, mut w) = level(48_000, 0.5, false, 1.0);
        let mut m = SysMaster::default();
        m.sync("no such output", &l);
        let mut buf = vec![1.0f32; 2];
        w.process(&mut buf);
        assert!((buf[0] - 0.25).abs() < 1e-6, "{buf:?}");
        l.set(0.0, false);
        let mut buf = vec![1.0f32; 2];
        w.process(&mut buf);
        assert_eq!(buf[0], 0.0);
    }
}
