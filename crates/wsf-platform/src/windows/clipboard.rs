//! The clipboard as plain text (`CF_UNICODETEXT`), and the formats apps use
//! to mark content as private. One thread owns a message-only window and does
//! every open, read and write: `SetClipboardData` needs an owner window, and
//! the window must keep answering what other programs send it while this
//! process owns the clipboard. The change counter is the clipboard sequence
//! number, read without opening the clipboard.
//!
//! Verification: compiled, and its pure parts (`clipboard_marks`) are
//! unit-tested. The live test is gated and has not run.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, WPARAM};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_QUIT, WM_USER,
};
use windows::core::{HSTRING, PCWSTR, w};
use wsf_core::protocol::MAX_CLIPBOARD;
use wsf_core::{Clipboard, Error, Result};

use crate::clipboard_marks::{WINDOWS_MARKS, to_crlf, to_lf, windows_secret};

/// Attempts to open the clipboard while another program has it open.
const OPEN_TRIES: u32 = 5;
const OPEN_PAUSE: Duration = Duration::from_millis(5);
/// Bytes read from a marking format: the DWORD ones need four.
const MARK_BYTES: usize = 4;
/// Posted to the thread after a request was queued.
const WM_REQUEST: u32 = WM_APP;

fn clipboard_error(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Clipboard(format!("{what}: {e}"))
}

enum Request {
    Read(mpsc::Sender<Result<Option<String>>>),
    Write(String, mpsc::Sender<Result<()>>),
}

struct WindowsClipboard {
    requests: mpsc::Sender<Request>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

/// The clipboard of this session.
pub fn clipboard() -> Result<Box<dyn Clipboard>> {
    let (requests, queue) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("wsf-clipboard-window".into())
        .spawn(move || window_thread(&queue, &ready_tx))?;
    match ready_rx.recv() {
        Ok(Ok(thread_id)) => Ok(Box::new(WindowsClipboard {
            requests,
            thread_id,
            thread: Some(thread),
        })),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err(clipboard_error("clipboard thread", "ended during start"))
        }
    }
}

impl WindowsClipboard {
    /// Queues a request for the window thread and waits for its answer.
    fn ask<T>(&self, request: impl FnOnce(mpsc::Sender<Result<T>>) -> Request) -> Result<T> {
        let gone = || clipboard_error("clipboard thread", "gone");
        let (tx, rx) = mpsc::channel();
        self.requests.send(request(tx)).map_err(|_| gone())?;
        // SAFETY: plain call; the thread has a message queue (created before
        // it reported its ID).
        unsafe { PostThreadMessageW(self.thread_id, WM_REQUEST, WPARAM(0), LPARAM(0)) }
            .map_err(|e| clipboard_error("clipboard thread", e))?;
        rx.recv().map_err(|_| gone())?
    }
}

impl Clipboard for WindowsClipboard {
    fn changes(&mut self) -> u64 {
        // SAFETY: plain call; it does not open the clipboard.
        u64::from(unsafe { GetClipboardSequenceNumber() })
    }

    fn read(&mut self) -> Result<Option<String>> {
        self.ask(Request::Read)
    }

    fn write(&mut self, text: &str) -> Result<()> {
        self.ask(|reply| Request::Write(text.to_string(), reply))
    }
}

impl Drop for WindowsClipboard {
    fn drop(&mut self) {
        // SAFETY: plain call; the thread has a message queue.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn window_thread(queue: &mpsc::Receiver<Request>, ready: &mpsc::Sender<Result<u32>>) {
    // SAFETY: the system class STATIC needs no registration; HWND_MESSAGE
    // makes a message-only window, which is never shown; no create data.
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
    };
    let window = match window {
        Ok(window) => window,
        Err(e) => {
            let _ = ready.send(Err(clipboard_error("clipboard window", e)));
            return;
        }
    };
    let mut msg = MSG::default();
    // SAFETY: `msg` is a writable MSG. PM_NOREMOVE only makes sure this
    // thread has a message queue, so PostThreadMessageW reaches it.
    let _ = unsafe { PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE) };
    // SAFETY: plain call.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    // 0 when a name cannot be registered: then nothing is read (fail closed).
    let marks = WINDOWS_MARKS.map(|name| {
        // SAFETY: a valid, NUL-terminated name that outlives the call.
        (name, unsafe {
            RegisterClipboardFormatW(&HSTRING::from(name))
        })
    });
    // Messages other programs send to the window, such as
    // WM_DESTROYCLIPBOARD while this process owns the clipboard, are
    // delivered inside GetMessageW, so they never wait long. 0 is WM_QUIT,
    // -1 an error.
    // SAFETY: `msg` is a writable MSG.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_REQUEST {
            while let Ok(request) = queue.try_recv() {
                match request {
                    Request::Read(reply) => {
                        let _ = reply.send(read(window, &marks));
                    }
                    Request::Write(text, reply) => {
                        let _ = reply.send(write(window, &text));
                    }
                }
            }
        } else {
            // SAFETY: a message just retrieved on this thread.
            unsafe { DispatchMessageW(&msg) };
        }
    }
    // SAFETY: the window created above on this thread.
    let _ = unsafe { DestroyWindow(window) };
}

