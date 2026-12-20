//! Audio through the Core Audio HAL (D50): system audio from a process tap
//! (macOS 14.2 and later) that leaves out this process, in a private
//! aggregate device; the default input device (the microphone) and the default
//! output device. Each runs an IOProc on the HAL's thread, in the device's own
//! format, which the core resamples.
//!
//! macOS asks the user the first time a tap or the microphone starts. Refused,
//! both give silence and no error: there is no way to ask for the state of the
//! tap's permission. A lost device is reported through its `DeviceIsAlive`
//! property.
//!
//! Verification: type-checked only, from Windows. Its pure parts
//! (`macos_state`) are tested on every OS.

use std::ffi::{CStr, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard};

use objc2::AllocAnyThread;
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap,
    AudioObjectAddPropertyListener, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectRemovePropertyListener, CATapDescription,
    CATapMuteBehavior, kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceTapAutoStartKey,
    kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey,
    kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyStreamFormat,
    kAudioHardwarePropertyDefaultInputDevice, kAudioHardwarePropertyDefaultOutputDevice,
    kAudioHardwarePropertyTranslatePIDToProcessObject, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, kAudioSubTapDriftCompensationKey,
    kAudioSubTapUIDKey,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
    kAudioFormatFlagIsFloat, kAudioFormatLinearPCM,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFString, CFType};
use objc2_foundation::{NSArray, NSNumber, NSProcessInfo};
use wsf_core::audio::{
    AudioFormat, AudioHost, AudioSource, AudioStream, CaptureFn, FailedFn, OutputFn,
};
use wsf_core::{Error, Result};

use crate::macos_state::{interleave, process_taps, spread};
use crate::steady::{Delivery, Steady};

type OSStatus = i32;

fn checked(status: OSStatus, what: &str) -> Result<()> {
    match status {
        0 => Ok(()),
        status => Err(Error::Audio(format!(
            "Core Audio: {what} failed ({status})"
        ))),
    }
}

fn address(selector: u32, scope: u32) -> AudioObjectPropertyAddress {
    AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: scope,
        mElement: kAudioObjectPropertyElementMain,
    }
}

/// Reads a property of fixed size. `qualifier`: data the property asks for.
///
/// # Safety
/// `T` must be the type of the property, a plain C type for which all zeros
/// is a valid value.
unsafe fn property<T>(
    object: AudioObjectID,
    address: AudioObjectPropertyAddress,
    qualifier: Option<&[u8]>,
) -> Result<T> {
    // SAFETY: the caller says that zeros are a valid `T`.
    let mut value = unsafe { std::mem::zeroed::<T>() };
    let mut size = std::mem::size_of::<T>() as u32;
    let (length, data) = match qualifier {
        Some(q) => (q.len() as u32, q.as_ptr().cast::<c_void>()),
        None => (0, std::ptr::null()),
    };
    // SAFETY: the address, the qualifier of `length` bytes and a value of
    // `size` bytes live during the call; the caller says `T` fits.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            length,
            data,
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    checked(status, "reading a property")?;
    Ok(value)
}

/// Core Audio, with system audio only where process taps exist.
pub fn audio_host() -> Result<Box<dyn AudioHost>> {
    let version = NSProcessInfo::processInfo().operatingSystemVersion();
    let taps = process_taps(version.majorVersion, version.minorVersion);
    Ok(Box::new(Host { taps }))
}

struct Host {
    taps: bool,
}

impl AudioHost for Host {
    fn sources(&self) -> Vec<AudioSource> {
        match self.taps {
            true => vec![AudioSource::System, AudioSource::Microphone],
            false => vec![AudioSource::Microphone],
        }
    }

    fn capture(
        &self,
        source: AudioSource,
        chunk: CaptureFn,
        failed: FailedFn,
    ) -> Result<AudioStream> {
        let (device, tap) = match source {
            AudioSource::System if !self.taps => {
                return Err(Error::Unsupported("system audio before macOS 14.2".into()));
            }
            AudioSource::System => {
                let tap = Tap::create()?;
                (tap.aggregate, Some(tap))
            }
            AudioSource::Microphone => {
                let address = address(
                    kAudioHardwarePropertyDefaultInputDevice,
                    kAudioObjectPropertyScopeGlobal,
                );
                // SAFETY: the property is an `AudioObjectID`.
                let device = unsafe { property(kAudioObjectSystemObject as u32, address, None)? };
                (device, None)
            }
        };
        let format = stream_format(device, kAudioObjectPropertyScopeInput)?;
        let (steady, delivery) = Steady::start(format, chunk)?;
        let work = Work::Capture(delivery);
        let running = Running::start(device, format, work, failed)?;
        Ok(Box::new(Capture {
            running: Some(running),
            tap,
            _steady: steady,
        }))
    }

