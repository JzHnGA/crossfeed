//! macOS system-audio capture with a Core Audio process tap (14.2+).
//!
//! 1. A global stereo tap of every process **except Crossfeed itself**, with
//!    `MutedWhenTapped`: while we read it, the original sound no longer
//!    reaches the speakers. Crossfeed's own (delayed, synchronised) playback
//!    is excluded from the tap, so it is neither muted nor re-captured.
//! 2. A private aggregate device wraps the default output device plus the
//!    tap; its IOProc delivers the tapped audio with a host-time stamp of the
//!    first frame, which is exactly the capture timestamp the engine needs.

use std::ffi::{c_void, CStr};
use std::ptr::NonNull;

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_audio::*;
use objc2_core_audio_types::{
    kAudioFormatFlagIsNonInterleaved, AudioBufferList, AudioTimeStampFlags, AudioStreamBasicDescription,
    AudioTimeStamp,
};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSObject, NSString, NSUUID};

use crate::{capture_channel, CaptureRx, CaptureTx, Error};

pub(crate) fn check(status: i32, what: &str) -> Result<(), Error> {
    if status == 0 {
        Ok(())
    } else {
        let b = status.to_be_bytes();
        let fourcc = if b.iter().all(|c| c.is_ascii_graphic()) { format!(" '{}'", String::from_utf8_lossy(&b)) } else { String::new() };
        Err(format!("{what} failed: OSStatus {status}{fourcc}").into())
    }
}

pub(crate) fn addr(selector: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    }
}

pub(crate) unsafe fn get<T: Copy>(obj: AudioObjectID, selector: u32, qualifier: Option<&[u8]>) -> Result<T, Error> {
    let mut a = addr(selector);
    let mut out: T = std::mem::zeroed();
    let mut size = std::mem::size_of::<T>() as u32;
    let (qs, qp) = qualifier.map_or((0, std::ptr::null()), |q| (q.len() as u32, q.as_ptr() as *const c_void));
    check(
        AudioObjectGetPropertyData(
            obj,
            NonNull::from(&mut a),
            qs,
            qp,
            NonNull::from(&mut size),
            NonNull::from(&mut out).cast(),
        ),
        "AudioObjectGetPropertyData",
    )?;
    Ok(out)
}

fn ns(s: &CStr) -> Retained<NSString> {
    NSString::from_str(s.to_str().unwrap_or_default())
}

/// State the IOProc reads; boxed so its address is stable.
struct Io {
    tx: CaptureTx,
    channels: usize,
    non_interleaved: bool,
    scratch: Vec<f32>,
    numer: u128,
    denom: u128,
    peak: std::sync::atomic::AtomicU32,
}

unsafe extern "C-unwind" fn io_proc(
    _dev: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    input_time: NonNull<AudioTimeStamp>,
    _out: NonNull<AudioBufferList>,
    _out_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> i32 {
    let io = &mut *(client as *mut Io);
    let ts = input_time.as_ref();
    if !ts.mFlags.contains(AudioTimeStampFlags::HostTimeValid) {
        return 0;
    }
    let capture_ns = (ts.mHostTime as u128 * io.numer / io.denom) as i64;
    let list = input.as_ref();
    let bufs = std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize);
    if bufs.is_empty() || bufs[0].mData.is_null() {
        return 0;
    }
    let samples: &[f32] = if !io.non_interleaved {
        std::slice::from_raw_parts(bufs[0].mData as *const f32, bufs[0].mDataByteSize as usize / 4)
    } else {
        let frames = (bufs[0].mDataByteSize as usize / 4).min(io.scratch.len() / io.channels);
        for (c, b) in bufs.iter().take(io.channels).enumerate() {
            let src = std::slice::from_raw_parts(b.mData as *const f32, frames);
            for (f, v) in src.iter().enumerate() {
                io.scratch[f * io.channels + c] = *v;
            }
        }
        &io.scratch[..frames * io.channels]
    };
    let peak = samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    io.peak.fetch_max(peak.to_bits(), std::sync::atomic::Ordering::Relaxed);
    io.tx.push(samples, capture_ns);
    0
}

