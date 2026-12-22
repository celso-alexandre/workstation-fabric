//! Waking the display, keeping it awake on wlroots compositors, and whether
//! somebody is at this computer. Every desktop has its own way, and none tells
//! for sure beforehand that it is the right one, so what answers is taken.
//!
//! Injected input alone wakes the display on KDE Plasma, but not on sway,
//! Hyprland and in an Xfce session on X11 (tried in virtual machines).

use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ashpd::zbus::{self, Variant};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1;
use wayland_protocols::wp::idle_inhibit::zv1::client::zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1;
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1;
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_v1::{
    self, Mode, ZwlrOutputPowerV1,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1;
use wsf_core::{Error, Result};
use x11rb::protocol::dpms::{ConnectionExt as _, DPMSMode};
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::rust_connection::RustConnection;

use super::capture::lock::LockWatch;
use super::wlroots::{ANSWER, State, bind, open, pump, roundtrip};
use super::{PORTAL_CHECK, SessionKind, ask_portal, bus, desktop, no_session, os_error, session};

const DISPLAY_CONFIG: (&str, &str) = (
    "org.gnome.Mutter.DisplayConfig",
    "/org/gnome/Mutter/DisplayConfig",
);
const IDLE_MONITOR: (&str, &str) = (
    "org.gnome.Mutter.IdleMonitor",
    "/org/gnome/Mutter/IdleMonitor/Core",
);

/// After this long without input the compositor says so.
const QUIET: Duration = Duration::from_secs(5);

/// Turns the display on.
pub fn wake_display() -> Result<()> {
    match session() {
        Some(SessionKind::X11) => x11_on(),
        Some(SessionKind::Wayland) if desktop::is_kde() => kscreen_on(),
        Some(SessionKind::Wayland) => match outputs_on()? {
            true => Ok(()),
            false => mutter_on().ok_or_else(|| {
                Error::Unsupported("this desktop gives no app a way to turn the display on".into())
            }),
        },
        None => Err(no_session()),
    }
}

/// GNOME. It does it while the screen is locked too.
fn mutter_on() -> Option<()> {
    let (name, path) = DISPLAY_CONFIG;
    ask_portal(async || {
        let on = Variant::from(0i32);
        let set = Some("org.freedesktop.DBus.Properties");
        bus()
            .await?
            .call_method(Some(name), path, set, "Set", &(name, "PowerSaveMode", on))
            .await?;
        Ok(())
    })
}

/// KDE Plasma's own tool. Simulated activity on the bus does not do it there.
fn kscreen_on() -> Result<()> {
    let failed = |e: &dyn std::fmt::Display| os_error("kscreen-doctor", e);
    let mut tool = Command::new("kscreen-doctor")
        .args(["--dpms", "on"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| failed(&e))?;
    let deadline = Instant::now() + PORTAL_CHECK;
    loop {
        match tool.try_wait().map_err(|e| failed(&e))? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(failed(&status)),
            // It turns the display on, but does not always end after that.
            None if Instant::now() >= deadline => {
                let _ = tool.kill();
                let _ = tool.wait();
                return Ok(());
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Turns every output on through wlr-output-power-management (sway, Hyprland
/// and others). `false`: the compositor does not have it.
fn outputs_on() -> Result<bool> {
    let (connection, mut queue, mut state) = open()?;
    let Some(manager) = bind::<ZwlrOutputPowerManagerV1>(&queue, &state, 1..=1) else {
        return Ok(false);
    };
    let outputs: Vec<_> = (state.outputs.iter())
        .filter_map(|o| o.proxy.clone())
        .collect();
    for output in &outputs {
        let power = manager.get_output_power(output, &queue.handle(), ());
        power.set_mode(Mode::On);
    }
    roundtrip(&connection, &mut queue, &mut state, ANSWER)?;
    match state.power_refused {
        n if n > 0 && n == outputs.len() => Err(Error::Unsupported(
            "the Wayland compositor lets another program turn the displays on and off".into(),
        )),
        _ => Ok(true),
    }
}

fn x11() -> Result<(RustConnection, xproto::Window)> {
    use x11rb::connection::Connection as _;
    let (connection, screen) =
        RustConnection::connect(None).map_err(|e| os_error("cannot open the X display", e))?;
    let root = connection.setup().roots.get(screen).map(|s| s.root);
    let root = root.ok_or_else(|| os_error("X display", "no such screen"))?;
    Ok((connection, root))
}

/// The X server's own screen saver, and DPMS where it is on.
fn x11_on() -> Result<()> {
    let (connection, _) = x11()?;
    let failed = |e: &dyn std::fmt::Display| os_error("waking the X display", e);
    connection
        .force_screen_saver(xproto::ScreenSaver::RESET)
        .map_err(|e| failed(&e))?
        .check()
        .map_err(|e| failed(&e))?;
    // An error is a server without the extension.
    let dpms = connection.dpms_info().ok().and_then(|c| c.reply().ok());
    if dpms.is_some_and(|dpms| dpms.state) {
        connection
            .dpms_force_level(DPMSMode::ON)
            .map_err(|e| failed(&e))?
            .check()
            .map_err(|e| failed(&e))?;
    }
    Ok(())
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ZwpIdleInhibitManagerV1);
delegate_noop!(State: ZwpIdleInhibitorV1);
delegate_noop!(State: ZwlrOutputPowerManagerV1);
delegate_noop!(State: ExtIdleNotifierV1);

impl Dispatch<ZwlrOutputPowerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_output_power_v1::Event::Failed = event {
            state.power_refused += 1;
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.quiet_since = match event {
            ext_idle_notification_v1::Event::Idled => state.read_at.or(Some(Instant::now())),
            _ => None,
        };
    }
}

/// Keeps the display of a wlroots compositor awake while the connection lives.
/// The Inhibit portal of those desktops usually answers and does nothing. The
/// surface shows nothing and has no role: sway and Hyprland count such a one as
/// visible. `None` on other compositors.
pub(super) fn inhibitor() -> Option<Connection> {
    if session() != Some(SessionKind::Wayland) {
        return None;
    }
    let (connection, mut queue, mut state) = open().ok()?;
    let has = |interface: &str| state.global(interface).is_some();
    // KWin and Mutter have neither, and their portal works.
    if !has(ZwlrVirtualPointerManagerV1::interface().name)
        && !has(ZwlrOutputPowerManagerV1::interface().name)
    {
        return None;
    }
    let manager = bind::<ZwpIdleInhibitManagerV1>(&queue, &state, 1..=1)?;
    let surface = bind::<WlCompositor>(&queue, &state, 1..=4)?.create_surface(&queue.handle(), ());
    manager.create_inhibitor(&surface, &queue.handle(), ());
    roundtrip(&connection, &mut queue, &mut state, ANSWER).ok()?;
    Some(connection)
}

/// Whether somebody is at this computer.
pub struct Presence {
    locked: Arc<AtomicBool>,
    _watch: Option<LockWatch>,
    idle: Idle,
}

/// Who says since when there was no input.
enum Idle {
    Mutter(zbus::Connection),
    Compositor(Box<Mutex<Notifier>>),
    X11,
    Unknown,
}

impl Presence {
    /// May wait some seconds for the desktop.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Presence {
        let locked = Arc::new(AtomicBool::new(false));
        let tell = locked.clone();
        let watch = LockWatch::start(move |is| tell.store(is, Ordering::Relaxed))
            .inspect_err(|e| tracing::debug!("cannot watch the screen lock: {e}"));
        let mutter = ask_portal(async || {
            let bus = bus().await?;
            mutter_idle(&bus).await?;
            Ok(bus)
        });
        let idle = match (mutter, session()) {
            (Some(bus), _) => Idle::Mutter(bus),
            (None, Some(SessionKind::X11)) => Idle::X11,
            (None, Some(SessionKind::Wayland)) => match Notifier::start() {
                Some(notifier) => Idle::Compositor(Box::new(Mutex::new(notifier))),
                None => Idle::Unknown,
            },
            (None, None) => Idle::Unknown,
        };
        Presence {
            locked,
            _watch: watch.ok(),
            idle,
        }
    }

    /// Whether the screen is locked, as far as the desktop tells.
    pub fn locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }

    /// Since the last input of any kind, injected or not. `None` where nothing
    /// says so without counting what keeps the display awake as input.
    pub fn idle(&self) -> Option<Duration> {
        match &self.idle {
            Idle::Mutter(bus) => ask_portal(async || mutter_idle(bus).await),
            Idle::Compositor(notifier) => {
                let mut notifier = notifier.lock().unwrap_or_else(PoisonError::into_inner);
                notifier.idle()
            }
            Idle::X11 => {
                let (connection, root) = x11().ok()?;
                let info = connection.screensaver_query_info(root).ok()?.reply().ok()?;
                Some(Duration::from_millis(info.ms_since_user_input.into()))
            }
            Idle::Unknown => None,
        }
    }
}

async fn mutter_idle(bus: &zbus::Connection) -> ashpd::Result<Duration> {
    let (name, path) = IDLE_MONITOR;
    let answer = bus.call_method(Some(name), path, Some(name), "GetIdletime", &());
    let ms: u64 = answer.await?.body().deserialize()?;
    Ok(Duration::from_millis(ms))
}

/// What the compositor says about input, from ext-idle-notify.
struct Notifier {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    /// Until then silence means that it has not had the time to say anything.
    knows_at: Instant,
}

impl Notifier {
    /// `None` without version 2, whose notification ignores idle inhibitors.
    /// With version 1 our own inhibitor would look like input, and two devices
    /// would keep each other awake for ever.
    fn start() -> Option<Notifier> {
        let (connection, mut queue, mut state) = open().ok()?;
        let notifier = bind::<ExtIdleNotifierV1>(&queue, &state, 2..=2)?;
        let seat = bind::<WlSeat>(&queue, &state, 1..=7)?;
        let quiet = QUIET.as_millis() as u32;
        notifier.get_input_idle_notification(quiet, &seat, &queue.handle(), ());
        roundtrip(&connection, &mut queue, &mut state, ANSWER).ok()?;
        state.read_at = Some(Instant::now());
        Some(Notifier {
            connection,
            queue,
            state,
            knows_at: Instant::now() + QUIET + Duration::from_secs(1),
        })
    }

    /// The news is only read here, so it may be as old as the last reading:
    /// that is taken, because too long a time is the safe mistake.
    fn idle(&mut self) -> Option<Duration> {
        pump(&self.connection, &mut self.queue, &mut self.state).ok()?;
        self.state.read_at = Some(Instant::now());
        match self.state.quiet_since {
            Some(at) => Some(at.elapsed() + QUIET),
            None if Instant::now() < self.knows_at => None,
            None => Some(Duration::ZERO),
        }
    }
}
