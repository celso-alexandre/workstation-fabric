//! Extra monitors on sway (1.12 or later) and Hyprland, whose ScreenCast portals make none.
//! The compositor is asked over its own socket for an output without a
//! screen, and its pictures come through wlr-screencopy, which asks nobody.
//! Only the outputs made here are captured so: for the user's own screens the
//! desktop's portal is asked, as elsewhere.

use std::fs::File;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use serde_json::Value;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, Flags, ZwlrScreencopyFrameV1 as Frame,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1 as Manager;
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{Capture, Captured, DisplayMode, VirtualDisplay};
use wsf_core::{Error, Result};

use super::desktop::{Placer, hyprland_request, placer, sway_request};
use super::mapping::Mapping;
use super::pipewire::{Picture, Pictures};
use super::wayland::OutputState;
use crate::convert::to_nv12;
use crate::linux_place::{
    GET_OUTPUTS, GET_VERSION, RUN_COMMAND, Rect, dispatch_order, hyprland_monitor,
    hyprland_monitors, hyprland_ok, hyprland_version, sway_headless, sway_output, sway_outputs,
    sway_removes_outputs, sway_success, valid_output,
};

/// The outputs made and not removed yet, for the next start after a crash:
/// the socket of the compositor and the name in each line.
const LEFT_FILE: &str = "extra-outputs";
/// For a new output to appear, and for one to give pictures again.
const APPEARS: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);

fn failed(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Video(format!("an extra output: {what}: {e}"))
}

/// Makes outputs on the compositor of this session.
#[derive(Clone)]
pub struct Maker {
    placer: Placer,
    left: PathBuf,
}

impl Maker {
    /// None where the compositor cannot do it. Removes the outputs that a
    /// `wsf` that crashed left behind.
    pub fn find(home: &Path) -> Option<Maker> {
        let placer = placer().filter(|p| matches!(p, Placer::Sway(_) | Placer::Hyprland(_)))?;
        let (_, globals, _) = connect().ok()?;
        let copies = |g: &wayland_client::globals::Global| {
            g.interface == Manager::interface().name && g.version >= 3
        };
        if !globals.contents().with_list(|l| l.iter().any(copies)) {
            return None;
        }
        if let Placer::Sway(socket) = &placer {
            let version = sway_request(socket, GET_VERSION, "").ok()?;
            if !sway_removes_outputs(&version) {
                tracing::info!("no extra monitors: sway before 1.12 can crash when one is removed");
                return None;
            }
        }
        let left = home.join(LEFT_FILE);
        let maker = Maker { placer, left };
        maker.clean();
        Some(maker)
    }

    /// Removes every output that is noted: those of an earlier run, and at the
    /// end of this one those that nobody else would remove in time.
    pub fn clean(&self) {
        for name in self.left_behind() {
            tracing::info!("removing the extra output {name}");
            self.remove(&name);
        }
        let _ = std::fs::remove_file(&self.left);
    }

    fn socket(&self) -> &Path {
        match &self.placer {
            Placer::Sway(socket) | Placer::Hyprland(socket) => socket,
            Placer::Kwin | Placer::X11 => Path::new(""),
        }
    }

    /// Those of this compositor; one that ended took its outputs with it.
    fn left_behind(&self) -> Vec<String> {
        let text = std::fs::read_to_string(&self.left).unwrap_or_default();
        let socket = self.socket().to_string_lossy();
        let ours = |line: &str| Some(line.strip_prefix(&*socket)?.strip_prefix('\t')?.to_owned());
        let names = text.lines().filter_map(ours);
        names.filter(|name| valid_output(name)).collect()
    }

    fn keep(&self, change: impl FnOnce(&mut Vec<String>)) {
        let mut names = self.left_behind();
        change(&mut names);
        let socket = self.socket().display();
        let lines = names.iter().map(|name| format!("{socket}\t{name}\n"));
        if let Err(e) = std::fs::write(&self.left, lines.collect::<String>()) {
            tracing::warn!("cannot note the extra outputs: {e}");
        }
    }

    /// The outputs with their places in the layout.
    fn outputs(&self) -> Result<Vec<(String, Rect)>> {
        Ok(match &self.placer {
            Placer::Sway(socket) => sway_outputs(&sway_request(socket, GET_OUTPUTS, "")?),
            _ => hyprland_monitors(&self.hyprland("j/monitors")?),
        })
    }

    fn hyprland(&self, request: &str) -> Result<Value> {
        let reply = hyprland_request(self.socket(), request)?;
        serde_json::from_str(&reply).map_err(|e| failed("Hyprland's reply", e))
    }

