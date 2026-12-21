use super::selector::*;
use super::*;

fn at(selector: u32, scope: u32) -> Address {
    Address {
        selector,
        scope,
        element: 0,
    }
}

fn get(object: u32, selector: u32, scope: u32) -> Result<Value, Status> {
    lookup(object, &at(selector, scope), &[], false)
}

fn ramp(from: f32, count: usize) -> Vec<f32> {
    (0..count).map(|i| from + i as f32).collect()
}

/// Every frame written reads back at its sample time, also across the end
/// of the ring and before 0.
#[test]
fn the_ring_reads_back_what_was_written_for_each_sample_time() {
    let ring = Ring::new();
    ring.clear();
    let mut out = vec![9.0; 6];
    for start in [
        0,
        100,
        RING_FRAMES as i64 - 3,
        -2,
        5 * RING_FRAMES as i64 - 1,
    ] {
        let written = ramp(start as f32, 6);
        ring.write(start, &written).unwrap();
        ring.read(start, &mut out).unwrap();
        assert_eq!(out, written, "from {start}");
    }
    // A read that starts inside a write and goes past it.
    ring.write(1000, &ramp(1.0, 4)).unwrap();
    ring.read(998, &mut out).unwrap();
    assert_eq!(out, [0.0, 0.0, 1.0, 2.0, 3.0, 4.0]);
}

/// Unwritten frames, frames written for another lap and frames from before
/// a clear are silence: a stopped `wsf` leaves silence, not a loop.
#[test]
fn the_ring_gives_silence_for_what_was_not_written_for_that_time() {
    let ring = Ring::new();
    let mut out = vec![9.0; 4];
    ring.read(12_345, &mut out).unwrap();
    assert_eq!(out, [0.0; 4]);

    let n = RING_FRAMES as i64;
    ring.clear();
    ring.write(10, &[0.5; 4]).unwrap();
    // The same slots one lap later and one lap earlier.
    for time in [10 + n, 10 - n, 10 + 7 * n] {
        ring.read(time, &mut out).unwrap();
        assert_eq!(out, [0.0; 4], "at {time}");
    }
    // A write far ahead is there at its time and replaces the old lap.
    ring.write(10 + 10 * n, &[0.25; 4]).unwrap();
    ring.read(10 + 10 * n, &mut out).unwrap();
    assert_eq!(out, [0.25; 4]);
    ring.read(10, &mut out).unwrap();
    assert_eq!(out, [0.0; 4]);
    // A write far behind too.
    ring.write(10 - 3 * n, &[0.75; 4]).unwrap();
    ring.read(10 - 3 * n, &mut out).unwrap();
    assert_eq!(out, [0.75; 4]);
    ring.read(10 + 10 * n, &mut out).unwrap();
    assert_eq!(out, [0.0; 4]);

    ring.clear();
    ring.read(10 - 3 * n, &mut out).unwrap();
    assert_eq!(out, [0.0; 4]);
}

#[test]
fn the_ring_refuses_more_frames_than_it_holds() {
    let ring = Ring::new();
    let mut whole = vec![0.0; RING_FRAMES];
    assert_eq!(ring.write(0, &whole), Ok(()));
    assert_eq!(ring.read(0, &mut whole), Ok(()));
    let mut more = vec![1.0; RING_FRAMES + 1];
    assert_eq!(ring.write(0, &more), Err(TooLong));
    assert_eq!(ring.read(0, &mut more), Err(TooLong));
    // The refused write changed nothing, the refused read nothing either.
    assert_eq!(more, vec![1.0; RING_FRAMES + 1]);
    ring.read(0, &mut whole).unwrap();
    assert!(whole.iter().all(|s| *s == 0.0));
}

#[test]
fn sample_times_round_to_frames() {
    assert_eq!(frame(512.0), 512);
    assert_eq!(frame(511.6), 512);
    assert_eq!(frame(-0.4), 0);
}

/// Apple silicon's timebase is 125/3 ns per tick (24 MHz): 500 ticks per
/// frame at 48 kHz; Intel's is 1/1.
#[test]
fn the_clock_counts_host_ticks_per_frame_from_the_timebase() {
    assert_eq!(ticks_per_frame(125, 3), 500.0);
    assert!((ticks_per_frame(1, 1) - 20_833.333).abs() < 0.001);
    assert_eq!(ticks_per_frame(0, 0), ticks_per_frame(1, 1));
}

