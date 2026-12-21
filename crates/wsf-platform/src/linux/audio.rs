//! Audio through PipeWire, the library opened at run time (D50): an output to
//! the default sink, a capture of the default source (the microphone), the
//! system sound and the virtual microphone, all 32-bit float at 48 kHz, which
//! PipeWire converts to and from the devices. The system sound is a capture
//! that `wsf` links to each application's playback stream itself, leaving out
//! its own and what they feed (D54, `graph.rs`); the virtual microphone is a
//! source node of this process (D55).
//!
//! Verification: the declarations are pinned against the C headers of
//! PipeWire 1.6.2; the tests of a private daemon play tones into a null sink
//! and read them back (`scripts/linux-pipewire-test.sh`).

use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{Mutex, MutexGuard, Once};

use wsf_core::audio::{
    AudioFormat, AudioHost, AudioSource, AudioStream, CaptureFn, FailedFn, OutputFn,
    VirtualMicrophone,
};
use wsf_core::{Error, Result};

use super::library::library;
use super::pipewire::{
    Context, Core, DIRECTION_INPUT, FLAG_AUTOCONNECT, FLAG_MAP_BUFFERS, Hook, ID_ANY, MainLoop,
    Properties, PwBuffer, PwStream, STATE_ERROR, STATE_UNCONNECTED, StreamEvents, ThreadLoop, text,
};
use crate::spa::{self, Chunk};
use crate::steady::{Delivery, Failure, Steady};
use graph::{Graph, Wanted};
use registry::{NodeEvents, NodeInfo, Proxy, Registry, RegistryEvents};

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
        fn pw_context_connect(*mut Context, *mut Properties, usize) -> *mut Core;
        fn pw_context_destroy(*mut Context);
        fn pw_core_disconnect(*mut Core) -> c_int;
        fn pw_stream_new(*mut Core, *const c_char, *mut Properties) -> *mut PwStream;
        fn pw_stream_add_listener(*mut PwStream, *mut Hook, *const StreamEvents, *mut c_void);
        fn pw_stream_connect(*mut PwStream, c_int, u32, u32, *mut *const u64, u32) -> c_int;
        fn pw_stream_dequeue_buffer(*mut PwStream) -> *mut PwBuffer;
        fn pw_stream_queue_buffer(*mut PwStream, *mut PwBuffer) -> c_int;
        fn pw_stream_destroy(*mut PwStream);
        fn pw_stream_get_node_id(*mut PwStream) -> u32;
        fn pw_proxy_destroy(*mut Proxy);
    }
}

mod graph;
mod registry;

const RATE: u32 = 48_000;
const DIRECTION_OUTPUT: c_int = 1;
/// `PW_STREAM_FLAG_RT_PROCESS`: the output fills on PipeWire's real-time
/// thread.
const FLAG_RT_PROCESS: u32 = 1 << 4;
/// Frames an output gives when PipeWire does not say how many: 10 ms.
const DEFAULT_FRAMES: usize = 480;
/// The most frames an output gives at once: PipeWire's largest quantum. The
/// samples of a stream are reserved for that many when it opens, so the
/// real-time thread never allocates; a larger request gets this many, and
/// PipeWire plays the chunk it was given. A capture, on the loop's thread,
/// may grow its buffer past it.
const MAX_FRAMES: usize = 8192;

const OUTPUT: &CStr = c"media.type = Audio, media.category = Playback, media.role = Music, \
    node.name = wsf-output, node.description = \"Workstation Fabric\", node.latency = 480/48000";
const MICROPHONE: &CStr = c"media.type = Audio, media.category = Capture, \
    media.role = Communication, node.name = wsf-microphone, node.latency = 480/48000";
/// Linked by `wsf` alone: the session manager links nothing to a stream
/// that does not ask to be connected.
const SYSTEM: &CStr = c"media.type = Audio, media.category = Capture, media.role = Music, \
    node.name = wsf-system, node.description = \"Workstation Fabric system sound\", \
    node.latency = 480/48000";
