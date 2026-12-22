//! Control through a picture on Wayland: the window that shows a peer's
//! screen gets the pointer over it and, once it has the focus, the keyboard,
//! without asking anybody. What it gets is reported as a hook would: positions
//! on the monitor it covers, and around the parking point while the lease is
//! active.
//!
//! The window has the keyboard only after a click on it, or where the focus
//! follows the pointer. A program cannot take the focus by itself on Wayland.

use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_keyboard::{self, KeyState, WlKeyboard};
use wayland_client::protocol::wl_pointer::{self, Axis, ButtonState, WlPointer};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1 as Inhibit;
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1 as Inhibitor;
use wsf_core::protocol::ScreenInfo;

use super::Task;
use crate::linux_edge::Over;
use crate::linux_state::{button_of, usage_of, wheel_from_pixels};

/// How often the lease is looked at while the pointer is over the picture.
const NEAR: Duration = Duration::from_millis(10);
const IDLE: Duration = Duration::from_millis(200);

/// Watches the input of a window until it is dropped.
pub struct PictureInput {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PictureInput {
    /// Reports what `surface` gets, which covers `monitor`. `None` without a
    /// running capture: then the picture is only looked at.
    pub fn watch(
        connection: &Connection,
        globals: &GlobalList,
        surface: &WlSurface,
        monitor: ScreenInfo,
    ) -> Option<PictureInput> {
        let task = super::task()?;
        // Its own queue, so that it waits for nothing the window does.
        let mut queue: EventQueue<State> = connection.new_event_queue();
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 5..=8, ()).ok()?;
        let mut state = State {
            over: Over::new(task.lease.clone(), monitor),
            task,
            surface: surface.clone(),
            inhibit: globals.bind(&handle, 1..=1, ()).ok(),
            seat,
            pointer: None,
            keyboard: None,
            focused: false,
            inhibitor: None,
            steps: (0, 0),
            pixels: (0.0, 0.0),
            left: (0.0, 0.0),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let (connection, stopped) = (connection.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("wsf-picture".into())
            .spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    if state.turn(&connection, &mut queue).is_none() {
                        break;
                    }
                }
                // The window closes under the pointer.
                let events = state.over.close();
                state.report(events);
                let _ = connection.flush();
            })
            .ok()?;
        Some(PictureInput {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for PictureInput {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct State {
    task: Arc<Task>,
    over: Over,
    surface: WlSurface,
    seat: WlSeat,
    inhibit: Option<Inhibit>,
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
    /// The window has the keyboard.
    focused: bool,
    /// Keeps the compositor's shortcuts from acting while a peer is
    /// controlled.
    inhibitor: Option<Inhibitor>,
    /// The wheel's steps and pixels in the current frame.
    steps: (i32, i32),
    pixels: (f64, f64),
    left: (f64, f64),
}

impl State {
    fn report(&self, events: impl IntoIterator<Item = wsf_core::kvm::Captured>) {
        self.task.report(events);
    }

    /// Takes in what happened. `None`: the compositor is gone.
    fn turn(&mut self, connection: &Connection, queue: &mut EventQueue<State>) -> Option<()> {
        queue.dispatch_pending(self).ok()?;
        let events = [self.over.check(), self.over.repeat()];
        self.report(events.into_iter().flatten());
        let grab = self.focused && self.over.is_away();
        if grab && self.inhibitor.is_none() {
            let inhibit = self.inhibit.as_ref();
            let (surface, seat) = (&self.surface, &self.seat);
            self.inhibitor =
                inhibit.map(|i| i.inhibit_shortcuts(surface, seat, &queue.handle(), ()));
        } else if !grab && let Some(inhibitor) = self.inhibitor.take() {
            inhibitor.destroy();
        }
        let _ = connection.flush();
        let Some(reading) = queue.prepare_read() else {
            return Some(());
        };
        let time = Timespec::try_from(if self.over.is_over() { NEAR } else { IDLE }).ok()?;
        let fd = reading.connection_fd();
        let mut ready = [PollFd::new(&fd, PollFlags::IN)];
        let _ = poll(&mut ready, Some(&time));
        if !ready[0].revents().is_empty() {
            match reading.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e))
                    if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
        }
        Some(())
    }

    fn step(&mut self, axis: Axis, by: i32) {
        let sum = match axis {
            Axis::HorizontalScroll => &mut self.steps.0,
            _ => &mut self.steps.1,
        };
        *sum = sum.saturating_add(by);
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
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } if surface == state.surface => {
                pointer.set_cursor(serial, None, 0, 0);
                state.over.parked(state.task.parked());
                let events = state.over.enter(surface_x, surface_y);
                state.report(events);
            }
            wl_pointer::Event::Leave { surface, .. } if surface == state.surface => {
                state.over.parked(state.task.parked());
                let events = state.over.leave();
                state.report(events);
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } if state.over.is_over() => {
                // As it is now: the core may have parked the cursor since.
                state.over.parked(state.task.parked());
                let events = state.over.motion(surface_x, surface_y);
                state.report(events);
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(pressed),
                ..
            } if state.over.is_over() => {
                let down = pressed == ButtonState::Pressed;
                let event = button_of(button).and_then(|b| state.over.button(b, down));
                state.report(event);
            }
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
                let (dx, dy) = match steps {
                    (0, 0) => wheel_from_pixels(&mut state.left, pixels.0, pixels.1),
                    steps => (steps.0, steps.1.saturating_neg()),
                };
                if (dx, dy) != (0, 0) {
                    let event = state.over.scroll(dx, dy);
                    state.report(event);
                }
            }
            _ => {}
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
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { surface, keys, .. } if surface == state.surface => {
                state.focused = true;
                for key in keys.as_chunks::<4>().0 {
                    if let Some(usage) = usage_of(u32::from_ne_bytes(*key)) {
                        state.over.already_down(usage);
                    }
                }
            }
            wl_keyboard::Event::Leave { surface, .. } if surface == state.surface => {
                state.focused = false;
                let events = state.over.unfocused();
                state.report(events);
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(pressed),
                ..
            } if state.focused => {
                let down = pressed != KeyState::Released;
                let event = usage_of(key).and_then(|usage| state.over.key(usage, down));
                state.report(event);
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
        {
            if has.contains(Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(handle, ()));
            }
            if has.contains(Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(handle, ()));
            }
        }
    }
}

delegate_noop!(State: Inhibit);
delegate_noop!(State: ignore Inhibitor);

/// Whether something can be read from the connection now. A thread that reads
/// without looking would wait for the one above, which looks first.
pub fn readable(fd: impl AsFd) -> bool {
    let mut ready = [PollFd::new(&fd, PollFlags::IN)];
    matches!(poll(&mut ready, Some(&Timespec::default())), Ok(1..))
}
