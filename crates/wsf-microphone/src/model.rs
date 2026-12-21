//! What the plug-in decides, without the OS, compiled and tested on every OS
//! (D56): the loopback ring by sample time, the clock's arithmetic, the
//! interfaces it answers, and which properties each object has, with their
//! sizes. The macOS part (`driver.rs`) only turns these into C.
//!
//! Selectors, classes and status codes are Core Audio's four-character codes,
//! written here from `AudioHardware.h`, `AudioHardwareBase.h` and
//! `AudioServerPlugIn.h`; on macOS a test module checks each against
//! `objc2-core-audio`.

use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use crate::names;

/// A four-character code as the headers write it: `'abcd'`.
const fn code(text: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*text)
}

/// `OSStatus`.
pub type Status = i32;
pub const OK: Status = 0;
pub const UNSPECIFIED: Status = code(b"what") as Status;
pub const UNKNOWN_PROPERTY: Status = code(b"who?") as Status;
pub const BAD_PROPERTY_SIZE: Status = code(b"!siz") as Status;
pub const ILLEGAL_OPERATION: Status = code(b"nope") as Status;
pub const BAD_OBJECT: Status = code(b"!obj") as Status;
pub const UNSUPPORTED_OPERATION: Status = code(b"unop") as Status;

/// The objects, by `AudioObjectID`. The plug-in's own is fixed by the HAL.
pub const UNKNOWN_OBJECT: u32 = 0;
pub const PLUGIN: u32 = 1;
pub const DEVICE: u32 = 2;
pub const INPUT: u32 = 3;
pub const OUTPUT: u32 = 4;

/// Classes (`AudioClassID`).
pub const OBJECT_CLASS: u32 = code(b"aobj");
pub const PLUGIN_CLASS: u32 = code(b"aplg");
pub const DEVICE_CLASS: u32 = code(b"adev");
pub const STREAM_CLASS: u32 = code(b"astr");

/// Scopes of a property address.
/// What most addresses name; the lookup treats every scope but input and
/// output as this one, so only the tests name it.
#[allow(dead_code)]
pub const SCOPE_GLOBAL: u32 = code(b"glob");
pub const SCOPE_INPUT: u32 = code(b"inpt");
pub const SCOPE_OUTPUT: u32 = code(b"outp");

/// The property selectors the objects answer.
pub mod selector {
    use super::code;
    // Every object.
    pub const BASE_CLASS: u32 = code(b"bcls");
    pub const CLASS: u32 = code(b"clas");
    pub const OWNER: u32 = code(b"stdv");
    pub const NAME: u32 = code(b"lnam");
    pub const MANUFACTURER: u32 = code(b"lmak");
    pub const OWNED_OBJECTS: u32 = code(b"ownd");
    pub const CONTROL_LIST: u32 = code(b"ctrl");
    // The plug-in.
    pub const DEVICE_LIST: u32 = code(b"dev#");
    pub const TRANSLATE_UID_TO_DEVICE: u32 = code(b"uidd");
    pub const RESOURCE_BUNDLE: u32 = code(b"rsrc");
    // The device.
    pub const DEVICE_UID: u32 = code(b"uid ");
    pub const MODEL_UID: u32 = code(b"muid");
    pub const TRANSPORT_TYPE: u32 = code(b"tran");
    pub const RELATED_DEVICES: u32 = code(b"akin");
    pub const CLOCK_DOMAIN: u32 = code(b"clkd");
    pub const IS_ALIVE: u32 = code(b"livn");
    pub const IS_RUNNING: u32 = code(b"goin");
    pub const CAN_BE_DEFAULT: u32 = code(b"dflt");
    pub const CAN_BE_DEFAULT_SYSTEM: u32 = code(b"sflt");
    /// Also the stream's latency.
    pub const LATENCY: u32 = code(b"ltnc");
    pub const STREAMS: u32 = code(b"stm#");
    pub const SAFETY_OFFSET: u32 = code(b"saft");
    pub const NOMINAL_SAMPLE_RATE: u32 = code(b"nsrt");
    pub const AVAILABLE_NOMINAL_SAMPLE_RATES: u32 = code(b"nsr#");
    pub const IS_HIDDEN: u32 = code(b"hidn");
    pub const PREFERRED_CHANNELS_FOR_STEREO: u32 = code(b"dch2");
    pub const ZERO_TIME_STAMP_PERIOD: u32 = code(b"ring");
    pub const CLOCK_IS_STABLE: u32 = code(b"cstb");
    // A stream.
    pub const IS_ACTIVE: u32 = code(b"sact");
    pub const DIRECTION: u32 = code(b"sdir");
    pub const TERMINAL_TYPE: u32 = code(b"term");
    pub const STARTING_CHANNEL: u32 = code(b"schn");
    pub const VIRTUAL_FORMAT: u32 = code(b"sfmt");
    pub const AVAILABLE_VIRTUAL_FORMATS: u32 = code(b"sfma");
    pub const PHYSICAL_FORMAT: u32 = code(b"pft ");
    pub const AVAILABLE_PHYSICAL_FORMATS: u32 = code(b"pfta");
}

