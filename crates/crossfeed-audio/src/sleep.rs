//! Keep the machine awake while a session is live.
//!
//! Synced playback silently breaks when either side suspends: the monotonic
//! clock freezes while the other side's keeps running, and the clock fit is
//! off by the slept duration until it reconverges. Holding a sleep inhibitor
//! for the lifetime of a sender/receiver handle avoids the whole class of
//! problems; the guard releases on drop.

/// Held while sleep is inhibited; releases on drop.
pub struct SleepGuard {
    #[cfg(target_os = "macos")]
    child: Option<std::process::Child>,
    #[cfg(not(target_os = "macos"))]
    _private: (),
}

/// Inhibit system sleep until the returned guard is dropped. Best effort:
/// on failure it returns a guard that does nothing.
pub fn inhibit_sleep() -> SleepGuard {
    platform::inhibit()
}

#[cfg(windows)]
mod platform {
    use super::SleepGuard;
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_AWAYMODE_REQUIRED, ES_CONTINUOUS, ES_SYSTEM_REQUIRED,
    };

    pub fn inhibit() -> SleepGuard {
        unsafe {
            // Away-mode: keep running (audio, network) even when the user
            // asks for sleep, e.g. closing a laptop lid.
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_AWAYMODE_REQUIRED);
        }
        SleepGuard { _private: () }
    }

    impl Drop for SleepGuard {
        fn drop(&mut self) {
            unsafe {
                SetThreadExecutionState(ES_CONTINUOUS);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::SleepGuard;

    pub fn inhibit() -> SleepGuard {
        // -d display, -i idle sleep, -m disk, -s system sleep on AC.
        let child = std::process::Command::new("caffeinate")
            .args(["-dims"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok();
        SleepGuard { child }
    }

    impl Drop for SleepGuard {
        fn drop(&mut self) {
            if let Some(mut c) = self.child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::SleepGuard;

    pub fn inhibit() -> SleepGuard {
        SleepGuard { _private: () }
    }
}
