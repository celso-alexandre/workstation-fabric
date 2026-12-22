//! The InputCapture portal: the compositor holds barriers at the edges of the
//! screen, gives the input away over EI when the pointer is pushed over one,
//! and takes it back when asked, or by itself (its own shortcut for that,
//! Super+Shift+Escape on GNOME and KDE, and the lock screen).
//!
//! The desktop asks the user, so the session starts only once a device is
//! placed beside this one.

use std::num::NonZeroU32;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ashpd::desktop::input_capture::{
    ActivatedBarrier, Barrier, Capabilities, CreateSession2Options, CreateSessionOptions,
    InputCapture, ReleaseOptions, StartOptions,
};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use futures_util::{Stream, StreamExt};
use reis::ei;
use reis::event::{DeviceCapability, EiEvent};
use reis::tokio::EiConvertEventStream;
use tokio::sync::mpsc;
use wsf_core::kvm::Side;
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};

use super::{Ask, Task, Tell};
use crate::linux::{LOCK_NEWS, UNLOCKED, ask_portal, bus, runtime};
use crate::linux_edge::{Edge, outer_lines};
use crate::linux_state::{
    button_of, mark_primary, read_token, usage_of, wheel_from_pixels, write_token,
};

const TOKEN_FILE: &str = "input-capture-token";
/// How often it is looked whether the peer still has the input.
const HELD: Duration = Duration::from_millis(10);
/// And, while the input is here, whether devices are placed elsewhere.
const IDLE: Duration = Duration::from_millis(500);
/// How long the portal may take where it asks nobody.
const ANSWER: Duration = Duration::from_secs(2);
/// Before a session that ended is started again.
const AGAIN: Duration = Duration::from_secs(5);
/// How long the word that the desktop closed a session may take after the
/// first sign of it.
const CLOSED: Duration = Duration::from_secs(1);

fn failed(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Unsupported(format!("InputCapture portal: {what}: {e}"))
}

/// Whether the desktop has the portal, with a keyboard and a pointer.
pub fn available() -> bool {
    ask_portal(async || {
        let portal = InputCapture::with_connection(bus().await?).await?;
        portal.supported_capabilities().await
    })
    .is_some_and(|c| c.contains(Capabilities::KEYBOARD) && c.contains(Capabilities::POINTER))
}

pub fn start(home: &Path, task: Arc<Task>) -> Result<(Tell, JoinHandle<()>)> {
    let (tell, asks) = mpsc::unbounded_channel();
    let home = home.to_path_buf();
    let runtime = runtime()?;
    let thread = std::thread::Builder::new()
        .name("wsf-capture".into())
        .spawn(move || runtime.block_on(run(home, task, asks)))?;
    let tell = Box::new(move |ask| {
        let _ = tell.send(ask);
    });
    Ok((tell, thread))
}

enum End {
    Stopped,
    /// The desktop closed the session: the screen was locked, or the user
    /// wants no more of it.
    Closed(Error),
    Failed(Error),
}

/// What is known of the lock of the screen.
#[derive(Default)]
struct Lock {
    is: bool,
    /// How often it was locked.
    times: u32,
    unlocked: Option<Instant>,
}

impl Lock {
    fn note(&mut self, is: bool) {
        self.times += u32::from(is && !self.is);
        self.unlocked = (self.is && !is).then(Instant::now);
        self.is = is;
    }

    /// GNOME gives no session while its screen is locked, and forgets the
    /// stored permission when it is asked for one then.
    fn is_open(&self) -> bool {
        !self.is && self.unlocked.is_none_or(|at| at.elapsed() >= UNLOCKED)
    }
}

