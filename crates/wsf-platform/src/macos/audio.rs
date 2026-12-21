//! Audio through the Core Audio HAL (D50): system audio from a process tap
//! (macOS 14.2 and later) that leaves out this process, in a private
//! aggregate device; the default input device (the microphone) and the default
//! output device. Each runs an IOProc on the HAL's thread, in the device's own
//! format, which the core resamples.
//!
//! macOS asks the user the first time a tap or the microphone starts. Refused,
//! both give silence and no error: there is no way to ask for the state of the
//! tap's permission. A lost device, or one whose rate or format changes, ends
//! the stream, which then opens again as the device is now. Only the device's
//! first stream is used; a stream of more than 32 channels is refused.
//!
//! The virtual microphone (D56) is the output of the loopback device that
//! the plug-in `crates/wsf-microphone` publishes, found by its UID and played
//! into like the default output. The microphone refuses to record while the
//! default input is that device, so a peer never gets its own voice back.
//!
//! Verification: type-checked only, from Windows. Its pure parts
//! (`macos_state`) are tested on every OS.

use std::ffi::{CStr, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::AllocAnyThread;
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioHardwareCreateAggregateDevice, AudioHardwareCreateProcessTap,
    AudioHardwareDestroyAggregateDevice, AudioHardwareDestroyProcessTap,
    AudioObjectAddPropertyListenerBlock, AudioObjectGetPropertyData, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectRemovePropertyListenerBlock, CATapDescription,
    CATapMuteBehavior, kAudioAggregateDeviceIsPrivateKey, kAudioAggregateDeviceIsStackedKey,
    kAudioAggregateDeviceNameKey, kAudioAggregateDeviceTapAutoStartKey,
    kAudioAggregateDeviceTapListKey, kAudioAggregateDeviceUIDKey,
    kAudioDevicePropertyDeviceIsAlive, kAudioDevicePropertyNominalSampleRate,
    kAudioDevicePropertyStreamFormat, kAudioHardwarePropertyDefaultInputDevice,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioHardwarePropertyTranslatePIDToProcessObject,
    kAudioHardwarePropertyTranslateUIDToDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeInput,
    kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject, kAudioSubTapDriftCompensationKey,
    kAudioSubTapUIDKey,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp,
    kAudioFormatFlagIsFloat, kAudioFormatLinearPCM,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_foundation::{NSArray, NSNumber, NSProcessInfo};
use wsf_core::audio::{
    AudioFormat, AudioHost, AudioSource, AudioStream, CaptureFn, FailedFn, OutputFn,
    VirtualMicrophone,
};
use wsf_core::{Error, Result};

use crate::macos_state::process_taps;
use crate::microphone_names::DEVICE_UID;
use crate::steady::{Delivery, Failure, Steady};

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

/// The device of the virtual microphone's plug-in (D56), found by its UID;
/// `None` while the HAL has no such device (the plug-in is not installed,
/// or `coreaudiod` did not load it).
fn virtual_microphone_device() -> Option<AudioObjectID> {
    let uid = CFString::from_static_str(DEVICE_UID);
    let pointer = CFRetained::as_ptr(&uid).as_ptr() as usize;
    let address = address(
        kAudioHardwarePropertyTranslateUIDToDevice,
        kAudioObjectPropertyScopeGlobal,
    );
    // SAFETY: the property is an `AudioObjectID`, qualified by a
    // `CFStringRef`, which `uid` keeps alive during the call.
    let device: Result<AudioObjectID> = unsafe {
        property(
            kAudioObjectSystemObject as u32,
            address,
            Some(&pointer.to_ne_bytes()),
        )
    };
    device.ok().filter(|device| *device != 0)
}

/// The default input or output device.
fn default_device(selector: u32) -> Result<AudioObjectID> {
    let address = address(selector, kAudioObjectPropertyScopeGlobal);
    // SAFETY: the property is an `AudioObjectID`.
    unsafe { property(kAudioObjectSystemObject as u32, address, None) }
}

impl AudioHost for Host {
    fn virtual_microphone(&self) -> VirtualMicrophone {
        match virtual_microphone_device() {
            Some(_) => VirtualMicrophone::Ready,
            None => VirtualMicrophone::NotInstalled,
        }
    }

    /// `wsf` plays into the plug-in's output like into any output; every
    /// application that records the device's input hears it.
    fn open_virtual_microphone(&self, fill: OutputFn, failed: FailedFn) -> Result<AudioStream> {
        let device = virtual_microphone_device()
            .ok_or_else(|| Error::Unsupported("the virtual microphone is not installed".into()))?;
        play(device, fill, failed)
    }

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
                let device = default_device(kAudioHardwarePropertyDefaultInputDevice)?;
                // A peer would hear what it plays into it, its own voice too.
                if virtual_microphone_device() == Some(device) {
                    return Err(Error::Audio(
                        "the default input is Workstation Fabric's virtual microphone".into(),
                    ));
                }
                (device, None)
            }
        };
        let scope = kAudioObjectPropertyScopeInput;
        let format = stream_format(device, scope)?;
        let failure = Failure::new(failed);
        let (steady, delivery) = Steady::start(format, chunk, failure.clone())?;
        let work = Work::Capture(delivery);
        let running = Running::start(device, scope, format, work, failure)?;
        Ok(Box::new(Capture {
            running: Some(running),
            tap,
            _steady: steady,
        }))
    }

    fn output(&self, fill: OutputFn, failed: FailedFn) -> Result<AudioStream> {
        let device = default_device(kAudioHardwarePropertyDefaultOutputDevice)?;
        play(device, fill, failed)
    }
}

