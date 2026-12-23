//! The viewer's window on Wayland, through libwayland-client opened at run
//! time: a fullscreen toplevel on one output, in physical pixels. Also the
//! outputs, for the screens and the pixel size of a monitor. The input over
//! the window is in `capture::picture`.

use std::ptr::NonNull;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle,
};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::{self, Transform, WlOutput};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1;
use wayland_protocols::xdg::decoration::zv1::client::zxdg_toplevel_decoration_v1::{
    self, Mode, ZxdgToplevelDecorationV1,
};
use wayland_protocols::xdg::shell::client::xdg_surface::{self, XdgSurface};
use wayland_protocols::xdg::shell::client::xdg_toplevel::{self, XdgToplevel};
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::Presented;
use wsf_core::{Error, Result};

use super::bar::{Bar, Shared, Size};
use super::capture::picture::{PictureInput, Shown, readable};

/// An output: where it lies in logical units, and its size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    pub screen: ScreenInfo,
    pub pixels: (u32, u32),
}

/// The output that shows `monitor`: the one at exactly its place, else the
/// one that contains its centre.
pub fn pick(outputs: &[Output], monitor: &ScreenInfo) -> Option<usize> {
    let same = outputs.iter().position(|o| o.screen.same_place(monitor));
    let (cx, cy) = (
        i64::from(monitor.x) + i64::from(monitor.width / 2),
        i64::from(monitor.y) + i64::from(monitor.height / 2),
    );
    let contains = |o: &Output| {
        let s = &o.screen;
        (i64::from(s.x)..i64::from(s.x) + i64::from(s.width)).contains(&cx)
            && (i64::from(s.y)..i64::from(s.y) + i64::from(s.height)).contains(&cy)
    };
    same.or_else(|| outputs.iter().position(contains))
}

/// The outputs of the compositor, read on a connection of its own with
/// every wait bounded (the wlroots injector's reader), so a compositor
/// that stops answering makes it fail instead of hang.
pub fn outputs() -> Result<Vec<Output>> {
    super::wlroots::outputs()
}

fn wayland_error(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Unsupported(format!("Wayland: {what}: {e}"))
}

/// What the compositor said about an output.
#[derive(Debug, Default)]
pub(super) struct OutputState {
    /// Its global's name, which `global_remove` names.
    pub(super) name: u32,
    pub(super) proxy: Option<WlOutput>,
    /// Its `zxdg_output_v1`, if the compositor has the manager.
    pub(super) xdg: Option<ZxdgOutputV1>,
    position: (i32, i32),
    mode: (i32, i32),
    /// Turned by 90 or 270 degrees: the mode's sides swap.
    turned: bool,
    scale: i32,
    logical_position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
}

impl OutputState {
    /// An output bound as global `name`, of which nothing is known yet.
    pub(super) fn new(name: u32, proxy: WlOutput, xdg: Option<ZxdgOutputV1>) -> OutputState {
        OutputState {
            name,
            proxy: Some(proxy),
            xdg,
            scale: 1,
            ..OutputState::default()
        }
    }

    /// Lets go of a removed output's objects.
    pub(super) fn release(&self) {
        if let Some(xdg) = &self.xdg {
            xdg.destroy();
        }
        if let Some(proxy) = self.proxy.as_ref().filter(|p| p.version() >= 3) {
            proxy.release();
        }
    }

    pub(super) fn output(&self) -> Option<Output> {
        let side = |v: i32| u32::try_from(v).ok().filter(|&v| v > 0);
        let (w, h) = (side(self.mode.0)?, side(self.mode.1)?);
        let pixels = if self.turned { (h, w) } else { (w, h) };
        let scale = side(self.scale).unwrap_or(1);
        let (x, y) = self.logical_position.unwrap_or(self.position);
        let (width, height) = match self.logical_size {
            Some((w, h)) => (side(w)?, side(h)?),
            None => (pixels.0 / scale, pixels.1 / scale),
        };
        Some(Output {
            screen: ScreenInfo {
                x,
                y,
                width,
                height,
                scale_milli: 1000,
                primary: false,
            },
            pixels,
        })
    }