/// Core Audio's object for a process, once it has opened an audio stream.
pub fn process_object(pid: u32) -> Option<AudioObjectID> {
    let pid = pid as i32;
    let id: AudioObjectID = unsafe {
        get(kAudioObjectSystemObject as AudioObjectID, kAudioHardwarePropertyTranslatePIDToProcessObject, Some(&pid.to_ne_bytes())).ok()?
    };
    (id != 0).then_some(id)
}

pub struct ProcessTap {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    io: *mut Io,
    rate: f64,
    output_uid: String,
}

// The raw pointer is only touched by Core Audio's IO thread and by Drop
// after the IOProc has been stopped.
unsafe impl Send for ProcessTap {}

impl ProcessTap {
    /// Tap everything except this process.
    pub fn start() -> Result<(Self, CaptureRx), Error> {
        unsafe { Self::start_inner(None) }
    }

    /// Tap (and mute) only the given processes. Fails if a process has not
    /// connected to Core Audio yet; see [`process_object`].
    pub fn start_for_pids(pids: &[u32]) -> Result<(Self, CaptureRx), Error> {
        unsafe { Self::start_inner(Some(pids)) }
    }

    unsafe fn start_inner(only: Option<&[u32]>) -> Result<(Self, CaptureRx), Error> {
        let dbg = std::env::var_os("CROSSFEED_DEBUG").is_some();
        macro_rules! step { ($m:expr) => { if dbg { eprintln!("[tap] {}", $m); } } }
        // 1. Process objects: ourselves (to exclude) or the targets.
        let me = process_object(std::process::id()).unwrap_or(0);
        let list: Vec<Retained<NSNumber>> = match only {
            None => (me != 0).then(|| NSNumber::new_u32(me)).into_iter().collect(),
            Some(pids) => pids
                .iter()
                .map(|&p| process_object(p).map(NSNumber::new_u32).ok_or_else(|| format!("process {p} has no audio yet")))
                .collect::<Result<_, _>>()?,
        };
        let procs: Retained<NSArray<NSNumber>> = NSArray::from_retained_slice(&list);

        step!(format!("own process object {me}, targets {only:?}"));
        // 2. The tap.
        let desc = match only {
            None => CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &procs),
            Some(_) => CATapDescription::initStereoMixdownOfProcesses(CATapDescription::alloc(), &procs),
        };
        desc.setName(&NSString::from_str("Crossfeed system capture"));
        desc.setPrivate(true);
        desc.setMuteBehavior(CATapMuteBehavior::MutedWhenTapped);
        let tap_uid = desc.UUID().UUIDString().to_string();
        let mut tap: AudioObjectID = 0;
        check(AudioHardwareCreateProcessTap(Some(&desc), &mut tap), "AudioHardwareCreateProcessTap (needs macOS 14.2+)")?;

