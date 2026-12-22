//! Compositors without the InputCapture portal but with the layer shell
//! (sway, niri, labwc, river, Wayfire, Hyprland before 0.56): an invisible
//! strip one pixel wide lies on each edge that leads to a peer. When the
//! pointer is pushed out over it, the pointer is locked there and the strip
//! takes the keyboard, until the core gives the input back.
//!
//! Nobody is asked and the compositor has no shortcut of its own to end it.
//! What does: the emergency hotkey, which is seen here before anything else,
//! and the lease, which runs out by itself if the core hangs. labwc and river
//! have no way to keep their own shortcuts from acting meanwhile.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, KeyState, WlKeyboard};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::{self, Axis, ButtonState, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Inhibit;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1 as Inhibitor;
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_locked_pointer_v1::ZwpLockedPointerV1 as Locked;
use wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::{
    Lifetime, ZwpPointerConstraintsV1 as Constraints,
};
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1 as Relatives;
use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::{
    self, ZwpRelativePointerV1 as Relative,
};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1 as Shell,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1 as LayerSurface,
};
use wsf_core::kvm::Side;
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};

use super::{Ask, Task, Tell};
use crate::linux::wayland::OutputState;
use crate::linux_edge::{Edge, outer_lines};
use crate::linux_state::{button_of, mark_primary, usage_of, wheel_from_pixels};

/// How long the compositor may take to answer at the start.
const ANSWER: Duration = Duration::from_secs(5);
/// How often it is looked whether the peer still has the input.
const HELD: Duration = Duration::from_millis(10);
/// How long the strip may be without the keyboard: sway takes it away and
/// gives it back at once when keyboards change.
const BLINK: Duration = Duration::from_millis(100);
/// And, while the input is here, whether devices are placed elsewhere.
const IDLE: Duration = Duration::from_millis(500);

fn failed(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Unsupported(format!("input at the edges of the screen: {what}: {e}"))
}

pub fn start(task: Arc<Task>) -> Result<(Tell, JoinHandle<()>)> {
    let (ask, asks) = channel();
    let (mut woken, wake) = std::io::pipe()?;
    let (ready, started) = channel();
    let thread = std::thread::Builder::new()
        .name("wsf-capture".into())
        .spawn(move || {
            let mut strips = match Strips::connect(task) {
                Ok(strips) => strips,
                Err(e) => {
                    let _ = ready.send(Err(e));
                    return;
                }
            };
            let _ = ready.send(Ok(()));
            let end = strips.run(&asks, &mut woken);
            // Whatever ended it, a peer must not keep an input that is gone.
            strips.state.taken();
            if let Err(e) = end {
                tracing::warn!("control from this keyboard and mouse ended: {e}");
            }
        })?;
    // On its thread, so that a compositor that hangs holds up nothing else.
    started
        .recv_timeout(ANSWER)
        .map_err(|_| failed("Wayland", "the compositor did not answer"))??;
    let tell = Box::new(move |what| {
        let _ = ask.send(what);
        let _ = (&wake).write(&[0]);
    });
    Ok((tell, thread))
}

/// What the compositor has, bound once.
struct Globals {
    compositor: WlCompositor,
    shm: WlShm,
    shell: Shell,
    constraints: Constraints,
    relatives: Relatives,
    inhibit: Option<Inhibit>,
    seat: WlSeat,
}

/// A strip on an edge.
struct Strip {
    surface: WlSurface,
    layer: LayerSurface,
    buffer: Option<WlBuffer>,
    /// The first pixel of the edge as [`outer_lines`] counts, and whether
    /// the edge runs downwards.
    from: (i32, i32),
    vertical: bool,
    /// The way out over it.
    out: (f64, f64),
}

impl Drop for Strip {
    fn drop(&mut self) {
        self.layer.destroy();
        self.surface.destroy();
        if let Some(buffer) = &self.buffer {
            buffer.destroy();
        }
    }
}

