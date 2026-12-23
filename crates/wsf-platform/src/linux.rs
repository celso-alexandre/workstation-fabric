//! Linux adapters: screens, input injection, streaming displays (`host`,
//! Wayland only) and showing displays of peers (`viewer`, Wayland with
//! NVDEC or VA-API). The session type picks the
//! path at runtime:
//!
//! - Wayland (GNOME 45+, KDE Plasma 6.1+): the xdg-desktop-portal
//!   RemoteDesktop session (`ashpd`) hands over an EI socket, and input is
//!   emulated over EI (`reis`). The session runs on its own thread; screens
//!   are the regions of its absolute pointer device, in logical pixels, or
//!   without it the outputs' logical rectangles.
//! - Wayland without that portal (sway, Hyprland and other wlroots
//!   compositors): the wlroots virtual pointer and keyboard protocols
//!   (`wlroots`), with the outputs' logical rectangles as screens (D67).
//! - X11: XTest for input and RandR for screens (`x11rb`), in X pixels.
//!
//! Controlling peers from Linux is in `capture`, the clipboard in `clipboard`.
//!
//! Verification: input and the clipboard ran on five desktops in virtual
//! machines; the PipeWire client ran against a private daemon, NVENC and
//! NVDEC on a GPU through WSL2, all with generated pictures, and the viewer's
//! window on the CPU. Never run on a real computer. See docs/PROGRESS.md. Pure logic lives in
//! `linux_state`, `spa`, `convert` and `h264` and is tested on every OS.

mod audio;
mod awake;
mod bar;
mod capture;
mod clipboard;
#[cfg(test)]
mod compositor_tests;
mod cuda;
mod desktop;
mod extra_output;
mod host;
mod keys;
mod library;
mod mapping;
mod nvdec;
mod nvenc;
mod pipewire;
mod present;
mod vaapi;
#[cfg(test)]
mod video_tests;
mod viewer;
mod wayland;
mod wlroots;
mod x11_host;
mod x11_window;
mod x11_windows;

pub use audio::audio_host;
pub use awake::{Presence, wake_display};
pub use capture::{Capture, warp_cursor};
pub use clipboard::clipboard;
pub use desktop::{desktop, notify};
pub use host::display_host;
pub use keys::key_store;
pub use viewer::display_viewer;

use std::collections::BTreeSet;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use ashpd::desktop::inhibit::{InhibitFlags, InhibitOptions, InhibitProxy};
use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::{PersistMode, Request, ResponseError, Session};
use futures_util::StreamExt;
use reis::ei;
use reis::event::{Connection as EiConnection, Device, DeviceCapability, EiEvent};
use reis::tokio::EiConvertEventStream;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, watch};
use wsf_core::kvm::{InjectEvent, InputInjector};
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};
use x11rb::connection::Connection as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use crate::Permission;
use crate::linux_state::{
    Regions, SessionKind, TOKEN_FILE, evdev_button, evdev_key, mark_primary, read_token,
    region_screens, session_kind, to_i16, wheel_clicks, write_token, x_button, x_keycode,
};
use crate::macos_state::Scroll;
use capture::lock::LockWatch;

/// Events queued for the portal thread beyond which `inject` fails.
const INJECT_QUEUE: usize = 1024;

/// How long the compositor may take to offer the EI devices after the
/// permission is granted.
const EI_READY: Duration = Duration::from_secs(10);

/// Between the releases of keys. KDE Plasma 6.8 kept Shift down in 7 of 300
/// tries when Ctrl, Shift and Alt went up within half a millisecond, as they do
/// after the emergency hotkey, and in none of 300 with this.
const KEY_UP: Duration = Duration::from_millis(3);

/// How long a portal may take to answer where no user is asked.
const PORTAL_CHECK: Duration = Duration::from_secs(5);

/// How long the news that the screen was locked may take after a session ended
/// because of it (GNOME: 10 ms before). Not longer: a user may end a session
/// and lock the screen a moment later.
const LOCK_NEWS: Duration = Duration::from_millis(500);

/// How long after the screen was unlocked a portal is asked again. GNOME
/// refuses until then, and forgets the stored permission over the question.
const UNLOCKED: Duration = Duration::from_secs(1);