    fn sway(&self, command: &str) -> Result<()> {
        let reply = sway_request(self.socket(), RUN_COMMAND, command)?;
        sway_success(&reply).map_err(|e| failed("sway", e))
    }

    fn remove(&self, name: &str) {
        let removed = match &self.placer {
            Placer::Sway(_) => self.sway(&format!("output {name} unplug")),
            _ => hyprland_request(self.socket(), &format!("output remove {name}")).map(drop),
        };
        if let Err(e) = removed {
            tracing::warn!("the output {name} stays: {e}");
        }
    }

    /// Makes an output of this mode, right of the others. `key` names it where
    /// the compositor takes names, so that its settings can be kept there.
    pub fn make(&self, key: u64, mode: &DisplayMode) -> Result<ExtraOutput> {
        let name = match &self.placer {
            Placer::Sway(socket) => {
                let all = || sway_request(socket, GET_OUTPUTS, "").map(|o| sway_headless(&o));
                let before = all()?;
                self.sway("create_output")?;
                let new = all()?.into_iter().find(|name| !before.contains(name));
                new.ok_or_else(|| failed("sway", "it made none"))?
            }
            _ => {
                let name = format!("wsf-{key:016x}");
                let made = format!("output create headless {name}");
                let reply = hyprland_request(self.socket(), &made)?;
                if !hyprland_ok(&reply) {
                    let reply: String = reply.chars().take(200).collect();
                    return Err(failed("Hyprland", reply.trim()));
                }
                name
            }
        };
        // From here on it goes away with this value.
        self.keep(|names| names.push(name.clone()));
        let output = ExtraOutput {
            maker: self.clone(),
            name,
        };
        let name = &output.name;
        match &self.placer {
            Placer::Sway(_) => self.sway(&sway_output(name, mode))?,
            _ => {
                let version = self.hyprland("j/version").ok();
                let version = version.and_then(|v| hyprland_version(&v));
                let set = dispatch_order(version).iter().any(|&form| {
                    let reply =
                        hyprland_request(self.socket(), &hyprland_monitor(form, name, mode));
                    reply.is_ok_and(|reply| hyprland_ok(&reply))
                });
                if !set {
                    return Err(failed("Hyprland", "it refused the mode"));
                }
            }
        }
        let logical =
            |pixels: u32| (u64::from(pixels) * 1000 / u64::from(mode.scale_milli.max(1))) as u32;
        let (width, height) = (logical(mode.width), logical(mode.height));
        let near = |a: u32, b: u32| a.abs_diff(b) <= 1;
        let deadline = Instant::now() + APPEARS;
        while !output
            .screen()
            .is_ok_and(|s| near(s.width, width) && near(s.height, height))
        {
            if Instant::now() >= deadline {
                return Err(failed("the compositor", "it did not appear"));
            }
            std::thread::sleep(POLL);
        }
        Ok(output)
    }
}

fn screen((x, y, width, height): Rect) -> ScreenInfo {
    ScreenInfo {
        x,
        y,
        width,
        height,
        scale_milli: 1000,
        primary: false,
    }
}

/// An output that the compositor made for us, until this is dropped.
pub struct ExtraOutput {
    maker: Maker,
    pub name: String,
}

impl VirtualDisplay for ExtraOutput {
    /// Where it is now: the user may have moved it.
    fn screen(&self) -> Result<ScreenInfo> {
        let outputs = self.maker.outputs()?;
        let found = outputs.into_iter().find(|(name, _)| *name == self.name);
        let (_, at) = found.ok_or_else(|| failed(&self.name, "it was removed"))?;
        Ok(screen(at))
    }
}

impl Drop for ExtraOutput {
    fn drop(&mut self) {
        if self.maker.left_behind().contains(&self.name) {
            self.maker.remove(&self.name);
            self.maker
                .keep(|names| names.retain(|name| *name != self.name));
        }
    }
}

/// How the compositor writes a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    format: Format,
    width: u32,
    height: u32,
    stride: u32,
}

impl Layout {
    /// Whether blue is the first of the four bytes, else red.
    fn blue_first(&self) -> Option<bool> {
        match self.format {
            Format::Xrgb8888 | Format::Argb8888 => Some(true),
            Format::Xbgr8888 | Format::Abgr8888 => Some(false),
            _ => None,
        }
    }

    fn len(&self) -> usize {
        self.stride as usize * self.height as usize
    }
}

#[derive(Debug, Default)]
struct State {
    /// Each output with its name.
    outputs: Vec<(OutputState, String)>,
    removed: Vec<u32>,
    shot: Shot,
}

/// What the compositor said about the picture that is asked for.
#[derive(Debug, Default)]
struct Shot {
    layout: Option<Layout>,
    /// All kinds of buffers were offered.
    offered: bool,
    upside_down: bool,
    ready: bool,
    failed: bool,
}