/// The pointer and keyboard while a strip has them.
struct Held {
    strip: WlSurface,
    /// Once the strip has the keyboard: sway locks the pointer for nobody
    /// else, and does not come back to an earlier request.
    lock: Option<Locked>,
    /// When the strip lost the keyboard.
    left: Option<Instant>,
    inhibitor: Option<Inhibitor>,
}

struct State {
    globals: Option<Globals>,
    xdg_outputs: Option<ZxdgOutputManagerV1>,
    outputs: Vec<OutputState>,
    /// The outputs changed since the strips were laid.
    changed: bool,
    pointer: Option<(WlPointer, Relative)>,
    keyboard: Option<WlKeyboard>,
    strips: Vec<Strip>,
    screens: Vec<ScreenInfo>,
    /// The strip the pointer rests on, how far along it, and what the
    /// compositor calls its coming.
    on: Option<(WlSurface, f64, u32)>,
    held: Option<Held>,
    edge: Edge,
    task: Arc<Task>,
    /// The wheel's steps and pixels in the current frame.
    steps: (i32, i32),
    pixels: (f64, f64),
    /// Scrolled pixels that make no 1/120 notch yet.
    left: (f64, f64),
}

struct Strips {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    sides: Vec<Side>,
    /// The screen is locked.
    locked: bool,
}

impl Strips {
    fn connect(task: Arc<Task>) -> Result<Strips> {
        let connection =
            Connection::connect_to_env().map_err(|e| failed("no Wayland connection", e))?;
        let (globals, mut queue): (GlobalList, EventQueue<State>) =
            registry_queue_init(&connection).map_err(|e| failed("no registry", e))?;
        let handle = queue.handle();
        let missing = |e| {
            Error::Unsupported(format!(
                "this Wayland desktop gives no program the keyboard and mouse: it has neither the InputCapture portal (GNOME 45, KDE Plasma 6.1, Hyprland 0.56 and later) nor the layer shell and pointer lock (sway, niri and others) ({e})"
            ))
        };
        let bound = Globals {
            compositor: globals.bind(&handle, 1..=4, ()).map_err(missing)?,
            shm: globals.bind(&handle, 1..=1, ()).map_err(missing)?,
            shell: globals.bind(&handle, 1..=4, ()).map_err(missing)?,
            constraints: globals.bind(&handle, 1..=1, ()).map_err(missing)?,
            relatives: globals.bind(&handle, 1..=1, ()).map_err(missing)?,
            inhibit: globals.bind(&handle, 1..=1, ()).ok(),
            seat: globals.bind(&handle, 5..=8, ()).map_err(missing)?,
        };
        let mut state = State {
            globals: Some(bound),
            xdg_outputs: globals.bind(&handle, 1..=3, ()).ok(),
            outputs: Vec::new(),
            changed: true,
            pointer: None,
            keyboard: None,
            strips: Vec::new(),
            screens: Vec::new(),
            on: None,
            held: None,
            edge: Edge::new(task.lease.clone()),
            task,
            steps: (0, 0),
            pixels: (0.0, 0.0),
            left: (0.0, 0.0),
        };
        for global in globals.contents().clone_list() {
            if global.interface == WlOutput::interface().name {
                state.add_output(globals.registry(), global.name, global.version, &handle);
            }
        }
        // What the outputs and the seat say.
        queue
            .roundtrip(&mut state)
            .map_err(|e| failed("no answer", e))?;
        Ok(Strips {
            connection,
            queue,
            state,
            sides: Vec::new(),
            locked: false,
        })
    }