/// Each new time line has a new seed: the HAL learns from it that the clock
/// started again. A second client joins the running one.
#[test]
fn each_start_of_io_has_a_new_seed() {
    assert_eq!(start_io(0, 0), (1, 1));
    assert_eq!(start_io(1, 1), (2, 1));
    // Both stopped; the next start is a new time line.
    assert_eq!(start_io(0, 1), (1, 2));
    assert_eq!(start_io(0, u64::MAX), (1, 1));
}

/// One zero time stamp per ring length, from the start of IO.
#[test]
fn zero_time_stamps_come_once_per_ring() {
    let anchor = 1_000_000;
    let per_ring = RING_FRAMES as u64 * 500;
    let n = RING_FRAMES as f64;
    assert_eq!(zero_time_stamp(anchor, anchor, 500.0), (0.0, anchor));
    assert_eq!(zero_time_stamp(anchor, anchor - 7, 500.0), (0.0, anchor));
    assert_eq!(
        zero_time_stamp(anchor, anchor + per_ring - 1, 500.0),
        (0.0, anchor)
    );
    assert_eq!(
        zero_time_stamp(anchor, anchor + per_ring, 500.0),
        (n, anchor + per_ring)
    );
    // A day later, still on whole rings.
    let day = 24 * 3600 * 24_000_000;
    let (sample, host) = zero_time_stamp(anchor, anchor + day + 17, 500.0);
    let rings = (day / per_ring) as f64;
    assert_eq!(sample, rings * n);
    assert_eq!(host, anchor + rings as u64 * per_ring);
    // Ticks that are not whole per frame (Intel).
    let tpf = ticks_per_frame(1, 1);
    let (sample, host) = zero_time_stamp(0, 10_000_000_000, tpf);
    assert_eq!(sample, (10_000_000_000.0 / (n * tpf)).floor() * n);
    assert!(host <= 10_000_000_000 && 10_000_000_000 - host < (n * tpf) as u64);
}

#[test]
fn the_factory_makes_only_audio_server_plug_ins() {
    assert_eq!(
        PLUGIN_TYPE,
        [
            0x44, 0x3A, 0xBA, 0xB8, 0xE7, 0xB3, 0x49, 0x1A, 0xB9, 0x85, 0xBE, 0xB9, 0x18, 0x70,
            0x30, 0xDB
        ]
    );
    assert!(answers(IUNKNOWN));
    assert!(answers(DRIVER_INTERFACE));
    assert!(!answers(PLUGIN_TYPE));
    assert!(!answers(uuid(names::FACTORY_UUID)));
    assert_eq!(IUNKNOWN[8], 0xC0);
    assert_eq!(IUNKNOWN[15], 0x46);
}

/// Input from the ring and the mix into it; nothing else.
#[test]
fn the_device_reads_its_input_and_writes_the_mix_only() {
    assert_eq!(io_stream(READ_INPUT), Some(INPUT));
    assert_eq!(io_stream(WRITE_MIX), Some(OUTPUT));
    for other in [
        b"thrd", b"cycl", b"cinp", b"pinp", b"pout", b"mixo", b"pmix", b"cmix",
    ] {
        assert_eq!(io_stream(code(other)), None);
    }
}