    pub(super) fn output_event(&mut self, event: wl_output::Event) {
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                self.position = (x, y);
                self.turned = matches!(
                    transform,
                    WEnum::Value(
                        Transform::_90
                            | Transform::_270
                            | Transform::Flipped90
                            | Transform::Flipped270
                    )
                );
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => self.mode = (width, height),
            wl_output::Event::Scale { factor } => self.scale = factor,
            _ => {}
        }
    }

    pub(super) fn xdg_event(&mut self, event: zxdg_output_v1::Event) {
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                self.logical_position = Some((x, y));
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                self.logical_size = Some((width, height));
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
struct State {
    outputs: Vec<OutputState>,
    /// Names of globals that went away.
    removed: Vec<u32>,
    /// The size the toplevel was last configured to, in logical units; 0
    /// lets the client choose.
    size: (i32, i32),
    configured: bool,
    closed: bool,
    /// The preferred scale in 120ths, from the fractional scale protocol.
    fractional: Option<u32>,
    pointer: Option<WlPointer>,
    surface: Option<WlSurface>,
    /// The size of the window when it does not cover the monitor.
    floating: Option<(i32, i32)>,
    shared: Arc<Shared>,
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
        if let Some(output) = state.outputs.get_mut(*index) {
            output.output_event(event);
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
        if let Some(output) = state.outputs.get_mut(*index) {
            output.xdg_event(event);
        }
    }
}

impl Dispatch<XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            base.pong(serial);
        }
    }
}

impl Dispatch<XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            state.configured = true;
        }
    }
}

impl Dispatch<XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        toplevel: &XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                let has = |what: xdg_toplevel::State| {
                    let states = states.as_chunks::<4>().0.iter();
                    states
                        .copied()
                        .map(u32::from_ne_bytes)
                        .any(|s| s == what as u32)
                };
                let fullscreen = has(xdg_toplevel::State::Fullscreen);
                let maximized = has(xdg_toplevel::State::Maximized);
                state.size = (width, height);
                state.shared.fullscreen.store(fullscreen, Ordering::Relaxed);
                if !fullscreen && maximized {
                    toplevel.unset_maximized();
                    toplevel.set_fullscreen(None);
                } else if !fullscreen && width > 0 && height > 0 {
                    state.floating = Some((width, height));
                }
            }
            xdg_toplevel::Event::Close => state.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<ZxdgToplevelDecorationV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgToplevelDecorationV1,
        event: zxdg_toplevel_decoration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Event::Configure { mode } = event {
            let framed = mode == WEnum::Value(Mode::ServerSide);
            state.shared.framed.store(framed, Ordering::Relaxed);
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
            && capabilities.contains(Capability::Pointer)
            && state.pointer.is_none()
        {
            state.pointer = Some(seat.get_pointer(queue, ()));
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        pointer: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The window shows only the picture: no cursor over it.
        if let wl_pointer::Event::Enter {
            serial, surface, ..
        } = event
            && state.surface.as_ref() == Some(&surface)
        {
            pointer.set_cursor(serial, None, 0, 0);
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            state.fractional = Some(scale).filter(|&scale| scale > 0);
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ZxdgOutputManagerV1);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: WpFractionalScaleManagerV1);
delegate_noop!(State: ZxdgDecorationManagerV1);

/// A connection with its outputs.
struct Display {
    connection: Connection,
    globals: GlobalList,
    queue: EventQueue<State>,
    state: State,
}

impl Display {
    fn connect() -> Result<Display> {
        let connection =
            Connection::connect_to_env().map_err(|e| wayland_error("no connection", e))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|e| wayland_error("no registry", e))?;
        let handle = queue.handle();
        let manager: Option<ZxdgOutputManagerV1> = globals.bind(&handle, 1..=3, ()).ok();
        let mut state = State::default();
        let found = globals.contents().clone_list();
        for global in found
            .iter()
            .filter(|g| g.interface == WlOutput::interface().name)
        {
            let index = state.outputs.len();
            let version = global.version.min(4);
            let proxy: WlOutput = globals
                .registry()
                .bind(global.name, version, &handle, index);
            let xdg = (manager.as_ref()).map(|m| m.get_xdg_output(&proxy, &handle, index));
            state
                .outputs
                .push(OutputState::new(global.name, proxy, xdg));
        }
        queue
            .roundtrip(&mut state)
            .map_err(|e| wayland_error("no answer", e))?;
        Ok(Display {
            connection,
            globals,
            queue,
            state,
        })
    }
}

/// A fullscreen window on one output. The cursor is hidden over it.
pub struct Window {
    /// First, as it reads from the display's connection.
    input: Option<PictureInput>,
    display: Display,
    /// The output's index and global name.
    output: (usize, u32),
    surface: WlSurface,
    xdg_surface: XdgSurface,
    toplevel: XdgToplevel,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
    decoration: Option<ZxdgToplevelDecorationV1>,
    bar: Option<Bar>,
    shown: Arc<Mutex<Shown>>,
    /// The scale and logical size last applied to the surface.
    applied: Option<(i32, (u32, u32))>,
}