    /// Until it is stopped (`Ok`) or the compositor is gone.
    fn run(&mut self, asks: &Receiver<Ask>, woken: &mut std::io::PipeReader) -> Result<()> {
        let lost = |e: &dyn std::fmt::Display| failed("the compositor is gone", e);
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|e| lost(&e))?;
            while let Ok(ask) = asks.try_recv() {
                match ask {
                    Ask::Warp(x, y) => self.state.edge.warped((x, y)),
                    Ask::Lock(locked) => {
                        self.locked = locked;
                        if locked {
                            self.state.taken();
                        }
                    }
                    Ask::Stop => {
                        self.state.taken();
                        self.state.strips.clear();
                        let _ = self.connection.flush();
                        return Ok(());
                    }
                }
            }
            let crossings = self.state.task.crossings(&self.sides);
            let sides = match self.locked {
                true => Vec::new(),
                false => crossings.sides,
            };
            if self.state.lost_keyboard() {
                self.state.taken();
            }
            if self.state.edge.is_held() {
                let state = &mut self.state;
                let again = state.edge.repeat();
                state.task.report(again);
                if let Some(back) = state.edge.check(crossings.away, &state.screens) {
                    state.task.report(back.event);
                    state.give_back(Some(back.to));
                }
            } else if self.state.changed || sides != self.sides {
                self.sides = sides;
                self.state.lay(&self.sides, &self.queue.handle());
            }
            self.connection.flush().map_err(|e| lost(&e))?;
            // `None`: there are events to dispatch first.
            let Some(reading) = self.queue.prepare_read() else {
                continue;
            };
            let time = if self.state.edge.is_held() {
                HELD
            } else {
                IDLE
            };
            let time = Timespec::try_from(time).map_err(|e| lost(&e))?;
            let (readable, asked) = {
                let mut ready = [
                    PollFd::from_borrowed_fd(reading.connection_fd(), PollFlags::IN),
                    PollFd::from_borrowed_fd(woken.as_fd(), PollFlags::IN),
                ];
                match poll(&mut ready, Some(&time)) {
                    Ok(_) | Err(rustix::io::Errno::INTR) => {}
                    Err(e) => return Err(lost(&e)),
                }
                let [display, wake] = ready.map(|fd| fd.revents());
                (!display.is_empty(), wake.contains(PollFlags::IN))
            };
            if asked {
                let _ = woken.read(&mut [0; 64]);
            }
            if readable {
                match reading.read() {
                    Ok(_) => {}
                    Err(wayland_client::backend::WaylandError::Io(e))
                        if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(lost(&e)),
                }
            }
        }
    }
}

impl State {
    fn add_output(
        &mut self,
        registry: &WlRegistry,
        name: u32,
        version: u32,
        handle: &QueueHandle<State>,
    ) {
        let output: WlOutput = registry.bind(name, version.min(4), handle, name);
        let xdg = (self.xdg_outputs.as_ref()).map(|m| m.get_xdg_output(&output, handle, name));
        self.outputs.push(OutputState::new(name, output, xdg));
        self.changed = true;
    }

