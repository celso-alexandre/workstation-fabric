//! X11 shows every program all input (XInput 2 raw events), and gives it to
//! one alone that grabs it. So this works as the hooks of Windows and macOS
//! do: input is watched, and grabbed while the lease is active.

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wsf_core::kvm::CaptureFilter;
use wsf_core::{Error, Result};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{self, ConnectionExt as _, XIEventMask};
use x11rb::protocol::xproto::{
    ConnectionExt as _, CreateGCAux, Cursor, EventMask, GrabMode, GrabStatus, Rectangle, Window,
};
use x11rb::rust_connection::RustConnection;

use super::{Ask, Task, Tell};
use crate::linux_edge::Repeat;
use crate::linux_state::{X_WHEEL, button_of_x, usage_of};

/// How often the lease is looked at while the input is grabbed.
const HELD: Duration = Duration::from_millis(10);
const IDLE: Duration = Duration::from_millis(200);
/// How far the hidden cursor may go from where it was parked before it is
/// put back.
const ROAM: i32 = 100;

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Io(std::io::Error::other(format!("X11 input: {e}")))
}

struct X11 {
    /// Grabs, asks and moves the cursor.
    conn: RustConnection,
    /// Sees the input. The X server shows raw events to everybody but the
    /// connection that holds the grab.
    watch: RustConnection,
    root: Window,
    /// One without a picture.
    hidden: Cursor,
    filter: CaptureFilter,
    grabbed: bool,
    /// The screen is locked: what happens then is not looked at.
    locked: bool,
    /// Where the core parked the cursor, and where it was seen last since.
    parked: Option<(i32, i32)>,
    last: (i32, i32),
    /// Raw events tell of a held key once.
    repeat: Repeat,
}

pub fn start(task: Arc<Task>) -> Result<(Tell, JoinHandle<()>)> {
    let mut x11 = X11::connect()?;
    let (ask, asks) = channel();
    let (mut woken, wake) = std::io::pipe()?;
    let thread = std::thread::Builder::new()
        .name("wsf-capture".into())
        .spawn(move || {
            if let Err(e) = x11.run(&task, &asks, &mut woken) {
                tracing::warn!("control from this keyboard and mouse ended: {e}");
                task.report(x11.filter.interrupt(&task.lease).report);
            }
        })?;
    let tell = Box::new(move |what| {
        let _ = ask.send(what);
        let _ = (&wake).write(&[0]);
    });
    Ok((tell, thread))
}

impl X11 {
    fn connect() -> Result<X11> {
        let (conn, screen) = RustConnection::connect(None).map_err(failed)?;
        let root = conn.setup().roots[screen].root;
        let (watch, _) = RustConnection::connect(None).map_err(failed)?;
        let version = watch.xinput_xi_query_version(2, 2).map_err(failed)?;
        let version = version
            .reply()
            .map_err(|e| Error::Unsupported(format!("an X server without XInput 2: {e}")))?;
        // Before 2.1 raw events stop during a grab.
        if (version.major_version, version.minor_version) < (2, 1) {
            return Err(Error::Unsupported("an X server before XInput 2.1".into()));
        }
        let mask = XIEventMask::RAW_MOTION
            | XIEventMask::RAW_BUTTON_PRESS
            | XIEventMask::RAW_BUTTON_RELEASE
            | XIEventMask::RAW_KEY_PRESS
            | XIEventMask::RAW_KEY_RELEASE;
        let masks = [xinput::EventMask {
            deviceid: xinput::Device::ALL_MASTER.into(),
            mask: vec![mask],
        }];
        watch
            .xinput_xi_select_events(root, &masks)
            .map_err(failed)?
            .check()
            .map_err(failed)?;
        let hidden = Self::empty_cursor(&conn, root).map_err(failed)?;
        Ok(X11 {
            conn,
            watch,
            root,
            hidden,
            filter: CaptureFilter::default(),
            grabbed: false,
            locked: false,
            parked: None,
            last: (0, 0),
            repeat: Repeat::default(),
        })
    }

