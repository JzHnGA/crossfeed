//! Platform audio for Crossfeed: the shared monotonic clock, playback, and
//! system-audio capture.

pub mod capture;
pub mod clock;
pub mod output;
pub mod system;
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