/// Which object answers which selector, by the HAL's object model.
#[test]
fn each_object_answers_its_properties() {
    let every = [BASE_CLASS, CLASS, OWNER, OWNED_OBJECTS];
    let plugin = [
        MANUFACTURER,
        DEVICE_LIST,
        TRANSLATE_UID_TO_DEVICE,
        RESOURCE_BUNDLE,
    ];
    let device = [
        NAME,
        MANUFACTURER,
        CONTROL_LIST,
        DEVICE_UID,
        MODEL_UID,
        TRANSPORT_TYPE,
        RELATED_DEVICES,
        CLOCK_DOMAIN,
        IS_ALIVE,
        IS_RUNNING,
        CAN_BE_DEFAULT,
        CAN_BE_DEFAULT_SYSTEM,
        LATENCY,
        STREAMS,
        SAFETY_OFFSET,
        NOMINAL_SAMPLE_RATE,
        AVAILABLE_NOMINAL_SAMPLE_RATES,
        IS_HIDDEN,
        PREFERRED_CHANNELS_FOR_STEREO,
        ZERO_TIME_STAMP_PERIOD,
        CLOCK_IS_STABLE,
    ];
    let stream = [
        IS_ACTIVE,
        DIRECTION,
        TERMINAL_TYPE,
        STARTING_CHANNEL,
        LATENCY,
        VIRTUAL_FORMAT,
        AVAILABLE_VIRTUAL_FORMATS,
        PHYSICAL_FORMAT,
        AVAILABLE_PHYSICAL_FORMATS,
    ];
    let all: Vec<u32> = every
        .iter()
        .chain(&plugin)
        .chain(&device)
        .chain(&stream)
        .copied()
        .collect();
    for (object, own) in [
        (PLUGIN, &plugin[..]),
        (DEVICE, &device[..]),
        (INPUT, &stream[..]),
        (OUTPUT, &stream[..]),
    ] {
        for selector in &all {
            let answered = every.contains(selector) || own.contains(selector);
            for scope in [SCOPE_GLOBAL, SCOPE_INPUT, SCOPE_OUTPUT] {
                let found = get(object, *selector, scope);
                assert_eq!(
                    found.is_ok(),
                    answered,
                    "object {object}, {:?}",
                    selector.to_be_bytes().map(char::from)
                );
                if !answered {
                    assert_eq!(found, Err(UNKNOWN_PROPERTY));
                }
                // Nothing can be set.
                let address = at(*selector, scope);
                match answered {
                    true => {
                        assert_eq!(settable(object, &address), Ok(false));
                        assert_eq!(set(object, &address), UNSUPPORTED_OPERATION);
                    }
                    false => {
                        assert_eq!(settable(object, &address), Err(UNKNOWN_PROPERTY));
                        assert_eq!(set(object, &address), UNKNOWN_PROPERTY);
                    }
                }
            }
        }
    }
    // Objects that do not exist.
    for object in [UNKNOWN_OBJECT, 5, 99] {
        assert_eq!(get(object, CLASS, SCOPE_GLOBAL), Err(BAD_OBJECT));
        assert_eq!(set(object, &at(CLASS, SCOPE_GLOBAL)), BAD_OBJECT);
    }
}

/// The tree: the plug-in owns the device, the device two streams of one
/// direction each.
#[test]
fn the_objects_form_one_device_with_an_input_and_an_output() {
    let u32_of = |object, selector, scope| match get(object, selector, scope) {
        Ok(Value::U32(v)) => v,
        other => panic!("{other:?}"),
    };
    let g = SCOPE_GLOBAL;
    assert_eq!(u32_of(PLUGIN, CLASS, g), PLUGIN_CLASS);
    assert_eq!(u32_of(DEVICE, CLASS, g), DEVICE_CLASS);
    assert_eq!(u32_of(INPUT, CLASS, g), STREAM_CLASS);
    for object in [PLUGIN, DEVICE, INPUT, OUTPUT] {
        assert_eq!(u32_of(object, BASE_CLASS, g), OBJECT_CLASS);
    }
    assert_eq!(u32_of(PLUGIN, OWNER, g), UNKNOWN_OBJECT);
    assert_eq!(u32_of(DEVICE, OWNER, g), PLUGIN);
    assert_eq!(u32_of(OUTPUT, OWNER, g), DEVICE);
    assert_eq!(get(PLUGIN, DEVICE_LIST, g), Ok(Value::Objects(&[DEVICE])));
    assert_eq!(get(PLUGIN, OWNED_OBJECTS, g), Ok(Value::Objects(&[DEVICE])));
    assert_eq!(
        get(DEVICE, STREAMS, g),
        Ok(Value::Objects(&[INPUT, OUTPUT]))
    );
    assert_eq!(
        get(DEVICE, STREAMS, SCOPE_INPUT),
        Ok(Value::Objects(&[INPUT]))
    );
    assert_eq!(
        get(DEVICE, STREAMS, SCOPE_OUTPUT),
        Ok(Value::Objects(&[OUTPUT]))
    );
    assert_eq!(get(DEVICE, CONTROL_LIST, g), Ok(Value::Objects(&[])));
    assert_eq!(get(INPUT, OWNED_OBJECTS, g), Ok(Value::Objects(&[])));
    assert_eq!(u32_of(INPUT, DIRECTION, g), 1);
    assert_eq!(u32_of(OUTPUT, DIRECTION, g), 0);
    assert_eq!(u32_of(INPUT, TERMINAL_TYPE, g), TERMINAL_MICROPHONE);
    // The owned objects of the class asked for only.
    let owned_of =
        |object, classes: &[u32]| lookup(object, &at(OWNED_OBJECTS, g), classes, false).unwrap();
    assert_eq!(
        owned_of(DEVICE, &[STREAM_CLASS]),
        Value::Objects(&[INPUT, OUTPUT])
    );
    assert_eq!(
        owned_of(DEVICE, &[OBJECT_CLASS]),
        Value::Objects(&[INPUT, OUTPUT])
    );
    assert_eq!(owned_of(DEVICE, &[code(b"actl")]), Value::Objects(&[]));
    assert_eq!(owned_of(PLUGIN, &[DEVICE_CLASS]), Value::Objects(&[DEVICE]));
    assert_eq!(owned_of(PLUGIN, &[STREAM_CLASS]), Value::Objects(&[]));
}