/// Sessions one after the other, until the capture is stopped.
async fn run(home: PathBuf, task: Arc<Task>, mut asks: mpsc::UnboundedReceiver<Ask>) {
    let mut refused = Vec::new();
    let mut lock = Lock::default();
    loop {
        // Waits for a reason to ask the user: a device beside this one, and
        // after a refusal another place for it than the one refused.
        let sides = loop {
            let sides = task.crossings(&[]).sides;
            if lock.is_open() && !sides.is_empty() && sides != refused {
                break sides;
            }
            if pause(IDLE, &mut asks, &mut lock).await {
                return;
            }
        };
        // The user may leave the question open and stop the program.
        let opened = tokio::select! {
            opened = Capturing::open(&home) => opened,
            () = stopped(&mut asks, &mut lock) => return,
        };
        let end = match opened {
            Ok(session) => session.run(&task, &mut asks, &mut lock).await,
            Err(e) => End::Failed(e),
        };
        let (why, closed) = match end {
            End::Stopped => return,
            End::Closed(e) => (e, true),
            End::Failed(e) => (e, false),
        };
        // The news of a lock may come after what it does.
        let (locked, times) = (lock.is, lock.times);
        if pause(LOCK_NEWS, &mut asks, &mut lock).await {
            return;
        }
        refused = Vec::new();
        if locked || lock.times != times {
            tracing::info!("no control from this keyboard and mouse while the screen is locked");
        } else if closed {
            tracing::warn!("the desktop ended control from this keyboard and mouse: {why}");
            refused = sides;
        } else {
            tracing::warn!("control from this keyboard and mouse ended: {why}");
            // Without a stored permission the desktop would ask again and
            // again what the user may just have refused.
            if read_token(&home, TOKEN_FILE).is_none() {
                refused = sides;
            }
        }
        if pause(AGAIN, &mut asks, &mut lock).await {
            return;
        }
    }
}

/// Returns once the capture is stopped.
async fn stopped(asks: &mut mpsc::UnboundedReceiver<Ask>, lock: &mut Lock) {
    loop {
        match asks.recv().await {
            Some(Ask::Lock(is)) => lock.note(is),
            Some(Ask::Warp(..)) => {}
            Some(Ask::Stop) | None => return,
        }
    }
}

/// Waits; `true`: the capture is stopped.
async fn pause(time: Duration, asks: &mut mpsc::UnboundedReceiver<Ask>, lock: &mut Lock) -> bool {
    tokio::select! {
        () = tokio::time::sleep(time) => false,
        () = stopped(asks, lock) => true,
    }
}

struct Capturing {
    // Shared with the streams of their signals.
    portal: Arc<InputCapture>,
    session: Arc<Session<InputCapture>>,
    connection: reis::event::Connection,
    input: EiConvertEventStream,
    screens: Vec<ScreenInfo>,
    /// The barriers set, by their numbers from 1.
    lines: Vec<(i32, i32, i32, i32)>,
    /// The sides they were set for.
    sides: Vec<Side>,
    /// The barriers have to be set (again).
    stale: bool,
    enabled: bool,
    /// The number of the running activation.
    activation: Option<u32>,
    /// Scrolled pixels that make no 1/120 notch yet.
    pixels: (f64, f64),
}

