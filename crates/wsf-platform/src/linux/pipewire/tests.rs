use super::*;
use std::mem::{offset_of, size_of};
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::JoinHandle;

/// Sizes and offsets that a C compiler printed for the headers of PipeWire
/// 1.6.2 on x86_64. Every field has the same size on other 64-bit systems.
#[test]
fn structs_are_laid_out_as_in_c() {
    assert_eq!(size_of::<Hook>(), 48);
    assert_eq!(offset_of!(PwBuffer, buffer), 0);
    assert_eq!(offset_of!(PwBuffer, size), 16);
    assert_eq!(offset_of!(PwBuffer, requested), 24);
    assert_eq!(size_of::<SpaBuffer>(), 24);
    assert_eq!(offset_of!(SpaBuffer, n_datas), 4);
    assert_eq!(offset_of!(SpaBuffer, metas), 8);
    assert_eq!(offset_of!(SpaBuffer, datas), 16);
    assert_eq!(size_of::<SpaData>(), 40);
    assert_eq!(offset_of!(SpaData, maxsize), 20);
    assert_eq!(offset_of!(SpaData, data), 24);
    assert_eq!(offset_of!(SpaData, chunk), 32);
    assert_eq!(size_of::<Chunk>(), 16);
    assert_eq!(offset_of!(Chunk, size), 4);
    assert_eq!(offset_of!(Chunk, stride), 8);
    assert_eq!(offset_of!(Chunk, flags), 12);
    assert_eq!(size_of::<SpaMeta>(), 16);
    assert_eq!(offset_of!(SpaMeta, size), 4);
    assert_eq!(offset_of!(SpaMeta, data), 8);
    assert_eq!(size_of::<MetaHeader>(), spa::HEADER_SIZE as usize);
    assert_eq!(offset_of!(MetaHeader, pts), 8);
    assert_eq!(size_of::<StreamEvents>(), 96);
    assert_eq!(offset_of!(StreamEvents, state_changed), 16);
    assert_eq!(offset_of!(StreamEvents, param_changed), 40);
    assert_eq!(offset_of!(StreamEvents, process), 64);
}

#[test]
fn old_and_foreign_time_stamps_are_not_used() {
    let now = now_micros() as i64 * 1000;
    let close = age(Some(now - 20_000_000));
    assert!((20..500).contains(&close.as_millis()), "{close:?}");
    for pts in [None, Some(-1), Some(0), Some(now + 60_000_000_000)] {
        assert_eq!(age(pts), Duration::ZERO, "{pts:?}");
    }
}

// A stand-in for a compositor: a stream that puts out a picture whenever it is
// told to. The test source that comes with PipeWire makes no RGB with 32 bits.

library! {
    SourceApi = c"libpipewire-0.3.so.0" {
        fn pw_thread_loop_lock(*mut ThreadLoop);
        fn pw_thread_loop_unlock(*mut ThreadLoop);
        fn pw_stream_trigger_process(*mut PwStream) -> c_int;
        fn pw_stream_get_node_id(*mut PwStream) -> u32;
        fn pw_stream_get_properties(*mut PwStream) -> *mut Properties;
        fn pw_properties_get(*mut Properties, *const c_char) -> *const c_char;
    }
}

const DIRECTION_OUTPUT: c_int = 1;
const FLAG_DRIVER: u32 = 1 << 3;
const STATE_PAUSED: c_int = 2;
const PERIOD: Duration = Duration::from_millis(5);

struct Source {
    api: &'static Api,
    stream: Cell<*mut PwStream>,
    hook: UnsafeCell<Hook>,
    size: Cell<(u32, u32)>,
    state: AtomicU32,
    /// Numbers the pictures.
    made: Cell<u32>,
}

/// Red grows to the right, green downwards, and blue is the number of the
/// picture.
fn pixel(x: usize, y: usize, number: u32) -> [u8; 4] {
    [number as u8, (y * 4) as u8, (x * 2) as u8, 9]
}

static SOURCE_EVENTS: StreamEvents = StreamEvents {
    state_changed: Some(source_state),
    param_changed: Some(source_param),
    process: Some(source_process),
    ..EVENTS
};

unsafe extern "C" fn source_state(
    source: *mut c_void,
    _: c_int,
    state: c_int,
    error: *const c_char,
) {
    // SAFETY: the source of `TestSource::start`, which outlives its stream.
    let source = unsafe { &*source.cast::<Source>() };
    if state == STATE_ERROR {
        // SAFETY: null or a valid string.
        println!("test source: {}", unsafe { text(error) });
    }
    source.state.store(state as u32, Ordering::SeqCst);
}