/// A source that other applications pick as a microphone (D55). Its session
/// priority is below every other source's and sink's (none, which counts as
/// 0, or more), so WirePlumber makes it the default source only when there
/// is nothing else. It runs once something records it: PipeWire's streams
/// ask for a driver by themselves (`node.want-driver`).
const VIRTUAL_MICROPHONE: &CStr = c"media.type = Audio, media.class = Audio/Source, \
    node.name = wsf-virtual-microphone, node.description = \"Workstation Fabric microphone\", \
    node.latency = 480/48000, priority.session = -1";
/// Why a microphone capture ends that records `wsf`'s own virtual microphone.
const LOOP: &str = "the default microphone is this device's virtual microphone";

fn pw_error(what: &str) -> Error {
    let why = std::io::Error::last_os_error();
    Error::Audio(format!("PipeWire: {what} failed ({why})"))
}

/// PipeWire, if its library loads.
pub fn audio_host() -> Result<Box<dyn AudioHost>> {
    Api::get()?;
    Ok(Box::new(Host))
}

struct Host;

impl AudioHost for Host {
    fn virtual_microphone(&self) -> VirtualMicrophone {
        VirtualMicrophone::Ready
    }

    fn open_virtual_microphone(&self, fill: OutputFn, failed: FailedFn) -> Result<AudioStream> {
        let format = AudioFormat {
            rate: RATE,
            channels: 1,
        };
        let (work, failure) = (Work::Output(fill), Failure::new(failed));
        let stream = Stream::open(VIRTUAL_MICROPHONE, format, work, failure, Role::Source)?;
        Ok(Box::new(stream))
    }

    fn sources(&self) -> Vec<AudioSource> {
        vec![AudioSource::System, AudioSource::Microphone]
    }

    fn capture(
        &self,
        source: AudioSource,
        chunk: CaptureFn,
        failed: FailedFn,
    ) -> Result<AudioStream> {
        Ok(Box::new(match source {
            AudioSource::System => capture(SYSTEM, 2, Role::System, chunk, failed)?,
            AudioSource::Microphone => capture(MICROPHONE, 1, Role::Microphone, chunk, failed)?,
        }))
    }

    fn output(&self, fill: OutputFn, failed: FailedFn) -> Result<AudioStream> {
        let format = AudioFormat {
            rate: RATE,
            channels: 2,
        };
        let (work, failure) = (Work::Output(fill), Failure::new(failed));
        let stream = Stream::open(OUTPUT, format, work, failure, Role::Plain)?;
        Ok(Box::new(stream))
    }
}

/// What a stream is to the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    /// Linked by the session manager.
    Plain,
    /// Linked by the session manager, and ended when it records this
    /// process's virtual microphone.
    Microphone,
    /// Linked by `wsf` to each application's playback stream.
    System,
    /// A source node that nothing links by itself.
    Source,
}

/// A capture with the properties `wishes` of `channels` at 48 kHz. Also what
/// the tests of a private daemon read a sink's monitor and the virtual
/// microphone with.
pub(super) fn capture(
    wishes: &CStr,
    channels: u16,
    role: Role,
    chunk: CaptureFn,
    failed: FailedFn,
) -> Result<Capture> {
    let format = AudioFormat {
        rate: RATE,
        channels,
    };
    let failure = Failure::new(failed);
    let (steady, delivery) = Steady::start(format, chunk, failure.clone())?;
    let stream = Stream::open(wishes, format, Work::Capture(delivery), failure, role)?;
    Ok(Capture {
        stream: Some(stream),
        _steady: steady,
    })
}

/// The stream goes before the thread that fills its gaps.
pub(super) struct Capture {
    stream: Option<Stream>,
    _steady: Steady,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stream.take();
    }
}

enum Work {
    /// Samples go out, and silence while PipeWire gives none.
    Capture(Delivery),
    Output(OutputFn),
}

struct Process {
    work: Work,
    samples: Vec<f32>,
}

/// The graph as the registry describes it, and the links made into it.
struct Watched {
    core: *mut Core,
    registry: *mut Registry,
    graph: Graph,
    links: BTreeMap<Wanted, *mut Proxy>,
    /// The nodes bound for their link groups (system sound only).
    nodes: BTreeMap<u32, Box<Bound>>,
}