    /// Lays a strip on each outer edge on `sides`, instead of those before.
    fn lay(&mut self, sides: &[Side], handle: &QueueHandle<State>) {
        self.changed = false;
        self.strips.clear();
        let Some(globals) = &self.globals else {
            return;
        };
        let outputs: Vec<(WlOutput, ScreenInfo)> = self
            .outputs
            .iter()
            .filter_map(|o| Some((o.proxy.clone()?, o.output()?.screen)))
            .collect();
        self.screens = outputs.iter().map(|(_, screen)| *screen).collect();
        mark_primary(&mut self.screens);
        for &side in sides {
            let vertical = matches!(side, Side::Left | Side::Right);
            let edge = match side {
                Side::Left => Anchor::Left,
                Side::Right => Anchor::Right,
                Side::Above => Anchor::Top,
                Side::Below => Anchor::Bottom,
            };
            for (x1, y1, x2, y2) in outer_lines(&self.screens, side) {
                // The pixel of the screen beside the line.
                let inside = match side {
                    Side::Right => (x1 - 1, y1),
                    Side::Below => (x1, y1 - 1),
                    _ => (x1, y1),
                };
                let on = |(_, s): &&(WlOutput, ScreenInfo)| s.contains(inside.0, inside.1);
                let Some((output, screen)) = outputs.iter().find(on) else {
                    continue;
                };
                let surface = globals.compositor.create_surface(handle, ());
                let layer = globals.shell.get_layer_surface(
                    &surface,
                    Some(output),
                    Layer::Overlay,
                    "wsf-edge".into(),
                    handle,
                    surface.clone(),
                );
                let length = |from: i32, to: i32| u32::try_from(to - from + 1).unwrap_or(1);
                match vertical {
                    true => {
                        layer.set_size(1, length(y1, y2));
                        layer.set_anchor(edge | Anchor::Top);
                        layer.set_margin(y1 - screen.y, 0, 0, 0);
                    }
                    false => {
                        layer.set_size(length(x1, x2), 1);
                        layer.set_anchor(edge | Anchor::Left);
                        layer.set_margin(0, 0, 0, x1 - screen.x);
                    }
                }
                // On the very edge, over panels.
                layer.set_exclusive_zone(-1);
                layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                surface.commit();
                self.strips.push(Strip {
                    surface,
                    layer,
                    buffer: None,
                    from: (x1, y1),
                    vertical,
                    out: match side {
                        Side::Left => (-1.0, 0.0),
                        Side::Right => (1.0, 0.0),
                        Side::Above => (0.0, -1.0),
                        Side::Below => (0.0, 1.0),
                    },
                });
            }
        }
        tracing::debug!("{} strips for {sides:?}", self.strips.len());
    }

    /// The pointer moved while it is on a strip. Takes the input if that was
    /// outwards: a strip laid under a pointer that rests must not.
    fn push(&mut self, by: (f64, f64), handle: &QueueHandle<State>) {
        let Some((surface, along, serial)) = self.on.clone() else {
            return;
        };
        let strip = self.strips.iter().find(|s| s.surface == surface);
        if strip.is_some_and(|s| s.out.0 * by.0 + s.out.1 * by.1 > 0.0) {
            self.take(&surface, along, serial, handle);
        }
    }

    /// The pointer was pushed out over `surface`, `along` pixels from its
    /// start.
    fn take(&mut self, surface: &WlSurface, along: f64, serial: u32, handle: &QueueHandle<State>) {
        let strip = self.strips.iter().find(|s| s.surface == *surface);
        let (Some(strip), Some(globals), Some((pointer, _)), None) =
            (strip, &self.globals, &self.pointer, &self.held)
        else {
            return;
        };
        let along = along as i32;
        let at = match strip.vertical {
            true => (strip.from.0, strip.from.1 + along),
            false => (strip.from.0 + along, strip.from.1),
        };
        let inhibit = globals.inhibit.as_ref();
        let inhibitor = inhibit.map(|i| i.inhibit_shortcuts(surface, &globals.seat, handle, ()));
        pointer.set_cursor(serial, None, 0, 0);
        strip
            .layer
            .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        surface.commit();
        self.held = Some(Held {
            strip: surface.clone(),
            lock: None,
            left: None,
            inhibitor,
        });
        self.left = (0.0, 0.0);
        let events = self.edge.enter(at);
        self.task.report(events);
    }

    /// The strip has the keyboard.
    fn lock(&mut self, handle: &QueueHandle<State>) {
        let (Some(held), Some(globals), Some((pointer, _))) =
            (&mut self.held, &self.globals, &self.pointer)
        else {
            return;
        };
        held.left = None;
        if held.lock.is_none() {
            let life = Lifetime::Persistent;
            let constraints = &globals.constraints;
            held.lock =
                Some(constraints.lock_pointer(&held.strip, pointer, None, life, handle, ()));
        }
    }

    /// The lock screen or another program has the keyboard.
    fn lost_keyboard(&self) -> bool {
        let left = self.held.as_ref().and_then(|held| held.left);
        left.is_some_and(|at| at.elapsed() >= BLINK)
    }

