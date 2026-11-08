//! The monotonic clock every Crossfeed timestamp lives on.
//!
//! It must be the same timeline cpal uses for its stream timestamps, so that
//! "this buffer plays at T" and "this packet arrived at T" are comparable:
//!
//! * macOS / iOS — `mach_absolute_time` in ns (`CLOCK_UPTIME_RAW`), which is
//!   what cpal derives from `AudioTimeStamp.mHostTime`;
//! * Windows — `QueryPerformanceCounter` on a 100 ns grid, matching the
//!   `qpc_position` values cpal reads from WASAPI.

#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(deprecated)]
pub(crate) fn timebase() -> (u128, u128) {
    use std::sync::OnceLock;
    static TB: OnceLock<(u128, u128)> = OnceLock::new();
    *TB.get_or_init(|| {
        let mut info = libc::mach_timebase_info { numer: 0, denom: 0 };
        unsafe { libc::mach_timebase_info(&mut info) };
        (info.numer as u128, info.denom as u128)
    })
}

/// Nanoseconds on the system monotonic clock.
#[cfg(any(target_os = "macos", target_os = "ios"))]
#[allow(deprecated)]
pub fn now_ns() -> i64 {
    let (numer, denom) = timebase();
    // Same conversion cpal applies to `mHostTime`.
    (unsafe { libc::mach_absolute_time() } as u128 * numer / denom) as i64
}

#[cfg(windows)]
pub fn now_ns() -> i64 {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0i64;
        unsafe { QueryPerformanceFrequency(&mut f) };
        f
    });
    let mut c = 0i64;
    unsafe { QueryPerformanceCounter(&mut c) };
    ((c as i128 * 10_000_000 / freq as i128) * 100) as i64
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "ios"))))]
pub fn now_ns() -> i64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as i64 * 1_000_000_000 + ts.tv_nsec as i64
}

#[cfg(test)]
mod tests {
    #[test]
    fn monotonic_and_ns_scaled() {
        let a = super::now_ns();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let b = super::now_ns();
        let d = b - a;
        // The upper bound only needs to catch a wildly wrong unit (e.g. µs
        // returned as ns); loaded CI runners can stretch a 50 ms sleep far
        // past 200 ms, so keep it generous.
        assert!((45_000_000..10_000_000_000).contains(&d), "{d}");
    }
}
