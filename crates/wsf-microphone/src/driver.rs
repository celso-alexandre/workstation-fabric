//! The C side of the plug-in (macOS): the CFPlugIn factory, the driver
//! interface and its entries, which only translate between C and [`model`].
//!
//! `objc2-core-audio` has the property selectors but not the driver
//! interface, so `AudioServerPlugInDriverInterface`, the IO cycle's info and
//! the factory's and `QueryInterface`'s types are declared here from the
//! macOS 11.3 SDK's `AudioServerPlugIn.h` and `CFPlugInCOM.h`. The host
//! interface is never called, so only its pointer is kept.
//!
//! `coreaudiod` calls every entry; a panic must not unwind into it, so each
//! catches panics and returns `kAudioHardwareUnspecifiedError` (or an empty
//! answer where the entry returns no status). The IO entries run on the
//! HAL's real-time thread: they take no lock and allocate nothing.
//!
//! Verification: type-checked only, from Windows.

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};

use objc2_core_audio_types::{
    AudioStreamBasicDescription, AudioTimeStamp, AudioValueRange,
    kAudioFormatFlagsNativeFloatPacked, kAudioFormatLinearPCM,
};
use objc2_core_foundation::{CFRetained, CFString, CFUUID, CFUUIDBytes};

use crate::model::{self, Address, Ring, Status, Value};
use crate::names;

type HResult = i32;
type Boolean = u8;
type ObjectId = u32;
type Pid = i32;

/// `CFPlugInCOM.h` on macOS.
const S_OK: HResult = 0;
const E_NOINTERFACE: HResult = 0x8000_0004_u32 as HResult;
const E_UNEXPECTED: HResult = 0x8000_FFFF_u32 as HResult;

// The model's codes are the headers'.
const _: () = assert!(model::FORMAT_ID == kAudioFormatLinearPCM);
const _: () = assert!(model::FORMAT_FLAGS == kAudioFormatFlagsNativeFloatPacked);
const _: () = assert!(size_of::<AudioStreamBasicDescription>() == model::FORMAT_SIZE);
const _: () = assert!(size_of::<RangedDescription>() == model::RANGED_FORMAT_SIZE);
const _: () = assert!(size_of::<AudioValueRange>() == model::RANGE_SIZE);
const _: () = assert!(size_of::<*const CFString>() == model::POINTER_SIZE);

/// `AudioObjectPropertyAddress`.
#[repr(C)]
#[derive(Clone, Copy)]
struct PropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

/// `AudioStreamRangedDescription`.
#[repr(C)]
struct RangedDescription {
    format: AudioStreamBasicDescription,
    rates: AudioValueRange,
}

/// `AudioServerPlugInIOCycleInfo`.
#[repr(C)]
struct IoCycleInfo {
    _cycle_counter: u64,
    _nominal_io_buffer_frame_size: u32,
    _current_time: AudioTimeStamp,
    input_time: AudioTimeStamp,
    output_time: AudioTimeStamp,
    _main_host_ticks_per_frame: f64,
    _device_host_ticks_per_frame: f64,
}

/// `AudioServerPlugInDriverRef`: a pointer to the pointer to the interface.
type Driver = *mut c_void;
/// `AudioServerPlugInHostRef`.
type Host = *const c_void;
/// `AudioServerPlugInClientInfo`, which nothing here reads.
type ClientInfo = c_void;