    /// Lets go of the pointer, near `to`, and the keyboard.
    fn give_back(&mut self, to: Option<(i32, i32)>) {
        let Some(held) = self.held.take() else {
            return;
        };
        let strip = self.strips.iter().find(|s| s.surface == held.strip);
        if let Some(strip) = strip {
            if let (Some(to), Some(lock)) = (to, &held.lock) {
                let along = match strip.vertical {
                    true => (0.0, f64::from(to.1 - strip.from.1)),
                    false => (f64::from(to.0 - strip.from.0), 0.0),
                };
                lock.set_cursor_position_hint(along.0.max(0.0), along.1.max(0.0));
            }
            strip
                .layer
                .set_keyboard_interactivity(KeyboardInteractivity::None);
            strip.surface.commit();
        }
        if let Some(inhibitor) = held.inhibitor {
            inhibitor.destroy();
        }
        if let Some(lock) = held.lock {
            lock.destroy();
        }
    }

    /// The compositor took the input away, or the capture ends.
    fn taken(&mut self) {
        let event = self.edge.taken();
        self.task.report(event);
        self.give_back(None);
    }
}

/// An invisible picture of that size.
fn nothing(
    shm: &WlShm,
    width: u32,
    height: u32,
    handle: &QueueHandle<State>,
) -> std::io::Result<WlBuffer> {
    let sizes = (i32::try_from(width), i32::try_from(height));
    let (Ok(w), Ok(h)) = sizes else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let bytes = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .filter(|n| *n > 0)
        .ok_or(std::io::ErrorKind::InvalidInput)?;
    let file = rustix::fs::memfd_create("wsf-edge", rustix::fs::MemfdFlags::CLOEXEC)?;
    let file = File::from(file);
    // Zeros are transparent.
    file.set_len(bytes as u64)?;
    let pool = shm.create_pool(file.as_fd(), bytes, handle, ());
    let buffer = pool.create_buffer(0, w, h, w * 4, Format::Argb8888, handle, ());
    pool.destroy();
    Ok(buffer)
}

impl Dispatch<LayerSurface, WlSurface> for State {
    fn event(
        state: &mut Self,
        layer: &LayerSurface,
        event: zwlr_layer_surface_v1::Event,
        surface: &WlSurface,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                layer.ack_configure(serial);
                let strip = state.strips.iter_mut().find(|s| s.surface == *surface);
                let (Some(strip), Some(globals)) = (strip, &state.globals) else {
                    return;
                };
                match nothing(&globals.shm, width, height, handle) {
                    Ok(buffer) => {
                        surface.attach(Some(&buffer), 0, 0);
                        surface.commit();
                        if let Some(old) = strip.buffer.replace(buffer) {
                            old.destroy();
                        }
                    }
                    Err(e) => tracing::warn!("no strip at the edge of the screen: {e}"),
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                if state.held.as_ref().is_some_and(|h| h.strip == *surface) {
                    state.taken();
                }
                state.strips.retain(|s| s.surface != *surface);
                state.changed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => state.on = Some((surface, surface_x.max(surface_y), serial)),
            // Along the strip.
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if let Some(on) = &mut state.on {
                    on.1 = surface_x.max(surface_y);
                }
            }
            wl_pointer::Event::Leave { .. } => {
                state.on = None;
                // Before it was locked: it is over something else, which gets
                // the clicks, so it cannot be a peer's.
                if state.held.as_ref().is_some_and(|h| h.lock.is_none()) {
                    state.taken();
                }
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(pressed),
                ..
            } => {
                let down = pressed == ButtonState::Pressed;
                let event = button_of(button).and_then(|b| state.edge.button(b, down));
                state.task.report(event);
            }
            // Positive right and down here, right and up on our wire.
            wl_pointer::Event::AxisValue120 {
                axis: WEnum::Value(axis),
                value120,
            } => state.step(axis, value120),
            wl_pointer::Event::AxisDiscrete {
                axis: WEnum::Value(axis),
                discrete,
            } => state.step(axis, discrete.saturating_mul(120)),
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => match axis {
                Axis::HorizontalScroll => state.pixels.0 += value,
                _ => state.pixels.1 += value,
            },
            wl_pointer::Event::Frame => {
                let (steps, pixels) = (state.steps, state.pixels);
                (state.steps, state.pixels) = ((0, 0), (0.0, 0.0));
                // A wheel gives both.
                let (dx, dy) = match steps {
                    (0, 0) => wheel_from_pixels(&mut state.left, pixels.0, pixels.1),
                    steps => (steps.0, steps.1.saturating_neg()),
                };
                if (dx, dy) != (0, 0) {
                    let event = state.edge.scroll(dx, dy);
                    state.task.report(event);
                }
            }
            _ => {}
        }
    }
}