unsafe extern "C" fn source_param(source: *mut c_void, id: u32, param: *const u32) {
    // SAFETY: as above.
    let source = unsafe { &*source.cast::<Source>() };
    if id != spa::PARAM_FORMAT || param.is_null() {
        return;
    }
    // Rows with padding, as graphics drivers like them.
    let format = Format {
        width: source.size.get().0 + 16,
        height: source.size.get().1,
        blue_first: true,
        refresh_mhz: None,
    };
    let (buffers, meta) = (spa::buffers(&format), spa::header_meta());
    let mut params = [buffers.as_ptr(), meta.as_ptr()];
    // SAFETY: the stream of this callback and valid PODs.
    unsafe { (source.api.pw_stream_update_params)(source.stream.get(), params.as_mut_ptr(), 2) };
}

/// Two buffers per call where there are two: a damaged one after the picture.
unsafe extern "C" fn source_process(source: *mut c_void) {
    // SAFETY: as above. The buffers are mapped for `maxsize` bytes, and ours
    // until they are queued.
    unsafe {
        let source = &*source.cast::<Source>();
        let stream = source.stream.get();
        let number = source.made.get();
        let buffer = (source.api.pw_stream_dequeue_buffer)(stream);
        if buffer.is_null() {
            return;
        }
        source.made.set(number + 1);
        let data = &*(*(*buffer).buffer).datas;
        let (width, height) = source.size.get();
        let (width, height) = (width as usize, height as usize);
        let stride = (width + 16) * 4;
        assert!(data.maxsize as usize >= stride * height);
        let damaged = number % 8 == 7;
        let pixels = std::slice::from_raw_parts_mut(data.data.cast::<u8>(), stride * height);
        for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
            for (x, out) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *out = if damaged {
                    [77; 4]
                } else {
                    pixel(x, y, number)
                };
            }
        }
        data.chunk.write(Chunk {
            offset: 0,
            size: (stride * height) as u32,
            stride: stride as i32,
            flags: damaged.into(),
        });
        let metas = &*(*buffer).buffer;
        if metas.n_metas > 0 && (*metas.metas).kind == spa::META_HEADER {
            (*metas.metas).data.cast::<MetaHeader>().write(MetaHeader {
                flags: 0,
                offset: 0,
                pts: now_micros() as i64 * 1000,
                dts_offset: 0,
                seq: number.into(),
            });
        }
        (source.api.pw_stream_queue_buffer)(stream, buffer);
    }
}

struct TestSource {
    stream: Stream,
    source: *mut Source,
    target: Target,
    stop: Arc<AtomicBool>,
    ticks: Option<JoinHandle<()>>,
}

/// Handed to the thread that triggers the source.
struct Raw(*mut ThreadLoop, *mut PwStream);

// SAFETY: used under the lock of the loop only.
unsafe impl Send for Raw {}

