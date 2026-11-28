//! Installs the bundled Crossfeed virtual audio device (macOS HAL driver).
//!
//! The app carries `Crossfeed.driver` in its resources. When the system copy
//! in `/Library/Audio/Plug-Ins/HAL` is missing or older (by `CFBundleVersion`),
//! the app asks once for an administrator password with the standard macOS
//! prompt, copies the driver there and restarts the audio server. Later
//! launches find it installed and do nothing. A cancelled prompt is not
//! repeated at launch for the same driver version; choosing the "Crossfeed
//! device" source asks again.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use tauri::{AppHandle, Manager, Runtime};

const SYSTEM_HAL: &str = "/Library/Audio/Plug-Ins/HAL";
const DRIVER: &str = "Crossfeed.driver";

/// One install attempt at a time (launch and a source switch can overlap).
static BUSY: Mutex<()> = Mutex::new(());

/// `CFBundleVersion` of a driver bundle, as an integer.
fn bundle_version(driver: &Path) -> Option<u64> {
    let plist = std::fs::read_to_string(driver.join("Contents/Info.plist")).ok()?;
    let after = &plist[plist.find("<key>CFBundleVersion</key>")?..];
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")? + start;
    after[start..end].trim().parse().ok()
}

fn bundled<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    let p = app.path().resource_dir().ok()?.join(DRIVER);
    p.join("Contents/Info.plist").exists().then_some(p)
}

fn declined_marker<R: Runtime>(app: &AppHandle<R>, version: u64) -> Option<PathBuf> {
    Some(app.path().app_data_dir().ok()?.join(format!("driver-declined-{version}")))
}

/// Installed and at least as new as the copy in the app.
pub fn is_current<R: Runtime>(app: &AppHandle<R>) -> bool {
    let installed = bundle_version(&Path::new(SYSTEM_HAL).join(DRIVER));
    match (bundled(app).and_then(|b| bundle_version(&b)), installed) {
        (Some(want), Some(have)) => have >= want,
        (None, Some(_)) => true,
        _ => false,
    }
}

/// Install or update the driver if needed. `ask_again` overrides an
/// earlier cancel. Blocks while the password prompt is up; call it off the
/// main thread. Returns an error only for a failed install (not a cancel).
pub fn ensure<R: Runtime>(app: &AppHandle<R>, ask_again: bool) -> Result<bool, String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    if is_current(app) {
        return Ok(true);
    }
    // A dev build without the bundled driver: nothing to install from.
    let Some(src) = bundled(app) else { return Ok(false) };
    let version = bundle_version(&src).unwrap_or(0);
    let marker = declined_marker(app, version);
    if !ask_again && marker.as_ref().is_some_and(|m| m.exists()) {
        return Ok(false);
    }

    // `quoted form of` keeps any path safe inside the shell command.
    let home = std::env::var("HOME").unwrap_or_default();
    let script = [
        "on run argv",
        "set src to quoted form of (item 1 of argv)",
        "set old to quoted form of (item 2 of argv)",
        &format!(
            "do shell script \"mkdir -p {SYSTEM_HAL} && rm -rf {SYSTEM_HAL}/{DRIVER} && cp -R \" & src & \" {SYSTEM_HAL}/ && xattr -dr com.apple.quarantine {SYSTEM_HAL}/{DRIVER}; rm -rf \" & old & \"; killall coreaudiod || true\" with prompt \"Crossfeed wants to install its virtual audio device (Crossfeed 需要安装虚拟音频设备).\" with administrator privileges"
        ),
        "end run",
    ];
    let mut cmd = Command::new("/usr/bin/osascript");
    for line in script {
        cmd.arg("-e").arg(line);
    }
    // Older builds installed per user, where coreaudiod never loads it.
    let old = format!("{home}/Library/Audio/Plug-Ins/HAL/{DRIVER}");
    let out = cmd.arg(&src).arg(&old).output().map_err(|e| format!("osascript: {e}"))?;
    if out.status.success() {
        if let Some(m) = marker {
            let _ = std::fs::remove_file(m);
        }
        return Ok(true);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    // -128: the user pressed Cancel.
    if err.contains("-128") {
        if let Some(m) = marker {
            if let Some(dir) = m.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(m, b"");
        }
        return Ok(false);
    }
    Err(format!("driver install failed: {}", err.trim()))
}

/// At launch: install in the background so the window is not held up.
pub fn ensure_at_launch<R: Runtime>(app: &AppHandle<R>) {
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(e) = ensure(&app, false) {
            eprintln!("{e}");
        }
    });
}