    fn output(&self, fill: OutputFn, failed: FailedFn) -> Result<AudioStream> {
        let address = address(
            kAudioHardwarePropertyDefaultOutputDevice,
            kAudioObjectPropertyScopeGlobal,
        );
        // SAFETY: the property is an `AudioObjectID`.
        let device = unsafe { property(kAudioObjectSystemObject as u32, address, None)? };
        let format = stream_format(device, kAudioObjectPropertyScopeOutput)?;
        Ok(Box::new(Running::start(
            device,
            format,
            Work::Output(fill),
            failed,
        )?))
    }
}

/// The rate and channels of the device's first stream in `scope`, which must
/// be 32-bit float, as the HAL gives it to IOProcs.
fn stream_format(device: AudioObjectID, scope: u32) -> Result<AudioFormat> {
    let address = address(kAudioDevicePropertyStreamFormat, scope);
    // SAFETY: the property is an `AudioStreamBasicDescription`.
    let asbd: AudioStreamBasicDescription = unsafe { property(device, address, None)? };
    let float = asbd.mFormatID == kAudioFormatLinearPCM
        && asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0
        && asbd.mBitsPerChannel == 32;
    let format = AudioFormat {
        rate: asbd.mSampleRate.round() as u32,
        channels: asbd.mChannelsPerFrame.clamp(1, 32) as u16,
    };
    match float && format.is_valid() {
        true => Ok(format),
        false => Err(Error::Unsupported(format!(
            "a device that is not 32-bit float: {asbd:?}"
        ))),
    }
}

/// A process tap of all output except this process's, and the private
/// aggregate device that reads it. Both go when this is dropped.
struct Tap {
    tap: AudioObjectID,
    aggregate: AudioObjectID,
}

impl Tap {
    fn create() -> Result<Tap> {
        let pid = std::process::id() as i32;
        let address = address(
            kAudioHardwarePropertyTranslatePIDToProcessObject,
            kAudioObjectPropertyScopeGlobal,
        );
        // SAFETY: the property is an `AudioObjectID`, qualified by a pid.
        let process: AudioObjectID = unsafe {
            property(
                kAudioObjectSystemObject as u32,
                address,
                Some(&pid.to_ne_bytes()),
            )?
        };
        let excluded = NSArray::from_retained_slice(&[NSNumber::new_u32(process)]);
        // SAFETY: a new description, set up before it is used once.
        let (description, uuid) = unsafe {
            let description = CATapDescription::initStereoGlobalTapButExcludeProcesses(
                CATapDescription::alloc(),
                &excluded,
            );
            description.setPrivate(true);
            description.setMuteBehavior(CATapMuteBehavior::Unmuted);
            let uuid = description.UUID().UUIDString().to_string();
            (description, uuid)
        };
        let mut tap = 0;
        // SAFETY: a valid description and an out pointer.
        let status = unsafe { AudioHardwareCreateProcessTap(Some(&description), &mut tap) };
        checked(status, "creating a process tap")?;
        let mut created = Tap { tap, aggregate: 0 };

        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let key = |key: &CStr| CFString::from_str(&key.to_string_lossy());
        let sub_tap = CFDictionary::<CFString, CFType>::from_slices(
            &[
                &key(kAudioSubTapUIDKey),
                &key(kAudioSubTapDriftCompensationKey),
            ],
            &[
                CFString::from_str(&uuid).as_ref(),
                CFNumber::new_i32(1).as_ref(),
            ],
        );
        let taps = CFArray::<CFType>::from_objects(&[sub_tap.as_ref()]);
        let uid = CFString::from_str(&format!("wsf-system-audio-{pid}-{number}"));
        let name = CFString::from_str("Workstation Fabric system audio");
        let (yes, no) = (CFNumber::new_i32(1), CFNumber::new_i32(0));
        let description = CFDictionary::<CFString, CFType>::from_slices(
            &[
                &key(kAudioAggregateDeviceUIDKey),
                &key(kAudioAggregateDeviceNameKey),
                &key(kAudioAggregateDeviceIsPrivateKey),
                &key(kAudioAggregateDeviceIsStackedKey),
                &key(kAudioAggregateDeviceTapAutoStartKey),
                &key(kAudioAggregateDeviceTapListKey),
            ],
            &[
                uid.as_ref(),
                name.as_ref(),
                yes.as_ref(),
                no.as_ref(),
                yes.as_ref(),
                taps.as_ref(),
            ],
        );
        let mut aggregate = 0;
        // SAFETY: a dictionary of the keys the HAL documents, and an out
        // pointer.
        let status = unsafe {
            AudioHardwareCreateAggregateDevice(
                description.as_opaque(),
                NonNull::from(&mut aggregate),
            )
        };
        checked(status, "creating a device for the tap")?;
        created.aggregate = aggregate;
        Ok(created)
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // SAFETY: objects that `create` made, each destroyed once, after the
        // IOProc on the aggregate device was stopped and destroyed.
        unsafe {
            if self.aggregate != 0 {
                AudioHardwareDestroyAggregateDevice(self.aggregate);
            }
            AudioHardwareDestroyProcessTap(self.tap);
        }
    }
}

