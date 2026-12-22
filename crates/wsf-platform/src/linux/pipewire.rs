//! Receives the pictures of a screen from PipeWire. They arrive on the thread
//! of PipeWire's loop, which turns them into NV12; only the newest one is
//! kept.

use std::cell::{Cell, RefCell, UnsafeCell};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::ptr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use wsf_core::video::{Capture, Captured};
use wsf_core::{Error, Result};

use super::library::library;
use super::now_micros;
use crate::convert::{nv12_len, to_nv12};
use crate::spa::{self, Chunk, Format};

/// For the source to settle on a format. It may create a monitor first.
const FORMAT: Duration = Duration::from_secs(10);
/// A time stamp further from now than this is not one of this clock.
const CLOSE: u64 = 1_000_000;

pub(super) enum ThreadLoop {}
pub(super) enum MainLoop {}
pub(super) enum Context {}
pub(super) enum Core {}
pub(super) enum PwStream {}
pub(super) enum Properties {}

// Declarations from pipewire/{thread-loop,context,core,stream}.h and
// spa/{buffer/buffer.h,buffer/meta.h,utils/hook.h}.

library! {
    Api = c"libpipewire-0.3.so.0" {
        fn pw_init(*mut c_int, *mut *mut *mut c_char);
        fn pw_properties_new_string(*const c_char) -> *mut Properties;
        fn pw_thread_loop_new(*const c_char, *const c_void) -> *mut ThreadLoop;
        fn pw_thread_loop_get_loop(*mut ThreadLoop) -> *mut MainLoop;
        fn pw_thread_loop_start(*mut ThreadLoop) -> c_int;
        fn pw_thread_loop_stop(*mut ThreadLoop);
        fn pw_thread_loop_destroy(*mut ThreadLoop);
        fn pw_context_new(*mut MainLoop, *mut Properties, usize) -> *mut Context;
        fn pw_context_connect_fd(*mut Context, c_int, *mut Properties, usize) -> *mut Core;
        fn pw_context_destroy(*mut Context);
        fn pw_core_disconnect(*mut Core) -> c_int;
        fn pw_stream_new(*mut Core, *const c_char, *mut Properties) -> *mut PwStream;
        fn pw_stream_add_listener(*mut PwStream, *mut Hook, *const StreamEvents, *mut c_void);
        fn pw_stream_connect(*mut PwStream, c_int, u32, u32, *mut *const u64, u32) -> c_int;
        fn pw_stream_update_params(*mut PwStream, *mut *const u64, u32) -> c_int;
        fn pw_stream_dequeue_buffer(*mut PwStream) -> *mut PwBuffer;
        fn pw_stream_queue_buffer(*mut PwStream, *mut PwBuffer) -> c_int;
        fn pw_stream_destroy(*mut PwStream);
    }
}

pub(super) const DIRECTION_INPUT: c_int = 0;
pub(super) const ID_ANY: u32 = u32::MAX;
pub(super) const FLAG_AUTOCONNECT: u32 = 1 << 0;
pub(super) const FLAG_MAP_BUFFERS: u32 = 1 << 2;
pub(super) const STATE_ERROR: c_int = -1;
pub(super) const STATE_UNCONNECTED: c_int = 0;

/// `struct spa_hook`: PipeWire's own.
#[repr(C)]
pub(super) struct Hook(pub(super) [*mut c_void; 6]);

pub(super) type Unused = Option<unsafe extern "C" fn()>;

/// `struct pw_stream_events`, version 2.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct StreamEvents {
    pub(super) version: u32,
    pub(super) destroy: Unused,
    pub(super) state_changed:
        Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    pub(super) control_info: Unused,
    pub(super) io_changed: Unused,
    pub(super) param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const u32)>,
    pub(super) add_buffer: Unused,
    pub(super) remove_buffer: Unused,
    pub(super) process: Option<unsafe extern "C" fn(*mut c_void)>,
    pub(super) drained: Unused,
    pub(super) command: Unused,
    pub(super) trigger_done: Unused,
}

/// The start of `struct pw_buffer`, which PipeWire allocates. `requested`,
/// the frames an output should give, came in PipeWire 0.3.49.
#[repr(C)]
pub(super) struct PwBuffer {
    pub(super) buffer: *mut SpaBuffer,
    pub(super) user_data: *mut c_void,
    pub(super) size: u64,
    pub(super) requested: u64,
}