const NO_PORTAL: &str =
    "this Wayland compositor has no RemoteDesktop portal (GNOME and KDE have one)";

const NO_WLROOTS: &str = "nor the wlroots virtual pointer and keyboard protocols (sway, Hyprland and other wlroots compositors have them)";

fn session() -> Option<SessionKind> {
    let var = |key| std::env::var(key).ok();
    session_kind(
        var("XDG_SESSION_TYPE").as_deref(),
        var("WAYLAND_DISPLAY").as_deref(),
        var("DISPLAY").as_deref(),
    )
}

fn no_session() -> Error {
    Error::Unsupported("no graphical session (neither WAYLAND_DISPLAY nor DISPLAY is set)".into())
}

fn os_error(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Io(std::io::Error::other(format!("{what}: {e}")))
}

/// This device's screens: X11 monitors, or on Wayland the regions of the
/// running remote desktop session, else the outputs (with `--no-inject`).
pub fn screens() -> Result<Vec<ScreenInfo>> {
    match session() {
        Some(SessionKind::X11) => x11_screens(),
        Some(SessionKind::Wayland) => session_screens().unwrap_or_else(output_screens),
        None => Err(no_session()),
    }
}

/// The outputs' logical rectangles, which a viewer can choose from. Input
/// injection, which starts the session, is in the same units on GNOME and
/// KDE.
fn output_screens() -> Result<Vec<ScreenInfo>> {
    let outputs = wayland::outputs()?;
    let mut screens: Vec<ScreenInfo> = outputs.into_iter().map(|o| o.screen).collect();
    if screens.is_empty() {
        return Err(Error::Unsupported(
            "the Wayland compositor has no output".into(),
        ));
    }
    mark_primary(&mut screens);
    Ok(screens)
}

/// Injects through XTest on X11, or through a RemoteDesktop portal session
/// on Wayland. On Wayland this starts the session and blocks until the user
/// answers the permission dialog (none appears with a valid restore token
/// in `home`). A Wayland compositor without the portal gets the wlroots
/// virtual devices if it has them.
pub fn injector(home: &Path) -> Result<Box<dyn InputInjector>> {
    let inner = any_injector(home)?;
    Ok(Box::new(NoRepeats {
        inner,
        down: BTreeSet::new(),
    }))
}

/// Peers send a held key again and again, as their systems do. This desktop
/// repeats a held key by itself, so it gets each press once.
#[derive(Debug)]
struct NoRepeats {
    inner: Box<dyn InputInjector>,
    down: BTreeSet<u16>,
}

impl InputInjector for NoRepeats {
    fn inject(&mut self, event: &InjectEvent) -> Result<()> {
        let again = match *event {
            InjectEvent::Key { usage, down: true } => !self.down.insert(usage),
            InjectEvent::Key { usage, down: false } => {
                self.down.remove(&usage);
                false
            }
            _ => false,
        };
        match again {
            true => Ok(()),
            false => self.inner.inject(event),
        }
    }
}

fn any_injector(home: &Path) -> Result<Box<dyn InputInjector>> {
    match session() {
        Some(SessionKind::X11) => Ok(Box::new(X11Injector::connect()?)),
        Some(SessionKind::Wayland) => match wayland_injector(home) {
            Err(Error::Unsupported(portal)) => match wlroots::Wlroots::connect()? {
                Some(injector) => {
                    tracing::info!(
                        "input through the wlroots virtual pointer and keyboard ({portal})"
                    );
                    Ok(Box::new(injector))
                }
                None => Err(Error::Unsupported(format!("{portal}, {NO_WLROOTS}"))),
            },
            other => other,
        },
        None => Err(no_session()),
    }
}

