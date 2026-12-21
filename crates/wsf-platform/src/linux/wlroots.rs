//! Input on wlroots compositors (sway, Hyprland, labwc, niri, river,
//! Wayfire) through the virtual pointer (`zwlr_virtual_pointer_manager_v1`)
//! and virtual keyboard (`zwp_virtual_keyboard_manager_v1`) protocols
//! (DECISIONS.md D67), used when no RemoteDesktop portal answers. They ask
//! nobody: the `control` permission is the gate on this device.
//!
//! The keyboard gets the seat's own keymap, taken once at start, or a
//! keymap of includes when the seat has no keyboard. The compositor derives
//! no modifier state from a virtual keyboard's keys, so the injector sends
//! it ([`VirtualKeys`]). Pointer positions are absolute over the bounding
//! box of the outputs, the units of [`super::screens`].

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_keyboard::{self, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;
use wsf_core::kvm::{InjectEvent, InputInjector};
use wsf_core::{Error, Result};

use self::protocol::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use self::protocol::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use super::wayland;
use crate::linux_state::{
    FALLBACK_KEYMAP, VirtualKeys, absolute_in, bounding_box, evdev_button, evdev_key,
    ralt_is_level3, wheel_steps,
};
use crate::macos_state::Scroll;

/// The virtual keyboard protocol of wlroots (MIT, see
/// THIRD_PARTY_NOTICES.md), generated from its XML.
#[allow(
    dead_code,
    non_camel_case_types,
    unused_imports,
    missing_docs,
    clippy::all
)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/virtual-keyboard-unstable-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/virtual-keyboard-unstable-v1.xml");
}

/// How long the compositor may take to answer at start.
const ANSWER: Duration = Duration::from_secs(2);
/// Largest seat keymap taken; real ones are tens of kilobytes.
const MAX_KEYMAP: usize = 1 << 20;
/// How old the bounding box of the outputs may get before it is read again.
const OUTPUTS_AGE: Duration = Duration::from_secs(2);
/// `wl_pointer` axis units per wheel step, as wayvnc sends them.
const STEP: f64 = 15.0;

#[derive(Debug, Default)]
struct State {
    keyboard_capable: bool,
    keymap: Option<Vec<u8>>,
    synced: u32,
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        {
            state.keyboard_capable = capabilities.contains(Capability::Keyboard);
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
        let wl_keyboard::Event::Keymap {
            format: WEnum::Value(KeymapFormat::XkbV1),
            fd,
            size,
        } = event
        else {
            return;
        };
        let size = size as usize;
        if size == 0 || size > MAX_KEYMAP {
            return;
        }
        // At offset 0 and without moving the file's offset, which the
        // compositor may share between clients.
        let mut keymap = vec![0; size];
        if File::from(fd).read_exact_at(&mut keymap, 0).is_ok() {
            state.keymap = Some(keymap);
        }
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            state.synced += 1;
        }
    }
}

delegate_noop!(State: ZwlrVirtualPointerManagerV1);
delegate_noop!(State: ignore ZwlrVirtualPointerV1);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardV1);

fn lost(e: impl std::fmt::Display) -> Error {
    Error::Injection(format!("the Wayland connection ended: {e}"))
}

/// Sends what is queued and handles what the compositor sent, without
/// waiting for more.
fn pump(connection: &Connection, queue: &mut EventQueue<State>, state: &mut State) -> Result<()> {
    use wayland_client::backend::WaylandError;
    let would_block = |e: &WaylandError| matches!(e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock);
    match connection.flush() {
        Err(e) if !would_block(&e) => return Err(lost(e)),
        _ => {}
    }
    if let Some(guard) = queue.prepare_read() {
        match guard.read() {
            Err(e) if !would_block(&e) => return Err(lost(e)),
            _ => {}
        }
    }
    queue.dispatch_pending(state).map_err(lost)?;
    Ok(())
}

/// A round trip that gives up after `limit`.
fn roundtrip(
    connection: &Connection,
    queue: &mut EventQueue<State>,
    state: &mut State,
    limit: Duration,
) -> Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let deadline = Instant::now() + limit;
    let wanted = state.synced + 1;
    connection.display().sync(&queue.handle(), ());
    loop {
        pump(connection, queue, state)?;
        if state.synced >= wanted {
            return Ok(());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Injection(
                "the Wayland compositor did not answer in time".into(),
            ));
        }
        let fd = connection.as_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        let timeout = Timespec::try_from(left).unwrap_or(Timespec {
            tv_sec: 1,
            tv_nsec: 0,
        });
        poll(&mut fds, Some(&timeout)).map_err(lost)?;
    }
}