impl Window {
    pub fn open(monitor: &ScreenInfo, title: &str, bar: u16) -> Result<Window> {
        let display = Display::connect()?;
        let outputs: Vec<(usize, Output)> = (display.state.outputs.iter().enumerate())
            .filter_map(|(i, o)| Some((i, o.output()?)))
            .collect();
        let shown: Vec<Output> = outputs.iter().map(|(_, o)| *o).collect();
        let Some(found) = pick(&shown, monitor) else {
            return Err(Error::Unsupported(format!(
                "no Wayland output at {},{} {}x{}",
                monitor.x, monitor.y, monitor.width, monitor.height
            )));
        };
        let index = outputs[found].0;
        let output = &display.state.outputs[index];
        let (name, proxy) = (output.name, output.proxy.clone());
        let globals = &display.globals;
        let handle = display.queue.handle();
        let missing = |what| move |e| wayland_error(what, e);
        let compositor: WlCompositor = globals
            .bind(&handle, 3..=4, ())
            .map_err(missing("no compositor"))?;
        let base: XdgWmBase = globals
            .bind(&handle, 1..=5, ())
            .map_err(missing("no xdg-shell"))?;
        let viewporter: Option<WpViewporter> = globals.bind(&handle, 1..=1, ()).ok();
        let scaler: Option<WpFractionalScaleManagerV1> = globals.bind(&handle, 1..=1, ()).ok();
        // The first seat; the pointer's cursor is hidden over the window.
        let _seat: Option<WlSeat> = globals.bind(&handle, 1..=5, ()).ok();
        let surface = compositor.create_surface(&handle, ());
        let xdg_surface = base.get_xdg_surface(&surface, &handle, ());
        let toplevel = xdg_surface.get_toplevel(&handle, ());
        toplevel.set_title(title.into());
        toplevel.set_app_id("wsf-viewer".into());
        toplevel.set_fullscreen(proxy.as_ref());
        let manager: Option<ZxdgDecorationManagerV1> = globals.bind(&handle, 1..=1, ()).ok();
        let decoration = manager.map(|m| m.get_toplevel_decoration(&toplevel, &handle, ()));
        if let Some(decoration) = &decoration {
            decoration.set_mode(Mode::ServerSide);
        }
        // Both or neither: a fractional scale needs the viewport.
        let (viewport, fractional) = match (viewporter, scaler) {
            (Some(viewporter), Some(scaler)) => (
                Some(viewporter.get_viewport(&surface, &handle, ())),
                Some(scaler.get_fractional_scale(&surface, &handle, ())),
            ),
            _ => (None, None),
        };
        surface.commit();
        let mut window = Window {
            input: None,
            display,
            output: (index, name),
            surface,
            xdg_surface,
            toplevel,
            viewport,
            fractional,
            decoration,
            bar: None,
            shown: Arc::new(Mutex::new(Shown {
                window: (1, 1),
                picture: (monitor.width, monitor.height),
            })),
            applied: None,
        };
        window.display.state.surface = Some(window.surface.clone());
        let Display { queue, state, .. } = &mut window.display;
        queue
            .roundtrip(state)
            .map_err(|e| wayland_error("no answer", e))?;
        if !state.configured {
            return Err(wayland_error("the window", "not configured"));
        }
        // Neither before: a second reader could take the answer the round trip above
        // waits for.
        window.bar = Size::of(bar).and_then(|size| {
            Bar::open(
                &window.display.connection,
                &window.display.globals,
                &window.surface,
                &window.toplevel,
                window.display.state.shared.clone(),
                size,
            )
        });
        window.apply();
        window.input = PictureInput::watch(
            &window.display.connection,
            &window.display.globals,
            &window.surface,
            shown[found].screen,
            window.shown.clone(),
        );
        Ok(window)
    }