/// What injection and streaming need in this session and whether it is there.
pub fn permissions() -> Vec<Permission> {
    let needed_for = "being controlled by a peer";
    let (name, granted) = match session() {
        Some(SessionKind::X11) => (
            "an X display with the XTEST extension (X11 session)",
            X11Injector::connect().is_ok(),
        ),
        Some(SessionKind::Wayland) => match portal_available() {
            false if wlroots::available() => (
                "the wlroots virtual pointer and keyboard protocols (Wayland session; they ask nobody, the control permission is the gate)",
                true,
            ),
            granted => (
                "the xdg-desktop-portal RemoteDesktop portal, version 2 with keyboard and pointer, or the wlroots virtual pointer and keyboard (Wayland session)",
                granted,
            ),
        },
        None => ("a graphical session (WAYLAND_DISPLAY or DISPLAY)", false),
    };
    let mut permissions = vec![Permission {
        name,
        granted,
        needed_for,
    }];
    permissions.extend(host::permissions());
    permissions
}

#[derive(Debug)]
struct X11Injector {
    conn: RustConnection,
    root: xproto::Window,
    scroll: Scroll,
}

fn inject_error(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Injection(format!("{what}: {e}"))
}

impl X11Injector {
    fn connect() -> Result<Self> {
        let (conn, screen) =
            RustConnection::connect(None).map_err(|e| os_error("cannot open the X display", e))?;
        let root = conn
            .setup()
            .roots
            .get(screen)
            .map(|s| s.root)
            .ok_or_else(|| os_error("X display", "no such screen"))?;
        conn.xtest_get_version(2, 2)
            .map_err(|e| Error::Unsupported(format!("X server without XTEST: {e}")))?
            .reply()
            .map_err(|e| Error::Unsupported(format!("X server without XTEST: {e}")))?;
        Ok(X11Injector {
            conn,
            root,
            scroll: Scroll::default(),
        })
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<()> {
        self.conn
            .xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.root, x, y, 0)
            .map_err(|e| inject_error("XTestFakeInput", e))?;
        Ok(())
    }

    fn press(&self, down: bool, press: u8, release: u8, detail: u8) -> Result<()> {
        self.fake(if down { press } else { release }, detail, 0, 0)
    }
}

impl InputInjector for X11Injector {
    fn inject(&mut self, event: &InjectEvent) -> Result<()> {
        use xproto::{
            BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
            MOTION_NOTIFY_EVENT,
        };
        match *event {
            InjectEvent::Key { usage, down } => {
                let Some(code) = x_keycode(usage) else {
                    tracing::debug!("no X keycode for HID usage {usage:#x}");
                    return Ok(());
                };
                self.press(down, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, code)?;
            }
            InjectEvent::Button { button, down } => {
                let button = x_button(button);
                self.press(down, BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, button)?;
            }
            InjectEvent::Scroll { dx, dy } => {
                let (x, y) = self.scroll.lines(dx, dy);
                for (button, clicks) in wheel_clicks(x, y) {
                    for _ in 0..clicks {
                        self.fake(BUTTON_PRESS_EVENT, button, 0, 0)?;
                        self.fake(BUTTON_RELEASE_EVENT, button, 0, 0)?;
                    }
                }
            }
            // Detail 0: absolute, on the root window.
            InjectEvent::MoveTo { x, y } => {
                self.fake(MOTION_NOTIFY_EVENT, 0, to_i16(x), to_i16(y))?;
            }
        }
        self.conn
            .flush()
            .map_err(|e| inject_error("X connection", e))?;
        // Errors of these requests arrive as events; drop them so they do
        // not pile up unread.
        while let Ok(Some(_)) = self.conn.poll_for_event() {}
        Ok(())
    }
}

/// RandR 1.5 monitors, or the root window as one screen without them.
// ponytail: a new X connection per call (polled every 2 s); keep one open
// if that ever shows up in profiles.
fn x11_screens() -> Result<Vec<ScreenInfo>> {
    let (conn, screen) =
        RustConnection::connect(None).map_err(|e| os_error("cannot open the X display", e))?;
    let root = conn
        .setup()
        .roots
        .get(screen)
        .ok_or_else(|| os_error("X display", "no such screen"))?;
    let (window, width, height) = (root.root, root.width_in_pixels, root.height_in_pixels);
    let monitors = conn
        .randr_query_version(1, 5)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|_| conn.randr_get_monitors(window, true).ok()?.reply().ok())
        .map(|r| r.monitors)
        .unwrap_or_default();
    let mut screens: Vec<ScreenInfo> = monitors
        .iter()
        .filter(|m| m.width > 0 && m.height > 0)
        .map(|m| ScreenInfo {
            x: m.x.into(),
            y: m.y.into(),
            width: m.width.into(),
            height: m.height.into(),
            // X pixels are the pointer units.
            scale_milli: 1000,
            primary: m.primary,
        })
        .collect();
    if screens.is_empty() {
        screens.push(ScreenInfo {
            x: 0,
            y: 0,
            width: width.into(),
            height: height.into(),
            scale_milli: 1000,
            primary: true,
        });
    }
    mark_primary(&mut screens);
    Ok(screens)
}