#[repr(C)]
pub(super) struct SpaBuffer {
    pub(super) n_metas: u32,
    pub(super) n_datas: u32,
    pub(super) metas: *mut SpaMeta,
    pub(super) datas: *mut SpaData,
}

#[repr(C)]
pub(super) struct SpaMeta {
    kind: u32,
    size: u32,
    data: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct MetaHeader {
    flags: u32,
    offset: u32,
    pts: i64,
    dts_offset: i64,
    seq: u64,
}

/// `SPA_META_HEADER_FLAG_CORRUPTED`
const HEADER_CORRUPTED: u32 = 1 << 1;

#[repr(C)]
pub(super) struct SpaData {
    pub(super) kind: u32,
    pub(super) flags: u32,
    pub(super) fd: i64,
    pub(super) mapoffset: u32,
    pub(super) maxsize: u32,
    pub(super) data: *mut c_void,
    pub(super) chunk: *mut Chunk,
}

fn failed(what: &str) -> Error {
    let why = std::io::Error::last_os_error();
    Error::Video(format!("PipeWire: {what} failed ({why})"))
}

/// A picture in NV12 without padding.
pub struct Picture(pub Vec<u8>);

/// Pictures of one size: those somebody holds, such as the encoder, and others
/// to write to.
#[derive(Default)]
pub struct Pictures(Vec<Arc<Picture>>);

impl Pictures {
    /// Lets `write` fill one that nobody holds.
    pub fn fill(
        &mut self,
        (width, height): (u32, u32),
        write: impl FnOnce(&mut [u8]),
    ) -> Arc<Picture> {
        let free = self.0.iter_mut().position(|p| Arc::get_mut(p).is_some());
        let index = free.unwrap_or_else(|| {
            let empty = vec![0; nv12_len(width, height)];
            self.0.push(Arc::new(Picture(empty)));
            self.0.len() - 1
        });
        if let Some(Picture(nv12)) = Arc::get_mut(&mut self.0[index]) {
            nv12.resize(nv12_len(width, height), 0);
            write(nv12);
        }
        self.0[index].clone()
    }
}

#[derive(Default)]
struct State {
    format: Option<Format>,
    /// With its number, from 1 on.
    newest: Option<(u64, Captured<Arc<Picture>>)>,
    /// Why no more pictures come.
    ended: Option<String>,
}

/// Where a stream leaves its newest picture.
#[derive(Default)]
pub struct Slot {
    state: Mutex<State>,
    changed: Condvar,
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The first reason counts.
    pub fn end(&self, why: &str) {
        self.lock().ended.get_or_insert_with(|| why.to_owned());
        self.changed.notify_all();
    }