/// `AudioServerPlugInDriverInterface`, in the header's order.
#[repr(C)]
struct DriverInterface {
    _reserved: *mut c_void,
    query_interface: unsafe extern "C" fn(Driver, CFUUIDBytes, *mut *mut c_void) -> HResult,
    add_ref: unsafe extern "C" fn(Driver) -> u32,
    release: unsafe extern "C" fn(Driver) -> u32,
    initialize: unsafe extern "C" fn(Driver, Host) -> Status,
    create_device:
        unsafe extern "C" fn(Driver, *const c_void, *const ClientInfo, *mut ObjectId) -> Status,
    destroy_device: unsafe extern "C" fn(Driver, ObjectId) -> Status,
    add_device_client: unsafe extern "C" fn(Driver, ObjectId, *const ClientInfo) -> Status,
    remove_device_client: unsafe extern "C" fn(Driver, ObjectId, *const ClientInfo) -> Status,
    perform_device_configuration_change:
        unsafe extern "C" fn(Driver, ObjectId, u64, *mut c_void) -> Status,
    abort_device_configuration_change:
        unsafe extern "C" fn(Driver, ObjectId, u64, *mut c_void) -> Status,
    has_property: unsafe extern "C" fn(Driver, ObjectId, Pid, *const PropertyAddress) -> Boolean,
    is_property_settable:
        unsafe extern "C" fn(Driver, ObjectId, Pid, *const PropertyAddress, *mut Boolean) -> Status,
    get_property_data_size: unsafe extern "C" fn(
        Driver,
        ObjectId,
        Pid,
        *const PropertyAddress,
        u32,
        *const c_void,
        *mut u32,
    ) -> Status,
    get_property_data: unsafe extern "C" fn(
        Driver,
        ObjectId,
        Pid,
        *const PropertyAddress,
        u32,
        *const c_void,
        u32,
        *mut u32,
        *mut c_void,
    ) -> Status,
    set_property_data: unsafe extern "C" fn(
        Driver,
        ObjectId,
        Pid,
        *const PropertyAddress,
        u32,
        *const c_void,
        u32,
        *const c_void,
    ) -> Status,
    start_io: unsafe extern "C" fn(Driver, ObjectId, u32) -> Status,
    stop_io: unsafe extern "C" fn(Driver, ObjectId, u32) -> Status,
    get_zero_time_stamp:
        unsafe extern "C" fn(Driver, ObjectId, u32, *mut f64, *mut u64, *mut u64) -> Status,
    will_do_io_operation:
        unsafe extern "C" fn(Driver, ObjectId, u32, u32, *mut Boolean, *mut Boolean) -> Status,
    begin_io_operation:
        unsafe extern "C" fn(Driver, ObjectId, u32, u32, u32, *const IoCycleInfo) -> Status,
    do_io_operation: unsafe extern "C" fn(
        Driver,
        ObjectId,
        ObjectId,
        u32,
        u32,
        u32,
        *const IoCycleInfo,
        *mut c_void,
        *mut c_void,
    ) -> Status,
    end_io_operation:
        unsafe extern "C" fn(Driver, ObjectId, u32, u32, u32, *const IoCycleInfo) -> Status,
}

/// A static that holds pointers.
struct Shared<T>(T);

// SAFETY: both statics are made at compile time and never written; the
// pointers in them point at statics.
unsafe impl<T> Sync for Shared<T> {}

static INTERFACE: Shared<DriverInterface> = Shared(DriverInterface {
    _reserved: ptr::null_mut(),
    query_interface,
    add_ref,
    release,
    initialize,
    create_device,
    destroy_device,
    add_device_client,
    remove_device_client,
    perform_device_configuration_change,
    abort_device_configuration_change,
    has_property,
    is_property_settable,
    get_property_data_size,
    get_property_data,
    set_property_data,
    start_io,
    stop_io,
    get_zero_time_stamp,
    will_do_io_operation,
    begin_io_operation,
    do_io_operation,
    end_io_operation,
});

static DRIVER: Shared<*const DriverInterface> = Shared(&INTERFACE.0);

/// The driver reference the HAL gets and passes back.
fn driver() -> Driver {
    (&raw const DRIVER.0).cast_mut().cast()
}

/// What the plug-in keeps between calls.
struct State {
    host: AtomicPtr<c_void>,
    references: AtomicU32,
    /// Clients whose IO runs; the clock starts with the first.
    running: Mutex<u32>,
    /// Host time when IO started.
    anchor: AtomicU64,
    /// The seed of the zero time stamps, new with each time line.
    seed: AtomicU64,
    /// Host ticks per frame, as `f64` bits.
    ticks_per_frame: AtomicU64,
}

static STATE: State = State {
    host: AtomicPtr::new(ptr::null_mut()),
    references: AtomicU32::new(0),
    running: Mutex::new(0),
    anchor: AtomicU64::new(0),
    seed: AtomicU64::new(0),
    ticks_per_frame: AtomicU64::new(0),
};