/// Whether an X11 monitor still has exactly this place and size.
fn monitor_is_there(monitor: &ScreenInfo) -> bool {
    let place = |s: &ScreenInfo| (s.x, s.y, s.width, s.height);
    let screens = x11_screens().unwrap_or_default();
    screens.iter().any(|s| place(s) == place(monitor))
}

/// Screens of the remote desktop session: `None` while there is none.
static SESSION_SCREENS: Mutex<Option<Regions>> = Mutex::new(None);

fn set_session_screens(screens: Option<Regions>) {
    *SESSION_SCREENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = screens;
}

/// Clears the session screens when a session ends, panics in `ashpd` or
/// `reis` included.
struct ClearScreensOnExit;

impl Drop for ClearScreensOnExit {
    fn drop(&mut self) {
        set_session_screens(None);
    }
}

/// The same with the names for screen casts; none without a session.
fn session_regions() -> Regions {
    SESSION_SCREENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
        .unwrap_or_default()
}

/// `None` while the session is not running.
fn session_screens() -> Option<Result<Vec<ScreenInfo>>> {
    match SESSION_SCREENS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|regions| regions.screens.as_slice())
    {
        Some([]) => Some(Err(Error::Injection(
            "the remote desktop session has no absolute pointer region".into(),
        ))),
        Some(screens) => Some(Ok(screens.to_vec())),
        None => None,
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

/// A connection of its own for each portal session. `ashpd` runs zbus on
/// `async-io` (GPUI's Linux backend needs that, D38), with zbus's own executor
/// thread, so its shared connection no longer dies with the tokio runtime
/// that opened it, as it did on zbus's tokio runtime; a connection per call
/// keeps the sessions independent anyway.
async fn bus() -> ashpd::Result<ashpd::zbus::Connection> {
    Ok(ashpd::zbus::Connection::session().await?)
}

/// Asks a portal something without a dialog. `None`: no answer in time.
fn ask_portal<T: Send>(question: impl AsyncFnOnce() -> ashpd::Result<T> + Send) -> Option<T> {
    let ask = || {
        let answer = async { tokio::time::timeout(PORTAL_CHECK, question()).await };
        runtime().ok()?.block_on(answer).ok()?.ok()
    };
    // Its own thread: the caller may already be inside a tokio runtime.
    std::thread::scope(|s| s.spawn(ask).join().ok().flatten())
}

/// Keeps the screen saver and the display timeout away until it is dropped:
/// on wlroots compositors with an idle inhibitor, elsewhere, and suspend too,
/// through the Inhibit portal (GNOME, KDE; D46).
pub struct KeepAwake {
    request: Option<Request<()>>,
    /// Either inhibition ends when its connection closes.
    _bus: Option<ashpd::zbus::Connection>,
    _inhibitor: Option<wayland_client::Connection>,
}

/// Keeps the display on and the system awake while the result lives.
pub fn keep_awake(reason: &str) -> Result<KeepAwake> {
    if let Some(inhibitor) = awake::inhibitor() {
        return Ok(KeepAwake {
            request: None,
            _bus: None,
            _inhibitor: Some(inhibitor),
        });
    }
    let reason = reason.to_owned();
    let held = ask_portal(async move || {
        let bus = bus().await?;
        let proxy = InhibitProxy::with_connection(bus.clone()).await?;
        let flags = InhibitFlags::IDLE | InhibitFlags::SUSPEND;
        let options = InhibitOptions::default().set_reason(reason.as_str());
        Ok((proxy.inhibit(None, flags, options).await?, bus))
    });
    let (request, bus) = held.ok_or_else(|| {
        Error::Unsupported("keeping the display awake: no Inhibit portal answered".into())
    })?;
    Ok(KeepAwake {
        request: Some(request),
        _bus: Some(bus),
        _inhibitor: None,
    })
}

impl KeepAwake {
    /// Nothing to repeat here: the inhibition holds by itself.
    pub fn renew(&self) -> bool {
        false
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            ask_portal(async move || request.close().await);
        }
    }
}

