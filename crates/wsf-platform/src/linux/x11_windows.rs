//! Placing windows in an X11 session, through what window managers agreed on
//! (EWMH): the root window lists the windows, each names its process, and the
//! window manager moves one when it is asked.

use std::time::{Duration, Instant};

use wsf_core::desktop::{Area, Placed};
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Gravity, Window,
};
use x11rb::rust_connection::RustConnection;

use crate::linux_place::{Rect, area_rect};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_SUPPORTED,
        _NET_CLIENT_LIST,
        _NET_CURRENT_DESKTOP,
        _NET_WORKAREA,
        _NET_WM_PID,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_NORMAL,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_MOVERESIZE_WINDOW,
        _NET_FRAME_EXTENTS,
        _GTK_FRAME_EXTENTS,
    }
}

/// How long a window may take to get where it was put.
const SETTLE: Duration = Duration::from_millis(500);
const LOOK: Duration = Duration::from_millis(20);
/// Says that a pager asks, for the user: a window manager may refuse others.
const PAGER: u32 = 2;
/// Longest property read, in units of 4 bytes.
const LONGEST: u32 = 1 << 16;

/// Left, right, top and bottom.
type Extents = [i32; 4];

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Desktop(format!("X11: {e}"))
}

struct X11 {
    conn: RustConnection,
    root: Window,
    atoms: Atoms,
}

/// Moves the normal windows of `pids` to `area` of `screen`, less its panels,
/// restored first if they are maximized or full screen.
pub fn place(pids: &[u32], screen: &ScreenInfo, area: Area) -> Result<Placed> {
    let (conn, number) = RustConnection::connect(None).map_err(failed)?;
    let root = conn.setup().roots[number].root;
    let atoms = Atoms::new(&conn).map_err(failed)?;
    let atoms = atoms.reply().map_err(failed)?;
    let x11 = X11 { conn, root, atoms };
    if !(x11.numbers(root, atoms._NET_SUPPORTED)?).contains(&atoms._NET_MOVERESIZE_WINDOW) {
        return Err(Error::Desktop(
            "this window manager lets no program place another's windows".into(),
        ));
    }
    let rect = area_rect(&without_panels(*screen, &x11.work_areas()?), area);
    let (mut windows, mut not_sized) = (0, 0);
    for window in x11.numbers(root, atoms._NET_CLIENT_LIST)? {
        // One that closes meanwhile is no reason to leave the others.
        if x11.is_wanted(window, pids).unwrap_or(false)
            && let Ok(sized) = x11.put(window, rect)
        {
            windows += 1;
            not_sized += usize::from(!sized);
        }
    }
    Ok(match windows {
        0 => Placed::NoWindow,
        windows => Placed::Moved { windows, not_sized },
    })
}

impl X11 {
    /// A property of 32-bit numbers; none if it is not there.
    fn numbers(&self, window: Window, property: u32) -> Result<Vec<u32>> {
        let get = |kind| {
            self.conn
                .get_property(false, window, property, kind, 0, LONGEST)
        };
        let reply = get(AtomEnum::ANY).map_err(failed)?.reply();
        let reply = reply.map_err(failed)?;
        Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
    }

    /// The parts of the desktop without panels: of each monitor where the
    /// window manager says it (`_GTK_WORKAREAS_D0` for the first desktop), else
    /// the one of all monitors together.
    fn work_areas(&self) -> Result<Vec<u32>> {
        let desktop = self.numbers(self.root, self.atoms._NET_CURRENT_DESKTOP)?;
        let desktop = desktop.first().copied().unwrap_or(0);
        let name = format!("_GTK_WORKAREAS_D{desktop}");
        let each = self.conn.intern_atom(true, name.as_bytes());
        let each = each.map_err(failed)?.reply().map_err(failed)?.atom;
        let each = match each {
            x11rb::NONE => Vec::new(),
            each => self.numbers(self.root, each)?,
        };
        if !each.is_empty() {
            return Ok(each);
        }
        let all = self.numbers(self.root, self.atoms._NET_WORKAREA)?;
        let of = all.as_chunks::<4>().0.get(desktop as usize);
        Ok(of.map(|area| area.to_vec()).unwrap_or_default())
    }

    fn is_wanted(&self, window: Window, pids: &[u32]) -> Result<bool> {
        let kinds = self.numbers(window, self.atoms._NET_WM_WINDOW_TYPE)?;
        let normal = kinds.is_empty() || kinds.contains(&self.atoms._NET_WM_WINDOW_TYPE_NORMAL);
        let pid = self.numbers(window, self.atoms._NET_WM_PID)?;
        Ok(normal && pid.first().is_some_and(|pid| pids.contains(pid)))
    }

    /// Asks the window manager for something about a window.
    fn ask(&self, window: Window, what: u32, data: [u32; 5]) -> Result<()> {
        let message = ClientMessageEvent::new(32, window, what, data);
        let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let sent = self.conn.send_event(false, self.root, to, message);
        sent.map_err(failed)?.check().map_err(failed)
    }