/// The clipboard, open on this thread until dropped.
struct Opened;

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Opens the clipboard with `window` as the owner to be, trying again for a
/// moment while another program has it open.
fn open(window: HWND) -> Result<Opened> {
    let mut tries = 0;
    loop {
        // SAFETY: `window` belongs to this thread and lives until it ends.
        match unsafe { OpenClipboard(Some(window)) } {
            Ok(()) => return Ok(Opened),
            Err(e) => {
                tries += 1;
                if tries == OPEN_TRIES {
                    return Err(clipboard_error("cannot open the clipboard", e));
                }
                std::thread::sleep(OPEN_PAUSE);
            }
        }
    }
}

/// Runs `f` on the bytes of the clipboard's data in `format`, or `None` if
/// there are none. Needs the clipboard open on this thread.
fn with_data<T>(_open: &Opened, format: u32, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
    // SAFETY: the clipboard is open on this thread. The handle stays owned
    // by the clipboard.
    let handle = unsafe { GetClipboardData(format) }.ok()?;
    let memory = HGLOBAL(handle.0);
    // SAFETY: a global memory object of the clipboard, unlocked below.
    let data = unsafe { GlobalLock(memory) };
    if data.is_null() {
        return None;
    }
    // SAFETY: as above.
    let size = unsafe { GlobalSize(memory) };
    // SAFETY: GlobalLock returned the start of `size` readable bytes, which
    // stay valid until GlobalUnlock.
    let result = f(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) });
    // SAFETY: locked above.
    let _ = unsafe { GlobalUnlock(memory) };
    Some(result)
}

/// The clipboard's text, unless a mark says it is private or a mark cannot
/// be checked.
fn read(window: HWND, marks: &[(&str, u32)]) -> Result<Option<String>> {
    let open = open(window)?;
    if marks.iter().any(|&(_, format)| format == 0) {
        return Ok(None);
    }
    let present: Vec<(&str, Option<Vec<u8>>)> = marks
        .iter()
        // SAFETY: plain call while the clipboard is open.
        .filter(|&&(_, format)| unsafe { IsClipboardFormatAvailable(format) }.is_ok())
        .map(|&(name, format)| {
            let data = with_data(&open, format, |b| b[..b.len().min(MARK_BYTES)].to_vec());
            (name, data)
        })
        .collect();
    if windows_secret(present.iter().map(|(name, data)| (*name, data.as_deref()))) {
        return Ok(None);
    }
    let format = u32::from(CF_UNICODETEXT.0);
    // SAFETY: plain call while the clipboard is open.
    if unsafe { IsClipboardFormatAvailable(format) }.is_err() {
        return Ok(None);
    }
    // UTF-16 up to the first NUL. Every unit is at least one UTF-8 byte, so
    // more units than the limit is too large.
    let units = with_data(&open, format, |bytes| {
        let units = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c));
        units
            .take_while(|&u| u != 0)
            .take(MAX_CLIPBOARD + 1)
            .collect::<Vec<u16>>()
    })
    .ok_or_else(|| clipboard_error("cannot read the clipboard", "no text data"))?;
    drop(open);
    if units.len() > MAX_CLIPBOARD {
        tracing::debug!("clipboard text too large to share");
        return Ok(None);
    }
    Ok(Some(to_lf(&String::from_utf16_lossy(&units))))
}

/// Replaces the clipboard's content with `text`.
fn write(window: HWND, text: &str) -> Result<()> {
    let units: Vec<u16> = to_crlf(text).encode_utf16().chain([0]).collect();
    let size = units.len() * 2;
    // SAFETY: plain allocation.
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, size) }
        .map_err(|e| clipboard_error("cannot allocate", e))?;
    // SAFETY: the object allocated above, unlocked below.
    let data = unsafe { GlobalLock(memory) };
    let placed = if data.is_null() {
        Err(clipboard_error("cannot lock", "no memory"))
    } else {
        // SAFETY: `data` is the start of `size` writable bytes, aligned for
        // u16 (global memory is 8-byte aligned), and `units` holds exactly
        // `size` bytes. Unlocked right after.
        unsafe {
            std::ptr::copy_nonoverlapping(units.as_ptr(), data.cast::<u16>(), units.len());
            let _ = GlobalUnlock(memory);
        }
        open(window).and_then(|_open| {
            // SAFETY: the clipboard is open on this thread, with `window` as
            // the owner to be.
            unsafe { EmptyClipboard() }.map_err(|e| clipboard_error("cannot empty", e))?;
            // SAFETY: as above. On success the clipboard owns the memory.
            unsafe { SetClipboardData(u32::from(CF_UNICODETEXT.0), Some(HANDLE(memory.0))) }
                .map_err(|e| clipboard_error("cannot set the text", e))?;
            Ok(())
        })
    };
    if placed.is_err() {
        // SAFETY: the clipboard did not take the memory; nothing else uses it.
        let _ = unsafe { GlobalFree(Some(memory)) };
    }
    placed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a text to the real clipboard and reads it back. It replaces
    /// the clipboard's content and restores nothing. Run with `--ignored`
    /// and `WSF_LIVE_CLIPBOARD_TESTS=1`, only on a machine nobody is using.
    #[test]
    #[ignore = "replaces the content of the real clipboard"]
    fn live_clipboard_round_trip() {
        if std::env::var("WSF_LIVE_CLIPBOARD_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_CLIPBOARD_TESTS=1 on a machine nobody is using");
            return;
        }
        let mut clipboard = clipboard().unwrap();
        let before = clipboard.changes();
        let text = "wsf clipboard test\nsecond line é 日本";
        clipboard.write(text).unwrap();
        assert_ne!(clipboard.changes(), before);
        assert_eq!(clipboard.read().unwrap().as_deref(), Some(text));
    }
}
