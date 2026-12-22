//! X11's `CLIPBOARD` selection: a program that has content answers those who
//! ask for it, in pieces (`INCR`) when it is large (ICCCM, section 2). XFixes
//! tells when another program takes the selection.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use rustix::event::PollFlags;
use wsf_core::{Error, Result};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    PropMode, Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent,
    Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{Formats, News, PATIENCE, READ_LIMIT, Selection, ready};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        TIMESTAMP,
        INCR,
        WSF_CLIPBOARD,
    }
}

/// Content above this goes in pieces of it. Every X server takes requests of
/// 256 KiB, and this leaves room for their headers.
const PIECE: usize = 200 << 10;

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Clipboard(format!("X11: {e}"))
}

/// Asks on one connection; a thread answers and listens on another.
pub struct X11 {
    conn: RustConnection,
    screen: usize,
    atoms: Atoms,
    owner: Arc<Owner>,
}

struct Owner {
    conn: RustConnection,
    window: Window,
    atoms: Atoms,
    news: News,
    /// What this program has on the clipboard, with the names as atoms.
    content: Mutex<Vec<(Atom, Arc<Vec<u8>>)>>,
}

fn open() -> Result<(RustConnection, usize, Atoms)> {
    let (conn, screen) = RustConnection::connect(None).map_err(failed)?;
    let atoms = Atoms::new(&conn).map_err(failed)?.reply().map_err(failed)?;
    Ok((conn, screen, atoms))
}

/// A window to put content on. Never shown.
fn window(conn: &RustConnection, screen: usize) -> Result<Window> {
    let window = conn.generate_id().map_err(failed)?;
    let root = conn.setup().roots[screen].root;
    let events = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
    let class = WindowClass::INPUT_OUTPUT;
    conn.create_window(0, window, root, 0, 0, 1, 1, 0, class, 0, &events)
        .map_err(failed)?;
    Ok(window)
}

impl X11 {
    pub fn connect() -> Result<X11> {
        let (conn, screen, atoms) = open()?;
        let owner = {
            let (conn, screen, atoms) = open()?;
            let window = window(&conn, screen)?;
            conn.xfixes_query_version(5, 0)
                .map_err(failed)?
                .reply()
                .map_err(|e| Error::Unsupported(format!("an X server without XFixes: {e}")))?;
            let mask = SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE;
            conn.xfixes_select_selection_input(window, atoms.CLIPBOARD, mask)
                .map_err(failed)?
                .check()
                .map_err(failed)?;
            Arc::new(Owner {
                conn,
                window,
                atoms,
                news: News::default(),
                content: Mutex::default(),
            })
        };
        let listens = owner.clone();
        std::thread::Builder::new()
            .name("wsf-clipboard".into())
            .spawn(move || {
                let why = listens.listen();
                tracing::warn!("the clipboard is not shared any more: X11: {why}");
                listens.news.lose();
            })?;
        Ok(X11 {
            conn,
            screen,
            atoms,
            owner,
        })
    }

    /// The next event that `wanted` gives something for.
    fn wait<T>(&self, deadline: Instant, wanted: impl Fn(&Event) -> Option<T>) -> Option<T> {
        self.conn.flush().ok()?;
        loop {
            while let Some(event) = self.conn.poll_for_event().ok()? {
                if let Some(found) = wanted(&event) {
                    return Some(found);
                }
            }
            if !ready(self.conn.stream(), PollFlags::IN, deadline) {
                return None;
            }
        }
    }

    /// The data of `target`, at most `max` bytes and one more.
    fn convert(&self, target: Atom, max: usize) -> Option<Vec<u8>> {
        // Its own window each time: a program whose content was not read to
        // its end would go on with it where the next one belongs. It sees that
        // the window is gone.
        let window = window(&self.conn, self.screen).ok()?;
        let data = self.convert_to(window, target, max);
        let _ = self.conn.destroy_window(window);
        let _ = self.conn.flush();
        data
    }