/// A node bound for its properties. Boxed: PipeWire holds the hook. Its
/// proxy goes before it, or with the core.
struct Bound {
    client: *const Client,
    id: u32,
    proxy: *mut Proxy,
    hook: std::cell::UnsafeCell<Hook>,
}

/// What the callbacks work with: `state_changed` on the loop's thread,
/// `process` on the loop's or on PipeWire's real-time thread.
struct Client {
    api: &'static Api,
    stream: AtomicPtr<PwStream>,
    hook: std::cell::UnsafeCell<Hook>,
    format: AudioFormat,
    process: Mutex<Process>,
    failure: Failure,
    /// Set before the stream goes: its last states are no failure.
    closing: AtomicBool,
    role: Role,
    /// The registry's listener, PipeWire's like `hook`.
    registry_hook: std::cell::UnsafeCell<Hook>,
    /// Only on the loop's thread.
    watched: Mutex<Watched>,
}

// SAFETY: the hooks belong to PipeWire, which writes them only inside
// `pw_stream_add_listener` and the registry's `add_listener`, before any
// callback runs; everything else is atomic or behind a mutex, and the
// pointers in `watched` are used on the loop's thread only.
unsafe impl Sync for Client {}

impl Client {
    fn lock(&self) -> MutexGuard<'_, Process> {
        self.process.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn fail(&self, why: &str) {
        if !self.closing.load(Ordering::SeqCst) {
            self.failure.fail(Error::Audio(format!("PipeWire: {why}")));
        }
    }

    /// Runs a callback's work: a panic must not cross into C, where it would
    /// end the process. It fails the stream instead.
    fn guard(&self, work: impl FnOnce()) {
        if catch_unwind(AssertUnwindSafe(work)).is_err() {
            self.fail("a panic in a callback");
        }
    }

    fn watched(&self) -> MutexGuard<'_, Watched> {
        self.watched.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Acts on the graph as it is now: the system sound makes the links it
    /// wants and destroys the others, the microphone ends if it records this
    /// process's virtual microphone. On the loop's thread.
    fn update(&self) {
        let stream = self.stream.load(Ordering::SeqCst);
        if stream.is_null() || self.closing.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: the stream of this client, on its loop's thread.
        let node = unsafe { (self.api.pw_stream_get_node_id)(stream) };
        if node == ID_ANY {
            return;
        }
        let pid = std::process::id();
        let mut watched = self.watched();
        let watched = &mut *watched;
        match self.role {
            Role::System => {
                let wanted = watched.graph.wanted(pid, node);
                watched.links.retain(|link, proxy| {
                    let keep = wanted.contains(link);
                    if !keep {
                        // SAFETY: a proxy of this core, destroyed once.
                        unsafe { (self.api.pw_proxy_destroy)(*proxy) };
                    }
                    keep
                });
                for link in wanted {
                    if !watched.links.contains_key(&link) {
                        // SAFETY: the connected core, on its loop's thread.
                        let proxy = unsafe { registry::create_link(watched.core, &link) };
                        if !proxy.is_null() {
                            watched.links.insert(link, proxy);
                        }
                    }
                }
            }
            Role::Microphone if watched.graph.records_ours(pid, node) => self.fail(LOOP),
            _ => {}
        }
    }
}

static REGISTRY_EVENTS: RegistryEvents = RegistryEvents {
    version: 0,
    global: Some(global),
    global_remove: Some(global_remove),
};

