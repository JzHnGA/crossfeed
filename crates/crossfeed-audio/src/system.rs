//! System-audio capture: everything the machine is playing.
//!
//! * macOS 14.2+: a Core Audio process tap (see `mac_tap`), muted while
//!   tapped so the sender's speakers only play Crossfeed's delayed copy.
//! * Windows: WASAPI loopback of the default render device, which must be
//!   VB-Cable so the real speakers stay free for the delayed copy.

use crate::{Capture, CaptureRx, Error};

#[cfg(target_os = "macos")]
pub fn start_system_capture() -> Result<(Box<dyn Capture>, CaptureRx), Error> {
    // With the Mac's output set to the Crossfeed device, everything plays
    // into the driver: capture it there. That gives exact timestamps and
    // lets the device report Crossfeed's delay to video players; a process
    // tap of a device nobody hears would do neither.
    if crate::default_output_name().is_some_and(|n| is_crossfeed_device(&n)) {
        return start_hal_capture();
    }
    let (cap, rx) = crate::mac_tap::ProcessTap::start()?;
    Ok((Box::new(cap), rx))
}

/// The Crossfeed virtual output device (hal/).
pub fn is_crossfeed_device(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case("crossfeed")
}

/// Capture from the Crossfeed virtual output device (HAL driver), macOS only.
#[cfg(target_os = "macos")]
pub fn start_hal_capture() -> Result<(Box<dyn Capture>, CaptureRx), Error> {
    let (cap, rx) = crate::hal_source::start_hal_capture()?;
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

/// One line of `crossfeed doctor`.
#[derive(Clone, Debug)]
pub struct Check {
    pub ok: bool,
    pub label: String,
    pub detail: String,
}

fn outputs_and_default() -> (Vec<String>, Option<String>) {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let default = host.default_output_device().and_then(|d| d.description().ok()).map(|d| d.name().to_string());
    (crate::list_outputs().unwrap_or_default(), default)
}

/// Virtual / loopback devices nobody can hear (capture cables, game and
/// meeting streaming drivers).
pub fn is_virtual_output(name: &str) -> bool {
    let n = name.to_lowercase();
    // Crossfeed's own virtual device (hal/): playing the delayed copy into
    // it would loop straight back into capture and leave the Mac silent.
    if is_crossfeed_device(&n) {
        return true;
    }
    [
        "cable input", "cable in ", "vb-audio", "voicemeeter", "steam streaming", "zoomaudio", "zoom audio",
        "nvidia broadcast", "virtual", "blackhole", "loopback", "soundflower", "teams audio", "discord",
    ]
    .iter()
    .any(|k| n.contains(k))
}

/// Output to play on when the user did not choose one. If the system
/// default is a virtual device (on Windows it is usually the VB-Cable used
/// for capture), pick the first real device instead. `None` means "use the
/// system default".
pub fn suggested_local_output() -> Option<String> {
    let (outs, default) = outputs_and_default();
    if default.as_deref().is_some_and(is_virtual_output) {
        // Prefer the built-in speakers: list order would otherwise hand the
        // local copy to whatever comes first, e.g. an AirPlay speaker
        // with two seconds of latency.
        let real: Vec<String> = outs.into_iter().filter(|o| !is_virtual_output(o)).collect();
        return real
            .iter()
            .find(|o| crate::output_transport(o) == crate::Transport::BuiltIn)
            .or_else(|| real.first())
            .cloned();
    }
    None
}

/// Check that this machine can act as a sender with in-sync local playback.
pub fn doctor() -> Vec<Check> {
    let (outs, default) = outputs_and_default();
    let mut checks = vec![Check {
        ok: default.is_some(),
        label: "Default output".into(),
        detail: default.clone().unwrap_or_else(|| "none".into()),
    }];

    #[cfg(target_os = "macos")]
    {
        let ver = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        let parts: Vec<u32> = ver.split('.').filter_map(|p| p.parse().ok()).collect();
        let ok = parts.first().copied().unwrap_or(0) > 14 || (parts.first() == Some(&14) && parts.get(1).copied().unwrap_or(0) >= 2);
        checks.push(Check {
            ok,
            label: "macOS 14.2+ (process taps)".into(),
            detail: if ok { format!("macOS {ver}") } else { format!("macOS {ver} — system capture needs 14.2 or later") },
        });
        checks.push(Check {
            ok: true,
            label: "Sender playback".into(),
            detail: "original audio is muted while tapped; Crossfeed replays it in sync on the default output".into(),
        });
    }

    #[cfg(windows)]
    {
        let cable = outs.iter().find(|o| crate::win_loopback::is_vb_cable(o)).cloned();
        checks.push(Check {
            ok: cable.is_some(),
            label: "VB-Cable installed".into(),
            detail: cable.clone().unwrap_or_else(|| "not found — install the free VB-Cable from vb-audio.com/Cable, then reboot".into()),
        });
        let default_is_cable = default.as_deref().is_some_and(crate::win_loopback::is_vb_cable);
        checks.push(Check {
            ok: default_is_cable,
            label: "Default playback = CABLE Input".into(),
            detail: if default_is_cable {
                "apps play into the cable; Crossfeed captures it".into()
            } else {
                "Sound settings → Output → choose \"CABLE Input (VB-Audio Virtual Cable)\"".into()
            },
        });
        let real = outs.iter().find(|o| !is_virtual_output(o)).cloned();
        checks.push(Check {
            ok: real.is_some(),
            label: "Real speakers for in-sync playback".into(),
            detail: real.unwrap_or_else(|| "no real (non-virtual) output device found — use --output NAME".into()),
        });
    }

    checks.push(Check { ok: !outs.is_empty(), label: "Output devices".into(), detail: outs.join(", ") });
    checks
}

#[cfg(test)]
mod virtual_output_tests {
    use super::is_virtual_output;

    #[test]
    fn own_device_is_virtual() {
        assert!(is_virtual_output("Crossfeed"));
        assert!(is_virtual_output("BlackHole 2ch"));
        assert!(!is_virtual_output("MacBook Pro Speakers"));
        assert!(!is_virtual_output("JBL Clip 4"));
    }
}
