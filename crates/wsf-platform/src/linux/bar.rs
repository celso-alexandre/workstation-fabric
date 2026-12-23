//! The bar at the top of a picture that covers a monitor: a thin tab that opens under the
//! pointer and offers to minimize the window, to restore it and to close it. A subsurface of
//! its own, so the pointer leaves the picture, and with it the peer, when it is used.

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

const BUTTON: i32 = 48;
const WIDTH: i32 = 3 * BUTTON;
const HEIGHT: i32 = 32;
const TAB: i32 = 5;
const SCALE: i32 = 2;
const LEFT_BUTTON: u32 = 0x110;
const TURN: Duration = Duration::from_millis(50);

/// What the window and its bar tell each other.
#[derive(Debug, Default)]
pub struct Shared {
    pub fullscreen: AtomicBool,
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

fn button_at(x: f64, y: f64) -> Option<usize> {
    let inside = (0.0..f64::from(WIDTH)).contains(&x) && (0.0..f64::from(HEIGHT)).contains(&y);
    inside.then(|| (x / f64::from(BUTTON)) as usize)
}

/// The color of a pixel of the bar, blue, green, red and alpha, premultiplied.
fn pixel(look: Look, x: i32, y: i32) -> [u8; 4] {
    const NOTHING: [u8; 4] = [0; 4];
    const BACK: [u8; 4] = [0x30, 0x2a, 0x26, 0xff];
    const HOVER: [u8; 4] = [0x5c, 0x52, 0x4a, 0xff];
    const CLOSE: [u8; 4] = [0x23, 0x11, 0xe8, 0xff];
    const ICON: [u8; 4] = [0xff; 4];
    const RADIUS: i32 = 8 * SCALE;
    let (width, height) = (WIDTH * SCALE, HEIGHT * SCALE);
    let hovered = match look {
        Look::Hidden => return NOTHING,
        Look::Tab => {
            let edge = 1;
            return match y {
                _ if y >= TAB * SCALE => NOTHING,
                _ if y >= TAB * SCALE - edge || x < edge || x >= width - edge => BACK,
                _ => [0xc0, 0xb8, 0xb0, 0xff],
            };
        }
        Look::Open(hovered) => hovered,
    };
    let (cx, cy) = (x.clamp(RADIUS, width - 1 - RADIUS), height - 1 - RADIUS);
    if y > cy && (x - cx).pow(2) + (y - cy).pow(2) > RADIUS.pow(2) {
        return NOTHING;
    }
    let button = x / (BUTTON * SCALE);
    let (dx, dy) = (
        x - button * BUTTON * SCALE - BUTTON * SCALE / 2,
        y - height / 2,
    );
    let square = |x: i32, y: i32| (6..=7).contains(&x.abs().max(y.abs()));
    let within = |x: i32, y: i32| x.abs().max(y.abs()) <= 7;
    let icon = match button {
        0 => dy.abs() <= 1 && dx.abs() <= 10,
        1 => square(dx + 3, dy - 3) || square(dx - 3, dy + 3) && !within(dx + 3, dy - 3),
        _ => dx.abs() <= 9 && (dx.abs() - dy.abs()).abs() <= 1,
    };
    match hovered.map(|h| h as i32) {
        _ if icon => ICON,
        Some(2) if button == 2 => CLOSE,
        Some(h) if button == h => HOVER,
        _ => BACK,
    }
}

fn images() -> Vec<u8> {
    let mut bytes = Vec::new();
    for look in LOOKS {
        for y in 0..HEIGHT * SCALE {
            for x in 0..WIDTH * SCALE {
                bytes.extend(pixel(look, x, y));
            }
        }
    }
    bytes
}

pub struct Bar {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    subsurface: WlSubsurface,
}

impl Bar {
    pub fn open(
        connection: &Connection,
        globals: &GlobalList,
        parent: &WlSurface,
        toplevel: &XdgToplevel,
        shared: Arc<Shared>,
    ) -> Option<Bar> {
        let mut queue: EventQueue<State> = connection.new_event_queue();
        let handle = queue.handle();
        let compositor: WlCompositor = globals.bind(&handle, 3..=4, ()).ok()?;
        let subcompositor: WlSubcompositor = globals.bind(&handle, 1..=1, ()).ok()?;
        let shm: WlShm = globals.bind(&handle, 1..=1, ()).ok()?;
        let cursors: WpCursorShapeManagerV1 = globals.bind(&handle, 1..=1, ()).ok()?;
        let seat: WlSeat = globals.bind(&handle, 5..=8, ()).ok()?;

        let bytes = images();
        let mut file = File::from(memfd_create("wsf-bar", MemfdFlags::CLOEXEC).ok()?);
        file.write_all(&bytes).ok()?;
        let pool = shm.create_pool(file.as_fd(), i32::try_from(bytes.len()).ok()?, &handle, ());
        let (width, height) = (WIDTH * SCALE, HEIGHT * SCALE);
        let buffers = (0..LOOKS.len() as i32).map(|image| {
            let offset = image * width * height * 4;
            let format = Format::Argb8888;
            pool.create_buffer(offset, width, height, width * 4, format, &handle, ())
        });
        let buffers: Vec<WlBuffer> = buffers.collect();
        pool.destroy();

        let region = |height| {
            let region = compositor.create_region(&handle, ());
            region.add(0, 0, WIDTH, height);
            region
        };
        let regions = [region(TAB), region(HEIGHT)];
        let surface = compositor.create_surface(&handle, ());
        let subsurface = subcompositor.get_subsurface(&surface, parent, &handle, ());
        subsurface.set_desync();
        surface.set_buffer_scale(SCALE);

        let mut state = State {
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
        })
    }

    /// Puts the bar in the middle of a window this wide, from its next commit on.
    pub fn place(&self, width: u32) {
        let width = i32::try_from(width).unwrap_or(i32::MAX);
        self.subsurface.set_position((width - WIDTH) / 2, 0);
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
        self.over.and_then(|(x, y)| button_at(x, y))
    }

    fn draw(&mut self) {
        let look = match self.over {
            _ if !self.shared.fullscreen.load(Ordering::Relaxed) => Look::Hidden,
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
        self.surface.damage(0, 0, WIDTH, HEIGHT);
        self.surface.commit();
    }

    fn act(&mut self, button: usize) {
        match button {
            0 => self.toplevel.set_minimized(),
            1 => self.toplevel.unset_fullscreen(),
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
    fn each_third_of_the_bar_is_a_button() {
        assert_eq!(button_at(0.0, 0.0), Some(0));
        assert_eq!(button_at(47.9, 31.0), Some(0));
        assert_eq!(button_at(48.0, 10.0), Some(1));
        assert_eq!(button_at(143.9, 10.0), Some(2));
        for (x, y) in [(-0.1, 1.0), (144.0, 1.0), (10.0, 32.0), (f64::NAN, 1.0)] {
            assert_eq!(button_at(x, y), None);
        }
    }

    #[test]
    fn the_images_are_one_after_the_other_and_differ() {
        let bytes = images();
        let one = (WIDTH * HEIGHT * SCALE * SCALE * 4) as usize;
        assert_eq!(bytes.len(), one * LOOKS.len());
        let mut parts: Vec<&[u8]> = bytes.chunks(one).collect();
        parts.sort();
        parts.dedup();
        assert_eq!(parts.len(), LOOKS.len());
        for (i, look) in LOOKS.into_iter().enumerate() {
            assert_eq!(look.image(), Some(i));
        }
    }
}
