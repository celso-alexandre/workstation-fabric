//! Input on wlroots compositors (sway, Hyprland, labwc, niri, river,
//! Wayfire) through the virtual pointer (`zwlr_virtual_pointer_manager_v1`)
//! and virtual keyboard (`zwp_virtual_keyboard_manager_v1`) protocols
//! (DECISIONS.md D67), used when no RemoteDesktop portal answers. They ask
//! nobody: the `control` permission is the gate on this device.
//!
//! The keyboard gets the seat's own keymap, taken once at start, or a
//! keymap of includes when the seat has no keyboard. The compositor derives
//! no modifier state from a virtual keyboard's keys, so the injector sends
//! it ([`VirtualKeys`]). Caps Lock and Num Lock start as the seat reports
//! them, which compositors do only to the client with the keyboard focus:
//! `wsf` has no window, so in practice they start off. Pointer positions
//! are absolute over the bounding box of the outputs, the units of
//! [`super::screens`], which this connection follows itself.
//!
//! Every wait for the compositor is bounded ([`roundtrip`]): a compositor
//! that stops answering makes a call fail, never hang.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_keyboard::{self, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::{Axis, AxisSource, ButtonState};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;
use wsf_core::kvm::{InjectEvent, InputInjector};
use wsf_core::{Error, Result};

use self::protocol::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1;
use self::protocol::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1;
use super::wayland::{self, OutputState};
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

/// How long the compositor may take to answer.
pub(super) const ANSWER: Duration = Duration::from_secs(2);
/// Largest seat keymap taken; real ones are tens of kilobytes.
const MAX_KEYMAP: usize = 1 << 20;
/// `wl_pointer` axis units per wheel step, as wayvnc sends them.
const STEP: f64 = 15.0;

/// What this connection knows: the globals, the outputs and the seat's
/// keyboard as it was at start.
#[derive(Debug, Default)]
pub(super) struct State {
    /// Name, interface and version of the globals other than outputs.
    registry: Option<WlRegistry>,
    globals: Vec<(u32, String, u32)>,
    pub(super) outputs: Vec<OutputState>,
    /// The xdg-output manager and its global's name.
    xdg_outputs: Option<(u32, ZxdgOutputManagerV1)>,
    keyboard_capable: bool,
    keymap: Option<Vec<u8>>,
    /// The seat keyboard's locked modifiers, if it said.
    locked: Option<u32>,
    synced: u32,
    /// For [`super::awake`]: outputs that refused to change their power, since
    /// when the compositor said that there was no input for a while, and when
    /// it was last listened to.
    pub(super) power_refused: usize,
    pub(super) quiet_since: Option<Instant>,
    pub(super) read_at: Option<Instant>,
}

impl State {
    pub(super) fn global(&self, interface: &str) -> Option<(u32, u32)> {
        let found = self.globals.iter().find(|g| g.1 == interface);
        found.map(|g| (g.0, g.2))
    }

    /// The bounding box of the outputs' logical rectangles.
    fn bounds(&self) -> Option<(i32, i32, u32, u32)> {
        let screens: Vec<_> = self
            .outputs
            .iter()
            .filter_map(|o| Some(o.output()?.screen))
            .collect();
        bounding_box(&screens)
    }
}

/// Follows the globals, so outputs that come and go are tracked.
impl Dispatch<WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_output" => {
                    let output: WlOutput = registry.bind(name, version.min(4), handle, name);
                    let xdg = (state.xdg_outputs.as_ref())
                        .map(|(_, m)| m.get_xdg_output(&output, handle, name));
                    state.outputs.push(OutputState::new(name, output, xdg));
                }
                "zxdg_output_manager_v1" => {
                    let manager: ZxdgOutputManagerV1 =
                        registry.bind(name, version.min(3), handle, ());
                    for output in state.outputs.iter_mut().filter(|o| o.xdg.is_none()) {
                        let proxy = output.proxy.as_ref();
                        output.xdg = proxy.map(|p| manager.get_xdg_output(p, handle, output.name));
                    }
                    state.xdg_outputs = Some((name, manager));
                }
                _ => state.globals.push((name, interface, version)),
            },
            wl_registry::Event::GlobalRemove { name } => {
                for output in state.outputs.iter().filter(|o| o.name == name) {
                    output.release();
                }
                state.outputs.retain(|o| o.name != name);
                if let Some((_, manager)) = state.xdg_outputs.take_if(|(global, _)| *global == name)
                {
                    manager.destroy();
                }
                state.globals.retain(|g| g.0 != name);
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
            output.output_event(event);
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
            output.xdg_event(event);
        }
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
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(KeymapFormat::XkbV1),
                fd,
                size,
            } => {
                let size = size as usize;
                if size == 0 || size > MAX_KEYMAP {
                    return;
                }
                // At offset 0 and without moving the file's offset, which
                // the compositor may share between clients.
                let mut keymap = vec![0; size];
                if File::from(fd).read_exact_at(&mut keymap, 0).is_ok() {
                    state.keymap = Some(keymap);
                }
            }
            wl_keyboard::Event::Modifiers { mods_locked, .. } => state.locked = Some(mods_locked),
            _ => {}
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
delegate_noop!(State: ZxdgOutputManagerV1);