        step!(format!("tap {tap} created"));
        let built = (|| -> Result<(Self, CaptureRx), Error> {
            let fmt: AudioStreamBasicDescription = get(tap, kAudioTapPropertyFormat, None)?;
            let channels = fmt.mChannelsPerFrame.max(1) as usize;
            let non_interleaved = fmt.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0;
            if fmt.mBitsPerChannel != 32 {
                return Err(format!("unexpected tap format: {} bits", fmt.mBitsPerChannel).into());
            }

            step!(format!("tap format {} Hz {} ch", fmt.mSampleRate, channels));
            // 3. Aggregate device = default output + tap.
            let out_dev: AudioObjectID = get(kAudioObjectSystemObject as AudioObjectID, kAudioHardwarePropertyDefaultOutputDevice, None)?;
            let uid_ref: *const NSString = get::<usize>(out_dev, kAudioDevicePropertyDeviceUID, None)? as *const NSString;
            let output_uid = Retained::retain(uid_ref as *mut NSString).ok_or("output device has no UID")?;
            let agg_uid = NSUUID::new().UUIDString();

            let sub = NSDictionary::<NSString, NSObject>::from_retained_objects(
                &[&*ns(kAudioSubDeviceUIDKey)],
                &[Retained::into_super(output_uid.clone())],
            );
            let tap_entry = NSDictionary::<NSString, NSObject>::from_retained_objects(
                &[&*ns(kAudioSubTapUIDKey), &*ns(kAudioSubTapDriftCompensationKey)],
                &[Retained::into_super(NSString::from_str(&tap_uid)), Retained::into_super(Retained::into_super(NSNumber::new_bool(true)))],
            );
            let keys = [
                ns(kAudioAggregateDeviceNameKey),
                ns(kAudioAggregateDeviceUIDKey),
                ns(kAudioAggregateDeviceMainSubDeviceKey),
                ns(kAudioAggregateDeviceIsPrivateKey),
                ns(kAudioAggregateDeviceIsStackedKey),
                ns(kAudioAggregateDeviceTapAutoStartKey),
                ns(kAudioAggregateDeviceSubDeviceListKey),
                ns(kAudioAggregateDeviceTapListKey),
            ];
            let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
            let vals: Vec<Retained<NSObject>> = vec![
                Retained::into_super(NSString::from_str("Crossfeed Tap")),
                Retained::into_super(agg_uid),
                Retained::into_super(output_uid.clone()),
                Retained::into_super(Retained::into_super(NSNumber::new_bool(true))),
                Retained::into_super(Retained::into_super(NSNumber::new_bool(false))),
                Retained::into_super(Retained::into_super(NSNumber::new_bool(true))),
                Retained::into_super(NSArray::from_retained_slice(&[sub])),
                Retained::into_super(NSArray::from_retained_slice(&[tap_entry])),
            ];
            let dict = NSDictionary::<NSString, NSObject>::from_retained_objects(&key_refs, &vals);
            let cf: &CFDictionary = &*(Retained::as_ptr(&dict) as *const CFDictionary);
            let mut aggregate: AudioObjectID = 0;
            check(AudioHardwareCreateAggregateDevice(cf, NonNull::from(&mut aggregate)), "AudioHardwareCreateAggregateDevice")?;

            step!(format!("aggregate {aggregate} created"));
            // 4. IOProc → capture channel.
            let rate = fmt.mSampleRate;
            let (tx, rx) = capture_channel(rate.round() as u32, channels);
            let (numer, denom) = crate::clock::timebase();
            let io = Box::into_raw(Box::new(Io {
                tx,
                channels,
                non_interleaved,
                scratch: vec![0.0; 16384 * channels],
                numer,
                denom,
                peak: Default::default(),
            }));
            let mut proc_id: AudioDeviceIOProcID = None;
            let r = AudioDeviceCreateIOProcID(aggregate, Some(io_proc), io as *mut c_void, NonNull::from(&mut proc_id));
            if let Err(e) = check(r, "AudioDeviceCreateIOProcID") {
                AudioHardwareDestroyAggregateDevice(aggregate);
                drop(Box::from_raw(io));
                return Err(e);
            }
            let me = Self { tap: 0, aggregate, proc_id, io, rate, output_uid: output_uid.to_string() };
            step!("starting IOProc");
            check(AudioDeviceStart(aggregate, proc_id), "AudioDeviceStart")?;
            step!("started");
            Ok((me, rx))
        })();

        match built {
            Ok((mut me, rx)) => {
                me.tap = tap;
                Ok((me, rx))
            }
            Err(e) => {
                AudioHardwareDestroyProcessTap(tap);
                Err(e)
            }
        }
    }

}

impl crate::Capture for ProcessTap {
    /// Largest absolute sample since the last call; a tap that stays at
    /// exactly 0 usually means audio-capture permission was denied.
    fn take_peak(&self) -> Option<f32> {
        Some(f32::from_bits(unsafe { (*self.io).peak.swap(0, std::sync::atomic::Ordering::Relaxed) }))
    }

    fn description(&self) -> String {
        format!("system audio (process tap on {}) · {:.0} Hz · original muted", self.output_uid, self.rate)
    }
}

impl Drop for ProcessTap {
    fn drop(&mut self) {
        unsafe {
            AudioDeviceStop(self.aggregate, self.proc_id);
            AudioDeviceDestroyIOProcID(self.aggregate, self.proc_id);
            AudioHardwareDestroyAggregateDevice(self.aggregate);
            if self.tap != 0 {
                AudioHardwareDestroyProcessTap(self.tap);
            }
            drop(Box::from_raw(self.io));
        }
    }
}