impl Capturing {
    /// Asks the user, unless a stored permission is accepted.
    async fn open(home: &Path) -> Result<Capturing> {
        let connection = bus().await.map_err(|e| failed("no session bus", e))?;
        let portal = InputCapture::with_connection(connection)
            .await
            .map_err(|e| failed("not there", e))?;
        let wanted = Capabilities::KEYBOARD | Capabilities::POINTER;
        let session = match portal
            .create_session2(CreateSession2Options::default())
            .await
        {
            Ok(session) => {
                let token = read_token(home, TOKEN_FILE);
                let options = StartOptions::default()
                    .set_capabilities(wanted)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token);
                let started = portal.start(&session, None, options).await;
                let started = started.and_then(|r| r.response());
                let started = started.map_err(|e| {
                    // Revoked in the desktop's settings, and now refused.
                    if matches!(e, ashpd::Error::Response(ResponseError::Cancelled)) {
                        let _ = std::fs::remove_file(home.join(TOKEN_FILE));
                    }
                    failed("not allowed", e)
                })?;
                // Tokens are single use: keep the one for the next start.
                if let Some(token) = started.restore_token()
                    && let Err(e) = write_token(home, TOKEN_FILE, token)
                {
                    tracing::warn!("cannot store the input capture permission: {e}");
                }
                session
            }
            Err(ashpd::Error::RequiresVersion(..)) => {
                let options = CreateSessionOptions::default().set_capabilities(wanted);
                let created = portal.create_session(None, options).await;
                created.map_err(|e| failed("not allowed", e))?.0
            }
            Err(e) => return Err(failed("no session", e)),
        };
        let socket = portal
            .connect_to_eis(&session, Default::default())
            .await
            .map_err(|e| failed("no EI connection", e))?;
        let context = ei::Context::new(UnixStream::from(socket))?;
        let (connection, input) = context
            .handshake_tokio("workstation-fabric", ei::handshake::ContextType::Receiver)
            .await
            .map_err(|e| failed("the EI handshake", e))?;
        Ok(Capturing {
            portal: Arc::new(portal),
            session: Arc::new(session),
            connection,
            input,
            screens: Vec::new(),
            lines: Vec::new(),
            sides: Vec::new(),
            stale: true,
            enabled: false,
            activation: None,
            pixels: (0.0, 0.0),
        })
    }

    async fn run(
        mut self,
        task: &Task,
        asks: &mut mpsc::UnboundedReceiver<Ask>,
        lock: &mut Lock,
    ) -> End {
        let mut edge = Edge::new(task.lease.clone());
        let session = self.session.clone();
        let mut closed = match session.receive_closed().await {
            Ok(closed) => pinned(closed),
            Err(e) => return End::Failed(failed("no signals", e)),
        };
        let end = tokio::select! {
            end = self.serve(&mut edge, task, asks, lock) => end.map_err(|e| (e, false)),
            _ = closed.next() => Err((failed("the session ended", "closed"), true)),
        };
        // Whatever ended it, a peer must not keep an input that is gone.
        task.report(edge.taken());
        let end = match end {
            Ok(()) => End::Stopped,
            Err((e, true)) => End::Closed(e),
            Err((e, false)) => tokio::select! {
                _ = closed.next() => End::Closed(e),
                stopped = pause(CLOSED, asks, lock) => match stopped {
                    true => End::Stopped,
                    false => End::Failed(e),
                },
            },
        };
        // Without an answer the session ends with the connections, dropped here.
        let _ = tokio::time::timeout(ANSWER, self.session.close()).await;
        end
    }

    /// Until the capture is stopped (`Ok`) or the session fails.
    async fn serve(
        &mut self,
        edge: &mut Edge,
        task: &Task,
        asks: &mut mpsc::UnboundedReceiver<Ask>,
        lock: &mut Lock,
    ) -> Result<()> {
        let signal = |e| failed("no signals", e);
        let portal = self.portal.clone();
        // Each signal is of this session: the connection has no other.
        let mut activated = pinned(portal.receive_activated().await.map_err(signal)?);
        let mut deactivated = pinned(portal.receive_deactivated().await.map_err(signal)?);
        let mut disabled = pinned(portal.receive_disabled().await.map_err(signal)?);
        let mut zones = pinned(portal.receive_zones_changed().await.map_err(signal)?);
        let gone = |what: &str| failed("the session ended", what);
        loop {
            if !edge.is_held() {
                let sides = match lock.is {
                    true => Vec::new(),
                    false => task.crossings(&self.sides).sides,
                };
                if self.stale || sides != self.sides {
                    self.set_barriers(sides).await?;
                }
            }
            let next = if edge.is_held() { HELD } else { IDLE };
            tokio::select! {
                // What the user does first, so that nothing starves it.
                biased;
                event = self.input.next() => match event {
                    Some(Ok(event)) => self.input(event, edge, task)?,
                    Some(Err(e)) => return Err(gone(&e.to_string())),
                    None => return Err(gone("the compositor closed the EI connection")),
                },
                ask = asks.recv() => match ask {
                    Some(Ask::Warp(x, y)) => edge.warped((x, y)),
                    Some(Ask::Lock(locked)) => {
                        lock.note(locked);
                        if locked && edge.is_held() {
                            task.report(edge.taken());
                            self.release(None).await?;
                        }
                    }
                    Some(Ask::Stop) | None => return Ok(()),
                },
                signal = activated.next() => {
                    let signal = signal.ok_or_else(|| gone("the bus closed"))?;
                    self.activation = signal.activation_id();
                    let barrier = match signal.barrier_id() {
                        Some(ActivatedBarrier::Barrier(id)) => Some(id),
                        _ => None,
                    };
                    let at = self.entry(signal.cursor_position(), barrier);
                    task.report(edge.enter(at));
                }
                signal = deactivated.next() => {
                    let signal = signal.ok_or_else(|| gone("the bus closed"))?;
                    // An older one may arrive after a new activation.
                    if signal.activation_id().is_none() || signal.activation_id() == self.activation {
                        task.report(edge.taken());
                    }
                }
                signal = disabled.next() => {
                    signal.ok_or_else(|| gone("the bus closed"))?;
                    task.report(edge.taken());
                    (self.stale, self.enabled) = (true, false);
                }
                signal = zones.next() => {
                    signal.ok_or_else(|| gone("the bus closed"))?;
                    self.stale = true;
                }
                () = tokio::time::sleep(next) => {}
            }
            if edge.is_held() {
                task.report(edge.repeat());
                let away = task.crossings(&self.sides).away;
                if let Some(back) = edge.check(away, &self.screens) {
                    task.report(back.event);
                    let (x, y) = (f64::from(back.to.0), f64::from(back.to.1));
                    self.release(Some((x, y))).await?;
                }
            }
        }
    }

    /// Gives the input back, with the cursor at a place if one is known.
    async fn release(&self, at: Option<(f64, f64)>) -> Result<()> {
        let options = ReleaseOptions::default()
            .set_activation_id(self.activation)
            .set_cursor_position(at);
        let release = self.portal.release(&self.session, options);
        let released = tokio::time::timeout(ANSWER, release).await;
        released
            .unwrap_or(Err(ashpd::Error::NoResponse))
            .map_err(|e| failed("the input is not given back", e))
    }

    /// Reads the screens and sets a barrier at each outer edge on `sides`.
    async fn set_barriers(&mut self, sides: Vec<Side>) -> Result<()> {
        // Setting barriers should do this by itself, but GNOME refuses barriers
        // of a session that is enabled.
        if std::mem::take(&mut self.enabled) {
            let disabled = self.portal.disable(&self.session, Default::default());
            disabled.await.map_err(|e| failed("not disabled", e))?;
        }
        let zones = self.portal.zones(&self.session, Default::default()).await;
        let zones = zones.and_then(|r| r.response());
        let zones = zones.map_err(|e| failed("no screens", e))?;
        self.screens = zones
            .regions()
            .iter()
            .map(|r| ScreenInfo {
                x: r.x_offset(),
                y: r.y_offset(),
                width: r.width(),
                height: r.height(),
                scale_milli: 1000,
                primary: false,
            })
            .collect();
        mark_primary(&mut self.screens);
        let lines = sides.iter().flat_map(|&s| outer_lines(&self.screens, s));
        self.lines = lines.collect();
        let barriers = self.lines.iter().zip(1u32..);
        let barriers: Vec<Barrier> = barriers
            .filter_map(|(line, id)| Some(Barrier::new(NonZeroU32::new(id)?, *line)))
            .collect();
        let set = self
            .portal
            .set_pointer_barriers(
                &self.session,
                &barriers,
                zones.zone_set(),
                Default::default(),
            )
            .await
            .and_then(|r| r.response())
            .map_err(|e| failed("no barriers", e))?;
        if !set.failed_barriers().is_empty() {
            let refused = set.failed_barriers().iter();
            let refused = refused.filter_map(|id| self.lines.get(id.get() as usize - 1));
            tracing::warn!(
                "the desktop refused barriers at {:?}",
                refused.collect::<Vec<_>>()
            );
        }
        if !barriers.is_empty() {
            let enabled = self.portal.enable(&self.session, Default::default()).await;
            enabled.map_err(|e| failed("not enabled", e))?;
            self.enabled = true;
        }
        tracing::debug!("barriers for {sides:?}: {:?}", self.lines);
        (self.sides, self.stale) = (sides, false);
        Ok(())
    }

    /// Where the pointer crossed: where the desktop says, else the middle of
    /// the barrier.
    fn entry(&self, cursor: Option<(f32, f32)>, barrier: Option<NonZeroU32>) -> (i32, i32) {
        let middle = || {
            let line = self.lines.get(barrier?.get() as usize - 1)?;
            Some(((line.0 + line.2) / 2, (line.1 + line.3) / 2))
        };
        cursor
            .filter(|(x, y)| x.is_finite() && y.is_finite())
            .map(|(x, y)| (x as i32, y as i32))
            .or_else(middle)
            .unwrap_or_default()
    }

    fn input(&mut self, event: EiEvent, edge: &mut Edge, task: &Task) -> Result<()> {
        match event {
            EiEvent::SeatAdded(e) => {
                e.seat.bind_capabilities(
                    DeviceCapability::Keyboard
                        | DeviceCapability::Pointer
                        | DeviceCapability::Button
                        | DeviceCapability::Scroll,
                );
                self.connection.flush().map_err(|e| failed("EI", e))?;
            }
            EiEvent::KeyboardKey(e) => {
                let down = e.state == ei::keyboard::KeyState::Press;
                match usage_of(e.key) {
                    Some(usage) => task.report(edge.key(usage, down)),
                    None => tracing::debug!("no HID usage for evdev key {}", e.key),
                }
            }
            EiEvent::PointerMotion(e) => task.report(edge.motion(e.dx.into(), e.dy.into())),
            EiEvent::Button(e) => {
                let down = e.state == ei::button::ButtonState::Press;
                task.report(button_of(e.button).and_then(|b| edge.button(b, down)));
            }
            // Positive down on the wire of EI, up on ours.
            EiEvent::ScrollDiscrete(e) => {
                task.report(edge.scroll(e.discrete_dx, e.discrete_dy.saturating_neg()));
            }
            EiEvent::ScrollDelta(e) => {
                let (dx, dy) = wheel_from_pixels(&mut self.pixels, e.dx.into(), e.dy.into());
                if (dx, dy) != (0, 0) {
                    task.report(edge.scroll(dx, dy));
                }
            }
            EiEvent::Disconnected(e) => {
                let why = e.explanation.unwrap_or_default();
                return Err(failed("the compositor ended EI", why));
            }
            _ => {}
        }
        Ok(())
    }
}

fn pinned<T>(stream: impl Stream<Item = T>) -> std::pin::Pin<Box<impl Stream<Item = T>>> {
    Box::pin(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GNOME forgets the stored permission when it is asked during the lock,
    /// or just after it.
    #[test]
    fn a_locked_screen_is_not_asked_for_a_session() {
        let mut lock = Lock::default();
        assert!(lock.is_open());
        lock.note(true);
        assert!(!lock.is_open());
        lock.note(false);
        assert!(!lock.is_open(), "too soon");
        lock.unlocked = Instant::now().checked_sub(UNLOCKED);
        assert!(lock.is_open());
        // Asked for and done are two pieces of news of one lock.
        lock.note(true);
        lock.note(true);
        assert_eq!(lock.times, 2);
    }
}