static RING: Ring = Ring::new();

/// `mach_timebase_info_data_t`.
#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    safe fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut Timebase) -> i32;
}

fn measure_ticks_per_frame() {
    let mut timebase = Timebase { numer: 0, denom: 0 };
    // SAFETY: a valid pointer to a timebase that lives through the call.
    unsafe { mach_timebase_info(&mut timebase) };
    let ticks = model::ticks_per_frame(timebase.numer, timebase.denom);
    STATE
        .ticks_per_frame
        .store(ticks.to_bits(), Ordering::Relaxed);
}

fn is_running() -> bool {
    *STATE.running.lock().unwrap_or_else(|e| e.into_inner()) > 0
}

/// Runs an entry: its error, or a panic as `kAudioHardwareUnspecifiedError`.
fn guard(entry: impl FnOnce() -> Result<(), Status>) -> Status {
    match catch_unwind(AssertUnwindSafe(entry)) {
        Ok(Ok(())) => model::OK,
        Ok(Err(status)) => status,
        Err(_) => model::UNSPECIFIED,
    }
}

/// Refuses a call on another driver, or on another device than this one's.
fn check(driver_ref: Driver, device: Option<ObjectId>) -> Result<(), Status> {
    match driver_ref == driver() && device.is_none_or(|d| d == model::DEVICE) {
        true => Ok(()),
        false => Err(model::BAD_OBJECT),
    }
}

/// Writes `value` through `out` when it is not null.
///
/// # Safety
/// `out` must be null or valid for a write of `T`.
unsafe fn put<T>(out: *mut T, value: T) {
    if !out.is_null() {
        // SAFETY: the caller says so; the HAL's pointers may be unaligned.
        unsafe { out.write_unaligned(value) };
    }
}

fn uuid(bytes: CFUUIDBytes) -> [u8; 16] {
    [
        bytes.byte0,
        bytes.byte1,
        bytes.byte2,
        bytes.byte3,
        bytes.byte4,
        bytes.byte5,
        bytes.byte6,
        bytes.byte7,
        bytes.byte8,
        bytes.byte9,
        bytes.byte10,
        bytes.byte11,
        bytes.byte12,
        bytes.byte13,
        bytes.byte14,
        bytes.byte15,
    ]
}

/// The CFPlugIn factory named in the bundle's `CFPlugInFactories`
/// ([`names::FACTORY_FUNCTION`]): the driver for the AudioServerPlugIn type,
/// nothing for any other.
///
/// # Safety
/// `requested` must be null or a valid `CFUUIDRef`, as CFPlugIn passes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wsf_microphone_create(
    _allocator: *const c_void,
    requested: *const CFUUID,
) -> *mut c_void {
    let made = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: the caller passes null or a valid UUID.
        let requested = unsafe { requested.as_ref() }?;
        (uuid(requested.uuid_bytes()) == model::PLUGIN_TYPE).then(|| {
            STATE.references.fetch_add(1, Ordering::Relaxed);
            driver()
        })
    }));
    made.ok().flatten().unwrap_or(ptr::null_mut())
}
const _: () = assert!(matches!(
    names::FACTORY_FUNCTION.as_bytes(),
    b"wsf_microphone_create"
));

unsafe extern "C" fn query_interface(
    driver_ref: Driver,
    iid: CFUUIDBytes,
    out: *mut *mut c_void,
) -> HResult {
    let answer = catch_unwind(AssertUnwindSafe(|| {
        let found = check(driver_ref, None).is_ok() && model::answers(uuid(iid));
        if !out.is_null() {
            if found {
                STATE.references.fetch_add(1, Ordering::Relaxed);
            }
            // SAFETY: the HAL passes a pointer to write the interface to.
            unsafe { *out = if found { driver() } else { ptr::null_mut() } };
        }
        if found { S_OK } else { E_NOINTERFACE }
    }));
    answer.unwrap_or(E_UNEXPECTED)
}

/// The driver is a static: counting only, nothing is freed.
unsafe extern "C" fn add_ref(_driver: Driver) -> u32 {
    STATE
        .references
        .fetch_add(1, Ordering::Relaxed)
        .saturating_add(1)
}