unsafe extern "C" fn global(
    client: *mut c_void,
    id: u32,
    _permissions: u32,
    kind: *const c_char,
    _version: u32,
    props: *const registry::Dict,
) {
    // SAFETY: as in `state_changed`; the registry goes with the core, before
    // the client.
    let client = unsafe { &*client.cast::<Client>() };
    client.guard(|| {
        if kind.is_null() {
            return;
        }
        // SAFETY: the type and the properties are valid during this call.
        let kind = unsafe { CStr::from_ptr(kind) }.to_string_lossy();
        // SAFETY: as above.
        let property = |key: &str| unsafe { registry::lookup(props, key) };
        let mut watched = client.watched();
        watched.graph.add(id, &kind, property);
        if client.role == Role::System && kind == "PipeWire:Interface:Node" {
            // SAFETY: the registry of this core, on its loop's thread.
            let proxy = unsafe { registry::bind_node(watched.registry, id) };
            if !proxy.is_null() {
                let bound = Box::new(Bound {
                    client,
                    id,
                    proxy,
                    hook: std::cell::UnsafeCell::new(Hook([ptr::null_mut(); 6])),
                });
                let (hook, data) = (bound.hook.get(), (&raw const *bound).cast_mut().cast());
                // SAFETY: a node just bound; the box outlives its proxy.
                unsafe { registry::add_node_listener(proxy, hook, &NODE_EVENTS, data) };
                watched.nodes.insert(id, bound);
            }
        }
        drop(watched);
        client.update();
    });
}

unsafe extern "C" fn global_remove(client: *mut c_void, id: u32) {
    // SAFETY: as in `global`.
    let client = unsafe { &*client.cast::<Client>() };
    client.guard(|| {
        let mut watched = client.watched();
        watched.graph.remove(id);
        if let Some(bound) = watched.nodes.remove(&id) {
            // SAFETY: the node's proxy, destroyed once, before its hook goes.
            unsafe { (client.api.pw_proxy_destroy)(bound.proxy) };
        }
        drop(watched);
        client.update();
    });
}

static NODE_EVENTS: NodeEvents = NodeEvents {
    version: 0,
    info: Some(node_info),
    param: None,
};

unsafe extern "C" fn node_info(bound: *mut c_void, info: *const NodeInfo) {
    // SAFETY: the box of `global`, which outlives the node's proxy, and the
    // client, which outlives the core.
    let bound = unsafe { &*bound.cast::<Bound>() };
    // SAFETY: as above.
    let client = unsafe { &*bound.client };
    client.guard(|| {
        // SAFETY: null or the node's info, valid during this call.
        let Some(info) = (unsafe { info.as_ref() }) else {
            return;
        };
        if info.change_mask & registry::NODE_PROPS_CHANGED == 0 {
            return;
        }
        // SAFETY: the info's properties, valid during this call.
        let group = unsafe { registry::lookup(info.props, "node.link-group") };
        client.watched().graph.describe(bound.id, group);
        client.update();
    });
}

static EVENTS: StreamEvents = StreamEvents {
    version: 2,
    destroy: None,
    state_changed: Some(state_changed),
    control_info: None,
    io_changed: None,
    param_changed: None,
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
    client.guard(|| match state {
        // SAFETY: null or a string that is valid during this call.
        STATE_ERROR => client.fail(&unsafe { text(error) }),
        STATE_UNCONNECTED => client.fail("the connection is gone"),
        state => {
            tracing::debug!("PipeWire audio stream in state {state}");
            // The node's number is known from here on.
            client.update();
        }
    });
}

/// `SPA_CHUNK_FLAG_CORRUPTED` and `SPA_CHUNK_FLAG_EMPTY` of
/// `spa/buffer/buffer.h`.
const CORRUPTED: i32 = 1 << 0;
const EMPTY: i32 = 1 << 1;

/// Where the samples of a capture's chunk are in a mapping of `mapped`
/// bytes, for frames of `stride` bytes, and whether they are silence: a
/// chunk marked empty holds its length of it, whatever its bytes. The offset
/// counts modulo the mapping, as SPA says. `None`: corrupted, not all inside,
/// or not whole frames.
fn captured(chunk: &Chunk, mapped: u32, stride: usize) -> Option<(Range<usize>, bool)> {
    let start = chunk.offset.checked_rem(mapped)? as usize;
    let end = start.checked_add(chunk.size as usize)?;
    let whole = (chunk.size as usize).is_multiple_of(stride) && chunk.flags & CORRUPTED == 0;
    (whole && end <= mapped as usize).then_some((start..end, chunk.flags & EMPTY != 0))
}

