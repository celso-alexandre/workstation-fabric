//! The bar at the top of a picture that covers a monitor: a thin tab that opens under the
//! pointer and offers to minimize the window, to restore it and to close it. A subsurface of
//! its own, so the pointer leaves the picture, and with it the peer, when it is used. It stays
//! on a restored window where the desktop gives that no title bar, as GNOME does not.

use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_pointer::{self, ButtonState, WlPointer};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_subcompositor::WlSubcompositor;
use wayland_client::protocol::wl_subsurface::WlSubsurface;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

use super::capture::picture::wait;

/// The usual size, in logical units.
const BUTTON: f32 = 72.0;
const BUTTONS: f32 = 3.0;
const HEIGHT: f32 = 44.0;
const TAB: f32 = 7.0;
const SCALE: i32 = 2;
const LEFT_BUTTON: u32 = 0x110;
const TURN: Duration = Duration::from_millis(50);

/// How large a bar is, in logical units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Size {
    factor: f32,
    width: i32,
    height: i32,
    tab: i32,
}

impl Size {
    /// `None` for 0 percent: no bar.
    pub fn of(percent: u16) -> Option<Size> {
        let factor = f32::from(percent) / 100.0;
        let side = |v: f32| (v * factor).round().max(1.0) as i32;
        (percent > 0).then(|| Size {
            factor,
            width: side(BUTTON * BUTTONS),
            height: side(HEIGHT),
            tab: side(TAB),
        })
    }

    fn button_at(self, x: f64, y: f64) -> Option<usize> {
        let (width, height) = (f64::from(self.width), f64::from(self.height));
        let inside = (0.0..width).contains(&x) && (0.0..height).contains(&y);
        inside.then(|| (x * f64::from(BUTTONS) / width) as usize)
    }

    fn images(self) -> Vec<u8> {
        let units = |v: i32| (v as f32 + 0.5) / (self.factor * SCALE as f32);
        let mut bytes = Vec::new();
        for look in LOOKS {
            for y in 0..self.height * SCALE {
                for x in 0..self.width * SCALE {
                    bytes.extend(pixel(look, units(x), units(y)));
                }
            }
        }
        bytes
    }
}

/// What the window and its bar tell each other.
#[derive(Debug, Default)]
pub struct Shared {
    pub fullscreen: AtomicBool,
    /// The desktop gives the window a title bar when it does not cover the monitor.
    pub framed: AtomicBool,
    pub closed: AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Hidden,
    Tab,
    Open(Option<usize>),
}

impl Look {
    fn image(self) -> Option<usize> {
        match self {
            Look::Hidden => None,
            Look::Tab => Some(0),
            Look::Open(None) => Some(1),
            Look::Open(Some(button)) => Some(2 + button),
        }
    }
}

const LOOKS: [Look; 5] = [
    Look::Tab,
    Look::Open(None),
    Look::Open(Some(0)),
    Look::Open(Some(1)),
    Look::Open(Some(2)),
];

/// The color at a point of the usual bar: blue, green, red and alpha, premultiplied.
fn pixel(look: Look, x: f32, y: f32) -> [u8; 4] {
    const NOTHING: [u8; 4] = [0; 4];
    const BACK: [u8; 4] = [0x30, 0x2a, 0x26, 0xff];
    const HOVER: [u8; 4] = [0x5c, 0x52, 0x4a, 0xff];
    const CLOSE: [u8; 4] = [0x23, 0x11, 0xe8, 0xff];
    const LIGHT: [u8; 4] = [0xc0, 0xb8, 0xb0, 0xff];
    const ICON: [u8; 4] = [0xff; 4];
    const RADIUS: f32 = 10.0;
    const WIDTH: f32 = BUTTON * BUTTONS;
    let hovered = match look {
        Look::Hidden => return NOTHING,
        Look::Tab if y >= TAB => return NOTHING,
        Look::Tab if y >= TAB - 1.0 || !(1.0..WIDTH - 1.0).contains(&x) => return BACK,
        Look::Tab => return LIGHT,
        Look::Open(hovered) => hovered,
    };
    let corner = (
        x - x.clamp(RADIUS, WIDTH - RADIUS),
        y - (HEIGHT - RADIUS).min(y),
    );
    if corner.0.hypot(corner.1) > RADIUS {
        return NOTHING;
    }
    let button = (x / BUTTON) as usize;
    let (dx, dy) = (x - (button as f32 + 0.5) * BUTTON, y - HEIGHT / 2.0);
    let square = |x: f32, y: f32| (5.5..7.5).contains(&x.abs().max(y.abs()));
    let within = |x: f32, y: f32| x.abs().max(y.abs()) < 7.5;
    let icon = match button {
        0 => dy.abs() < 1.0 && dx.abs() < 9.0,
        1 => {
            square(dx + 2.5, dy - 2.5) || square(dx - 2.5, dy + 2.5) && !within(dx + 2.5, dy - 2.5)
        }
        _ => dx.abs() < 8.0 && (dx.abs() - dy.abs()).abs() < 1.4,
    };
    match hovered {
        _ if icon => ICON,
        Some(2) if button == 2 => CLOSE,
        Some(h) if button == h => HOVER,
        _ => BACK,
    }
}