unsafe extern "C" fn release(_driver: Driver) -> u32 {
    let before = STATE
        .references
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            Some(n.saturating_sub(1))
        });
    before.unwrap_or(0).saturating_sub(1)
}

unsafe extern "C" fn initialize(driver_ref: Driver, host: Host) -> Status {
    guard(|| {
        check(driver_ref, None)?;
        STATE.host.store(host.cast_mut(), Ordering::Relaxed);
        measure_ticks_per_frame();
        Ok(())
    })
}

/// The device is fixed: none can be made or destroyed.
unsafe extern "C" fn create_device(
    _driver: Driver,
    _description: *const c_void,
    _client: *const ClientInfo,
    _out: *mut ObjectId,
) -> Status {
    model::UNSUPPORTED_OPERATION
}

unsafe extern "C" fn destroy_device(_driver: Driver, _device: ObjectId) -> Status {
    model::UNSUPPORTED_OPERATION
}

/// Any client may use the device (a filter by client is a later choice).
unsafe extern "C" fn add_device_client(
    driver_ref: Driver,
    device: ObjectId,
    _client: *const ClientInfo,
) -> Status {
    guard(|| check(driver_ref, Some(device)))
}

unsafe extern "C" fn remove_device_client(
    driver_ref: Driver,
    device: ObjectId,
    _client: *const ClientInfo,
) -> Status {
    guard(|| check(driver_ref, Some(device)))
}

/// The plug-in never asks for a configuration change.
unsafe extern "C" fn perform_device_configuration_change(
    driver_ref: Driver,
    device: ObjectId,
    _action: u64,
    _info: *mut c_void,
) -> Status {
    guard(|| check(driver_ref, Some(device)))
}

unsafe extern "C" fn abort_device_configuration_change(
    driver_ref: Driver,
    device: ObjectId,
    _action: u64,
    _info: *mut c_void,
) -> Status {
    guard(|| check(driver_ref, Some(device)))
}

/// The address the HAL passed.
///
/// # Safety
/// `address` must be null or valid for a read.
unsafe fn address(address: *const PropertyAddress) -> Result<Address, Status> {
    // SAFETY: the caller says so.
    let address = unsafe { address.as_ref() }.ok_or(model::ILLEGAL_OPERATION)?;
    Ok(Address {
        selector: address.selector,
        scope: address.scope,
        element: address.element,
    })
}

/// The qualifier the HAL passed, as bytes.
///
/// # Safety
/// `data` must be null or valid for reads of `size` bytes during `'a`.
unsafe fn qualifier<'a>(data: *const c_void, size: u32) -> &'a [u8] {
    match data.is_null() {
        true => &[],
        // SAFETY: the caller says so.
        false => unsafe { std::slice::from_raw_parts(data.cast(), size as usize) },
    }
}

/// The value of a property; the qualifier of the owned objects lists
/// classes.
fn value(object: ObjectId, address: &Address, qualifier: &[u8]) -> Result<Value, Status> {
    let classes: Vec<u32> = match address.selector {
        model::selector::OWNED_OBJECTS => qualifier
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_ne_bytes(*c))
            .collect(),
        _ => Vec::new(),
    };
    model::lookup(object, address, &classes, is_running())
}

unsafe extern "C" fn has_property(
    driver_ref: Driver,
    object: ObjectId,
    _client: Pid,
    address_ref: *const PropertyAddress,
) -> Boolean {
    let has = catch_unwind(AssertUnwindSafe(|| {
        check(driver_ref, None).is_ok()
            // SAFETY: the HAL passes a valid address.
            && unsafe { address(address_ref) }
                .is_ok_and(|a| model::lookup(object, &a, &[], false).is_ok())
    }));
    Boolean::from(has.unwrap_or(false))
}