/// Whether the RemoteDesktop portal can give keyboard and pointer over EI.
fn portal_available() -> bool {
    ask_portal(async || {
        let proxy = RemoteDesktop::with_connection(bus().await?).await?;
        let types = proxy.available_device_types().await?;
        Ok(proxy.version() >= 2 && types.contains(DeviceType::KEYBOARD | DeviceType::POINTER))
    })
    .unwrap_or(false)
}

fn portal_error(e: ashpd::Error) -> Error {
    match e {
        ashpd::Error::PortalNotFound(_) => Error::Unsupported(NO_PORTAL.into()),
        ashpd::Error::Response(ResponseError::Cancelled) => {
            Error::Injection("the remote desktop permission was refused".into())
        }
        e => Error::Injection(format!("RemoteDesktop portal: {e}")),
    }
}

/// Hands events to the portal thread.
#[derive(Debug)]
struct EiInjector {
    tx: mpsc::Sender<InjectEvent>,
}

impl InputInjector for EiInjector {
    fn inject(&mut self, event: &InjectEvent) -> Result<()> {
        self.tx.try_send(*event).map_err(|e| {
            Error::Injection(match e {
                TrySendError::Full(_) => "the remote desktop input queue is full".into(),
                TrySendError::Closed(_) => {
                    "the remote desktop session ended; restart wsf for a new one".into()
                }
            })
        })
    }
}

fn wayland_injector(home: &Path) -> Result<Box<dyn InputInjector>> {
    let (tx, rx) = mpsc::channel(INJECT_QUEUE);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let home = home.to_path_buf();
    std::thread::Builder::new()
        .name("wsf-portal".into())
        .spawn(move || match runtime() {
            Ok(rt) => rt.block_on(sessions(&home, rx, ready_tx)),
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        })?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok(Box::new(EiInjector { tx })),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(Error::Injection(
            "the remote desktop session ended during start".into(),
        )),
    }
}

/// The portal thread: one session after the other, until the injector is
/// dropped. GNOME ends them when the screen is locked, and gives a new one
/// without a question after that. One that ended otherwise, for instance by
/// the desktop's own button for it, stays ended.
async fn sessions(
    home: &Path,
    mut rx: mpsc::Receiver<InjectEvent>,
    ready: std::sync::mpsc::Sender<Result<()>>,
) {
    // None: not known yet.
    let (tell, mut locked) = watch::channel(None);
    let _watch = LockWatch::start(move |is| {
        tell.send_replace(Some(is));
    });
    let mut ready = Some(ready);
    loop {
        let unlocked = async {
            let known = locked.wait_for(Option::is_some);
            let _ = tokio::time::timeout(PORTAL_CHECK, known).await;
            while *locked.borrow() == Some(true) {
                let _ = locked.wait_for(|is| *is != Some(true)).await;
                tokio::time::sleep(UNLOCKED).await;
            }
        };
        if idle(&mut rx, unlocked).await.is_none() {
            return;
        }
        let started = || {
            if let Some(ready) = ready.take() {
                let _ = ready.send(Ok(()));
            }
        };
        let why = match remote_desktop(home, &mut rx, started).await {
            Ok(None) => return,
            Ok(Some(why)) | Err(why) => why,
        };
        let by_lock = tokio::time::timeout(LOCK_NEWS, locked.wait_for(|is| *is == Some(true)));
        if !matches!(idle(&mut rx, by_lock).await, Some(Ok(Ok(_)))) {
            match ready.take() {
                Some(ready) => {
                    let _ = ready.send(Err(why));
                }
                None => tracing::warn!("remote desktop session ended: {why}"),
            }
            return;
        }
        tracing::info!("no peer controls this device while its screen is locked ({why})");
    }
}