/// Applications may pick its input as their default; nothing plays on its
/// output by default; virtual, 48 kHz only, one channel, its own clock.
#[test]
fn the_device_is_a_default_input_never_a_default_output() {
    let g = SCOPE_GLOBAL;
    assert_eq!(get(DEVICE, CAN_BE_DEFAULT, SCOPE_INPUT), Ok(Value::U32(1)));
    assert_eq!(get(DEVICE, CAN_BE_DEFAULT, SCOPE_OUTPUT), Ok(Value::U32(0)));
    assert_eq!(get(DEVICE, CAN_BE_DEFAULT, g), Ok(Value::U32(0)));
    for scope in [g, SCOPE_INPUT, SCOPE_OUTPUT] {
        assert_eq!(get(DEVICE, CAN_BE_DEFAULT_SYSTEM, scope), Ok(Value::U32(0)));
    }
    assert_eq!(
        get(DEVICE, TRANSPORT_TYPE, g),
        Ok(Value::U32(TRANSPORT_VIRTUAL))
    );
    assert_eq!(
        get(DEVICE, NOMINAL_SAMPLE_RATE, g),
        Ok(Value::F64(48_000.0))
    );
    assert_eq!(
        get(DEVICE, AVAILABLE_NOMINAL_SAMPLE_RATES, g),
        Ok(Value::Rates)
    );
    assert_eq!(get(INPUT, VIRTUAL_FORMAT, g), Ok(Value::Format));
    assert_eq!(
        get(OUTPUT, AVAILABLE_PHYSICAL_FORMATS, g),
        Ok(Value::Formats)
    );
    assert_eq!(
        get(DEVICE, ZERO_TIME_STAMP_PERIOD, g),
        Ok(Value::U32(RING_FRAMES as u32))
    );
    assert_eq!(get(DEVICE, IS_ALIVE, g), Ok(Value::U32(1)));
    assert_eq!(get(DEVICE, IS_HIDDEN, g), Ok(Value::U32(0)));
    assert_eq!(get(DEVICE, DEVICE_UID, g), Ok(Value::Text(Text::DeviceUid)));
    assert_eq!(Text::DeviceUid.text(), names::DEVICE_UID);
    assert_eq!(Text::Name.text(), "Workstation Fabric Microphone");
    assert_eq!(Text::Empty.text(), "");
    assert_eq!((CHANNELS, BYTES_PER_FRAME, BITS_PER_CHANNEL), (1, 4, 32));
    // Running only while IO runs.
    let running = |on| lookup(DEVICE, &at(IS_RUNNING, g), &[], on);
    assert_eq!(running(false), Ok(Value::U32(0)));
    assert_eq!(running(true), Ok(Value::U32(1)));
}

/// What `GetPropertyDataSize` says and how much `GetPropertyData` writes.
#[test]
fn property_sizes_and_short_buffers() {
    let cases = [
        (Value::U32(7), 4),
        (Value::F64(1.0), 8),
        (Value::Objects(&[INPUT, OUTPUT]), 8),
        (Value::Objects(&[]), 0),
        (Value::Text(Text::Name), POINTER_SIZE as u32),
        (Value::Format, 40),
        (Value::Formats, 56),
        (Value::Rates, 16),
        (Value::Pair([1, 1]), 8),
        (Value::DeviceForUid, 4),
    ];
    for (value, size) in cases {
        assert_eq!(value.size(), size, "{value:?}");
        assert_eq!(value.fit(size), Ok(size), "{value:?}");
        assert_eq!(value.fit(size + 13), Ok(size), "{value:?}");
    }
    // A list gets as many whole items as fit; anything else is refused.
    let streams = Value::Objects(&[INPUT, OUTPUT]);
    assert_eq!(streams.fit(7), Ok(4));
    assert_eq!(streams.fit(3), Ok(0));
    assert_eq!(Value::Formats.fit(55), Ok(0));
    assert_eq!(Value::Rates.fit(15), Ok(0));
    assert_eq!(Value::U32(1).fit(3), Err(BAD_PROPERTY_SIZE));
    assert_eq!(Value::Format.fit(39), Err(BAD_PROPERTY_SIZE));
    assert_eq!(
        Value::Text(Text::Name).fit(POINTER_SIZE as u32 - 1),
        Err(BAD_PROPERTY_SIZE)
    );
}