    fn empty_cursor(
        conn: &RustConnection,
        root: Window,
    ) -> std::result::Result<Cursor, x11rb::errors::ReplyOrIdError> {
        let (picture, gc, cursor) = (
            conn.generate_id()?,
            conn.generate_id()?,
            conn.generate_id()?,
        );
        conn.create_pixmap(1, picture, root, 1, 1)?;
        conn.create_gc(gc, picture, &CreateGCAux::new().foreground(0))?;
        let all = Rectangle {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        conn.poly_fill_rectangle(picture, gc, &[all])?;
        conn.create_cursor(cursor, picture, picture, 0, 0, 0, 0, 0, 0, 0, 0)?;
        conn.free_gc(gc)?;
        conn.free_pixmap(picture)?;
        Ok(cursor)
    }

    /// Until it is stopped (`Ok`) or the X server is gone.
    fn run(
        &mut self,
        task: &Task,
        asks: &Receiver<Ask>,
        woken: &mut std::io::PipeReader,
    ) -> Result<()> {
        loop {
            let mut moved = false;
            while let Some(event) = self.watch.poll_for_event().map_err(failed)? {
                if self.locked {
                    continue;
                }
                // One question for the cursor answers for all moves so far.
                moved |= matches!(event, Event::XinputRawMotion(_));
                self.event(&event, task)?;
            }
            if moved {
                self.motion(task)?;
            }
            while let Ok(ask) = asks.try_recv() {
                match ask {
                    Ask::Warp(x, y) => self.warp((x, y), task)?,
                    Ask::Lock(locked) => self.lock(locked, task)?,
                    Ask::Stop => return self.release(),
                }
            }
            if self.grabbed && !task.lease.active() {
                self.release()?;
            }
            task.report(self.repeat.next(&task.lease));
            self.conn.flush().map_err(failed)?;
            // Its own events, those of the grab, are the ones already seen.
            while self.conn.poll_for_event().map_err(failed)?.is_some() {}
            let mut ready = [
                PollFd::new(self.watch.stream(), PollFlags::IN),
                PollFd::from_borrowed_fd(woken.as_fd(), PollFlags::IN),
            ];
            let time = if self.grabbed { HELD } else { IDLE };
            let time = Timespec::try_from(time).map_err(failed)?;
            poll(&mut ready, Some(&time)).map_err(failed)?;
            if ready[1].revents().contains(PollFlags::IN) {
                let _ = woken.read(&mut [0; 64]);
            }
        }
    }

    fn event(&mut self, event: &Event, task: &Task) -> Result<()> {
        match event {
            Event::XinputRawKeyPress(e) => self.key(e.detail, true, task),
            Event::XinputRawKeyRelease(e) => self.key(e.detail, false, task),
            Event::XinputRawButtonPress(e) => self.button(e.detail, true, task),
            Event::XinputRawButtonRelease(e) => self.button(e.detail, false, task),
            _ => {}
        }
        Ok(())
    }

    fn key(&mut self, code: u32, down: bool, task: &Task) {
        // X key codes are those of evdev and 8.
        if let Some(usage) = code.checked_sub(8).and_then(usage_of) {
            let event = self.filter.key(usage, down, &task.lease).report;
            if self.grabbed {
                self.repeat.note(event);
            }
            task.report(event);
        }
    }

    fn button(&mut self, number: u32, down: bool, task: &Task) {
        // The wheel is four buttons, pressed and released per notch.
        if let Some(&(_, dx, dy)) = X_WHEEL.iter().find(|(n, ..)| *n == number) {
            if down {
                task.report(self.filter.scroll(dx, dy, &task.lease).report);
            }
            return;
        }
        if let Some(button) = button_of_x(number) {
            task.report(self.filter.button(button, down, &task.lease).report);
        }
    }

    fn motion(&mut self, task: &Task) -> Result<()> {
        let pointer = self.conn.query_pointer(self.root).map_err(failed)?;
        let pointer = pointer.reply().map_err(failed)?;
        let at = (i32::from(pointer.root_x), i32::from(pointer.root_y));
        let Some(park) = self.parked.filter(|_| self.grabbed) else {
            let verdict = self.filter.motion(at.0, at.1, &task.lease);
            task.report(verdict.report);
            return Ok(());
        };
        let step = (at.0 - self.last.0, at.1 - self.last.1);
        self.last = at;
        if step != (0, 0) {
            let to = (park.0 + step.0, park.1 + step.1);
            task.report(self.filter.motion(to.0, to.1, &task.lease).report);
        }
        if (at.0 - park.0).abs() > ROAM || (at.1 - park.1).abs() > ROAM {
            self.put(park)?;
        }
        Ok(())
    }

    /// The core parks the cursor when control begins, and puts it where it
    /// comes back just before control ends.
    fn warp(&mut self, to: (i32, i32), task: &Task) -> Result<()> {
        if task.lease.active() && !self.grabbed && !self.grab()? {
            // A menu or another program has the input: control cannot begin.
            task.report(self.filter.interrupt(&task.lease).report);
            return Ok(());
        }
        self.parked = Some(to);
        self.put(to)
    }

    /// Without the grab, which a locker needs for itself.
    fn lock(&mut self, locked: bool, task: &Task) -> Result<()> {
        self.locked = locked;
        if locked && self.grabbed {
            task.report(self.filter.interrupt(&task.lease).report);
            return self.release();
        }
        Ok(())
    }

    fn put(&mut self, to: (i32, i32)) -> Result<()> {
        let short = |v: i32| v.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        let (x, y) = (short(to.0), short(to.1));
        self.conn
            .warp_pointer(x11rb::NONE, self.root, 0, 0, 0, 0, x, y)
            .map_err(failed)?;
        self.last = to;
        Ok(())
    }

    fn grab(&mut self) -> Result<bool> {
        let (mode, now) = (GrabMode::ASYNC, x11rb::CURRENT_TIME);
        let events =
            EventMask::POINTER_MOTION | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE;
        let pointer = self
            .conn
            .grab_pointer(
                false,
                self.root,
                events,
                mode,
                mode,
                x11rb::NONE,
                self.hidden,
                now,
            )
            .map_err(failed)?
            .reply()
            .map_err(failed)?;
        let keyboard = self
            .conn
            .grab_keyboard(false, self.root, now, mode, mode)
            .map_err(failed)?
            .reply()
            .map_err(failed)?;
        self.grabbed =
            pointer.status == GrabStatus::SUCCESS && keyboard.status == GrabStatus::SUCCESS;
        if !self.grabbed {
            self.release()?;
        }
        Ok(self.grabbed)
    }

    fn release(&mut self) -> Result<()> {
        (self.grabbed, self.parked) = (false, None);
        self.repeat = Repeat::default();
        let now = x11rb::CURRENT_TIME;
        self.conn.ungrab_keyboard(now).map_err(failed)?;
        self.conn.ungrab_pointer(now).map_err(failed)?;
        self.conn.flush().map_err(failed)
    }
}