    /// The display and the surface, valid while the window lives.
    pub fn handles(&self) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        let display = NonNull::new(self.display.connection.backend().display_ptr().cast())?;
        let surface = NonNull::new(self.surface.id().as_ptr().cast())?;
        let display = WaylandDisplayHandle::new(display);
        Some((display.into(), WaylandWindowHandle::new(surface).into()))
    }

    /// The logical size: the configured one, else the output's.
    fn logical(&self) -> (u32, u32) {
        let output = &self.display.state.outputs[self.output.0];
        let screen = output.output().map(|o| (o.screen.width, o.screen.height));
        let (width, height) = self.display.state.size;
        match (u32::try_from(width), u32::try_from(height)) {
            (Ok(w), Ok(h)) if w > 0 && h > 0 => (w, h),
            _ if !self.display.state.shared.fullscreen.load(Ordering::Relaxed) => {
                let (w, h) = screen.unwrap_or((1280, 720));
                let floating = self.display.state.floating;
                let floating = floating.map(|(w, h)| (w.unsigned_abs(), h.unsigned_abs()));
                floating.unwrap_or(((w * 3 / 4).max(1), (h * 3 / 4).max(1)))
            }
            _ => screen.unwrap_or((1, 1)),
        }
    }

    /// The integer scale of the output.
    fn scale(&self) -> i32 {
        self.display.state.outputs[self.output.0].scale.max(1)
    }

    /// The size of the swapchain in physical pixels.
    pub fn size(&self) -> (u32, u32) {
        let (width, height) = self.logical();
        match (&self.fractional, self.display.state.fractional) {
            // Rounded half away from zero, as the protocol says.
            (Some(_), Some(scale)) => {
                let side = |v: u32| ((u64::from(v) * u64::from(scale) + 60) / 120).max(1) as u32;
                (side(width), side(height))
            }
            (Some(_), None) => (width, height),
            (None, _) => {
                let scale = self.scale().unsigned_abs();
                (width.saturating_mul(scale), height.saturating_mul(scale))
            }
        }
    }

    /// Tells the compositor how the next buffer maps to the logical size.
    fn apply(&mut self) {
        let now = (self.scale(), self.logical());
        if self.applied == Some(now) {
            return;
        }
        let (scale, (width, height)) = now;
        match &self.viewport {
            Some(viewport) => {
                let side = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
                viewport.set_destination(side(width), side(height));
            }
            None => self.surface.set_buffer_scale(scale),
        }
        if let Some(bar) = &self.bar {
            bar.place(width);
        }
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .window = now.1;
        self.applied = Some(now);
    }

    pub fn set_picture(&self, size: (u32, u32)) {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .picture = size;
    }

    /// Reads what the compositor sent, without waiting, and says whether the
    /// window is still there; its output removed is an error.
    pub fn poll(&mut self) -> Result<Presented> {
        let Display {
            connection,
            queue,
            state,
            ..
        } = &mut self.display;
        let lost = |e| wayland_error("connection lost", e);
        match connection.flush() {
            Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            other => other.map_err(lost)?,
        }
        if let Some(guard) = queue.prepare_read()
            && readable(guard.connection_fd())
        {
            match guard.read() {
                Err(WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                other => {
                    other.map_err(lost)?;
                }
            }
        }
        queue
            .dispatch_pending(state)
            .map_err(|e| wayland_error("connection lost", e))?;
        if state.removed.contains(&self.output.1) {
            return Err(wayland_error("the window", "its monitor is gone"));
        }
        let now = if state.shared.closed.load(Ordering::Relaxed) {
            Presented::Dismissed { forget: true }
        } else if state.closed {
            Presented::Dismissed { forget: false }
        } else {
            Presented::Shown
        };
        self.apply();
        Ok(now)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        if let Some(fractional) = &self.fractional {
            fractional.destroy();
        }
        self.bar = None;
        if let Some(decoration) = &self.decoration {
            decoration.destroy();
        }
        self.toplevel.destroy();
        self.xdg_surface.destroy();
        self.surface.destroy();
        let _ = self.display.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(x: i32, y: i32, width: u32, height: u32) -> Output {
        Output {
            screen: ScreenInfo {
                x,
                y,
                width,
                height,
                scale_milli: 1000,
                primary: false,
            },
            pixels: (width * 2, height * 2),
        }
    }

    #[test]
    fn the_output_at_the_monitors_place_or_centre_is_picked() {
        let outputs = [output(0, 0, 1920, 1080), output(1920, 0, 1280, 720)];
        let at = |x, y, width, height| pick(&outputs, &output(x, y, width, height).screen);
        assert_eq!(at(1920, 0, 1280, 720), Some(1));
        // Another size, centred on the second output.
        assert_eq!(at(1900, 0, 1400, 720), Some(1));
        assert_eq!(at(0, 0, 1000, 1000), Some(0));
        // Its centre lies on no output.
        assert_eq!(at(3000, 0, 1000, 1000), None);
    }
}