    fn convert_to(&self, window: Window, target: Atom, max: usize) -> Option<Vec<u8>> {
        let deadline = Instant::now() + READ_LIMIT;
        let (place, any) = (self.atoms.WSF_CLIPBOARD, AtomEnum::ANY);
        self.conn
            .convert_selection(
                window,
                self.atoms.CLIPBOARD,
                target,
                place,
                x11rb::CURRENT_TIME,
            )
            .ok()?;
        let given = self.wait(deadline, |event| match event {
            Event::SelectionNotify(e) if e.requestor == window => Some(e.property),
            _ => None,
        })?;
        if given == x11rb::NONE {
            return None;
        }
        let words = u32::try_from(max / 4 + 1).unwrap_or(u32::MAX);
        let take = || {
            let property = self.conn.get_property(false, window, place, any, 0, words);
            let property = property.ok()?.reply().ok()?;
            // Also tells the other program to go on.
            self.conn.delete_property(window, place).ok()?;
            Some(property)
        };
        let first = take()?;
        if first.type_ != self.atoms.INCR {
            let mut data = first.value;
            data.truncate(max + 1);
            return Some(data);
        }
        let mut data = Vec::new();
        while data.len() <= max {
            self.wait(deadline, |event| match event {
                Event::PropertyNotify(e) => {
                    let new = e.window == window && e.state == Property::NEW_VALUE;
                    (new && e.atom == place).then_some(())
                }
                _ => None,
            })?;
            let piece = take()?.value;
            if piece.is_empty() {
                break;
            }
            data.extend_from_slice(&piece[..piece.len().min(max + 1 - data.len())]);
        }
        Some(data)
    }

    fn atom(&self, name: &str) -> Option<Atom> {
        let reply = self.conn.intern_atom(false, name.as_bytes()).ok()?.reply();
        Some(reply.ok()?.atom)
    }
}

impl Selection for X11 {
    fn news(&self) -> &News {
        &self.owner.news
    }

    fn types(&mut self) -> Result<Vec<String>> {
        let owner = self.conn.get_selection_owner(self.atoms.CLIPBOARD);
        if owner.map_err(failed)?.reply().map_err(failed)?.owner == x11rb::NONE {
            return Ok(Vec::new());
        }
        let targets = self
            .convert(self.atoms.TARGETS, 1 << 16)
            .ok_or_else(|| failed("the program that has the content did not answer"))?;
        let targets = targets.as_chunks::<4>().0.iter();
        let names: Vec<_> = targets
            .map(|&atom| self.conn.get_atom_name(u32::from_ne_bytes(atom)))
            .collect();
        let names = names.into_iter().filter_map(|name| name.ok()?.reply().ok());
        Ok(names
            .map(|name| String::from_utf8_lossy(&name.name).into_owned())
            .collect())
    }

    fn fetch(&mut self, name: &str, max: usize) -> Option<Vec<u8>> {
        self.convert(self.atom(name)?, max)
    }

    fn own(&mut self, formats: Formats) -> Result<()> {
        let content = formats
            .into_iter()
            .filter_map(|(name, data)| Some((self.atom(name)?, Arc::new(data))))
            .collect();
        *self.owner.content() = content;
        let (conn, window, clipboard) = (
            &self.owner.conn,
            self.owner.window,
            self.owner.atoms.CLIPBOARD,
        );
        conn.set_selection_owner(window, clipboard, x11rb::CURRENT_TIME)
            .map_err(failed)?;
        let owner = conn.get_selection_owner(clipboard).map_err(failed)?;
        match owner.reply().map_err(failed)?.owner == window {
            true => Ok(()),
            false => Err(failed("another program kept the clipboard")),
        }
    }
}

/// Content on its way to a program in pieces.
struct Pieces {
    data: Arc<Vec<u8>>,
    kind: Atom,
    sent: usize,
    since: Instant,
}

