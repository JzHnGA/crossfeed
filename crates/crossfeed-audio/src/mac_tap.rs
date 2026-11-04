//! placeholder
use crate::{CaptureRx, Error};
pub struct ProcessTap;
impl crate::Capture for ProcessTap { fn description(&self) -> String { "tap".into() } }
impl ProcessTap { pub fn start() -> Result<(Self, CaptureRx), Error> { Err("not yet".into()) } }