/// Whether the compositor offers both protocols.
pub fn available() -> bool {
    let Ok(connection) = Connection::connect_to_env() else {
        return false;
    };
    let Ok((globals, queue)) = registry_queue_init::<State>(&connection) else {
        return false;
    };
    let handle = queue.handle();
    let pointer = globals.bind::<ZwlrVirtualPointerManagerV1, _, _>(&handle, 1..=2, ());
    let keyboard = globals.bind::<ZwpVirtualKeyboardManagerV1, _, _>(&handle, 1..=1, ());
    pointer.is_ok() && keyboard.is_ok()
}

/// The injector, on a connection of its own.
pub struct Wlroots {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    pointer: ZwlrVirtualPointerV1,
    keyboard: ZwpVirtualKeyboardV1,
    keys: VirtualKeys,
    buttons: BTreeSet<u32>,
    scroll: Scroll,
    /// The bounding box of the outputs and when it was read.
    outputs: ((i32, i32, u32, u32), Instant),
    start: Instant,
}

impl std::fmt::Debug for Wlroots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wlroots").finish_non_exhaustive()
    }
}

/// The bounding box of the outputs' logical rectangles.
fn outputs_box() -> Result<(i32, i32, u32, u32)> {
    let screens: Vec<_> = wayland::outputs()?.into_iter().map(|o| o.screen).collect();
    bounding_box(&screens)
        .ok_or_else(|| Error::Unsupported("the Wayland compositor has no output".into()))
}

/// A sealed memory file with `bytes`, for the compositor to map.
fn sealed(bytes: &[u8]) -> Result<File> {
    use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
    let fd = memfd_create(
        "wsf-keymap",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )
    .map_err(|e| Error::Injection(format!("memfd_create: {e}")))?;
    let mut file = File::from(fd);
    file.write_all(bytes)?;
    let seals = SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL;
    fcntl_add_seals(&file, seals)
        .map_err(|e| Error::Injection(format!("sealing the keymap: {e}")))?;
    Ok(file)
}

impl Wlroots {
    /// Connects to the compositor and creates the virtual devices. `None`
    /// when it lacks either protocol.
    pub fn connect() -> Result<Option<Wlroots>> {
        let unsupported = |what: &str, e: &dyn std::fmt::Display| {
            Error::Unsupported(format!("Wayland: {what}: {e}"))
        };
        let connection =
            Connection::connect_to_env().map_err(|e| unsupported("no connection", &e))?;
        let (globals, mut queue) = registry_queue_init::<State>(&connection)
            .map_err(|e| unsupported("no registry", &e))?;
        let handle = queue.handle();
        let pointers = globals.bind::<ZwlrVirtualPointerManagerV1, _, _>(&handle, 1..=2, ());
        let keyboards = globals.bind::<ZwpVirtualKeyboardManagerV1, _, _>(&handle, 1..=1, ());
        let (Ok(pointers), Ok(keyboards)) = (pointers, keyboards) else {
            return Ok(None);
        };
        let seat: WlSeat = globals
            .bind(&handle, 1..=7, ())
            .map_err(|e| unsupported("no seat", &e))?;
        let mut state = State::default();
        // The seat's keymap, once: later the seat's keyboard may be ours.
        roundtrip(&connection, &mut queue, &mut state, ANSWER)?;
        if state.keyboard_capable {
            let keyboard = seat.get_keyboard(&handle, ());
            roundtrip(&connection, &mut queue, &mut state, ANSWER)?;
            if keyboard.version() >= 3 {
                keyboard.release();
            }
        }
        let mut keymap = match state.keymap.take() {
            Some(keymap) => keymap,
            None => {
                tracing::info!("the Wayland seat has no keyboard; keys use a US layout");
                FALLBACK_KEYMAP.as_bytes().to_vec()
            }
        };
        if keymap.last() != Some(&0) {
            keymap.push(0);
        }
        let text = String::from_utf8_lossy(&keymap);
        let keys = VirtualKeys::new(ralt_is_level3(&text));
        let file = sealed(&keymap)?;
        let keyboard = keyboards.create_virtual_keyboard(&seat, &handle, ());
        let size = u32::try_from(keymap.len()).unwrap_or(u32::MAX);
        keyboard.keymap(KeymapFormat::XkbV1, file.as_fd(), size);
        let pointer = pointers.create_virtual_pointer(Some(&seat), &handle, ());
        // A compositor that refuses them ends the connection here.
        roundtrip(&connection, &mut queue, &mut state, ANSWER)?;
        let now = Instant::now();
        Ok(Some(Wlroots {
            connection,
            queue,
            state,
            pointer,
            keyboard,
            keys,
            buttons: BTreeSet::new(),
            scroll: Scroll::default(),
            outputs: (outputs_box()?, now),
            start: now,
        }))
    }