pub struct Bar {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    subsurface: WlSubsurface,
    size: Size,
}

impl Bar {
    pub fn open(
        connection: &Connection,
        globals: &GlobalList,
        parent: &WlSurface,
        toplevel: &XdgToplevel,
        shared: Arc<Shared>,
        size: Size,
    ) -> Option<Bar> {
        let mut queue: EventQueue<State> = connection.new_event_queue();
        let handle = queue.handle();
        let compositor: WlCompositor = globals.bind(&handle, 3..=4, ()).ok()?;
        let subcompositor: WlSubcompositor = globals.bind(&handle, 1..=1, ()).ok()?;
        let shm: WlShm = globals.bind(&handle, 1..=1, ()).ok()?;
        let cursors: WpCursorShapeManagerV1 = globals.bind(&handle, 1..=1, ()).ok()?;
        let seat: WlSeat = globals.bind(&handle, 5..=8, ()).ok()?;

        let bytes = size.images();
        let mut file = File::from(memfd_create("wsf-bar", MemfdFlags::CLOEXEC).ok()?);
        file.write_all(&bytes).ok()?;
        let pool = shm.create_pool(file.as_fd(), i32::try_from(bytes.len()).ok()?, &handle, ());
        let (width, height) = (size.width * SCALE, size.height * SCALE);
        let buffers = (0..LOOKS.len() as i32).map(|image| {
            let offset = image * width * height * 4;
            let format = Format::Argb8888;
            pool.create_buffer(offset, width, height, width * 4, format, &handle, ())
        });
        let buffers: Vec<WlBuffer> = buffers.collect();
        pool.destroy();

        let region = |height| {
            let region = compositor.create_region(&handle, ());
            region.add(0, 0, size.width, height);
            region
        };
        let regions = [region(size.tab), region(size.height)];
        let surface = compositor.create_surface(&handle, ());
        let subsurface = subcompositor.get_subsurface(&surface, parent, &handle, ());
        subsurface.set_desync();
        surface.set_buffer_scale(SCALE);

        let mut state = State {
            size,
            surface,
            buffers,
            regions,
            toplevel: toplevel.clone(),
            shared,
            _seat: seat,
            cursors,
            pointer: None,
            shape: None,
            over: None,
            pressed: None,
            look: Look::Hidden,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (connection, stopped) = (connection.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("wsf-bar".into())
            .spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    if queue.dispatch_pending(&mut state).is_err() {
                        break;
                    }
                    state.draw();
                    let _ = connection.flush();
                    if wait(&mut queue, TURN).is_none() {
                        break;
                    }
                }
                state.surface.destroy();
                state.buffers.iter().for_each(WlBuffer::destroy);
                state.regions.iter().for_each(WlRegion::destroy);
                let _ = connection.flush();
            })
            .ok()?;
        Some(Bar {
            stop,
            thread: Some(thread),
            subsurface,
            size,
        })
    }

    /// Puts the bar in the middle of a window this wide, from its next commit on.
    pub fn place(&self, width: u32) {
        let width = i32::try_from(width).unwrap_or(i32::MAX);
        self.subsurface
            .set_position((width - self.size.width) / 2, 0);
    }
}

