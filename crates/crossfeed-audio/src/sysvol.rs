//! The operating system's own volume for one output device (the slider in
//! the OS sound settings — separate from Crossfeed's per-device gain).
//!
//! Calibration raises it to 100 % (and unmutes) for the measurement so a
//! quiet device across the room is still heard by the microphone, then puts
//! it back exactly as it was.

/// A device's OS volume as it was before [`boost`]; [`SavedVolume::restore`]
/// puts it back.
#[derive(Clone, Debug)]
pub struct SavedVolume {
    name: String,
    level: f32,
    muted: bool,
}

impl SavedVolume {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Put the device's OS volume and mute state back.
    pub fn restore(&self) {
        let _ = imp::set(&self.name, self.level, self.muted);
    }
}

/// Raise the OS volume of the output called `name` to 100 % and unmute it.
/// Returns what to restore, or `None` if the device (or OS volume control)
/// is not available — calibration then simply runs at the current level.
pub fn boost(name: &str) -> Option<SavedVolume> {
    if name.is_empty() {
        return None;
    }
    let (level, muted) = imp::get(name)?;
    if !imp::set(name, 1.0, false) {
        return None;
    }
    Some(SavedVolume { name: name.to_string(), level, muted })
}

/// The OS volume and mute of the output called `name` right now, to put
/// back later with [`SavedVolume::restore`].
pub fn save(name: &str) -> Option<SavedVolume> {
    if name.is_empty() {
        return None;
    }
    let (level, muted) = imp::get(name)?;
    Some(SavedVolume { name: name.to_string(), level, muted })
}

/// Set the OS volume of the output called `name` to `level` (0–1) and
/// unmute it. False if the device has no OS volume control, or it accepted
/// the write but did not take the level (read back to check: some Bluetooth
/// devices report success and keep their own volume).
pub fn set_level(name: &str, level: f32) -> bool {
    if name.is_empty() || !imp::set(name, level, false) {
        return false;
    }
    let took = || matches!(imp::get(name), Some((got, false)) if (got - level.clamp(0.0, 1.0)).abs() < 0.05);
    // A Bluetooth device may take a moment to report the new level.
    took() || {
        std::thread::sleep(std::time::Duration::from_millis(40));
        took()
    }
}

#[cfg(windows)]
mod imp {
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{eRender, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};

    /// The endpoint-volume interface of the active render device whose
    /// friendly name (what cpal and the Sound settings show) is `name`.
    fn endpoint(name: &str) -> Option<IAudioEndpointVolume> {
        unsafe {
            // Already initialised on this thread (either model) is fine.
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let devices = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
            for i in 0..devices.GetCount().ok()? {
                let Ok(dev) = devices.Item(i) else { continue };
                let Ok(store) = dev.OpenPropertyStore(STGM_READ) else { continue };
                let Ok(value) = store.GetValue(&PKEY_Device_FriendlyName) else { continue };
                if value.to_string() == name {
                    return dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok();
                }
            }
            None
        }
    }

    pub fn get(name: &str) -> Option<(f32, bool)> {
        let ep = endpoint(name)?;
        unsafe { Some((ep.GetMasterVolumeLevelScalar().ok()?, ep.GetMute().ok()?.as_bool())) }
    }

    pub fn set(name: &str, level: f32, muted: bool) -> bool {
        let Some(ep) = endpoint(name) else { return false };
        unsafe {
            let a = ep.SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null()).is_ok();
            let b = ep.SetMute(muted, std::ptr::null()).is_ok();
            a && b
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ptr::NonNull;

    use objc2_core_audio::*;

    use crate::transport::mac::device_named;

    fn address(selector: u32, element: u32) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress { mSelector: selector, mScope: kAudioObjectPropertyScopeOutput, mElement: element }
    }

    /// Elements that carry the volume: the main element if the device has a
    /// master control, otherwise the first two channels.
    fn volume_elements(id: AudioObjectID) -> Vec<u32> {
        let has = |e: u32| unsafe { AudioObjectHasProperty(id, NonNull::from(&address(kAudioDevicePropertyVolumeScalar, e))) };
        if has(kAudioObjectPropertyElementMain) {
            vec![kAudioObjectPropertyElementMain]
        } else {
            [1u32, 2].into_iter().filter(|&e| has(e)).collect()
        }
    }

    unsafe fn read<T: Copy + Default>(id: AudioObjectID, a: &AudioObjectPropertyAddress) -> Option<T> {
        let mut out = T::default();
        let mut size = std::mem::size_of::<T>() as u32;
        let status = AudioObjectGetPropertyData(
            id,
            NonNull::from(a),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut out).cast(),
        );
        (status == 0).then_some(out)
    }

    unsafe fn write<T: Copy>(id: AudioObjectID, a: &AudioObjectPropertyAddress, v: T) -> bool {
        let mut v = v;
        AudioObjectSetPropertyData(
            id,
            NonNull::from(a),
            0,
            std::ptr::null(),
            std::mem::size_of::<T>() as u32,
            NonNull::from(&mut v).cast(),
        ) == 0
    }

    pub fn get(name: &str) -> Option<(f32, bool)> {
        let id = device_named(name)?;
        let els = volume_elements(id);
        let level = unsafe { read::<f32>(id, &address(kAudioDevicePropertyVolumeScalar, *els.first()?))? };
        let mute = address(kAudioDevicePropertyMute, kAudioObjectPropertyElementMain);
        let muted = unsafe { AudioObjectHasProperty(id, NonNull::from(&mute)) && read::<u32>(id, &mute).unwrap_or(0) != 0 };
        Some((level, muted))
    }

    pub fn set(name: &str, level: f32, muted: bool) -> bool {
        let Some(id) = device_named(name) else { return false };
        let els = volume_elements(id);
        if els.is_empty() {
            return false;
        }
        let mut ok = true;
        for e in els {
            ok &= unsafe { write(id, &address(kAudioDevicePropertyVolumeScalar, e), level.clamp(0.0, 1.0)) };
        }
        let mute = address(kAudioDevicePropertyMute, kAudioObjectPropertyElementMain);
        unsafe {
            if AudioObjectHasProperty(id, NonNull::from(&mute)) {
                ok &= write(id, &mute, muted as u32);
            }
        }
        ok
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub fn get(_name: &str) -> Option<(f32, bool)> {
        None
    }

    pub fn set(_name: &str, _level: f32, _muted: bool) -> bool {
        false
    }
}