    /// Milliseconds since start, the clock of every request.
    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn key(&mut self, code: u32, down: bool) {
        let time = self.time();
        self.keyboard.key(time, code, u32::from(down));
        if let Some((depressed, locked)) = self.keys.key(code, down) {
            // The layout group stays the keymap's first.
            self.keyboard.modifiers(depressed, 0, locked, 0);
        }
    }

    fn button(&mut self, code: u32, down: bool) {
        let state = if down {
            self.buttons.insert(code);
            ButtonState::Pressed
        } else {
            self.buttons.remove(&code);
            ButtonState::Released
        };
        self.pointer.button(self.time(), code, state);
        self.pointer.frame();
    }

    fn bounds(&mut self) -> (i32, i32, u32, u32) {
        if self.outputs.1.elapsed() >= OUTPUTS_AGE {
            // A failure keeps the last box.
            let bbox = outputs_box().unwrap_or(self.outputs.0);
            self.outputs = (bbox, Instant::now());
        }
        self.outputs.0
    }
}

impl InputInjector for Wlroots {
    fn inject(&mut self, event: &InjectEvent) -> Result<()> {
        match *event {
            InjectEvent::Key { usage, down } => {
                let Some(code) = evdev_key(usage) else {
                    tracing::debug!("no evdev code for HID usage {usage:#x}");
                    return Ok(());
                };
                self.key(code.into(), down);
            }
            InjectEvent::Button { button, down } => self.button(evdev_button(button), down),
            InjectEvent::Scroll { dx, dy } => {
                let (x, y) = self.scroll.lines(dx, dy);
                let (vertical, horizontal) = wheel_steps(x, y);
                let time = self.time();
                let axes = [
                    (Axis::VerticalScroll, vertical),
                    (Axis::HorizontalScroll, horizontal),
                ];
                let mut sent = false;
                for (axis, steps) in axes.into_iter().filter(|a| a.1 != 0) {
                    if !sent {
                        self.pointer.axis_source(AxisSource::Wheel);
                        sent = true;
                    }
                    self.pointer
                        .axis_discrete(time, axis, f64::from(steps) * STEP, steps);
                }
                if sent {
                    self.pointer.frame();
                }
            }
            InjectEvent::MoveTo { x, y } => {
                let (x, y, width, height) = absolute_in(self.bounds(), x, y);
                self.pointer
                    .motion_absolute(self.time(), x, y, width, height);
                self.pointer.frame();
            }
        }
        pump(&self.connection, &mut self.queue, &mut self.state)
    }
}

impl Drop for Wlroots {
    /// Releases every key and button still held, then removes the devices.
    fn drop(&mut self) {
        for code in self.keys.release_all() {
            self.keyboard.key(self.time(), code, 0);
        }
        self.keyboard.modifiers(0, 0, self.keys.locked(), 0);
        for code in std::mem::take(&mut self.buttons) {
            self.pointer
                .button(self.time(), code, ButtonState::Released);
            self.pointer.frame();
        }
        self.keyboard.destroy();
        self.pointer.destroy();
        // A compositor drops what it has not read when the connection
        // closes (libwayland-server handles the hang-up first), so it must
        // have answered before this one goes.
        if let Err(e) = roundtrip(&self.connection, &mut self.queue, &mut self.state, ANSWER) {
            tracing::debug!("releasing the wlroots devices: {e}");
        }
    }
}
