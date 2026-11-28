//! Master volume as each device's real (OS) output volume.
//!
//! Crossfeed's per-device slider is a gain on the stream; the master volume
//! instead drives the volume slider of the operating system for the output
//! the device plays on (CoreAudio on macOS, the endpoint volume on Windows),
//! so master 100 % means the speaker really plays at 100 %. An output
//! without an OS volume control (or iOS) gets the master as gain instead.
//!
//! The OS volume each output had before Crossfeed first touched it is put
//! back when the session ends.

use crossfeed_audio::sysvol::{self, SavedVolume};

use crate::level::Level;

#[derive(Default)]
pub struct SysMaster {
    /// Master level asked for; `None` until the app sets one, so a session
    /// with an older app leaves the OS volume alone.
    want: Option<f32>,
    /// `(output name as reported by playback, level)` last applied.
    applied: Option<(String, f32)>,
    /// Original OS volume of every output we changed.
    saved: Vec<SavedVolume>,
    /// Calibration holds the OS volume at 100 % meanwhile.
    paused: bool,
}

impl SysMaster {
    pub fn set(&mut self, level: f32) {
        self.want = Some(if level.is_finite() { level.clamp(0.0, 1.0) } else { 1.0 });
    }

    /// Bring the output called `output` (empty = system default) to the
    /// wanted level. Cheap when nothing changed, so it can run every tick;
    /// a change of output re-applies the level on the new device.
    pub fn sync(&mut self, output: &str, lvl: &Level) {
        let Some(want) = self.want else { return };
        if self.paused || self.applied.as_ref().is_some_and(|(n, l)| n == output && *l == want) {
            return;
        }
        let name = if output.is_empty() { crossfeed_audio::default_output_name().unwrap_or_default() } else { output.to_string() };
        if !name.is_empty() && !self.saved.iter().any(|s| s.name() == name) {
            if let Some(s) = sysvol::save(&name) {
                self.saved.push(s);
            }
        }
        let os = sysvol::set_level(&name, want);
        lvl.set_master(if os { 1.0 } else { want });
        self.applied = Some((output.to_string(), want));
    }

    /// Calibration boost on (`true`) / off. While on, `sync` leaves the OS
    /// volume alone; afterwards the master level is applied again.
    pub fn pause(&mut self, on: bool) {
        self.paused = on;
        if !on {
            self.applied = None;
        }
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
    fn falls_back_to_gain_without_os_volume() {
        // No such device: the OS volume cannot be set, so the master
        // becomes gain on the stream.
        let (l, _w) = level(48_000, 1.0, false, 1.0);
        let mut m = SysMaster::default();
        m.sync("no such output", &l);
        assert_eq!(l.master(), 1.0, "nothing applied before the app sets a level");
        m.set(0.4);
        m.sync("no such output", &l);
        assert!((l.master() - 0.4).abs() < 1e-6);
        m.pause(true);
        m.set(0.7);
        m.sync("no such output", &l);
        assert!((l.master() - 0.4).abs() < 1e-6, "paused during calibration");
        m.pause(false);
        m.sync("no such output", &l);
        assert!((l.master() - 0.7).abs() < 1e-6);
    }
}