enum Work {
    Capture(Delivery),
    Output(OutputFn),
}

/// What the IOProc and the listener work with.
struct Client {
    device: AudioObjectID,
    format: AudioFormat,
    work: Mutex<(Work, Vec<f32>)>,
    failed: Mutex<Option<FailedFn>>,
}

impl Client {
    fn lock(&self) -> MutexGuard<'_, (Work, Vec<f32>)> {
        self.work.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail(&self, why: &str) {
        let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(failed) = failed {
            failed(Error::Audio(format!("Core Audio: {why}")));
        }
    }
}

/// The buffers of a list, with their channels.
///
/// # Safety
/// `list` must be a valid buffer list for the duration of `'a`.
unsafe fn buffers<'a>(list: NonNull<AudioBufferList>) -> &'a mut [AudioBuffer] {
    // SAFETY: the list holds `mNumberBuffers` buffers in a row, the first in
    // the struct itself.
    unsafe {
        let list = list.as_ptr();
        let count = (*list).mNumberBuffers as usize;
        std::slice::from_raw_parts_mut((&raw mut (*list).mBuffers).cast(), count)
    }
}

/// The samples of a buffer.
///
/// # Safety
/// `buffer` must hold `mDataByteSize` bytes of 32-bit floats at `mData`.
unsafe fn samples<'a>(buffer: &AudioBuffer) -> &'a mut [f32] {
    match buffer.mData.is_null() {
        true => &mut [],
        // SAFETY: the caller says so; the HAL aligns its buffers.
        false => unsafe {
            std::slice::from_raw_parts_mut(buffer.mData.cast(), buffer.mDataByteSize as usize / 4)
        },
    }
}

unsafe extern "C-unwind" fn io_proc(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client: *mut c_void,
) -> OSStatus {
    // SAFETY: the HAL calls this with the client of `Running::start`, which
    // lives until the IOProc is destroyed, and with lists that are valid
    // during the call.
    let client = unsafe { &*client.cast::<Client>() };
    let done = catch_unwind(AssertUnwindSafe(|| {
        let mut work = client.lock();
        let (work, scratch) = &mut *work;
        match work {
            Work::Capture(delivery) => {
                // SAFETY: as above.
                let list = unsafe { buffers(input) };
                let channels: Vec<(usize, &[f32])> = list
                    .iter()
                    // SAFETY: the HAL's float buffers.
                    .map(|b| (b.mNumberChannels as usize, &*unsafe { samples(b) }))
                    .collect();
                let count = channels.iter().map(|(c, _)| c).sum::<usize>();
                if count > 0 && interleave(&channels, scratch).is_some() {
                    let format = AudioFormat {
                        channels: count as u16,
                        ..client.format
                    };
                    delivery.deliver(format, scratch);
                }
            }
            Work::Output(fill) => {
                // SAFETY: as above.
                let list = unsafe { buffers(output) };
                let count = list
                    .iter()
                    .map(|b| b.mNumberChannels as usize)
                    .sum::<usize>();
                let frames = list.first().map_or(0, |b| {
                    b.mDataByteSize as usize / 4 / (b.mNumberChannels.max(1) as usize)
                });
                if count == 0 || frames == 0 {
                    return;
                }
                scratch.clear();
                scratch.resize(frames * count, 0.0);
                let format = AudioFormat {
                    channels: count as u16,
                    ..client.format
                };
                fill(format, scratch);
                let mut out: Vec<(usize, &mut [f32])> = list
                    .iter()
                    // SAFETY: the HAL's float buffers, each lent once.
                    .map(|b| (b.mNumberChannels as usize, unsafe { samples(b) }))
                    .collect();
                if spread(scratch, &mut out).is_none() {
                    out.iter_mut().for_each(|(_, o)| o.fill(0.0));
                }
            }
        }
    }));
    if done.is_err() {
        client.fail("a panic while moving samples");
    }
    0
}