    /// An error once no more pictures come.
    pub fn check(&self) -> Result<()> {
        match &self.lock().ended {
            Some(why) => Err(ended(why)),
            None => Ok(()),
        }
    }
}

fn ended(why: &str) -> Error {
    Error::Video(format!("the capture ended: {why}"))
}

/// What the callbacks work with, on the thread of the loop.
struct Client {
    api: &'static Api,
    stream: Cell<*mut PwStream>,
    hook: UnsafeCell<Hook>,
    format: Cell<Option<Format>>,
    pictures: RefCell<Pictures>,
    slot: Arc<Slot>,
}

static EVENTS: StreamEvents = StreamEvents {
    version: 2,
    destroy: None,
    state_changed: Some(state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(param_changed),
    add_buffer: None,
    remove_buffer: None,
    process: Some(process),
    drained: None,
    command: None,
    trigger_done: None,
};

unsafe extern "C" fn state_changed(
    client: *mut c_void,
    _old: c_int,
    state: c_int,
    error: *const c_char,
) {
    // SAFETY: PipeWire calls this with the client of `Stream::open`, which
    // outlives the stream.
    let client = unsafe { &*client.cast::<Client>() };
    match state {
        // SAFETY: null or a string that is valid during this call.
        STATE_ERROR => client.slot.end(&unsafe { text(error) }),
        STATE_UNCONNECTED => client.slot.end("the connection to PipeWire is gone"),
        state => tracing::debug!("PipeWire stream in state {state}"),
    }
}

/// # Safety
/// `text` must be null or a C string.
pub(super) unsafe fn text(text: *const c_char) -> String {
    match text.is_null() {
        true => "unknown error".into(),
        // SAFETY: the caller says so.
        false => unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned(),
    }
}

unsafe extern "C" fn param_changed(client: *mut c_void, id: u32, param: *const u32) {
    // SAFETY: as in `state_changed`.
    let client = unsafe { &*client.cast::<Client>() };
    if id != spa::PARAM_FORMAT {
        return;
    }
    if param.is_null() {
        client.format.set(None);
        return;
    }
    // SAFETY: a POD, valid during this call: its size, its type and that many
    // bytes.
    let pod = unsafe { std::slice::from_raw_parts(param.cast::<u8>(), 8 + *param as usize) };
    let Some(format) = spa::parse_format(pod) else {
        return client.slot.end("a format that was not asked for");
    };
    let size = (format.width, format.height);
    if size.0 % 2 == 1 || size.1 % 2 == 1 {
        let odd = format!("{}x{} is an odd size", size.0, size.1);
        return client.slot.end(&odd);
    }
    let mut state = client.slot.lock();
    if state
        .format
        .is_some_and(|before| (before.width, before.height) != size)
    {
        drop(state);
        return client.slot.end("the screen has another size now");
    }
    state.format = Some(format);
    drop(state);
    client.slot.changed.notify_all();
    client.format.set(Some(format));
    let (buffers, meta) = (spa::buffers(&format), spa::header_meta());
    let mut params = [buffers.as_ptr(), meta.as_ptr()];
    // SAFETY: the stream whose callback this is, and two valid PODs, which it
    // copies.
    let status = unsafe {
        (client.api.pw_stream_update_params)(client.stream.get(), params.as_mut_ptr(), 2)
    };
    if status < 0 {
        client.slot.end("PipeWire takes no description of buffers");
    }
}

unsafe extern "C" fn process(client: *mut c_void) {
    let arrived = Instant::now();
    // SAFETY: as in `state_changed`.
    let client = unsafe { &*client.cast::<Client>() };
    let (api, stream) = (client.api, client.stream.get());
    let Some(format) = client.format.get() else {
        return;
    };
    let give_back = |buffer| {
        // SAFETY: a buffer that this stream handed out and that goes back
        // once.
        unsafe { (api.pw_stream_queue_buffer)(stream, buffer) };
    };
    let mut newest = None;
    loop {
        // SAFETY: the stream whose callback this is.
        let buffer = unsafe { (api.pw_stream_dequeue_buffer)(stream) };
        if buffer.is_null() {
            break;
        }
        // SAFETY: the buffer is ours until it goes back, below.
        match unsafe { picture(buffer, &format) } {
            Some(picture) => {
                if let Some((older, _)) = newest.replace((buffer, picture)) {
                    give_back(older);
                }
            }
            None => give_back(buffer),
        }
    }
    if let Some((buffer, (pixels, stride, age))) = newest {
        client.keep(&format, pixels, stride, arrived.checked_sub(age));
        give_back(buffer);
    }
}

/// The pixels in a buffer, their stride and their age. `None`: there is no
/// whole picture, as when only the cursor moved.
///
/// # Safety
/// `buffer` must have come from a stream that maps its buffers, and must not go
/// back while the result is in use.
unsafe fn picture<'a>(
    buffer: *mut PwBuffer,
    format: &Format,
) -> Option<(&'a [u8], usize, Duration)> {
    // SAFETY: PipeWire allocated these structs and arrays in this process. The
    // header and the chunk are shared with the process that writes them, so
    // each is copied once and then checked. `Chunk::picture` finds a range in
    // the mapping. The other process should not write to it now; if it does,
    // the picture is torn: its bytes decide nothing but colors.
    unsafe {
        let buffer = &*(*buffer).buffer;
        let data = match buffer.n_datas {
            0 => return None,
            _ => &*buffer.datas,
        };
        let in_memory = data.kind == spa::DATA_MEM_FD || data.kind == spa::DATA_MEM_PTR;
        if !in_memory || data.data.is_null() || data.chunk.is_null() {
            return None;
        }
        let (range, stride) = data.chunk.read_volatile().picture(format, data.maxsize)?;
        let metas = match buffer.n_metas {
            0 => &[],
            count => std::slice::from_raw_parts(buffer.metas, count as usize),
        };
        let header = metas
            .iter()
            .find(|meta| meta.kind == spa::META_HEADER && meta.size >= spa::HEADER_SIZE)
            .map(|meta| meta.data.cast::<MetaHeader>().read_volatile());
        if header.is_some_and(|header| header.flags & HEADER_CORRUPTED != 0) {
            return None;
        }
        let start = data.data.cast::<u8>().add(range.start);
        let pixels = std::slice::from_raw_parts(start, range.len());
        Some((pixels, stride, age(header.map(|header| header.pts))))
    }
}

/// How old a picture with this time stamp is, in nanoseconds of the monotonic
/// clock. One without a usable time is new.
fn age(pts: Option<i64>) -> Duration {
    let age = pts
        .and_then(|pts| u64::try_from(pts).ok())
        .and_then(|pts| now_micros().checked_sub(pts / 1000))
        .filter(|age| *age <= CLOSE);
    Duration::from_micros(age.unwrap_or(0))
}

impl Client {
    fn new(api: &'static Api, slot: Arc<Slot>) -> Client {
        Client {
            api,
            stream: Cell::new(ptr::null_mut()),
            hook: UnsafeCell::new(Hook([ptr::null_mut(); 6])),
            format: Cell::new(None),
            pictures: RefCell::default(),
            slot,
        }
    }