unsafe extern "C" fn is_property_settable(
    driver_ref: Driver,
    object: ObjectId,
    _client: Pid,
    address_ref: *const PropertyAddress,
    out: *mut Boolean,
) -> Status {
    guard(|| {
        check(driver_ref, None)?;
        // SAFETY: the HAL passes a valid address.
        let settable = model::settable(object, &unsafe { address(address_ref) }?)?;
        // SAFETY: the HAL passes a pointer to a Boolean.
        unsafe { put(out, Boolean::from(settable)) };
        Ok(())
    })
}

unsafe extern "C" fn get_property_data_size(
    driver_ref: Driver,
    object: ObjectId,
    _client: Pid,
    address_ref: *const PropertyAddress,
    qualifier_size: u32,
    qualifier_data: *const c_void,
    out: *mut u32,
) -> Status {
    guard(|| {
        check(driver_ref, None)?;
        // SAFETY: the HAL passes a valid address and qualifier.
        let (address, qualifier) = unsafe {
            (
                address(address_ref)?,
                qualifier(qualifier_data, qualifier_size),
            )
        };
        let size = value(object, &address, qualifier)?.size();
        // SAFETY: the HAL passes a pointer to a UInt32.
        unsafe { put(out, size) };
        Ok(())
    })
}

/// The 48 kHz mono float format of both streams.
fn format() -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        mSampleRate: model::RATE,
        mFormatID: model::FORMAT_ID,
        mFormatFlags: model::FORMAT_FLAGS,
        mBytesPerPacket: model::BYTES_PER_FRAME,
        mFramesPerPacket: 1,
        mBytesPerFrame: model::BYTES_PER_FRAME,
        mChannelsPerFrame: model::CHANNELS,
        mBitsPerChannel: model::BITS_PER_CHANNEL,
        mReserved: 0,
    }
}

fn rates() -> AudioValueRange {
    AudioValueRange {
        mMinimum: model::RATE,
        mMaximum: model::RATE,
    }
}

/// The device whose UID the qualifier, a `CFStringRef`, holds.
fn device_for_uid(qualifier: &[u8]) -> Result<ObjectId, Status> {
    let pointer: [u8; model::POINTER_SIZE] =
        qualifier.try_into().map_err(|_| model::BAD_PROPERTY_SIZE)?;
    let uid = usize::from_ne_bytes(pointer) as *const CFString;
    // SAFETY: the HAL passes a valid CFString or null as this qualifier.
    let found = unsafe { uid.as_ref() }.is_some_and(|uid| uid.to_string() == names::DEVICE_UID);
    Ok(if found {
        model::DEVICE
    } else {
        model::UNKNOWN_OBJECT
    })
}

unsafe extern "C" fn get_property_data(
    driver_ref: Driver,
    object: ObjectId,
    _client: Pid,
    address_ref: *const PropertyAddress,
    qualifier_size: u32,
    qualifier_data: *const c_void,
    room: u32,
    out_size: *mut u32,
    out: *mut c_void,
) -> Status {
    guard(|| {
        check(driver_ref, None)?;
        // SAFETY: the HAL passes a valid address and qualifier.
        let (address, qualifier) = unsafe {
            (
                address(address_ref)?,
                qualifier(qualifier_data, qualifier_size),
            )
        };
        let value = value(object, &address, qualifier)?;
        let size = value.fit(room)?;
        if out.is_null() && size > 0 {
            return Err(model::ILLEGAL_OPERATION);
        }
        let out = out.cast::<u8>();
        // SAFETY: the HAL passes `room` writable bytes at `out`, and `fit`
        // keeps `size` within them: each write below is of `size` bytes.
        unsafe {
            match value {
                Value::U32(v) => put(out.cast(), v),
                Value::F64(v) => put(out.cast(), v),
                Value::Pair(v) => put(out.cast(), v),
                Value::Objects(ids) => {
                    ptr::copy_nonoverlapping(ids.as_ptr().cast::<u8>(), out, size as usize)
                }
                Value::Text(text) => {
                    // The HAL releases the string it gets.
                    let text = CFRetained::into_raw(CFString::from_static_str(text.text()));
                    put(out.cast::<*const CFString>(), text.as_ptr().cast_const());
                }
                Value::Format => put(out.cast(), format()),
                Value::Formats if size > 0 => put(
                    out.cast(),
                    RangedDescription {
                        format: format(),
                        rates: rates(),
                    },
                ),
                Value::Rates if size > 0 => put(out.cast(), rates()),
                Value::Formats | Value::Rates => {}
                Value::DeviceForUid => put(out.cast(), device_for_uid(qualifier)?),
            }
            put(out_size, size);
        }
        Ok(())
    })
}