/// How many frames an output gives into a buffer of `mapped` bytes.
fn frames_to_give(requested: u64, mapped: u32, stride: usize) -> usize {
    let room = mapped as usize / stride;
    match usize::try_from(requested) {
        Ok(0) | Err(_) => DEFAULT_FRAMES.min(room),
        Ok(requested) => requested.min(room).min(MAX_FRAMES),
    }
}

unsafe extern "C" fn process(client: *mut c_void) {
    // SAFETY: as in `state_changed`.
    let client = unsafe { &*client.cast::<Client>() };
    // SAFETY: called by PipeWire as `process` itself.
    client.guard(|| unsafe { move_samples(client) });
}

/// The work of `process`.
///
/// # Safety
/// Only from `process`, on the thread PipeWire calls it on.
unsafe fn move_samples(client: &Client) {
    let (api, stream) = (client.api, client.stream.load(Ordering::SeqCst));
    let channels = usize::from(client.format.channels);
    let stride = 4 * channels;
    let mut process = client.lock();
    let process = &mut *process;
    loop {
        // SAFETY: the stream whose callback this is.
        let buffer = unsafe { (api.pw_stream_dequeue_buffer)(stream) };
        if buffer.is_null() {
            return;
        }
        // SAFETY: PipeWire allocated the buffer, its data and its chunk in
        // this process, mapped for `maxsize` bytes, and lends them until the
        // buffer is queued again below. The chunk of a capture was written by
        // another process: it is copied once and checked.
        unsafe {
            let spa = &*(*buffer).buffer;
            let data = (spa.n_datas > 0).then(|| &*spa.datas);
            if let Some(data) = data.filter(|d| !d.data.is_null() && !d.chunk.is_null()) {
                let base = data.data.cast::<u8>();
                match &mut process.work {
                    Work::Output(fill) => {
                        let frames = frames_to_give((*buffer).requested, data.maxsize, stride);
                        process.samples.resize(frames * channels, 0.0);
                        fill(client.format, &mut process.samples);
                        let bytes = std::slice::from_raw_parts_mut(base, frames * stride);
                        for (out, sample) in bytes
                            .as_chunks_mut::<4>()
                            .0
                            .iter_mut()
                            .zip(&process.samples)
                        {
                            *out = sample.to_ne_bytes();
                        }
                        data.chunk.write(Chunk {
                            offset: 0,
                            size: (frames * stride) as u32,
                            stride: stride as i32,
                            flags: 0,
                        });
                    }
                    Work::Capture(delivery) => {
                        let chunk = data.chunk.read_volatile();
                        if let Some((range, empty)) = captured(&chunk, data.maxsize, stride) {
                            process.samples.clear();
                            match empty {
                                true => process.samples.resize(range.len() / 4, 0.0),
                                false => {
                                    let bytes = std::slice::from_raw_parts(
                                        base.add(range.start),
                                        range.len(),
                                    );
                                    let floats = bytes.as_chunks::<4>().0.iter();
                                    let floats = floats.map(|b| f32::from_ne_bytes(*b));
                                    process.samples.extend(floats);
                                }
                            }
                            delivery.deliver(&process.samples);
                        }
                    }
                }
            }
            (api.pw_stream_queue_buffer)(stream, buffer);
        }
    }
}

/// A running stream. It ends when this is dropped.
struct Stream {
    api: &'static Api,
    main_loop: *mut ThreadLoop,
    context: *mut Context,
    core: *mut Core,
    stream: *mut PwStream,
    client: *mut Client,
}

// SAFETY: PipeWire's objects belong to its loop, not to a thread. After `open`
// they are only used by callbacks of the loop, and by `drop`, which stops the
// loop first.
unsafe impl Send for Stream {}