    /// Converts a picture and puts it in the slot.
    fn keep(&self, format: &Format, pixels: &[u8], stride: usize, at: Option<Instant>) {
        let size = (format.width, format.height);
        let write = |nv12: &mut [u8]| to_nv12(pixels, stride, size, format.blue_first, nv12);
        let captured = Captured {
            frame: self.pictures.borrow_mut().fill(size, write),
            at: at.unwrap_or_else(Instant::now),
        };
        let mut state = self.slot.lock();
        let number = state.newest.as_ref().map_or(0, |(number, _)| *number);
        state.newest = Some((number + 1, captured));
        drop(state);
        self.slot.changed.notify_all();
    }
}

/// What a portal lets us see.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    pub node: u32,
    /// Names the node for longer than its number; newer portals give it.
    pub serial: Option<u64>,
}

/// A running stream. It ends when this is dropped.
pub struct Stream {
    api: &'static Api,
    main_loop: *mut ThreadLoop,
    context: *mut Context,
    core: *mut Core,
    stream: *mut PwStream,
    client: *mut Client,
    pub slot: Arc<Slot>,
}

// SAFETY: PipeWire's objects belong to its loop, not to a thread. After `open`
// they are only used by callbacks of the loop, and by `drop`, which stops the
// loop first.
unsafe impl Send for Stream {}

/// The library can be opened.
pub fn available() -> Result<()> {
    Api::get().map(|_| ())
}