unsafe extern "C" fn set_property_data(
    driver_ref: Driver,
    object: ObjectId,
    _client: Pid,
    address_ref: *const PropertyAddress,
    _qualifier_size: u32,
    _qualifier_data: *const c_void,
    _size: u32,
    _data: *const c_void,
) -> Status {
    guard(|| {
        check(driver_ref, None)?;
        // SAFETY: the HAL passes a valid address.
        Err(model::set(object, &unsafe { address(address_ref) }?))
    })
}

/// The first client's start starts the clock on a new time line and clears
/// the ring; not on the real-time thread.
unsafe extern "C" fn start_io(driver_ref: Driver, device: ObjectId, _client: u32) -> Status {
    guard(|| {
        check(driver_ref, Some(device))?;
        let mut running = STATE.running.lock().unwrap_or_else(|e| e.into_inner());
        let (clients, seed) = model::start_io(*running, STATE.seed.load(Ordering::Relaxed));
        if *running == 0 {
            measure_ticks_per_frame();
            RING.clear();
            STATE.anchor.store(mach_absolute_time(), Ordering::Relaxed);
            STATE.seed.store(seed, Ordering::Relaxed);
        }
        *running = clients;
        Ok(())
    })
}

unsafe extern "C" fn stop_io(driver_ref: Driver, device: ObjectId, _client: u32) -> Status {
    guard(|| {
        check(driver_ref, Some(device))?;
        let mut running = STATE.running.lock().unwrap_or_else(|e| e.into_inner());
        *running = running.saturating_sub(1);
        Ok(())
    })
}

/// On the real-time thread.
unsafe extern "C" fn get_zero_time_stamp(
    driver_ref: Driver,
    device: ObjectId,
    _client: u32,
    out_sample_time: *mut f64,
    out_host_time: *mut u64,
    out_seed: *mut u64,
) -> Status {
    guard(|| {
        check(driver_ref, Some(device))?;
        let ticks = f64::from_bits(STATE.ticks_per_frame.load(Ordering::Relaxed));
        if ticks <= 0.0 {
            return Err(model::ILLEGAL_OPERATION);
        }
        let anchor = STATE.anchor.load(Ordering::Relaxed);
        let (sample_time, host_time) = model::zero_time_stamp(anchor, mach_absolute_time(), ticks);
        // SAFETY: the HAL passes pointers to its three values.
        unsafe {
            put(out_sample_time, sample_time);
            put(out_host_time, host_time);
            put(out_seed, STATE.seed.load(Ordering::Relaxed));
        }
        Ok(())
    })
}

unsafe extern "C" fn will_do_io_operation(
    driver_ref: Driver,
    device: ObjectId,
    _client: u32,
    operation: u32,
    out_will_do: *mut Boolean,
    out_in_place: *mut Boolean,
) -> Status {
    guard(|| {
        check(driver_ref, Some(device))?;
        let will = model::io_stream(operation).is_some();
        // SAFETY: the HAL passes pointers to two Booleans.
        unsafe {
            put(out_will_do, Boolean::from(will));
            put(out_in_place, 1);
        }
        Ok(())
    })
}

unsafe extern "C" fn begin_io_operation(
    driver_ref: Driver,
    device: ObjectId,
    _client: u32,
    _operation: u32,
    _frames: u32,
    _cycle: *const IoCycleInfo,
) -> Status {
    guard(|| check(driver_ref, Some(device)))
}