    /// What the user sees around the window: its frame, less the shadow a
    /// window that draws its own frame has in it.
    fn extents(&self, window: Window) -> Result<Extents> {
        let four = |property| -> Result<Extents> {
            let numbers = self.numbers(window, property)?;
            let small = |n: &u32| i32::try_from(*n).unwrap_or(0).min(1000);
            let numbers: Vec<i32> = numbers.iter().map(small).collect();
            Ok(numbers.try_into().unwrap_or_default())
        };
        let frame = four(self.atoms._NET_FRAME_EXTENTS)?;
        let shadow = four(self.atoms._GTK_FRAME_EXTENTS)?;
        Ok(std::array::from_fn(|i| frame[i] - shadow[i]))
    }

    /// Where the window's own part is, on the root window.
    fn rect(&self, window: Window) -> Result<Rect> {
        let size = self.conn.get_geometry(window).map_err(failed)?;
        let at = self.conn.translate_coordinates(window, self.root, 0, 0);
        let (size, at) = (size.reply(), at.map_err(failed)?.reply());
        let (size, at) = (size.map_err(failed)?, at.map_err(failed)?);
        let (x, y) = (at.dst_x.into(), at.dst_y.into());
        Ok((x, y, size.width.into(), size.height.into()))
    }

    /// Whether it got the size too: some take only certain ones.
    fn put(&self, window: Window, rect: Rect) -> Result<bool> {
        let atoms = &self.atoms;
        let remove = 0;
        for (one, two) in [
            (atoms._NET_WM_STATE_FULLSCREEN, 0),
            (
                atoms._NET_WM_STATE_MAXIMIZED_VERT,
                atoms._NET_WM_STATE_MAXIMIZED_HORZ,
            ),
        ] {
            let data = [remove, one, two, PAGER, 0];
            self.ask(window, atoms._NET_WM_STATE, data)?;
        }
        let deadline = Instant::now() + SETTLE;
        let mut asked = None;
        loop {
            // In this order: once the window is where it was asked to be, it is
            // restored too, and only then its frame is the one it keeps.
            let now = self.rect(window)?;
            let wanted = inner(rect, self.extents(window)?);
            let there = asked == Some(wanted) && now == wanted;
            if there || Instant::now() >= deadline {
                return Ok((now.2, now.3) == (wanted.2, wanted.3));
            }
            if asked != Some(wanted) {
                let (x, y, width, height) = wanted;
                let all = 0b1111 << 8;
                let how = u32::from(Gravity::STATIC) | all | PAGER << 12;
                let data = [how, x.cast_unsigned(), y.cast_unsigned(), width, height];
                self.ask(window, atoms._NET_MOVERESIZE_WINDOW, data)?;
                asked = Some(wanted);
            }
            std::thread::sleep(LOOK);
        }
    }
}

/// What the work areas (x, y, width and height of each) leave of a screen; all
/// of it if they are not about it.
fn without_panels(screen: ScreenInfo, areas: &[u32]) -> ScreenInfo {
    let end = |at: i32, size: u32| i64::from(at) + i64::from(size);
    let common = |area: &[u32; 4]| {
        let (ax, ay) = (area[0].cast_signed(), area[1].cast_signed());
        let (x, y) = (ax.max(screen.x), ay.max(screen.y));
        let right = end(ax, area[2]).min(end(screen.x, screen.width));
        let bottom = end(ay, area[3]).min(end(screen.y, screen.height));
        Some(ScreenInfo {
            x,
            y,
            width: u32::try_from(right - i64::from(x))
                .ok()
                .filter(|&w| w > 0)?,
            height: u32::try_from(bottom - i64::from(y))
                .ok()
                .filter(|&h| h > 0)?,
            ..screen
        })
    };
    let size = |s: &ScreenInfo| u64::from(s.width) * u64::from(s.height);
    let areas = areas.as_chunks().0.iter().filter_map(common);
    areas.max_by_key(size).unwrap_or(screen)
}

/// The window's own part of `rect`, with that much around it.
fn inner((x, y, width, height): Rect, [left, right, top, bottom]: Extents) -> Rect {
    let less = |size: u32, by: i32| size.saturating_add_signed(-by).max(1);
    (
        x + left,
        y + top,
        less(width, left + right),
        less(height, top + bottom),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panels_keep_their_part_of_the_screen() {
        let screen = |x, y, width, height| ScreenInfo {
            x,
            y,
            width,
            height,
            scale_milli: 1000,
            primary: true,
        };
        let right = screen(1920, 0, 1280, 720);
        // One area per monitor: a panel on top of the left one, a dock at the
        // bottom of the right one.
        let each = [0, 30, 1920, 1050, 1920, 0, 1280, 660];
        assert_eq!(without_panels(right, &each), screen(1920, 0, 1280, 660));
        // One for both.
        let both = [0, 30, 3200, 1050];
        assert_eq!(without_panels(right, &both), screen(1920, 30, 1280, 690));
        // None, and one that is not about this screen.
        assert_eq!(without_panels(right, &[]), right);
        assert_eq!(without_panels(right, &[0, 0, 1920, 1080]), right);
    }

    #[test]
    fn frames_are_inside_the_area_and_shadows_outside() {
        let area = (100, 0, 800, 600);
        assert_eq!(inner(area, [1, 1, 24, 2]), (101, 24, 798, 574));
        assert_eq!(inner(area, [-20, -20, -15, -25]), (80, -15, 840, 640));
        assert_eq!(inner((0, 0, 4, 4), [9, 9, 9, 9]), (9, 9, 1, 1));
    }
}