impl State {
    fn step(&mut self, axis: Axis, by: i32) {
        let sum = match axis {
            Axis::HorizontalScroll => &mut self.steps.0,
            _ => &mut self.steps.1,
        };
        *sum = sum.saturating_add(by);
    }
}

impl Dispatch<Relative, ()> for State {
    fn event(
        state: &mut Self,
        _: &Relative,
        event: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            if state.held.is_none() {
                return state.push((dx, dy), handle);
            }
            let events = state.edge.motion(dx, dy);
            state.task.report(events);
        }
    }
}

impl Dispatch<WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(pressed),
                ..
            } => {
                let down = pressed != KeyState::Released;
                let event = usage_of(key).and_then(|usage| state.edge.key(usage, down));
                state.task.report(event);
            }
            wl_keyboard::Event::Enter { surface, keys, .. }
                if state.held.as_ref().is_some_and(|h| h.strip == surface) =>
            {
                for key in keys.as_chunks::<4>().0 {
                    if let Some(usage) = usage_of(u32::from_ne_bytes(*key)) {
                        state.edge.already_down(usage);
                    }
                }
                state.lock(handle);
            }
            wl_keyboard::Event::Leave { surface, .. } => {
                if let Some(held) = state.held.as_mut().filter(|h| h.strip == surface) {
                    held.left = Some(Instant::now());
                }
            }
            _ => {}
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
        handle: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(has),
        } = event
        else {
            return;
        };
        if !has.contains(Capability::Pointer) {
            if let Some((pointer, relative)) = state.pointer.take() {
                state.taken();
                relative.destroy();
                pointer.release();
            }
        } else if state.pointer.is_none()
            && let Some(globals) = &state.globals
        {
            let pointer = seat.get_pointer(handle, ());
            let relative = globals.relatives.get_relative_pointer(&pointer, handle, ());
            state.pointer = Some((pointer, relative));
        }
        if !has.contains(Capability::Keyboard) {
            if let Some(keyboard) = state.keyboard.take() {
                keyboard.release();
            }
        } else if state.keyboard.is_none() {
            state.keyboard = Some(seat.get_keyboard(handle, ()));
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == WlOutput::interface().name => {
                state.add_output(registry, name, version, handle);
            }
            wl_registry::Event::GlobalRemove { name } => {
                for output in state.outputs.extract_if(.., |o| o.name == name) {
                    output.release();
                    state.changed = true;
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(output) = state.outputs.iter_mut().find(|o| o.name == *name) {
            let before = output.output();
            output.output_event(event);
            state.changed |= output.output() != before;
        }
    }
}

impl Dispatch<ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(output) = state.outputs.iter_mut().find(|o| o.name == *name) {
            let before = output.output();
            output.xdg_event(event);
            state.changed |= output.output() != before;
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: Shell);
delegate_noop!(State: Constraints);
delegate_noop!(State: ignore Locked);
delegate_noop!(State: Relatives);
delegate_noop!(State: Inhibit);
delegate_noop!(State: ignore Inhibitor);
delegate_noop!(State: ZxdgOutputManagerV1);