/// Plays what `fill` gives on `device`'s first output stream.
fn play(device: AudioObjectID, fill: OutputFn, failed: FailedFn) -> Result<AudioStream> {
    let scope = kAudioObjectPropertyScopeOutput;
    let format = stream_format(device, scope)?;
    let work = Work::Output(Mutex::new(fill));
    let running = Running::start(device, scope, format, work, Failure::new(failed))?;
    Ok(Box::new(running))
}

/// The rate and channels of the device's first stream in `scope`, which must
/// be 32-bit float, as the HAL gives it to IOProcs, of at most 32 channels.
fn stream_format(device: AudioObjectID, scope: u32) -> Result<AudioFormat> {
    let address = address(kAudioDevicePropertyStreamFormat, scope);
    // SAFETY: the property is an `AudioStreamBasicDescription`.
    let asbd: AudioStreamBasicDescription = unsafe { property(device, address, None)? };
    let float = asbd.mFormatID == kAudioFormatLinearPCM
        && asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0
        && asbd.mBitsPerChannel == 32;
    let format = AudioFormat {
        rate: asbd.mSampleRate.round() as u32,
        channels: u16::try_from(asbd.mChannelsPerFrame).unwrap_or(u16::MAX),
    };
    match float && format.is_valid() {
        true => Ok(format),
        false => Err(Error::Unsupported(format!(
            "a device that is not 32-bit float of 1 to 32 channels: {asbd:?}"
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
        // Without its own process object the tap would leave out nobody and
        // record what `wsf` plays.
        if process == 0 {
            return Err(Error::Audio(
                "Core Audio has no process object for wsf: no tap".into(),
            ));
        }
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
    /// Into the ring of the capture's own thread, without a lock.
    Capture(Delivery),
    /// Only the IOProc takes the lock.
    Output(Mutex<OutputFn>),
}

/// What the IOProc and the listeners work with.
struct Client {
    device: AudioObjectID,
    /// Input or output.
    scope: u32,
    format: AudioFormat,
    work: Work,
    failure: Failure,
    /// Set when the stream is being torn down: no failure is reported after.
    closing: AtomicBool,
}

impl Client {
    fn fail(&self, why: &str) {
        if !self.closing.load(Ordering::SeqCst) {
            self.failure
                .fail(Error::Audio(format!("Core Audio: {why}")));
        }
    }
}

/// The properties whose change ends a stream: the device's loss, its rate
/// and the format of its streams. The stream then opens again as it is now.
fn watched(scope: u32) -> [AudioObjectPropertyAddress; 3] {
    [
        address(
            kAudioDevicePropertyDeviceIsAlive,
            kAudioObjectPropertyScopeGlobal,
        ),
        address(
            kAudioDevicePropertyNominalSampleRate,
            kAudioObjectPropertyScopeGlobal,
        ),
        address(kAudioDevicePropertyStreamFormat, scope),
    ]
}

/// The first buffer of a list: the device's first stream, interleaved. The
/// others are not used.
///
/// # Safety
/// `list` must be a valid buffer list during `'a`, whose buffers hold
/// `mDataByteSize` bytes of 32-bit floats at `mData`.
unsafe fn first<'a>(list: NonNull<AudioBufferList>) -> Option<(usize, &'a mut [f32])> {
    // SAFETY: the caller says so; the HAL aligns its buffers.
    unsafe {
        let list = list.as_ptr();
        let buffer = &*(&raw const (*list).mBuffers).cast::<AudioBuffer>();
        if (*list).mNumberBuffers == 0 || buffer.mData.is_null() {
            return None;
        }
        let samples = buffer.mDataByteSize as usize / 4;
        let samples = std::slice::from_raw_parts_mut(buffer.mData.cast(), samples);
        Some((buffer.mNumberChannels as usize, samples))
    }
}

/// Sets every buffer of a list to silence.
///
/// # Safety
/// As for [`first`].
unsafe fn silence(list: NonNull<AudioBufferList>) {
    // SAFETY: the list holds `mNumberBuffers` buffers in a row, the first in
    // the struct itself, each `mDataByteSize` bytes at `mData`.
    unsafe {
        let list = list.as_ptr();
        let count = (*list).mNumberBuffers as usize;
        let buffers = (&raw mut (*list).mBuffers).cast::<AudioBuffer>();
        for buffer in std::slice::from_raw_parts(buffers, count) {
            if !buffer.mData.is_null() {
                std::ptr::write_bytes(buffer.mData.cast::<u8>(), 0, buffer.mDataByteSize as usize);
            }
        }
    }
}

/// Moves one cycle's samples on the HAL's real-time thread: a copy into the
/// capture's ring, or from the playback thread's ring (D52), without a lock
/// that another thread takes and without an allocation.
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
    // `Running` keeps until the IOProc is destroyed, and with lists that are
    // valid during the call.
    let client = unsafe { &*client.cast::<Client>() };
    let channels = usize::from(client.format.channels);
    let done = catch_unwind(AssertUnwindSafe(|| match &client.work {
        // SAFETY: as above.
        Work::Capture(delivery) => match unsafe { first(input) } {
            Some((count, samples)) if count == channels => {
                // A full ring drops them; the thread makes up the silence.
                delivery.deliver(samples);
            }
            Some(_) => client.fail("the device's channels changed"),
            None => {}
        },
        Work::Output(fill) => {
            // SAFETY: as above, and the output list is this IOProc's to write.
            unsafe { silence(output) };
            // SAFETY: as above.
            match unsafe { first(output) } {
                Some((count, samples)) if count == channels => {
                    let whole = samples.len() / channels * channels;
                    let mut fill = fill.lock().unwrap_or_else(|e| e.into_inner());
                    fill(client.format, &mut samples[..whole]);
                }
                Some(_) => client.fail("the device's channels changed"),
                None => {}
            }
        }
    }));
    if done.is_err() {
        client.fail("a panic while moving samples");
    }
    0
}

/// The device was lost, or its rate or format changed. On the queue of the
/// stream's listeners.
fn device_changed(client: &Client) {
    let checked = catch_unwind(AssertUnwindSafe(|| {
        let address = address(
            kAudioDevicePropertyDeviceIsAlive,
            kAudioObjectPropertyScopeGlobal,
        );
        // SAFETY: the property is a `u32`.
        let alive: Result<u32> = unsafe { property(client.device, address, None) };
        if !matches!(alive, Ok(alive) if alive != 0) {
            client.fail("the audio device is gone");
        } else if stream_format(client.device, client.scope).ok() != Some(client.format) {
            client.fail("the device's rate or format changed");
        }
    }));
    if checked.is_err() {
        client.fail("a panic while checking the device");
    }
}

/// A listener of a device's properties, as Core Audio calls it.
type Listener = RcBlock<dyn Fn(u32, NonNull<AudioObjectPropertyAddress>)>;

/// An IOProc running on a device, with listeners for its loss and its
/// changes. All stop when this is dropped.
struct Running {
    client: Arc<Client>,
    proc_id: AudioDeviceIOProcID,
    /// Where the listeners run, one at a time.
    queue: DispatchRetained<DispatchQueue>,
    /// The listeners added so far, with their properties.
    listeners: Vec<(AudioObjectPropertyAddress, Listener)>,
}

// SAFETY: the HAL's objects and the queue are used from any thread. The
// listener blocks hold only an `Arc` of the client, whose fields are `Sync`,
// and are touched here only to remove them.
unsafe impl Send for Running {}

impl Running {
    fn start(
        device: AudioObjectID,
        scope: u32,
        format: AudioFormat,
        work: Work,
        failure: Failure,
    ) -> Result<Running> {
        let client = Arc::new(Client {
            device,
            scope,
            format,
            work,
            failure,
            closing: AtomicBool::new(false),
        });
        let mut running = Running {
            client: client.clone(),
            proc_id: None,
            queue: DispatchQueue::new("wsf-audio-device", None),
            listeners: Vec::new(),
        };
        let data = Arc::as_ptr(&client).cast_mut().cast();
        // SAFETY: `running` keeps the client until `drop`, which stops and
        // destroys the IOProc first. Each listener block holds the client
        // itself; Core Audio copies the block and keeps the queue until the
        // block is removed, which `drop` does.
        unsafe {
            let status = AudioDeviceCreateIOProcID(
                device,
                Some(io_proc),
                data,
                NonNull::from(&mut running.proc_id),
            );
            checked(status, "creating an IOProc")?;
            for address in watched(scope) {
                let watcher = client.clone();
                let listener: Listener =
                    RcBlock::new(move |_: u32, _: NonNull<AudioObjectPropertyAddress>| {
                        device_changed(&watcher)
                    });
                let status = AudioObjectAddPropertyListenerBlock(
                    device,
                    NonNull::from(&address),
                    Some(&running.queue),
                    RcBlock::as_ptr(&listener),
                );
                checked(status, "listening to the device")?;
                running.listeners.push((address, listener));
            }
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
        let device = self.client.device;
        self.client.closing.store(true, Ordering::SeqCst);
        // SAFETY: undoes `start` in reverse. `AudioDeviceStop` waits for an
        // IOProc that runs, so the IOProc's pointer to the client is unused
        // from here on. The listeners are removed with the block and queue
        // they were added with.
        unsafe {
            if self.proc_id.is_some() {
                AudioDeviceStop(device, self.proc_id);
                AudioDeviceDestroyIOProcID(device, self.proc_id);
            }
            for (address, listener) in &self.listeners {
                AudioObjectRemovePropertyListenerBlock(
                    device,
                    NonNull::from(address),
                    Some(&self.queue),
                    RcBlock::as_ptr(listener),
                );
            }
        }
        // A listener that was dispatched before its removal runs before this
        // returns; it holds the client, and `closing` keeps it quiet.
        self.queue.exec_sync(|| {});
    }
}

/// The IOProc stops before the tap goes, and the thread that hands on the
/// samples last.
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