type Queue = EventQueue<State>;

fn connect() -> Result<(Connection, GlobalList, Queue)> {
    let connection = Connection::connect_to_env().map_err(|e| failed("Wayland", e))?;
    let (globals, queue) =
        registry_queue_init::<State>(&connection).map_err(|e| failed("Wayland", e))?;
    Ok((connection, globals, queue))
}

/// The buffer that pictures are drawn into, and its memory.
struct Buffer {
    layout: Layout,
    buffer: WlBuffer,
    memory: Mapping,
}

/// The pictures of one output, with the pointer.
pub struct OutputCapture {
    queue: Queue,
    state: State,
    manager: Manager,
    shm: WlShm,
    /// Its place in the state's list.
    output: usize,
    size: (u32, u32),
    /// The picture asked for, when, and whether it has its buffer.
    frame: Option<(Frame, Instant, bool)>,
    buffer: Option<Buffer>,
    /// Since when no picture comes.
    failing: Option<Instant>,
    pictures: Pictures,
}

impl OutputCapture {
    pub fn open(name: &str, size: (u32, u32)) -> Result<OutputCapture> {
        let (_, globals, mut queue) = connect()?;
        let handle = queue.handle();
        let missing = |e| failed("Wayland", e);
        let manager = globals.bind(&handle, 3..=3, ()).map_err(missing)?;
        let shm = globals.bind(&handle, 1..=1, ()).map_err(missing)?;
        let places: Option<ZxdgOutputManagerV1> = globals.bind(&handle, 1..=3, ()).ok();
        let mut state = State::default();
        let outputs = globals.contents().clone_list().into_iter();
        // Version 4 tells the name.
        for global in
            outputs.filter(|g| g.interface == WlOutput::interface().name && g.version >= 4)
        {
            let index = state.outputs.len();
            let output: WlOutput = globals.registry().bind(global.name, 4, &handle, index);
            let place = places.as_ref();
            let place = place.map(|places| places.get_xdg_output(&output, &handle, index));
            let output = OutputState::new(global.name, output, place);
            state.outputs.push((output, String::new()));
        }
        queue
            .roundtrip(&mut state)
            .map_err(|e| failed("Wayland", e))?;
        let output = state.outputs.iter().position(|(_, found)| found == name);
        let output = output.ok_or_else(|| failed(name, "no such output"))?;
        Ok(OutputCapture {
            queue,
            state,
            manager,
            shm,
            output,
            size,
            frame: None,
            buffer: None,
            failing: None,
            pictures: Pictures::default(),
        })
    }

    /// Handles what the compositor sent, waiting for it until `end`.
    fn wait(&mut self, end: Instant) -> Result<()> {
        let lost = |e: &dyn std::fmt::Display| failed("the connection ended", e);
        self.queue.flush().map_err(|e| lost(&e))?;
        if let Some(guard) = self.queue.prepare_read() {
            let time = end.saturating_duration_since(Instant::now());
            let time = Timespec::try_from(time).map_err(|e| lost(&e))?;
            let fd = guard.connection_fd();
            let ready = poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&time));
            if matches!(ready, Ok(1..)) {
                guard.read().map_err(|e| lost(&e))?;
            }
        }
        let pending = self.queue.dispatch_pending(&mut self.state);
        pending.map_err(|e| lost(&e))?;
        let global = self.state.outputs[self.output].0.name;
        if self.state.removed.contains(&global) {
            return Err(lost(&"the output was removed"));
        }
        Ok(())
    }

    /// Gives the buffer that was asked for.
    fn draw_into(&mut self, layout: Layout) -> Result<WlBuffer> {
        if let Some(buffer) = self.buffer.as_ref().filter(|b| b.layout == layout) {
            return Ok(buffer.buffer.clone());
        }
        let four = u64::from(layout.width) * 4;
        if (layout.width, layout.height) != self.size
            || u64::from(layout.stride) < four
            || layout.blue_first().is_none()
        {
            return Err(failed("pictures of another kind", format!("{layout:?}")));
        }
        let shared = |e: rustix::io::Errno| failed("shared memory", e);
        let file = File::from(memfd_create("wsf-output", MemfdFlags::CLOEXEC).map_err(shared)?);
        ftruncate(&file, layout.len() as u64).map_err(shared)?;
        let size = i32::try_from(layout.len()).map_err(|e| failed("shared memory", e))?;
        let memory = Mapping::new(&file, layout.len()).map_err(|e| failed("shared memory", e))?;
        let side = |v: u32| v as i32;
        let handle = self.queue.handle();
        let pool = self.shm.create_pool(file.as_fd(), size, &handle, ());
        let (width, height, stride) =
            (side(layout.width), side(layout.height), side(layout.stride));
        let buffer = pool.create_buffer(0, width, height, stride, layout.format, &handle, ());
        pool.destroy();
        let made = Buffer {
            layout,
            buffer: buffer.clone(),
            memory,
        };
        if let Some(old) = self.buffer.replace(made) {
            old.buffer.destroy();
        }
        Ok(buffer)
    }

    fn picture(&mut self) -> Result<Arc<Picture>> {
        let buffer = self.buffer.as_mut();
        let Buffer { layout, memory, .. } = buffer.ok_or_else(|| failed("a picture", "nowhere"))?;
        let (stride, pixels) = (layout.stride as usize, memory.bytes());
        if self.state.shot.upside_down {
            let (upper, lower) = pixels.split_at_mut(layout.height as usize / 2 * stride);
            let rows = upper.chunks_exact_mut(stride);
            for (upper, lower) in rows.zip(lower.rchunks_exact_mut(stride)) {
                upper.swap_with_slice(lower);
            }
        }
        let (size, blue_first) = (self.size, layout.blue_first().unwrap_or(true));
        let write = |nv12: &mut [u8]| to_nv12(pixels, stride, size, blue_first, nv12);
        Ok(self.pictures.fill(size, write))
    }
}