pub const TRANSPORT_VIRTUAL: u32 = code(b"virt");
pub const TERMINAL_MICROPHONE: u32 = code(b"micr");
pub const TERMINAL_LINE: u32 = code(b"line");

/// The only format of both streams: 48 kHz, one channel, packed native
/// 32-bit float.
pub const RATE: f64 = 48_000.0;
pub const CHANNELS: u32 = 1;
pub const FORMAT_ID: u32 = code(b"lpcm");
/// `kAudioFormatFlagsNativeFloatPacked` on a little-endian Mac: float and
/// packed.
pub const FORMAT_FLAGS: u32 = 1 | 8;
pub const BYTES_PER_FRAME: u32 = 4 * CHANNELS;
pub const BITS_PER_CHANNEL: u32 = 32;

/// Frames in the ring, also the zero time stamp period: 341 ms at 48 kHz.
pub const RING_FRAMES: usize = 16_384;

/// IO operations (`AudioServerPlugInIOOperation`) that the device does:
/// input from the ring, and the mix of every client's output into it.
pub const READ_INPUT: u32 = code(b"read");
pub const WRITE_MIX: u32 = code(b"rite");

/// The stream an IO operation works on; `None`: the device does not do it.
pub fn io_stream(operation: u32) -> Option<u32> {
    match operation {
        READ_INPUT => Some(INPUT),
        WRITE_MIX => Some(OUTPUT),
        _ => None,
    }
}

/// A UUID's 16 bytes from its text, checked when compiled.
pub const fn uuid(text: &str) -> [u8; 16] {
    const fn hex(c: u8) -> u8 {
        match c {
            b'0'..=b'9' => c - b'0',
            b'A'..=b'F' => c - b'A' + 10,
            b'a'..=b'f' => c - b'a' + 10,
            _ => panic!("a UUID holds hex digits and dashes"),
        }
    }
    let text = text.as_bytes();
    assert!(text.len() == 36, "a UUID has 36 characters");
    let mut out = [0u8; 16];
    let (mut i, mut digits) = (0, 0);
    while i < text.len() {
        if matches!(i, 8 | 13 | 18 | 23) {
            assert!(text[i] == b'-', "a UUID has dashes at 8, 13, 18 and 23");
        } else {
            out[digits / 2] = out[digits / 2] << 4 | hex(text[i]);
            digits += 1;
        }
        i += 1;
    }
    out
}

/// `kAudioServerPlugInTypeUUID`: the only type the factory makes.
pub const PLUGIN_TYPE: [u8; 16] = uuid(names::PLUGIN_TYPE_UUID);
/// `kAudioServerPlugInDriverInterfaceUUID`.
pub const DRIVER_INTERFACE: [u8; 16] = uuid("EEA5773D-CC43-49F1-8E00-8F96E7D23B17");
/// `IUnknownUUID`.
pub const IUNKNOWN: [u8; 16] = uuid("00000000-0000-0000-C000-000000000046");

/// Whether `QueryInterface` hands out the driver for the interface `iid`.
pub fn answers(iid: [u8; 16]) -> bool {
    iid == IUNKNOWN || iid == DRIVER_INTERFACE
}

/// A property's address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address {
    pub selector: u32,
    pub scope: u32,
    pub element: u32,
}

/// A string property; the HAL gets a new `CFString` each time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text {
    Name,
    Manufacturer,
    DeviceUid,
    ModelUid,
    /// The resource bundle: the plug-in's own.
    Empty,
}