impl TestSource {
    /// Offers pictures of this size until it is dropped.
    fn start(size: (u32, u32)) -> TestSource {
        let api = Api::get().unwrap();
        let more = SourceApi::get().unwrap();
        // Never freed: this is a test.
        let source: *mut Source = Box::into_raw(Box::new(Source {
            api,
            stream: Cell::new(ptr::null_mut()),
            hook: UnsafeCell::new(Hook([ptr::null_mut(); 6])),
            size: Cell::new(size),
            state: AtomicU32::new(0),
            made: Cell::new(0),
        }));
        // SAFETY: as in `Stream::open`.
        let stream = unsafe {
            (api.pw_init)(ptr::null_mut(), ptr::null_mut());
            let main_loop = (api.pw_thread_loop_new)(c"test-source".as_ptr(), ptr::null());
            let own_loop = (api.pw_thread_loop_get_loop)(main_loop);
            let context = (api.pw_context_new)(own_loop, ptr::null_mut(), 0);
            let socket = daemon().into_raw_fd();
            let core = (api.pw_context_connect_fd)(context, socket, ptr::null_mut(), 0);
            assert!(!core.is_null());
            let properties = c"media.class = Video/Source, node.name = wsf-test";
            let properties = (api.pw_properties_new_string)(properties.as_ptr());
            let stream = (api.pw_stream_new)(core, c"wsf-test".as_ptr(), properties);
            (*source).stream.set(stream);
            let hook = (*source).hook.get();
            (api.pw_stream_add_listener)(stream, hook, &SOURCE_EVENTS, source.cast());
            let offer = spa::format_offer(Some(size), 200_000);
            let mut offers = [offer.as_ptr()];
            let flags = FLAG_DRIVER | FLAG_MAP_BUFFERS;
            let offers = offers.as_mut_ptr();
            let status =
                (api.pw_stream_connect)(stream, DIRECTION_OUTPUT, ID_ANY, flags, offers, 1);
            assert!(status >= 0);
            assert!((api.pw_thread_loop_start)(main_loop) >= 0);
            Stream {
                api,
                main_loop,
                context,
                core,
                stream,
                // Never called: only so that `Stream` can drop it.
                client: Box::into_raw(Box::new(Client::new(api, Arc::default()))),
                slot: Arc::default(),
            }
        };
        // SAFETY: it lives on.
        let state = unsafe { &(*source).state };
        wait_for("the test source", || {
            state.load(Ordering::SeqCst) >= STATE_PAUSED as u32
        });
        // SAFETY: a live stream, under the lock of its loop.
        let target = unsafe {
            (more.pw_thread_loop_lock)(stream.main_loop);
            let properties = (more.pw_stream_get_properties)(stream.stream);
            let serial = (more.pw_properties_get)(properties, c"object.serial".as_ptr());
            let target = Target {
                node: (more.pw_stream_get_node_id)(stream.stream),
                serial: text(serial).parse().ok(),
            };
            (more.pw_thread_loop_unlock)(stream.main_loop);
            target
        };
        assert!(target.serial.is_some());
        let raw = Raw(stream.main_loop, stream.stream);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let ticks = std::thread::spawn(move || {
            let Raw(main_loop, stream) = { raw };
            while !stopped.load(Ordering::SeqCst) {
                // SAFETY: both live until this thread was joined.
                unsafe {
                    (more.pw_thread_loop_lock)(main_loop);
                    (more.pw_stream_trigger_process)(stream);
                    (more.pw_thread_loop_unlock)(main_loop);
                }
                std::thread::sleep(PERIOD);
            }
        });
        TestSource {
            stream,
            source,
            target,
            stop,
            ticks: Some(ticks),
        }
    }

    /// As when the user picks another resolution.
    fn resize(&self, size: (u32, u32)) {
        let more = SourceApi::get().unwrap();
        let offer = spa::format_offer(Some(size), 200_000);
        // SAFETY: the stream and its source, under the lock of their loop.
        unsafe {
            (more.pw_thread_loop_lock)(self.stream.main_loop);
            (*self.source).size.set(size);
            let update = self.stream.api.pw_stream_update_params;
            update(self.stream.stream, [offer.as_ptr()].as_mut_ptr(), 1);
            (more.pw_thread_loop_unlock)(self.stream.main_loop);
        }
    }
}

impl Drop for TestSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.ticks.take().unwrap().join().unwrap();
    }
}

