//! What kind of link an output device sits behind. Wireless links
//! (Bluetooth, AirPlay) add large output latency that drivers often report
//! only approximately, so Crossfeed treats them specially.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Transport {
    #[default]
    Unknown = 0,
    BuiltIn = 1,
    Bluetooth = 2,
    Usb = 3,
    Hdmi = 4,
    AirPlay = 5,
    Virtual = 6,
    Other = 7,
}

impl Transport {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::BuiltIn,
            2 => Self::Bluetooth,
            3 => Self::Usb,
            4 => Self::Hdmi,
            5 => Self::AirPlay,
            6 => Self::Virtual,
            7 => Self::Other,
            _ => Self::Unknown,
        }
    }

    /// Bluetooth or AirPlay: latency is large and often under-reported.
    pub fn is_wireless(self) -> bool {
        matches!(self, Self::Bluetooth | Self::AirPlay)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::BuiltIn => "built-in",
            Self::Bluetooth => "bluetooth",
            Self::Usb => "usb",
            Self::Hdmi => "hdmi",
            Self::AirPlay => "airplay",
            Self::Virtual => "virtual",
            Self::Other => "other",
        }
    }
}

/// Best guess from the device name alone (fallback everywhere).
pub fn guess_from_name(name: &str) -> Transport {
    let n = name.to_lowercase();
    if crate::system::is_virtual_output(name) {
        Transport::Virtual
    } else if ["airpods", "beats", "bluetooth", "wh-1000", "wf-1000", "buds", "jbl", "bose", "soundcore", "hands-free", "a2dp"]
        .iter()
        .any(|k| n.contains(k))
    {
        Transport::Bluetooth
    } else if n.contains("airplay") {
        Transport::AirPlay
    } else if n.contains("hdmi") || n.contains("displayport") {
        Transport::Hdmi
    } else if n.contains("usb") {
        Transport::Usb
    } else {
        Transport::Unknown
    }
}

/// Transport of the output device called `name`.
pub fn output_transport(name: &str) -> Transport {
    #[cfg(target_os = "macos")]
    if let Some(t) = mac::transport(name) {
        return t;
    }
    #[cfg(windows)]
    if let Some(t) = windows_transport(name) {
        return t;
    }
    guess_from_name(name)
}

#[cfg(windows)]
fn windows_transport(name: &str) -> Option<Transport> {
    use cpal::traits::{DeviceTrait, HostTrait};
    use cpal::InterfaceType;
    let host = cpal::default_host();
    let d = host.output_devices().ok()?.find(|d| d.description().map(|x| x.name() == name).unwrap_or(false))?;
    let desc = d.description().ok()?;
    Some(match desc.interface_type() {
        InterfaceType::Bluetooth => Transport::Bluetooth,
        InterfaceType::Usb => Transport::Usb,
        InterfaceType::Hdmi | InterfaceType::DisplayPort => Transport::Hdmi,
        InterfaceType::BuiltIn | InterfaceType::Pci => Transport::BuiltIn,
        InterfaceType::Virtual => Transport::Virtual,
        _ => return None,
    })
}

#[cfg(target_os = "macos")]
pub(crate) mod mac {
    use std::ptr::NonNull;

    use objc2::rc::Retained;
    use objc2_core_audio::*;
    use objc2_foundation::NSString;

    use super::Transport;
    use crate::mac_tap::{addr, get};

    fn devices() -> Vec<AudioObjectID> {
        let a = addr(kAudioHardwarePropertyDevices);
        let mut size = 0u32;
        unsafe {
            if AudioObjectGetPropertyDataSize(kAudioObjectSystemObject as AudioObjectID, NonNull::from(&a), 0, std::ptr::null(), NonNull::from(&mut size)) != 0 {
                return Vec::new();
            }
            let mut ids = vec![0 as AudioObjectID; size as usize / std::mem::size_of::<AudioObjectID>()];
            if ids.is_empty()
                || AudioObjectGetPropertyData(
                    kAudioObjectSystemObject as AudioObjectID,
                    NonNull::from(&a),
                    0,
                    std::ptr::null(),
                    NonNull::from(&mut size),
                    NonNull::new_unchecked(ids.as_mut_ptr().cast()),
                ) != 0
            {
                return Vec::new();
            }
            ids
        }
    }

    fn name(id: AudioObjectID) -> Option<String> {
        unsafe {
            let p = get::<usize>(id, kAudioObjectPropertyName, None).ok()? as *mut NSString;
            Retained::from_raw(p).map(|s| s.to_string())
        }
    }

    /// The Core Audio device whose name is `want`.
    pub(crate) fn device_named(want: &str) -> Option<AudioObjectID> {
        devices().into_iter().find(|&id| name(id).as_deref() == Some(want))
    }

    pub fn transport(want: &str) -> Option<Transport> {
        let id = device_named(want)?;
        let t: u32 = unsafe { get(id, kAudioDevicePropertyTransportType, None).ok()? };
        #[allow(non_upper_case_globals)]
        Some(match t {
            kAudioDeviceTransportTypeBluetooth | kAudioDeviceTransportTypeBluetoothLE => Transport::Bluetooth,
            kAudioDeviceTransportTypeAirPlay => Transport::AirPlay,
            kAudioDeviceTransportTypeBuiltIn | kAudioDeviceTransportTypePCI => Transport::BuiltIn,
            kAudioDeviceTransportTypeUSB => Transport::Usb,
            kAudioDeviceTransportTypeHDMI | kAudioDeviceTransportTypeDisplayPort => Transport::Hdmi,
            kAudioDeviceTransportTypeVirtual | kAudioDeviceTransportTypeAggregate | kAudioDeviceTransportTypeAutoAggregate => Transport::Virtual,
            kAudioDeviceTransportTypeUnknown => return None,
            _ => Transport::Other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_guesses() {
        assert_eq!(guess_from_name("Jack's AirPods Pro"), Transport::Bluetooth);
        assert_eq!(guess_from_name("CABLE Input (VB-Audio Virtual Cable)"), Transport::Virtual);
        assert_eq!(guess_from_name("LG HDMI"), Transport::Hdmi);
        assert!(Transport::AirPlay.is_wireless() && !Transport::Usb.is_wireless());
    }
}