/// Drops the input that arrives before `until` is done: nobody wants it later.
/// `None`: the injector was dropped.
async fn idle<T>(
    rx: &mut mpsc::Receiver<InjectEvent>,
    until: impl Future<Output = T>,
) -> Option<T> {
    tokio::pin!(until);
    loop {
        tokio::select! {
            done = &mut until => return Some(done),
            event = rx.recv() => { event?; }
        }
    }
}

/// Starts a session, calls `ready` once the EI devices are there, then
/// forwards events until the injector is dropped (`None`) or the compositor
/// ends the session (`Some`, why). An error: it did not come to `ready`.
async fn remote_desktop(
    home: &Path,
    rx: &mut mpsc::Receiver<InjectEvent>,
    ready: impl FnOnce(),
) -> Result<Option<Error>> {
    let Some(started) = idle(rx, start_session(home)).await else {
        return Ok(None);
    };
    let (_proxy, session, mut ei) = started?;
    let _clear = ClearScreensOnExit;
    let mut ready = Some(ready);
    let mut released = tokio::time::Instant::now();
    let deadline = tokio::time::sleep(EI_READY);
    tokio::pin!(deadline);
    let ended = loop {
        tokio::select! {
            event = ei.events.next() => match event {
                Some(Ok(event)) => {
                    if let Err(e) = ei.handle(event) {
                        break Some(e);
                    }
                }
                Some(Err(e)) => break Some(Error::Injection(format!("EI: {e}"))),
                None => break Some(Error::Injection("the compositor closed the EI connection".into())),
            },
            event = rx.recv() => match event {
                Some(event) => {
                    if matches!(event, InjectEvent::Key { down: false, .. }) {
                        tokio::time::sleep_until(released + KEY_UP).await;
                        released = tokio::time::Instant::now();
                    }
                    ei.inject(&event);
                }
                // The injector was dropped.
                None => break None,
            },
            () = &mut deadline, if ready.is_some() => {
                break Some(Error::Injection(format!(
                    "the compositor offered no absolute pointer device within {} s",
                    EI_READY.as_secs()
                )));
            }
        }
        if ei.ready()
            && let Some(ready) = ready.take()
        {
            ready();
        }
    };
    let _ = session.close().await;
    match (ready, ended) {
        (Some(_), Some(e)) => Err(e),
        (_, ended) => Ok(ended),
    }
}

type Started = (RemoteDesktop, Session<RemoteDesktop>, Ei);

/// Creates the session, shows the permission dialog unless the stored
/// restore token is accepted, stores the new token and connects to EIS.
async fn start_session(home: &Path) -> Result<Started> {
    // Without a session bus there is no portal either.
    let connection = bus()
        .await
        .map_err(|e| Error::Unsupported(format!("{NO_PORTAL} (no session bus: {e})")))?;
    // Asks for the version. Desktops without the interface answer in their own
    // ways (Hyprland's: "No such interface"), and none of them is a refusal.
    let proxy = RemoteDesktop::with_connection(connection)
        .await
        .map_err(|e| Error::Unsupported(format!("{NO_PORTAL} ({e})")))?;
    if proxy.version() < 2 {
        return Err(Error::Unsupported(format!(
            "the RemoteDesktop portal is version {}; EI needs version 2 (GNOME 45+, KDE Plasma 6.1+)",
            proxy.version()
        )));
    }
    let session = proxy
        .create_session(Default::default())
        .await
        .map_err(portal_error)?;
    // An invalid or used token is ignored by the portal, which then shows
    // the dialog: that is the fallback.
    let token = read_token(home, TOKEN_FILE);
    let options = SelectDevicesOptions::default()
        .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
        .set_persist_mode(PersistMode::ExplicitlyRevoked)
        .set_restore_token(token.as_deref());
    proxy
        .select_devices(&session, options)
        .await
        .and_then(|r| r.response())
        .map_err(portal_error)?;
    if token.is_some() {
        println!("restoring the remote desktop permission (a dialog appears if it was revoked)");
    } else {
        println!("waiting for the remote desktop permission dialog on this screen");
    }
    let selected = proxy
        .start(&session, None, Default::default())
        .await
        .and_then(|r| r.response())
        .map_err(portal_error)?;
    // Tokens are single use: keep the one for the next start.
    if let Some(token) = selected.restore_token()
        && let Err(e) = write_token(home, TOKEN_FILE, token)
    {
        tracing::warn!("cannot store the remote desktop restore token: {e}");
    }
    let fd = proxy
        .connect_to_eis(&session, Default::default())
        .await
        .map_err(portal_error)?;
    let context = ei::Context::new(UnixStream::from(fd))?;
    let (connection, events) = context
        .handshake_tokio("workstation-fabric", ei::handshake::ContextType::Sender)
        .await
        .map_err(|e| Error::Injection(format!("EI handshake: {e}")))?;
    let ei = Ei {
        connection,
        events,
        devices: Vec::new(),
        sequence: 0,
    };
    Ok((proxy, session, ei))
}