fn lost(e: impl std::fmt::Display) -> Error {
    Error::Injection(format!("the Wayland connection ended: {e}"))
}

/// Sends what is queued and handles what the compositor sent, without
/// waiting for more.
pub(super) fn pump(
    connection: &Connection,
    queue: &mut EventQueue<State>,
    state: &mut State,
) -> Result<()> {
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
pub(super) fn roundtrip(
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

/// A connection with its globals and outputs, each wait bounded. The
/// registry stays bound, so later outputs arrive with [`pump`].
pub(super) fn open() -> Result<(Connection, EventQueue<State>, State)> {
    let connection = Connection::connect_to_env()
        .map_err(|e| Error::Unsupported(format!("Wayland: no connection: {e}")))?;
    let mut queue = connection.new_event_queue();
    let mut state = State {
        registry: Some(connection.display().get_registry(&queue.handle(), ())),
        ..State::default()
    };
    // The globals, then what the outputs and the seat say.
    roundtrip(&connection, &mut queue, &mut state, ANSWER)?;
    roundtrip(&connection, &mut queue, &mut state, ANSWER)?;
    Ok((connection, queue, state))
}

/// Binds the global `interface` in `versions`.
pub(super) fn bind<I: Proxy + 'static>(
    queue: &EventQueue<State>,
    state: &State,
    versions: std::ops::RangeInclusive<u32>,
) -> Option<I>
where
    State: Dispatch<I, ()>,
{
    let name = I::interface().name;
    let (global, version) = state.global(name)?;
    let version = version.min(*versions.end());
    if version < *versions.start() {
        return None;
    }
    let registry = state.registry.as_ref()?;
    Some(registry.bind(global, version, &queue.handle(), ()))
}

/// The outputs, read with every wait bounded.
pub(super) fn outputs() -> Result<Vec<wayland::Output>> {
    let (_, _, state) = open()?;
    Ok(state
        .outputs
        .iter()
        .filter_map(OutputState::output)
        .collect())
}

/// Whether the compositor offers both protocols.
pub fn available() -> bool {
    open().is_ok_and(|(_, _, state)| {
        state
            .global(ZwlrVirtualPointerManagerV1::interface().name)
            .is_some()
            && state
                .global(ZwpVirtualKeyboardManagerV1::interface().name)
                .is_some()
    })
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
    start: Instant,
}

impl std::fmt::Debug for Wlroots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wlroots").finish_non_exhaustive()
    }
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
        let (connection, mut queue, mut state) = open()?;
        let handle = queue.handle();
        let pointers = bind::<ZwlrVirtualPointerManagerV1>(&queue, &state, 1..=2);
        let keyboards = bind::<ZwpVirtualKeyboardManagerV1>(&queue, &state, 1..=1);
        let (Some(pointers), Some(keyboards)) = (pointers, keyboards) else {
            return Ok(None);
        };
        let seat = bind::<WlSeat>(&queue, &state, 1..=7)
            .ok_or_else(|| Error::Unsupported("Wayland: no seat".into()))?;
        if state.bounds().is_none() {
            return Err(Error::Unsupported(
                "the Wayland compositor has no output".into(),
            ));
        }
        // The seat's keymap (and maybe its locks), once: later the seat's
        // keyboard may be ours.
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
        let keys = VirtualKeys::new(ralt_is_level3(&text), state.locked.unwrap_or(0));
        let file = sealed(&keymap)?;
        let keyboard = keyboards.create_virtual_keyboard(&seat, &handle, ());
        let size = u32::try_from(keymap.len()).unwrap_or(u32::MAX);
        keyboard.keymap(KeymapFormat::XkbV1, file.as_fd(), size);
        if keys.locked() != 0 {
            keyboard.modifiers(0, 0, keys.locked(), 0);
        }
        let pointer = pointers.create_virtual_pointer(Some(&seat), &handle, ());
        // A compositor that refuses them ends the connection here.
        roundtrip(&connection, &mut queue, &mut state, ANSWER)?;
        Ok(Some(Wlroots {
            connection,
            queue,
            state,
            pointer,
            keyboard,
            keys,
            buttons: BTreeSet::new(),
            scroll: Scroll::default(),
            start: Instant::now(),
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
                // Outputs that came or went since the last event first, so
                // that motion resumes once one is back.
                pump(&self.connection, &mut self.queue, &mut self.state)?;
                let Some(bounds) = self.state.bounds() else {
                    return Err(Error::Injection(
                        "the Wayland compositor has no output now".into(),
                    ));
                };
                let (x, y, width, height) = absolute_in(bounds, x, y);
                self.pointer
                    .motion_absolute(self.time(), x, y, width, height);
                self.pointer.frame();
            }
        }
        pump(&self.connection, &mut self.queue, &mut self.state)
    }
}

#[cfg(test)]
impl Wlroots {
    /// Relative motion, which a real mouse gives and peers never send.
    pub fn push(&mut self, dx: f64, dy: f64) {
        self.pointer.motion(self.time(), dx, dy);
        self.pointer.frame();
        pump(&self.connection, &mut self.queue, &mut self.state).unwrap();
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