impl Text {
    pub fn text(self) -> &'static str {
        match self {
            Text::Name => names::DEVICE_NAME,
            Text::Manufacturer => "Workstation Fabric",
            Text::DeviceUid => names::DEVICE_UID,
            Text::ModelUid => "workstation-fabric.microphone.model",
            Text::Empty => "",
        }
    }
}

/// The size of a `CFStringRef`.
pub const POINTER_SIZE: usize = std::mem::size_of::<usize>();
/// `AudioStreamBasicDescription`, `AudioStreamRangedDescription` and
/// `AudioValueRange`; `driver.rs` checks them against the structs.
pub const FORMAT_SIZE: usize = 40;
pub const RANGED_FORMAT_SIZE: usize = 56;
pub const RANGE_SIZE: usize = 16;

/// A property's value, as `GetPropertyData` writes it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    U32(u32),
    F64(f64),
    /// `AudioObjectID`s.
    Objects(&'static [u32]),
    Text(Text),
    /// The format (an `AudioStreamBasicDescription`).
    Format,
    /// The one format with its rate range (`AudioStreamRangedDescription`s).
    Formats,
    /// The one rate (`AudioValueRange`s).
    Rates,
    /// Two `UInt32`s.
    Pair([u32; 2]),
    /// The device whose UID is the qualifier, a `CFStringRef`.
    DeviceForUid,
}

impl Value {
    /// The size of one item and how many there are.
    fn items(&self) -> (usize, usize) {
        match self {
            Value::U32(_) | Value::DeviceForUid => (4, 1),
            Value::F64(_) | Value::Pair(_) => (8, 1),
            Value::Objects(ids) => (4, ids.len()),
            Value::Text(_) => (POINTER_SIZE, 1),
            Value::Format => (FORMAT_SIZE, 1),
            Value::Formats => (RANGED_FORMAT_SIZE, 1),
            Value::Rates => (RANGE_SIZE, 1),
        }
    }

    /// What `GetPropertyDataSize` says.
    pub fn size(&self) -> u32 {
        let (item, count) = self.items();
        (item * count) as u32
    }

    /// The bytes `GetPropertyData` writes into `room` bytes: a list as many
    /// whole items as fit, anything else all of it or an error.
    pub fn fit(&self, room: u32) -> Result<u32, Status> {
        let (item, count) = self.items();
        let room = room as usize;
        match self {
            Value::Objects(_) | Value::Formats | Value::Rates => {
                Ok((count.min(room / item) * item) as u32)
            }
            _ if room >= item => Ok(item as u32),
            _ => Err(BAD_PROPERTY_SIZE),
        }
    }
}

const BOTH_STREAMS: &[u32] = &[INPUT, OUTPUT];

/// The streams of the device in `scope`.
fn streams(scope: u32) -> &'static [u32] {
    match scope {
        SCOPE_INPUT => &[INPUT],
        SCOPE_OUTPUT => &[OUTPUT],
        _ => BOTH_STREAMS,
    }
}

