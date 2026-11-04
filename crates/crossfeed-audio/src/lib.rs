//! Platform audio for Crossfeed: the shared monotonic clock, playback, and
//! system-audio capture.

pub mod clock;
pub mod output;

pub use clock::now_ns;
pub use output::{list_outputs, open_output, Output, OutputDevice, Route};

pub type Error = Box<dyn std::error::Error + Send + Sync>;
