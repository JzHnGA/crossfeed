//! System-audio capture: everything the machine is playing.
//!
//! * macOS 14.2+: a Core Audio process tap (see `mac_tap`), muted while
//!   tapped so the sender's speakers only play Crossfeed's delayed copy.
//! * Windows: WASAPI loopback of the default render device, which must be
//!   VB-Cable so the real speakers stay free for the delayed copy.

use crate::{Capture, CaptureRx, Error};

#[cfg(target_os = "macos")]
pub fn start_system_capture() -> Result<(Box<dyn Capture>, CaptureRx), Error> {
    let (cap, rx) = crate::mac_tap::ProcessTap::start()?;
    Ok((Box::new(cap), rx))
}

#[cfg(windows)]
pub fn start_system_capture() -> Result<(Box<dyn Capture>, CaptureRx), Error> {
    let (cap, rx) = crate::win_loopback::Loopback::start()?;
    Ok((Box::new(cap), rx))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn start_system_capture() -> Result<(Box<dyn Capture>, CaptureRx), Error> {
    Err("system audio capture is only available on macOS and Windows".into())
}