/// `children` of class `class`, if `classes` (the qualifier of
/// `kAudioObjectPropertyOwnedObjects`, empty for all) asks for them.
fn owned(children: &'static [u32], class: u32, classes: &[u32]) -> &'static [u32] {
    match classes.is_empty() || classes.contains(&class) || classes.contains(&OBJECT_CLASS) {
        true => children,
        false => &[],
    }
}

/// The value of a property, or why there is none: `BAD_OBJECT` for an
/// object the plug-in does not have, `UNKNOWN_PROPERTY` for a property the
/// object does not answer. `classes`: the qualifier of the owned objects;
/// `running`: whether IO runs. No property can be set.
pub fn lookup(
    object: u32,
    address: &Address,
    classes: &[u32],
    running: bool,
) -> Result<Value, Status> {
    use selector::*;
    let scope = address.scope;
    let value = match (object, address.selector) {
        (PLUGIN, BASE_CLASS) => Value::U32(OBJECT_CLASS),
        (PLUGIN, CLASS) => Value::U32(PLUGIN_CLASS),
        (PLUGIN, OWNER) => Value::U32(UNKNOWN_OBJECT),
        (PLUGIN, MANUFACTURER) => Value::Text(Text::Manufacturer),
        (PLUGIN, OWNED_OBJECTS) => Value::Objects(owned(&[DEVICE], DEVICE_CLASS, classes)),
        (PLUGIN, DEVICE_LIST) => Value::Objects(&[DEVICE]),
        (PLUGIN, TRANSLATE_UID_TO_DEVICE) => Value::DeviceForUid,
        (PLUGIN, RESOURCE_BUNDLE) => Value::Text(Text::Empty),
        (PLUGIN, _) => return Err(UNKNOWN_PROPERTY),

        (DEVICE, BASE_CLASS) => Value::U32(OBJECT_CLASS),
        (DEVICE, CLASS) => Value::U32(DEVICE_CLASS),
        (DEVICE, OWNER) => Value::U32(PLUGIN),
        (DEVICE, NAME) => Value::Text(Text::Name),
        (DEVICE, MANUFACTURER) => Value::Text(Text::Manufacturer),
        (DEVICE, OWNED_OBJECTS) => Value::Objects(owned(streams(scope), STREAM_CLASS, classes)),
        (DEVICE, CONTROL_LIST) => Value::Objects(&[]),
        (DEVICE, DEVICE_UID) => Value::Text(Text::DeviceUid),
        (DEVICE, MODEL_UID) => Value::Text(Text::ModelUid),
        (DEVICE, TRANSPORT_TYPE) => Value::U32(TRANSPORT_VIRTUAL),
        (DEVICE, RELATED_DEVICES) => Value::Objects(&[DEVICE]),
        (DEVICE, CLOCK_DOMAIN) => Value::U32(0),
        (DEVICE, IS_ALIVE) => Value::U32(1),
        (DEVICE, IS_RUNNING) => Value::U32(u32::from(running)),
        // Applications may record from it by default; nothing may play on it
        // by default, which only `wsf` does on purpose.
        (DEVICE, CAN_BE_DEFAULT) => Value::U32(u32::from(scope == SCOPE_INPUT)),
        (DEVICE, CAN_BE_DEFAULT_SYSTEM) => Value::U32(0),
        (DEVICE, LATENCY | SAFETY_OFFSET) => Value::U32(0),
        (DEVICE, STREAMS) => Value::Objects(streams(scope)),
        (DEVICE, NOMINAL_SAMPLE_RATE) => Value::F64(RATE),
        (DEVICE, AVAILABLE_NOMINAL_SAMPLE_RATES) => Value::Rates,
        (DEVICE, IS_HIDDEN) => Value::U32(0),
        (DEVICE, PREFERRED_CHANNELS_FOR_STEREO) => Value::Pair([1, 1]),
        (DEVICE, ZERO_TIME_STAMP_PERIOD) => Value::U32(RING_FRAMES as u32),
        (DEVICE, CLOCK_IS_STABLE) => Value::U32(1),
        (DEVICE, _) => return Err(UNKNOWN_PROPERTY),

        (INPUT | OUTPUT, BASE_CLASS) => Value::U32(OBJECT_CLASS),
        (INPUT | OUTPUT, CLASS) => Value::U32(STREAM_CLASS),
        (INPUT | OUTPUT, OWNER) => Value::U32(DEVICE),
        (INPUT | OUTPUT, OWNED_OBJECTS) => Value::Objects(&[]),
        (INPUT | OUTPUT, IS_ACTIVE) => Value::U32(1),
        (INPUT | OUTPUT, DIRECTION) => Value::U32(u32::from(object == INPUT)),
        (INPUT, TERMINAL_TYPE) => Value::U32(TERMINAL_MICROPHONE),
        (OUTPUT, TERMINAL_TYPE) => Value::U32(TERMINAL_LINE),
        (INPUT | OUTPUT, STARTING_CHANNEL) => Value::U32(1),
        (INPUT | OUTPUT, LATENCY) => Value::U32(0),
        (INPUT | OUTPUT, VIRTUAL_FORMAT | PHYSICAL_FORMAT) => Value::Format,
        (INPUT | OUTPUT, AVAILABLE_VIRTUAL_FORMATS | AVAILABLE_PHYSICAL_FORMATS) => Value::Formats,
        (INPUT | OUTPUT, _) => return Err(UNKNOWN_PROPERTY),

        _ => return Err(BAD_OBJECT),
    };
    Ok(value)
}

/// `IsPropertySettable`: no property can be set.
pub fn settable(object: u32, address: &Address) -> Result<bool, Status> {
    lookup(object, address, &[], false).map(|_| false)
}

/// What `SetPropertyData` returns.
pub fn set(object: u32, address: &Address) -> Status {
    match lookup(object, address, &[], false) {
        Ok(_) => UNSUPPORTED_OPERATION,
        Err(status) => status,
    }
}

/// Host clock ticks (`mach_absolute_time`) per frame at [`RATE`], from the
/// timebase's `numer / denom` nanoseconds per tick; a timebase of zeros
/// counts as nanoseconds.
pub fn ticks_per_frame(numer: u32, denom: u32) -> f64 {
    let (numer, denom) = match numer == 0 || denom == 0 {
        true => (1, 1),
        false => (numer, denom),
    };
    1e9 * f64::from(denom) / (f64::from(numer) * RATE)
}

/// A client starts IO while `running` clients run: the clients then, and the
/// seed of the zero time stamps, which the first client's start moves to a
/// new one, as the clock starts a new time line then (D56). Never 0.
pub fn start_io(running: u32, seed: u64) -> (u32, u64) {
    match running {
        0 => (1, seed.wrapping_add(1).max(1)),
        running => (running.saturating_add(1), seed),
    }
}

/// The latest zero time stamp at `now`: one every [`RING_FRAMES`] frames
/// since IO started at host time `anchor`, as (sample time, host time).
pub fn zero_time_stamp(anchor: u64, now: u64, ticks_per_frame: f64) -> (f64, u64) {
    let period = RING_FRAMES as f64 * ticks_per_frame;
    let periods = (now.saturating_sub(anchor) as f64 / period).floor();
    (
        periods * RING_FRAMES as f64,
        anchor.saturating_add((periods * period) as u64),
    )
}

/// A sample time of the HAL as a frame number.
pub fn frame(sample_time: f64) -> i64 {
    sample_time.round() as i64
}

/// A read or write of more frames than the ring holds.
#[derive(Debug, PartialEq, Eq)]
pub struct TooLong;

/// The loopback: what `wsf` plays into the device's output, by sample time,
/// for every application that records its input. Each frame keeps the
/// sample time it was written for, so a read of a frame not written since
/// the ring last went round is silence: a stopped `wsf` leaves silence, not
/// a loop of its last third of a second. Atomics without a lock or an
/// allocation, for the HAL's real-time thread; a read that races a write may
/// mix two writes of one frame, nothing worse.
pub struct Ring {
    samples: [AtomicU32; RING_FRAMES],
    stamps: [AtomicI64; RING_FRAMES],
}

/// The stamp of a frame never written since the last `clear`.
const NEVER: i64 = i64::MIN;

impl Ring {
    /// All silence (zeros, stamped as written for sample time 0).
    pub const fn new() -> Ring {
        Ring {
            samples: [const { AtomicU32::new(0) }; RING_FRAMES],
            stamps: [const { AtomicI64::new(0) }; RING_FRAMES],
        }
    }

    /// Forgets everything written, when IO starts on a new time line.
    pub fn clear(&self) {
        for stamp in &self.stamps {
            stamp.store(NEVER, Ordering::Relaxed);
        }
    }

    fn slot(time: i64) -> usize {
        time.rem_euclid(RING_FRAMES as i64) as usize
    }

    /// Writes `samples` from sample time `time` on.
    pub fn write(&self, time: i64, samples: &[f32]) -> Result<(), TooLong> {
        if samples.len() > RING_FRAMES {
            return Err(TooLong);
        }
        for (i, sample) in samples.iter().enumerate() {
            let at = time.wrapping_add(i as i64);
            let slot = Ring::slot(at);
            self.samples[slot].store(sample.to_bits(), Ordering::Relaxed);
            self.stamps[slot].store(at, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Reads `out.len()` frames from sample time `time` on; silence where
    /// nothing was written for that time.
    pub fn read(&self, time: i64, out: &mut [f32]) -> Result<(), TooLong> {
        if out.len() > RING_FRAMES {
            return Err(TooLong);
        }
        for (i, sample) in out.iter_mut().enumerate() {
            let at = time.wrapping_add(i as i64);
            let slot = Ring::slot(at);
            *sample = match self.stamps[slot].load(Ordering::Relaxed) == at {
                true => f32::from_bits(self.samples[slot].load(Ordering::Relaxed)),
                false => 0.0,
            };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
