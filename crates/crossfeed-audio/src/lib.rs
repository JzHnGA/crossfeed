//! Platform audio for Crossfeed: the shared monotonic clock, playback, and
//! system-audio capture.

pub mod capture;
pub mod clock;
pub mod output;
pub mod sleep;
pub mod system;
pub mod sysvol;
#[cfg(target_os = "macos")]
pub mod hal_source;
#[cfg(target_os = "ios")]
pub mod ios_session;
pub mod mic;
pub mod mic_permission;
pub mod transport;
#[cfg(target_os = "macos")]
pub mod mac_tap;
#[cfg(windows)]
mod win_loopback;

pub use capture::{capture_channel, BlockInfo, Capture, CaptureRx, CaptureTx, ToneSource};
pub use clock::now_ns;
pub use transport::{output_transport, Transport};
pub use output::{default_output_name, list_outputs, list_outputs_detailed, open_output, OutputEntry, Output, OutputDevice, Route};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// True for the transient buffer over/underrun notification backends report
/// when a few frames were dropped: the stream itself is still valid and
/// keeps delivering. Tearing the stream down for these (and rebuilding into
/// the same notification again — every freshly started WASAPI capture
/// reports one) turns a handful of lost frames into a rebuild loop with a
/// position discontinuity on every cycle, audible as constant stutter.
pub(crate) fn is_xrun_glitch(err: &cpal::Error) -> bool {
    err.kind() == cpal::ErrorKind::Xrun
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xrun_glitch_detection() {
        assert!(is_xrun_glitch(&cpal::Error::new(cpal::ErrorKind::Xrun)));
        assert!(!is_xrun_glitch(&cpal::Error::new(cpal::ErrorKind::StreamInvalidated)));
        assert!(!is_xrun_glitch(&cpal::Error::new(cpal::ErrorKind::DeviceNotAvailable)));
    }
}