/// An EI device and whether we are emulating on it.
struct Emulated {
    device: Device,
    emulating: bool,
}

/// The EI sender: the devices the compositor offers and what we do on them.
struct Ei {
    connection: EiConnection,
    events: EiConvertEventStream,
    devices: Vec<Emulated>,
    sequence: u32,
}

fn wanted() -> reis::enumflags2::BitFlags<DeviceCapability> {
    DeviceCapability::Keyboard
        | DeviceCapability::PointerAbsolute
        | DeviceCapability::Button
        | DeviceCapability::Scroll
}

/// CLOCK_MONOTONIC in microseconds, the clock of EI frame timestamps.
fn now_micros() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let secs = u64::try_from(t.tv_sec).unwrap_or(0);
    let micros = u64::try_from(t.tv_nsec / 1000).unwrap_or(0);
    secs.saturating_mul(1_000_000).saturating_add(micros)
}

impl Ei {
    /// A device we emulate on with `capability`, preferring the absolute
    /// pointer device so pointer events share one device.
    fn device(&self, capability: DeviceCapability) -> Option<&Device> {
        let usable = || {
            self.devices
                .iter()
                .filter(move |d| d.emulating && d.device.has_capability(capability))
        };
        usable()
            .find(|d| d.device.has_capability(DeviceCapability::PointerAbsolute))
            .or_else(|| usable().next())
            .map(|d| &d.device)
    }

    fn screens(&self) -> Regions {
        let regions = || {
            self.devices
                .iter()
                .filter(|d| {
                    d.emulating && d.device.has_capability(DeviceCapability::PointerAbsolute)
                })
                .flat_map(|d| d.device.regions())
        };
        let mappings = regions().filter_map(|r| {
            let screen = region_screens([(r.x, r.y, r.width, r.height)]);
            Some((r.mapping_id.clone()?, *screen.first()?))
        });
        Regions {
            screens: region_screens(regions().map(|r| (r.x, r.y, r.width, r.height))),
            mappings: mappings.collect(),
        }
    }

    /// Screens are known, so the controller can cross to us.
    fn ready(&self) -> bool {
        !self.screens().screens.is_empty()
    }

    fn emulated(&mut self, device: &Device) -> Option<&mut Emulated> {
        self.devices.iter_mut().find(|d| d.device == *device)
    }

    /// Follows the device lifecycle. Errors end the session.
    fn handle(&mut self, event: EiEvent) -> Result<()> {
        match event {
            EiEvent::SeatAdded(e) => e.seat.bind_capabilities(wanted()),
            EiEvent::DeviceAdded(e) => self.devices.push(Emulated {
                device: e.device,
                emulating: false,
            }),
            EiEvent::DeviceResumed(e) => {
                let sequence = self.sequence;
                if let Some(d) = self.emulated(&e.device)
                    && !d.emulating
                {
                    d.device.device().start_emulating(e.serial, sequence);
                    d.emulating = true;
                    self.sequence = sequence.wrapping_add(1);
                }
            }
            EiEvent::DevicePaused(e) => {
                if let Some(d) = self.emulated(&e.device) {
                    d.emulating = false;
                }
            }
            EiEvent::DeviceRemoved(e) => self.devices.retain(|d| d.device != e.device),
            EiEvent::Disconnected(e) => {
                return Err(Error::Injection(format!(
                    "the compositor disconnected EI ({:?}): {}",
                    e.reason,
                    e.explanation.unwrap_or_default()
                )));
            }
            _ => return Ok(()),
        }
        set_session_screens(Some(self.screens()));
        if let Err(e) = self.connection.flush() {
            tracing::debug!("EI flush: {e}");
        }
        Ok(())
    }

