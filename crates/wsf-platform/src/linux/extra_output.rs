//! Extra monitors on sway and Hyprland, whose ScreenCast portals make none.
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
use crate::convert::to_nv12;
use crate::linux_place::{
    GET_OUTPUTS, RUN_COMMAND, Rect, dispatch_order, hyprland_monitor, hyprland_monitors,
    hyprland_ok, hyprland_version, sway_output, sway_outputs, sway_success,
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
        let left = home.join(LEFT_FILE);
        let maker = Maker { placer, left };
        for name in maker.left_behind() {
            tracing::info!("removing the output {name} of an earlier run");
            maker.remove(&name);
        }
        let _ = std::fs::remove_file(&maker.left);
        Some(maker)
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
        text.lines().filter_map(ours).collect()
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
        let before: Vec<String> = self.outputs()?.into_iter().map(|(name, _)| name).collect();
        let named = format!("wsf-{key:016x}");
        match &self.placer {
            Placer::Sway(_) => self.sway("create_output")?,
            _ => {
                let made = format!("output create headless {named}");
                let reply = hyprland_request(self.socket(), &made)?;
                if !hyprland_ok(&reply) {
                    let reply: String = reply.chars().take(200).collect();
                    return Err(failed("Hyprland", reply.trim()));
                }
            }
        }
        let new = self.wait(|(name, _)| !before.contains(name))?;
        // From here on it goes away with this value.
        let mut output = ExtraOutput {
            maker: self.clone(),
            name: new.0,
            screen: screen(new.1),
        };
        self.keep(|names| names.push(output.name.clone()));
        let name = output.name.clone();
        match &self.placer {
            Placer::Sway(_) => self.sway(&sway_output(&name, mode))?,
            _ => {
                let version = self.hyprland("j/version").ok();
                let version = version.and_then(|v| hyprland_version(&v));
                let set = dispatch_order(version).iter().any(|&form| {
                    let reply =
                        hyprland_request(self.socket(), &hyprland_monitor(form, &name, mode));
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
        let (_, at) =
            self.wait(|(found, at)| *found == name && near(at.2, width) && near(at.3, height))?;
        output.screen = screen(at);
        Ok(output)
    }

    fn wait(&self, wanted: impl Fn(&(String, Rect)) -> bool) -> Result<(String, Rect)> {
        let deadline = Instant::now() + APPEARS;
        loop {
            if let Some(found) = self.outputs()?.into_iter().find(&wanted) {
                return Ok(found);
            }
            if Instant::now() >= deadline {
                return Err(failed("the compositor", "it did not appear"));
            }
            std::thread::sleep(POLL);
        }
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
    screen: ScreenInfo,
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
        self.maker.remove(&self.name);
        self.maker
            .keep(|names| names.retain(|name| *name != self.name));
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

/// What the compositor said about the picture that is asked for.
#[derive(Debug, Default)]
struct State {
    /// Each output's global and name.
    names: Vec<(WlOutput, u32, String)>,
    removed: Vec<u32>,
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
    output: (WlOutput, u32),
    size: (u32, u32),
    /// The picture asked for, and whether it has its buffer.
    frame: Option<(Frame, bool)>,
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
        let mut state = State::default();
        let outputs = globals.contents().clone_list().into_iter();
        // Version 4 tells the name.
        for global in
            outputs.filter(|g| g.interface == WlOutput::interface().name && g.version >= 4)
        {
            let output = globals.registry().bind(global.name, 4, &handle, ());
            state.names.push((output, global.name, String::new()));
        }
        queue
            .roundtrip(&mut state)
            .map_err(|e| failed("Wayland", e))?;
        let found = state.names.iter().find(|(.., found)| found == name);
        let (output, global, _) = found.ok_or_else(|| failed(name, "no such output"))?;
        let output = (output.clone(), *global);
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
        if self.state.removed.contains(&self.output.1) {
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
        if self.state.upside_down {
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
                    self.state = State {
                        names: std::mem::take(&mut self.state.names),
                        removed: std::mem::take(&mut self.state.removed),
                        ..State::default()
                    };
                    let handle = self.queue.handle();
                    let pointer = 1;
                    let frame = self
                        .manager
                        .capture_output(pointer, &self.output.0, &handle, ());
                    self.frame = Some((frame, false));
                }
                Some((frame, false)) if self.state.offered => {
                    let frame = frame.clone();
                    let layout = self.state.layout;
                    let layout = layout.ok_or_else(|| failed("a picture", "no buffer for it"))?;
                    frame.copy_with_damage(&self.draw_into(layout)?);
                    self.frame = Some((frame, true));
                }
                _ => {}
            }
            self.wait(end)?;
            if (self.state.ready || self.state.failed)
                && let Some((frame, _)) = self.frame.take()
            {
                frame.destroy();
            }
            if self.state.ready {
                self.failing = None;
                let at = Instant::now();
                let frame = self.picture()?;
                return Ok(Some(Captured { frame, at }));
            }
            if self.state.failed {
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

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(known) = state.names.iter_mut().find(|(o, ..)| o == output)
        {
            known.2 = name;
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