unsafe extern "C-unwind" fn alive_changed(
    device: AudioObjectID,
    _count: u32,
    _addresses: NonNull<AudioObjectPropertyAddress>,
    client: *mut c_void,
) -> OSStatus {
    // SAFETY: the client of `Running::start`, which lives until the listener
    // is removed.
    let client = unsafe { &*client.cast::<Client>() };
    let address = address(
        kAudioDevicePropertyDeviceIsAlive,
        kAudioObjectPropertyScopeGlobal,
    );
    // SAFETY: the property is a `u32`.
    let alive: Result<u32> = unsafe { property(device, address, None) };
    if !matches!(alive, Ok(alive) if alive != 0) {
        client.fail("the audio device is gone");
    }
    0
}

/// An IOProc running on a device, with a listener for its loss. Both stop
/// when this is dropped.
struct Running {
    client: *mut Client,
    proc_id: AudioDeviceIOProcID,
}

// SAFETY: the HAL's objects are used from any thread; the client is shared
// with the HAL's thread only through `Sync` fields.
unsafe impl Send for Running {}

impl Running {
    fn start(
        device: AudioObjectID,
        format: AudioFormat,
        work: Work,
        failed: FailedFn,
    ) -> Result<Running> {
        let client = Box::into_raw(Box::new(Client {
            device,
            format,
            work: Mutex::new((work, Vec::new())),
            failed: Mutex::new(Some(failed)),
        }));
        let mut running = Running {
            client,
            proc_id: None,
        };
        let alive = address(
            kAudioDevicePropertyDeviceIsAlive,
            kAudioObjectPropertyScopeGlobal,
        );
        // SAFETY: the client lives until `drop`, which stops and destroys
        // the IOProc and removes the listener before it frees the client.
        unsafe {
            let status = AudioDeviceCreateIOProcID(
                device,
                Some(io_proc),
                client.cast(),
                NonNull::from(&mut running.proc_id),
            );
            checked(status, "creating an IOProc")?;
            let status = AudioObjectAddPropertyListener(
                device,
                NonNull::from(&alive),
                Some(alive_changed),
                client.cast(),
            );
            checked(status, "listening to the device")?;
            checked(
                AudioDeviceStart(device, running.proc_id),
                "starting the device",
            )?;
        }
        Ok(running)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let alive = address(
            kAudioDevicePropertyDeviceIsAlive,
            kAudioObjectPropertyScopeGlobal,
        );
        // SAFETY: undoes `start` in reverse. `AudioDeviceStop` waits for an
        // IOProc that runs; then nothing uses the client any more.
        unsafe {
            let device = (*self.client).device;
            if self.proc_id.is_some() {
                AudioDeviceStop(device, self.proc_id);
                AudioDeviceDestroyIOProcID(device, self.proc_id);
            }
            AudioObjectRemovePropertyListener(
                device,
                NonNull::from(&alive),
                Some(alive_changed),
                self.client.cast(),
            );
            drop(Box::from_raw(self.client));
        }
    }
}

/// The IOProc stops before the tap goes, and the thread that fills gaps last.
struct Capture {
    running: Option<Running>,
    tap: Option<Tap>,
    _steady: Steady,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.running.take();
        self.tap.take();
    }
}
