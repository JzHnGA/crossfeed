//! A device's volume as its real (OS) output volume.
//!
//! The volume the app sends a device (its slider × the master) sets the
//! operating system's volume of the output it plays on (CoreAudio on macOS,
//! the endpoint volume on Windows), so 100 % means the speaker really plays
//! at 100 % and the OS volume slider moves with it. The stream itself then
//! plays at full scale. An output without an OS volume control (or iOS)
//! applies the volume as gain on the stream instead.
//!
//! Mute stays a gain of 0 and leaves the OS volume alone. The OS volume each
//! output had before Crossfeed first touched it is put back when the session
//! ends.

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
    /// Bring the output called `output` (empty = system default) to the
    /// level's volume. Cheap when nothing changed, so it can run every tick;
    /// a change of output re-applies the volume on the new device.
    pub fn sync(&mut self, output: &str, lvl: &Level) {
        let want = lvl.volume();
        // Volume 0 is silence on the stream (see `LevelWriter::process`);
        // never drive the OS volume itself to 0. If the app is killed
        // before it can restore it, the device would stay silent for
        // everything, not just Crossfeed.
        if want < 0.005 {
            return;
        }
        if self.paused || lvl.muted() || self.applied.as_ref().is_some_and(|(n, l)| n == output && *l == want) {
            return;
        }
        let name = if output.is_empty() { crossfeed_audio::default_output_name().unwrap_or_default() } else { output.to_string() };
        if !name.is_empty() && !self.saved.iter().any(|s| s.name() == name) {
            if let Some(s) = sysvol::save(&name) {
                self.saved.push(s);
            }
        }
        let os = sysvol::set_level(&name, want);
        if os != lvl.os_volume() || self.applied.as_ref().map_or(true, |(n, _)| n != output) {
            eprintln!("- volume on {name:?}: {}", if os { "system volume" } else { "no usable system volume, applied as gain" });
        }
        lvl.set_os_volume(os);
        self.applied = Some((output.to_string(), want));
    }

    /// Calibration boost on (`true`) / off. While on, `sync` leaves the OS
    /// volume alone; afterwards the volume is applied again.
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
        // No such device: the OS volume cannot be set, so the volume stays
        // gain on the stream.
        let (l, mut w) = level(48_000, 0.5, false, 1.0);
        let mut m = SysMaster::default();
        m.sync("no such output", &l);
        assert!(!l.os_volume());
        let mut buf = vec![1.0f32; 2];
        w.process(&mut buf);
        assert!((buf[0] - 0.25).abs() < 1e-6, "{buf:?}");
        // With the OS carrying the volume the stream is not attenuated.
        l.set_os_volume(true);
        let mut buf = vec![1.0f32; 2];
        w.process(&mut buf);
        assert!((buf[0] - 1.0).abs() < 1e-6, "{buf:?}");
        l.set(0.0, false);
        let mut buf = vec![1.0f32; 2];
        w.process(&mut buf);
        assert_eq!(buf[0], 0.0, "0 is silent even when the OS volume carries it");
        l.set(0.8, true);
        let mut buf = vec![1.0f32; 2];
        w.process(&mut buf);
        assert_eq!(buf[0], 0.0, "mute still silences");
    }
}