/// Input from the ring at the cycle's input time; the mix of every client's
/// output into it at the cycle's output time. On the real-time thread.
unsafe extern "C" fn do_io_operation(
    driver_ref: Driver,
    device: ObjectId,
    stream: ObjectId,
    _client: u32,
    operation: u32,
    frames: u32,
    cycle: *const IoCycleInfo,
    main: *mut c_void,
    _secondary: *mut c_void,
) -> Status {
    guard(|| {
        check(driver_ref, Some(device))?;
        match model::io_stream(operation) {
            None => return Ok(()),
            Some(expected) if expected != stream => return Err(model::BAD_OBJECT),
            Some(_) => {}
        }
        // SAFETY: the HAL passes the cycle's info, valid during the call.
        let cycle = unsafe { cycle.as_ref() }.ok_or(model::ILLEGAL_OPERATION)?;
        if main.is_null() {
            return Err(model::ILLEGAL_OPERATION);
        }
        let count = frames as usize * model::CHANNELS as usize;
        // SAFETY: the main buffer holds `frames` frames of the stream's
        // format, mono 32-bit float, aligned by the HAL, for this call only.
        let samples = unsafe { std::slice::from_raw_parts_mut(main.cast::<f32>(), count) };
        let done = match operation {
            model::READ_INPUT => RING.read(model::frame(cycle.input_time.mSampleTime), samples),
            _ => RING.write(model::frame(cycle.output_time.mSampleTime), samples),
        };
        done.map_err(|model::TooLong| model::ILLEGAL_OPERATION)
    })
}

unsafe extern "C" fn end_io_operation(
    driver_ref: Driver,
    device: ObjectId,
    _client: u32,
    _operation: u32,
    _frames: u32,
    _cycle: *const IoCycleInfo,
) -> Status {
    guard(|| check(driver_ref, Some(device)))
}

/// The codes and structs written by hand, against Apple's headers as
/// `objc2-core-audio` has them; checked when the tests compile.
#[cfg(test)]
mod headers {
    use objc2_core_audio as ca;

    use super::{PropertyAddress, RangedDescription};
    use crate::model::{self, selector as s};