fn daemon() -> OwnedFd {
    let socket = std::env::var("XDG_RUNTIME_DIR").unwrap() + "/pipewire-0";
    UnixStream::connect(socket).unwrap().into()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const SIZE: (u32, u32) = (120, 60);

/// What the pictures of the test source are in NV12, by their number.
fn expected() -> Vec<Vec<u8>> {
    let (width, height) = (SIZE.0 as usize, SIZE.1 as usize);
    let picture = |number| {
        let rows = (0..height).flat_map(|y| (0..width).map(move |x| pixel(x, y, number)));
        let bgrx: Vec<u8> = rows.flatten().collect();
        let mut nv12 = vec![0; nv12_len(SIZE.0, SIZE.1)];
        to_nv12(&bgrx, width * 4, SIZE, true, &mut nv12);
        nv12
    };
    (0..256).map(picture).collect()
}

/// As the host does it: a virtual monitor of this size, or any monitor.
fn open(target: Target, size: Option<(u32, u32)>) -> (Stream, SlotCapture) {
    let refresh = if size.is_some() { 60_000 } else { 500_000 };
    let slot = Arc::new(Slot::default());
    let stream = Stream::open(daemon(), target, size, refresh, slot.clone()).unwrap();
    (stream, SlotCapture { slot, seen: 0 })
}

/// The error that ends a capture, at the latest after 10 s.
fn end(capture: &mut SlotCapture) -> String {
    let start = Instant::now();
    loop {
        match capture.next_frame(Duration::from_millis(100)) {
            Err(e) => break e.to_string(),
            Ok(_) => assert!(start.elapsed() < Duration::from_secs(10), "no end"),
        }
    }
}

fn count(what: &str) -> usize {
    std::fs::read_dir(format!("/proc/self/{what}"))
        .unwrap()
        .count()
}

/// One after the other, because it kills the daemon at the end.
#[test]
#[ignore = "needs a private PipeWire: run scripts/linux-pipewire-test.sh"]
fn pictures_from_a_private_daemon() {
    if std::env::var("WSF_PIPEWIRE_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: run scripts/linux-pipewire-test.sh");
        return;
    }
    let expected = expected();
    let source = TestSource::start(SIZE);
    let by_serial = source.target;
    let by_node = Target {
        serial: None,
        ..by_serial
    };

    // The test source makes up to 200 pictures per second.
    for (target, size, refresh) in [(by_serial, Some(SIZE), 60_000), (by_node, None, 200_000)] {
        let start = Instant::now();
        let (stream, mut capture) = open(target, size);
        let format = stream.format().unwrap();
        assert_eq!((format.width, format.height), SIZE);
        assert_eq!(format.refresh_mhz, Some(refresh));
        println!("{target:?}: {format:?} after {:?}", start.elapsed());
        let (mut numbers, mut oldest) = (Vec::new(), Duration::ZERO);
        while numbers.len() < 100 {
            let next = capture.next_frame(Duration::from_secs(5)).unwrap();
            let Captured { frame, at } = next.expect("a picture within 5 s");
            oldest = oldest.max(at.elapsed());
            let number = expected.iter().position(|nv12| *nv12 == frame.0);
            numbers.push(number.expect("a picture of the test source"));
        }
        let steps = numbers.windows(2).map(|n| (n[1] + 256 - n[0]) % 256);
        let steps: Vec<usize> = steps.collect();
        assert!(
            steps.iter().all(|step| (1..100).contains(step)),
            "{steps:?}"
        );
        assert!(!numbers.iter().any(|n| n % 8 == 7), "a damaged picture");
        let missed = steps.iter().filter(|step| **step > 2).count();
        println!("100 pictures, {missed} gaps, oldest {oldest:?}");
        assert!(oldest < Duration::from_millis(500));

        // Whoever comes late gets the newest picture, not those in between.
        std::thread::sleep(Duration::from_millis(300));
        let late = capture.next_frame(Duration::ZERO).unwrap().unwrap();
        let number = expected.iter().position(|nv12| *nv12 == late.frame.0);
        let skipped = (number.unwrap() + 256 - numbers[99]) % 256;
        assert!(skipped > 10, "{skipped}");
        // Another capture of this stream gets a picture as well.
        let mut second = SlotCapture {
            slot: stream.slot.clone(),
            seen: 0,
        };
        assert!(second.next_frame(Duration::ZERO).unwrap().is_some());
    }

    let (stream, _) = open(by_serial, Some((64, 64)));
    println!("another size: {}", stream.format().unwrap_err());
    drop(stream);

    let before = (count("fd"), count("task"));
    for _ in 0..50 {
        let (stream, mut capture) = open(by_serial, Some(SIZE));
        stream.format().unwrap();
        let picture = capture.next_frame(Duration::from_secs(5)).unwrap();
        assert!(picture.is_some());
    }
    // The test source, in this process as well, frees its buffers a bit later.
    let mut after = (0, 0);
    wait_for("return to as many files and threads", || {
        after = (count("fd"), count("task"));
        after == before
    });
    println!("files and threads: {before:?}, after 50 streams {after:?}");

    let (_stream, mut capture) = open(by_serial, None);
    assert!(
        capture
            .next_frame(Duration::from_secs(5))
            .unwrap()
            .is_some()
    );
    source.resize((SIZE.0, 40));
    println!("a smaller screen: {}", end(&mut capture));
    source.resize(SIZE);

    let (_stream, mut capture) = open(by_serial, Some(SIZE));
    assert!(
        capture
            .next_frame(Duration::from_secs(5))
            .unwrap()
            .is_some()
    );
    drop(source);
    println!("without the source: {}", end(&mut capture));

    let source = TestSource::start(SIZE);
    let (_stream, mut capture) = open(source.target, Some(SIZE));
    assert!(
        capture
            .next_frame(Duration::from_secs(5))
            .unwrap()
            .is_some()
    );
    let daemon = std::env::var("WSF_PIPEWIRE_PID").unwrap();
    assert!(Command::new("kill").arg(daemon).status().unwrap().success());
    println!("without the daemon: {}", end(&mut capture));
}
