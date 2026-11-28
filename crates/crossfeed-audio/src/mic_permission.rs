//! Microphone permission. Calibration, the click servo and the watermark
//! tracker all listen with the microphone; without permission the OS hands
//! them silence and every device reads as "not heard".
//!
//! - **macOS** asks the user once per app. A hardened-runtime build without
//!   the `com.apple.security.device.audio-input` entitlement is denied
//!   *without* a prompt (see `app/src-tauri/Entitlements.plist`), and a
//!   CoreAudio input stream opened before the answer records silence. So
//!   [`ensure`] asks explicitly through AVFoundation and waits for the
//!   answer before anything records.
//! - **Windows** never prompts desktop apps; the switch is in Settings →
//!   Privacy & security → Microphone. [`ensure`] reads it and explains.

/// Make sure this process may record from the microphone, asking the user
/// if they have not answered yet (blocks until they do, up to 2 minutes).
/// `Err` carries a message that says where to turn it on.
pub fn ensure() -> Result<(), String> {
    imp::ensure()
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, Bool};
    use objc2_foundation::NSString;
    use std::time::Duration;

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {}

    const DENIED: &str = "microphone access is off for Crossfeed: turn it on in System Settings → Privacy & Security → Microphone, then restart Crossfeed";

    /// AVAuthorizationStatus.
    const NOT_DETERMINED: isize = 0;
    const AUTHORIZED: isize = 3;

    pub fn ensure() -> Result<(), String> {
        let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
            return Ok(()); // AVFoundation unavailable: let the capture try
        };
        // AVMediaTypeAudio's value.
        let media = NSString::from_str("soun");
        let status: isize = unsafe { msg_send![cls, authorizationStatusForMediaType: &*media] };
        match status {
            AUTHORIZED => Ok(()),
            NOT_DETERMINED => {
                let (tx, rx) = std::sync::mpsc::channel::<bool>();
                let handler = block2::RcBlock::new(move |granted: Bool| {
                    let _ = tx.send(granted.as_bool());
                });
                let () = unsafe { msg_send![cls, requestAccessForMediaType: &*media, completionHandler: &*handler] };
                match rx.recv_timeout(Duration::from_secs(120)) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(DENIED.into()),
                    Err(_) => Err("no answer to the microphone permission prompt".into()),
                }
            }
            _ => Err(DENIED.into()),
        }
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    const STORE: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The consent value ("Allow"/"Deny") under `key\sub`, if set.
    fn consent(root: HKEY, sub: &str) -> Option<String> {
        let (k, v) = (wide(sub), wide("Value"));
        let mut buf = [0u16; 32];
        let mut len = (buf.len() * 2) as u32;
        let rc = unsafe { RegGetValueW(root, k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
        if rc != 0 {
            return None;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }

    pub fn ensure() -> Result<(), String> {
        let denied = |v: Option<String>| v.is_some_and(|v| v.eq_ignore_ascii_case("deny"));
        if denied(consent(HKEY_LOCAL_MACHINE, STORE)) || denied(consent(HKEY_CURRENT_USER, STORE)) {
            return Err("microphone access is off: turn on Settings → Privacy & security → Microphone → \"Microphone access\"".into());
        }
        if denied(consent(HKEY_CURRENT_USER, &format!(r"{STORE}\NonPackaged"))) {
            return Err("microphone access is off for desktop apps: turn on Settings → Privacy & security → Microphone → \"Let desktop apps access your microphone\"".into());
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod imp {
    pub fn ensure() -> Result<(), String> {
        Ok(())
    }
}