impl Owner {
    fn content(&self) -> MutexGuard<'_, Vec<(Atom, Arc<Vec<u8>>)>> {
        self.content.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers and counts until the connection ends; returns why it did.
    fn listen(&self) -> x11rb::errors::ConnectionError {
        let mut time = x11rb::CURRENT_TIME;
        // By the window and property the program reads them from.
        let mut pieces: HashMap<(Window, Atom), Pieces> = HashMap::new();
        loop {
            let event = match self.conn.wait_for_event() {
                Ok(event) => event,
                Err(e) => return e,
            };
            let done = match event {
                Event::XfixesSelectionNotify(e) => {
                    if e.owner == self.window {
                        time = e.selection_timestamp;
                    } else {
                        self.content().clear();
                    }
                    self.news.change();
                    Ok(())
                }
                Event::SelectionRequest(e) => self.answer(&e, time, &mut pieces),
                Event::PropertyNotify(e) if e.state == Property::DELETE => {
                    let key = (e.window, e.atom);
                    self.go_on(key, &mut pieces)
                }
                // Errors of a program that is gone meanwhile are its own.
                _ => Ok(()),
            };
            if let Err(e) = done.and_then(|()| self.conn.flush()) {
                return e;
            }
        }
    }

    /// Gives a program what it asks for, or says that there is none.
    fn answer(
        &self,
        e: &SelectionRequestEvent,
        time: u32,
        pieces: &mut HashMap<(Window, Atom), Pieces>,
    ) -> std::result::Result<(), x11rb::errors::ConnectionError> {
        // Programs from before ICCCM name no property.
        let property = match e.property {
            x11rb::NONE => e.target,
            property => property,
        };
        let (to, replace) = (e.requestor, PropMode::REPLACE);
        let content = self.content().clone();
        let found = content.iter().find(|(name, _)| *name == e.target);
        let mut given = property;
        if e.target == self.atoms.TARGETS {
            let own = [self.atoms.TARGETS, self.atoms.TIMESTAMP];
            let names: Vec<Atom> = own
                .into_iter()
                .chain(content.iter().map(|(name, _)| *name))
                .collect();
            self.conn
                .change_property32(replace, to, property, AtomEnum::ATOM, &names)?;
        } else if e.target == self.atoms.TIMESTAMP {
            self.conn
                .change_property32(replace, to, property, AtomEnum::INTEGER, &[time])?;
        } else if let Some((kind, data)) = found {
            if data.len() <= PIECE {
                self.conn
                    .change_property8(replace, to, property, *kind, data)?;
            } else {
                // One that went away or stopped reading.
                pieces.retain(|_, p| p.since.elapsed() < PATIENCE * 10);
                let watch = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
                self.conn.change_window_attributes(to, &watch)?;
                let size = u32::try_from(data.len()).unwrap_or(u32::MAX);
                self.conn
                    .change_property32(replace, to, property, self.atoms.INCR, &[size])?;
                let waiting = Pieces {
                    data: data.clone(),
                    kind: *kind,
                    sent: 0,
                    since: Instant::now(),
                };
                pieces.insert((to, property), waiting);
            }
        } else {
            given = x11rb::NONE;
        }
        let answer = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: to,
            selection: e.selection,
            target: e.target,
            property: given,
        };
        self.conn
            .send_event(false, to, EventMask::NO_EVENT, answer)?;
        Ok(())
    }

    /// The next piece, after the program took the last one; an empty one ends
    /// the content.
    fn go_on(
        &self,
        key: (Window, Atom),
        pieces: &mut HashMap<(Window, Atom), Pieces>,
    ) -> std::result::Result<(), x11rb::errors::ConnectionError> {
        let Some(waiting) = pieces.get_mut(&key) else {
            return Ok(());
        };
        let end = (waiting.sent + PIECE).min(waiting.data.len());
        let piece = &waiting.data[waiting.sent..end];
        self.conn
            .change_property8(PropMode::REPLACE, key.0, key.1, waiting.kind, piece)?;
        let last = piece.is_empty();
        waiting.sent = end;
        waiting.since = Instant::now();
        if last {
            pieces.remove(&key);
            // Another name may still be on its way to the same window.
            if pieces.keys().any(|(window, _)| *window == key.0) {
                return Ok(());
            }
            let forget = ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT);
            self.conn.change_window_attributes(key.0, &forget)?;
        }
        Ok(())
    }
}