impl Capture for OutputCapture {
    type Frame = Arc<Picture>;

    /// The compositor sends a picture when something was drawn, and no more of
    /// them than the refresh rate of the output.
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<Arc<Picture>>>> {
        let end = Instant::now() + timeout;
        loop {
            match &self.frame {
                None => {
                    self.state.shot = Shot::default();
                    let handle = self.queue.handle();
                    let output = self.state.outputs[self.output].0.proxy.as_ref();
                    let output = output.ok_or_else(|| failed("a picture", "no output"))?;
                    let pointer = 1;
                    let frame = self.manager.capture_output(pointer, output, &handle, ());
                    self.frame = Some((frame, Instant::now(), false));
                }
                Some((frame, asked, false)) if self.state.shot.offered => {
                    let (frame, asked) = (frame.clone(), *asked);
                    let layout = self.state.shot.layout;
                    let layout = layout.ok_or_else(|| failed("a picture", "no buffer for it"))?;
                    frame.copy_with_damage(&self.draw_into(layout)?);
                    self.frame = Some((frame, asked, true));
                }
                _ => {}
            }
            self.wait(end)?;
            let Shot {
                ready, failed: no, ..
            } = self.state.shot;
            if (ready || no)
                && let Some((frame, asked, _)) = self.frame.take()
            {
                frame.destroy();
                // One that failed after a long wait for something to change is
                // the first of its kind.
                if ready || asked.elapsed() >= APPEARS / 2 {
                    self.failing = None;
                }
            }
            if ready {
                let at = Instant::now();
                let frame = self.picture()?;
                return Ok(Some(Captured { frame, at }));
            }
            if no {
                // While its mode changes, for one.
                let since = *self.failing.get_or_insert_with(Instant::now);
                if since.elapsed() >= APPEARS {
                    return Err(failed("the compositor", "it gives no pictures"));
                }
                std::thread::sleep(POLL.min(end.saturating_duration_since(Instant::now())));
            }
            if Instant::now() >= end {
                return Ok(None);
            }
        }
    }

    /// The user may move the output.
    fn screen(&self) -> Option<ScreenInfo> {
        let output = self.state.outputs[self.output].0.output()?;
        Some(output.screen)
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        _: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::GlobalRemove { name } = event {
            state.removed.push(name);
        }
    }
}

impl Dispatch<WlOutput, usize> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some((output, known)) = state.outputs.get_mut(*index) {
            match event {
                wl_output::Event::Name { name } => *known = name,
                event => output.output_event(event),
            }
        }
    }
}

impl Dispatch<ZxdgOutputV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some((output, _)) = state.outputs.get_mut(*index) {
            output.xdg_event(event);
        }
    }
}

impl Dispatch<Frame, ()> for State {
    fn event(
        state: &mut Self,
        _: &Frame,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        let state = &mut state.shot;
        match event {
            Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => {
                state.layout = Some(Layout {
                    format,
                    width,
                    height,
                    stride,
                });
            }
            Event::BufferDone => state.offered = true,
            Event::Flags {
                flags: WEnum::Value(flags),
            } => state.upside_down = flags.contains(Flags::YInvert),
            Event::Ready { .. } => state.ready = true,
            Event::Failed => state.failed = true,
            _ => {}
        }
    }
}

delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: Manager);
delegate_noop!(State: ZxdgOutputManagerV1);