impl Stream {
    fn open(
        wishes: &CStr,
        format: AudioFormat,
        work: Work,
        failure: Failure,
        role: Role,
    ) -> Result<Stream> {
        static INIT: Once = Once::new();
        let api = Api::get()?;
        // SAFETY: both arguments may be null.
        INIT.call_once(|| unsafe { (api.pw_init)(ptr::null_mut(), ptr::null_mut()) });
        let output = matches!(work, Work::Output(_));
        let client = Client {
            api,
            stream: AtomicPtr::new(ptr::null_mut()),
            hook: std::cell::UnsafeCell::new(Hook([ptr::null_mut(); 6])),
            format,
            process: Mutex::new(Process {
                work,
                samples: Vec::with_capacity(MAX_FRAMES * usize::from(format.channels)),
            }),
            failure,
            closing: AtomicBool::new(false),
            role,
            registry_hook: std::cell::UnsafeCell::new(Hook([ptr::null_mut(); 6])),
            watched: Mutex::new(Watched {
                core: ptr::null_mut(),
                registry: ptr::null_mut(),
                graph: Graph::default(),
                links: BTreeMap::new(),
                nodes: BTreeMap::new(),
            }),
        };
        let mut stream = Stream {
            api,
            main_loop: ptr::null_mut(),
            context: ptr::null_mut(),
            core: ptr::null_mut(),
            stream: ptr::null_mut(),
            client: Box::into_raw(Box::new(client)),
        };
        let offer = spa::audio_offer(format.rate, u32::from(format.channels));
        let (direction, flags) = match output {
            true => (DIRECTION_OUTPUT, FLAG_RT_PROCESS),
            false => (DIRECTION_INPUT, 0),
        };
        // SAFETY: every object comes from the call before, is checked, and is
        // destroyed by `drop`, in reverse. The loop does not run yet, so
        // nothing else uses them. PipeWire takes over the properties, and
        // copies the strings and the offer. The events are statics, and the
        // client with the hooks lives until `drop`, after the registry.
        unsafe {
            stream.main_loop = (api.pw_thread_loop_new)(c"wsf-audio".as_ptr(), ptr::null());
            if stream.main_loop.is_null() {
                return Err(pw_error("creating a loop"));
            }
            let main_loop = (api.pw_thread_loop_get_loop)(stream.main_loop);
            stream.context = (api.pw_context_new)(main_loop, ptr::null_mut(), 0);
            if stream.context.is_null() {
                return Err(pw_error("creating a context"));
            }
            stream.core = (api.pw_context_connect)(stream.context, ptr::null_mut(), 0);
            if stream.core.is_null() {
                return Err(pw_error("connecting"));
            }
            let wishes = (api.pw_properties_new_string)(wishes.as_ptr());
            stream.stream =
                (api.pw_stream_new)(stream.core, c"workstation-fabric".as_ptr(), wishes);
            if stream.stream.is_null() {
                return Err(pw_error("creating a stream"));
            }
            let client = &*stream.client;
            client.stream.store(stream.stream, Ordering::SeqCst);
            let data = stream.client.cast();
            (api.pw_stream_add_listener)(stream.stream, client.hook.get(), &EVENTS, data);
            if matches!(role, Role::Microphone | Role::System) {
                let registry = registry::get_registry(stream.core);
                if registry.is_null() {
                    return Err(pw_error("getting the registry"));
                }
                let mut watched = client.watched();
                (watched.core, watched.registry) = (stream.core, registry);
                drop(watched);
                let hook = client.registry_hook.get();
                if registry::add_listener(registry, hook, &REGISTRY_EVENTS, data) < 0 {
                    return Err(pw_error("listening to the registry"));
                }
            }
            let connect = match role {
                Role::Plain | Role::Microphone => FLAG_AUTOCONNECT,
                Role::System | Role::Source => 0,
            };
            let flags = connect | FLAG_MAP_BUFFERS | flags;
            let mut offers = [offer.as_ptr()];
            let offers = offers.as_mut_ptr();
            if (api.pw_stream_connect)(stream.stream, direction, ID_ANY, flags, offers, 1) < 0 {
                return Err(pw_error("connecting a stream"));
            }
            if (api.pw_thread_loop_start)(stream.main_loop) < 0 {
                return Err(pw_error("starting the loop"));
            }
        }
        Ok(stream)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let api = self.api;
        // SAFETY: each object is null or ours, and is used for the last time.
        // Once the loop has stopped and the stream is gone, no callback runs,
        // and what they use goes last. Disconnecting destroys the registry and
        // the links' proxies, and the links go with the connection.
        unsafe {
            (*self.client).closing.store(true, Ordering::SeqCst);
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

#[cfg(test)]
mod tests;