impl Stream {
    /// Connects to `target` through the socket of a portal and leaves the
    /// pictures in `slot`. `size`: only this size will do, and a virtual
    /// monitor gets it.
    pub fn open(
        socket: OwnedFd,
        target: Target,
        size: Option<(u32, u32)>,
        refresh_mhz: u32,
        slot: Arc<Slot>,
    ) -> Result<Stream> {
        static INIT: Once = Once::new();
        let api = Api::get()?;
        // SAFETY: both arguments may be null.
        INIT.call_once(|| unsafe { (api.pw_init)(ptr::null_mut(), ptr::null_mut()) });
        let mut stream = Stream {
            api,
            main_loop: ptr::null_mut(),
            context: ptr::null_mut(),
            core: ptr::null_mut(),
            stream: ptr::null_mut(),
            client: Box::into_raw(Box::new(Client::new(api, slot.clone()))),
            slot,
        };
        // Without these two a session manager may show another source, such as
        // a camera, when the screen is gone.
        let mut wishes = "media.type = Video, media.category = Capture, media.role = Screen, \
             node.dont-reconnect = true, node.dont-fallback = true"
            .to_owned();
        let node = match target.serial {
            Some(serial) => {
                wishes += &format!(", target.object = \"{serial}\"");
                ID_ANY
            }
            None => target.node,
        };
        let wishes = CString::new(wishes).map_err(|e| Error::Video(e.to_string()))?;
        let offer = spa::format_offer(size, refresh_mhz);
        // SAFETY: every object comes from the call before, is checked, and is
        // destroyed by `drop`, in reverse. The loop does not run yet, so
        // nothing else uses them. PipeWire takes over the socket and the
        // properties, and copies the strings and the offer. The events are a
        // static, and the client with the hook lives until `drop`.
        unsafe {
            let name = c"wsf-pipewire".as_ptr();
            stream.main_loop = (api.pw_thread_loop_new)(name, ptr::null());
            if stream.main_loop.is_null() {
                return Err(failed("creating a loop"));
            }
            let main_loop = (api.pw_thread_loop_get_loop)(stream.main_loop);
            stream.context = (api.pw_context_new)(main_loop, ptr::null_mut(), 0);
            if stream.context.is_null() {
                return Err(failed("creating a context"));
            }
            let socket = socket.into_raw_fd();
            stream.core = (api.pw_context_connect_fd)(stream.context, socket, ptr::null_mut(), 0);
            if stream.core.is_null() {
                return Err(failed("connecting"));
            }
            let name = c"workstation-fabric".as_ptr();
            let wishes = (api.pw_properties_new_string)(wishes.as_ptr());
            stream.stream = (api.pw_stream_new)(stream.core, name, wishes);
            if stream.stream.is_null() {
                return Err(failed("creating a stream"));
            }
            let client = &*stream.client;
            client.stream.set(stream.stream);
            let data = stream.client.cast();
            (api.pw_stream_add_listener)(stream.stream, client.hook.get(), &EVENTS, data);
            let flags = FLAG_AUTOCONNECT | FLAG_MAP_BUFFERS;
            let mut offers = [offer.as_ptr()];
            let offers = offers.as_mut_ptr();
            if (api.pw_stream_connect)(stream.stream, DIRECTION_INPUT, node, flags, offers, 1) < 0 {
                return Err(failed("connecting a stream"));
            }
            if (api.pw_thread_loop_start)(stream.main_loop) < 0 {
                return Err(failed("starting the loop"));
            }
        }
        Ok(stream)
    }

    /// Waits until the size of the pictures is known.
    pub fn format(&self) -> Result<Format> {
        let unknown = |state: &mut State| state.format.is_none() && state.ended.is_none();
        let (state, _) = self
            .slot
            .changed
            .wait_timeout_while(self.slot.lock(), FORMAT, unknown)
            .unwrap_or_else(|e| e.into_inner());
        match (&state.ended, state.format) {
            (Some(why), _) => Err(ended(why)),
            (None, Some(format)) => Ok(format),
            (None, None) => Err(Error::Video("no pictures come from PipeWire".into())),
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let api = self.api;
        // SAFETY: each object is null or ours, and is used for the last time.
        // Once the loop has stopped, callbacks run only inside these calls, and
        // what they use goes last.
        unsafe {
            if !self.main_loop.is_null() {
                (api.pw_thread_loop_stop)(self.main_loop);
            }
            if !self.stream.is_null() {
                (api.pw_stream_destroy)(self.stream);
            }
            if !self.core.is_null() {
                (api.pw_core_disconnect)(self.core);
            }
            if !self.context.is_null() {
                (api.pw_context_destroy)(self.context);
            }
            if !self.main_loop.is_null() {
                (api.pw_thread_loop_destroy)(self.main_loop);
            }
            drop(Box::from_raw(self.client));
        }
    }
}

/// Takes the pictures out of a slot. One that came before is the first.
pub struct SlotCapture {
    pub slot: Arc<Slot>,
    /// The number of the last one, 0 before the first.
    pub seen: u64,
}

impl Capture for SlotCapture {
    type Frame = Arc<Picture>;

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<Arc<Picture>>>> {
        let seen = self.seen;
        let number = |state: &State| state.newest.as_ref().map_or(0, |(number, _)| *number);
        let nothing = |state: &mut State| number(state) == seen && state.ended.is_none();
        let (state, _) = self
            .slot
            .changed
            .wait_timeout_while(self.slot.lock(), timeout, nothing)
            .unwrap_or_else(|e| e.into_inner());
        if let Some(why) = &state.ended {
            return Err(ended(why));
        }
        let Some((number, newest)) = state.newest.as_ref().filter(|(n, _)| *n != seen) else {
            return Ok(None);
        };
        self.seen = *number;
        Ok(Some(Captured {
            frame: newest.frame.clone(),
            // The first may have waited for this capture since long ago.
            at: if seen == 0 { Instant::now() } else { newest.at },
        }))
    }
}

#[cfg(test)]
mod tests;