    const PAIRS: [(u32, u32); 51] = [
        (s::BASE_CLASS, ca::kAudioObjectPropertyBaseClass),
        (s::CLASS, ca::kAudioObjectPropertyClass),
        (s::OWNER, ca::kAudioObjectPropertyOwner),
        (s::NAME, ca::kAudioObjectPropertyName),
        (s::MANUFACTURER, ca::kAudioObjectPropertyManufacturer),
        (s::OWNED_OBJECTS, ca::kAudioObjectPropertyOwnedObjects),
        (s::CONTROL_LIST, ca::kAudioObjectPropertyControlList),
        (s::DEVICE_LIST, ca::kAudioPlugInPropertyDeviceList),
        (
            s::TRANSLATE_UID_TO_DEVICE,
            ca::kAudioPlugInPropertyTranslateUIDToDevice,
        ),
        (s::RESOURCE_BUNDLE, ca::kAudioPlugInPropertyResourceBundle),
        (s::DEVICE_UID, ca::kAudioDevicePropertyDeviceUID),
        (s::MODEL_UID, ca::kAudioDevicePropertyModelUID),
        (s::TRANSPORT_TYPE, ca::kAudioDevicePropertyTransportType),
        (s::RELATED_DEVICES, ca::kAudioDevicePropertyRelatedDevices),
        (s::CLOCK_DOMAIN, ca::kAudioDevicePropertyClockDomain),
        (s::IS_ALIVE, ca::kAudioDevicePropertyDeviceIsAlive),
        (s::IS_RUNNING, ca::kAudioDevicePropertyDeviceIsRunning),
        (
            s::CAN_BE_DEFAULT,
            ca::kAudioDevicePropertyDeviceCanBeDefaultDevice,
        ),
        (
            s::CAN_BE_DEFAULT_SYSTEM,
            ca::kAudioDevicePropertyDeviceCanBeDefaultSystemDevice,
        ),
        (s::LATENCY, ca::kAudioDevicePropertyLatency),
        (s::LATENCY, ca::kAudioStreamPropertyLatency),
        (s::STREAMS, ca::kAudioDevicePropertyStreams),
        (s::SAFETY_OFFSET, ca::kAudioDevicePropertySafetyOffset),
        (
            s::NOMINAL_SAMPLE_RATE,
            ca::kAudioDevicePropertyNominalSampleRate,
        ),
        (
            s::AVAILABLE_NOMINAL_SAMPLE_RATES,
            ca::kAudioDevicePropertyAvailableNominalSampleRates,
        ),
        (s::IS_HIDDEN, ca::kAudioDevicePropertyIsHidden),
        (
            s::PREFERRED_CHANNELS_FOR_STEREO,
            ca::kAudioDevicePropertyPreferredChannelsForStereo,
        ),
        (
            s::ZERO_TIME_STAMP_PERIOD,
            ca::kAudioDevicePropertyZeroTimeStampPeriod,
        ),
        (s::CLOCK_IS_STABLE, ca::kAudioDevicePropertyClockIsStable),
        (s::IS_ACTIVE, ca::kAudioStreamPropertyIsActive),
        (s::DIRECTION, ca::kAudioStreamPropertyDirection),
        (s::TERMINAL_TYPE, ca::kAudioStreamPropertyTerminalType),
        (s::STARTING_CHANNEL, ca::kAudioStreamPropertyStartingChannel),
        (s::VIRTUAL_FORMAT, ca::kAudioStreamPropertyVirtualFormat),
        (
            s::AVAILABLE_VIRTUAL_FORMATS,
            ca::kAudioStreamPropertyAvailableVirtualFormats,
        ),
        (s::PHYSICAL_FORMAT, ca::kAudioStreamPropertyPhysicalFormat),
        (
            s::AVAILABLE_PHYSICAL_FORMATS,
            ca::kAudioStreamPropertyAvailablePhysicalFormats,
        ),
        (model::OBJECT_CLASS, ca::kAudioObjectClassID),
        (model::PLUGIN_CLASS, ca::kAudioPlugInClassID),
        (model::DEVICE_CLASS, ca::kAudioDeviceClassID),
        (model::STREAM_CLASS, ca::kAudioStreamClassID),
        (model::SCOPE_GLOBAL, ca::kAudioObjectPropertyScopeGlobal),
        (model::SCOPE_INPUT, ca::kAudioObjectPropertyScopeInput),
        (model::SCOPE_OUTPUT, ca::kAudioObjectPropertyScopeOutput),
        (
            model::TRANSPORT_VIRTUAL,
            ca::kAudioDeviceTransportTypeVirtual,
        ),
        (
            model::TERMINAL_MICROPHONE,
            ca::kAudioStreamTerminalTypeMicrophone,
        ),
        (model::TERMINAL_LINE, ca::kAudioStreamTerminalTypeLine),
        (model::UNKNOWN_OBJECT, ca::kAudioObjectUnknown),
        (model::PLUGIN, ca::kAudioObjectPlugInObject),
        (
            model::READ_INPUT,
            ca::AudioServerPlugInIOOperation::ReadInput.0,
        ),
        (
            model::WRITE_MIX,
            ca::AudioServerPlugInIOOperation::WriteMix.0,
        ),
    ];

    const STATUSES: [(model::Status, model::Status); 6] = [
        (model::UNSPECIFIED, ca::kAudioHardwareUnspecifiedError),
        (
            model::UNKNOWN_PROPERTY,
            ca::kAudioHardwareUnknownPropertyError,
        ),
        (
            model::BAD_PROPERTY_SIZE,
            ca::kAudioHardwareBadPropertySizeError,
        ),
        (
            model::ILLEGAL_OPERATION,
            ca::kAudioHardwareIllegalOperationError,
        ),
        (model::BAD_OBJECT, ca::kAudioHardwareBadObjectError),
        (
            model::UNSUPPORTED_OPERATION,
            ca::kAudioHardwareUnsupportedOperationError,
        ),
    ];

    const _: () = {
        let mut i = 0;
        while i < PAIRS.len() {
            assert!(PAIRS[i].0 == PAIRS[i].1);
            i += 1;
        }
        let mut i = 0;
        while i < STATUSES.len() {
            assert!(STATUSES[i].0 == STATUSES[i].1);
            i += 1;
        }
        assert!(size_of::<PropertyAddress>() == size_of::<ca::AudioObjectPropertyAddress>());
        assert!(size_of::<RangedDescription>() == size_of::<ca::AudioStreamRangedDescription>());
    };
}