impl Drop for Bar {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.subsurface.destroy();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct State {
    size: Size,
    surface: WlSurface,
    buffers: Vec<WlBuffer>,
    regions: [WlRegion; 2],
    toplevel: XdgToplevel,
    shared: Arc<Shared>,
    _seat: WlSeat,
    cursors: WpCursorShapeManagerV1,
    pointer: Option<WlPointer>,
    shape: Option<WpCursorShapeDeviceV1>,
    over: Option<(f64, f64)>,
    pressed: Option<usize>,
    look: Look,
}

impl State {
    fn hovered(&self) -> Option<usize> {
        self.over.and_then(|(x, y)| self.size.button_at(x, y))
    }

    fn draw(&mut self) {
        let on = |what: &AtomicBool| what.load(Ordering::Relaxed);
        let look = match self.over {
            _ if !on(&self.shared.fullscreen) && on(&self.shared.framed) => Look::Hidden,
            None => Look::Tab,
            Some(_) => Look::Open(self.hovered()),
        };
        if look == self.look {
            return;
        }
        self.look = look;
        let buffer = look.image().map(|image| &self.buffers[image]);
        let region = &self.regions[usize::from(look != Look::Tab)];
        self.surface.attach(buffer, 0, 0);
        self.surface.set_input_region(Some(region));
        self.surface.damage(0, 0, self.size.width, self.size.height);
        self.surface.commit();
    }

    fn act(&mut self, button: usize) {
        match button {
            0 => self.toplevel.set_minimized(),
            1 if self.shared.fullscreen.load(Ordering::Relaxed) => self.toplevel.unset_fullscreen(),
            1 => self.toplevel.set_fullscreen(None),
            _ => self.shared.closed.store(true, Ordering::Relaxed),
        }
        self.over = None;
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
            } if surface == state.surface => {
                if let Some(shape) = &state.shape {
                    shape.set_shape(serial, Shape::Default);
                }
                state.over = Some((surface_x, surface_y));
                state.pressed = None;
            }
            wl_pointer::Event::Leave { surface, .. } if surface == state.surface => {
                state.over = None;
                state.pressed = None;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } if state.over.is_some() => state.over = Some((surface_x, surface_y)),
            wl_pointer::Event::Button {
                button: LEFT_BUTTON,
                state: WEnum::Value(pressed),
                ..
            } if state.over.is_some() => {
                let hovered = state.hovered();
                if pressed == ButtonState::Pressed {
                    state.pressed = hovered;
                } else if let Some(button) = state.pressed.take().filter(|b| hovered == Some(*b)) {
                    state.act(button);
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
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(has),
        } = event
            && has.contains(Capability::Pointer)
            && state.pointer.is_none()
        {
            let pointer = seat.get_pointer(handle, ());
            state.shape = Some(state.cursors.get_pointer(&pointer, handle, ()));
            state.pointer = Some(pointer);
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlSubcompositor);
delegate_noop!(State: WlSubsurface);
delegate_noop!(State: WlRegion);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: WpCursorShapeManagerV1);
delegate_noop!(State: WpCursorShapeDeviceV1);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore WlSurface);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_third_of_the_bar_is_a_button_at_every_size() {
        for percent in [50, 100, 175, 400] {
            let size = Size::of(percent).unwrap();
            let (width, height) = (f64::from(size.width), f64::from(size.height));
            for (part, button) in [
                (0.01, 0),
                (0.32, 0),
                (0.35, 1),
                (0.65, 1),
                (0.68, 2),
                (0.99, 2),
            ] {
                assert_eq!(size.button_at(width * part, height / 2.0), Some(button));
            }
            for (x, y) in [(-0.1, 1.0), (width, 1.0), (1.0, height), (f64::NAN, 1.0)] {
                assert_eq!(size.button_at(x, y), None);
            }
        }
        assert_eq!(Size::of(0), None);
    }

    #[test]
    fn the_images_are_one_after_the_other_and_differ() {
        for percent in [50, 100, 400] {
            let size = Size::of(percent).unwrap();
            let pictures = size.images();
            let one = (size.width * size.height * SCALE * SCALE * 4) as usize;
            assert_eq!(pictures.len(), one * LOOKS.len());
            let mut parts: Vec<&[u8]> = pictures.chunks(one).collect();
            parts.sort();
            parts.dedup();
            assert_eq!(parts.len(), LOOKS.len());
        }
        for (i, look) in LOOKS.into_iter().enumerate() {
            assert_eq!(look.image(), Some(i));
        }
    }
}
