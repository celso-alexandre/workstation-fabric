//! The viewer's window in an X11 session: exactly over one monitor and, as on
//! Windows, without the window manager, the focus or a cursor. Input over it
//! needs nothing here, as `capture::x11` sees all of it.

use std::num::NonZeroU32;
use std::ptr::NonNull;

use raw_window_handle::{RawDisplayHandle, RawWindowHandle, XcbDisplayHandle, XcbWindowHandle};
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::randr::{ConnectionExt as _, NotifyMask};
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, PropMode, Window as Id,
    WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Unsupported(format!("X11 window: {e}"))
}

pub struct Window {
    /// Through the system's libxcb, which is what Vulkan takes.
    conn: XCBConnection,
    screen: usize,
    window: Id,
    monitor: ScreenInfo,
    closed: bool,
}

impl Window {
    pub fn open(monitor: &ScreenInfo, title: &str) -> Result<Window> {
        let (conn, screen) = XCBConnection::connect(None).map_err(failed)?;
        let window = conn.generate_id().map_err(failed)?;
        let opened = Window {
            conn,
            screen,
            window,
            monitor: *monitor,
            closed: false,
        };
        opened.create(title).map_err(failed)?;
        Ok(opened)
    }

    fn create(&self, title: &str) -> std::result::Result<(), x11rb::errors::ReplyOrIdError> {
        let (conn, window, monitor) = (&self.conn, self.window, &self.monitor);
        let setup = &conn.setup().roots[self.screen];
        let (picture, gc, hidden) = (
            conn.generate_id()?,
            conn.generate_id()?,
            conn.generate_id()?,
        );
        conn.create_pixmap(1, picture, setup.root, 1, 1)?;
        conn.create_gc(gc, picture, &CreateGCAux::new().foreground(0))?;
        conn.poly_fill_rectangle(picture, gc, &[Default::default()])?;
        conn.create_cursor(hidden, picture, picture, 0, 0, 0, 0, 0, 0, 0, 0)?;
        let aux = CreateWindowAux::new()
            .override_redirect(1)
            .background_pixel(setup.black_pixel)
            .cursor(hidden)
            .event_mask(EventMask::STRUCTURE_NOTIFY);
        let side = |v: u32| u16::try_from(v).unwrap_or(u16::MAX).max(1);
        conn.create_window(
            x11rb::COPY_FROM_PARENT as u8,
            window,
            setup.root,
            super::to_i16(monitor.x),
            super::to_i16(monitor.y),
            side(monitor.width),
            side(monitor.height),
            0,
            WindowClass::INPUT_OUTPUT,
            setup.root_visual,
            &aux,
        )?
        .check()?;
        conn.free_cursor(hidden)?;
        conn.free_gc(gc)?;
        conn.free_pixmap(picture)?;
        for (name, text) in [
            (AtomEnum::WM_NAME, title.as_bytes()),
            (AtomEnum::WM_CLASS, b"wsf-viewer\0wsf-viewer\0"),
        ] {
            conn.change_property8(PropMode::REPLACE, window, name, AtomEnum::STRING, text)?;
        }
        // Without RandR the monitors stay as they are.
        if conn.randr_query_version(1, 5)?.reply().is_ok() {
            conn.randr_select_input(setup.root, NotifyMask::SCREEN_CHANGE)?;
        }
        conn.map_window(window)?.check()?;
        Ok(())
    }

    /// The display and the window, valid while this lives.
    pub fn handles(&self) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        let conn = NonNull::new(self.conn.get_raw_xcb_connection())?;
        let screen = i32::try_from(self.screen).ok()?;
        let mut window = XcbWindowHandle::new(NonZeroU32::new(self.window)?);
        window.visual_id = NonZeroU32::new(self.conn.setup().roots[self.screen].root_visual);
        Some((
            XcbDisplayHandle::new(Some(conn), screen).into(),
            window.into(),
        ))
    }

    pub fn size(&self) -> (u32, u32) {
        (self.monitor.width, self.monitor.height)
    }

    /// Reads what the X server sent, without waiting. Returns whether the
    /// window or its monitor is gone.
    pub fn poll(&mut self) -> Result<bool> {
        let lost = |e| Error::Video(format!("X11 window: {e}"));
        while let Some(event) = self.conn.poll_for_event().map_err(lost)? {
            self.closed |= match event {
                Event::DestroyNotify(_) => true,
                Event::RandrScreenChangeNotify(_) => {
                    let place = |s: &ScreenInfo| (s.x, s.y, s.width, s.height);
                    let screens = super::x11_screens().unwrap_or_default();
                    !screens.iter().any(|s| place(s) == place(&self.monitor))
                }
                _ => false,
            };
        }
        Ok(self.closed)
    }
}