    /// Sends one event as one EI frame. Failures are logged: the injector
    /// already returned.
    fn inject(&self, event: &InjectEvent) {
        if let Err(e) = self.send(event) {
            tracing::debug!("remote desktop input dropped: {e}");
        }
    }

    fn send(&self, event: &InjectEvent) -> std::result::Result<(), String> {
        let capability = match event {
            InjectEvent::Key { .. } => DeviceCapability::Keyboard,
            InjectEvent::Button { .. } => DeviceCapability::Button,
            InjectEvent::Scroll { .. } => DeviceCapability::Scroll,
            InjectEvent::MoveTo { .. } => DeviceCapability::PointerAbsolute,
        };
        let device = self
            .device(capability)
            .ok_or_else(|| format!("no EI device with {capability:?}"))?;
        let missing = || format!("EI device without its {capability:?} interface");
        match *event {
            InjectEvent::Key { usage, down } => {
                let Some(code) = evdev_key(usage) else {
                    return Err(format!("no evdev code for HID usage {usage:#x}"));
                };
                let state = if down {
                    ei::keyboard::KeyState::Press
                } else {
                    ei::keyboard::KeyState::Released
                };
                let keyboard = device.interface::<ei::Keyboard>().ok_or_else(missing)?;
                keyboard.key(code.into(), state);
            }
            InjectEvent::Button { button, down } => {
                let state = if down {
                    ei::button::ButtonState::Press
                } else {
                    ei::button::ButtonState::Released
                };
                let buttons = device.interface::<ei::Button>().ok_or_else(missing)?;
                buttons.button(evdev_button(button), state);
            }
            InjectEvent::Scroll { dx, dy } => {
                // EI takes 1/120 notch units directly. Its y axis is
                // positive down (unverified on a compositor), the wire's
                // positive up.
                let scroll = device.interface::<ei::Scroll>().ok_or_else(missing)?;
                scroll.scroll_discrete(dx, dy.saturating_neg());
            }
            InjectEvent::MoveTo { x, y } => {
                let pointer = device
                    .interface::<ei::PointerAbsolute>()
                    .ok_or_else(missing)?;
                pointer.motion_absolute(x as f32, y as f32);
            }
        }
        device
            .device()
            .frame(self.connection.serial(), now_micros());
        self.connection.flush().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live check of the real injector. It moves the real pointer and
    /// presses Shift, so it only runs on a spare Linux desktop:
    /// `--ignored` and `WSF_LIVE_INPUT_TESTS=1`. On Wayland the portal
    /// dialog appears unless a restore token is stored.
    #[test]
    #[ignore = "moves the real pointer and injects real input; manual only"]
    fn live_injector() {
        if std::env::var("WSF_LIVE_INPUT_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_INPUT_TESTS=1 on a spare machine");
            return;
        }
        let home = std::env::temp_dir().join("wsf-live-injector");
        let mut injector = injector(&home).unwrap();
        let screens = screens().unwrap();
        let primary = screens.iter().find(|s| s.primary).unwrap();
        let (cx, cy) = (
            primary.x + primary.width as i32 / 2,
            primary.y + primary.height as i32 / 2,
        );
        injector
            .inject(&InjectEvent::MoveTo { x: cx, y: cy })
            .unwrap();
        for down in [true, false] {
            injector
                .inject(&InjectEvent::Key {
                    usage: wsf_core::keymap::LEFT_SHIFT,
                    down,
                })
                .unwrap();
        }
    }
}
