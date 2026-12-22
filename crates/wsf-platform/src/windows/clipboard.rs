//! The clipboard: text (`CF_UNICODETEXT`) with its "HTML Format" and "Rich
//! Text Format", images ("PNG", `CF_DIBV5`, and whatever Windows turns into a
//! `CF_BITMAP`), files (`CF_HDROP`), and the formats apps use to mark content
//! as private, which are checked before anything else is read. One thread owns
//! a message-only window and does every open, read and write:
//! `SetClipboardData` needs an owner window, and the window must keep answering
//! what other programs send it while this process owns the clipboard. It only
//! copies bytes; the caller's thread makes them into a clip and back. The change
//! counter is the clipboard sequence number, read without opening the clipboard.
//!
//! Verification: `tests/windows_clipboard.rs` runs all of it against the
//! clipboard of a private window station. The layouts (`clip_formats`) and the
//! marks (`clipboard_marks`) are unit-tested on every OS.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    GetDIBits, GetObjectW, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::{CF_BITMAP, CF_DIBV5, CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_MESSAGE, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_QUIT, WM_USER,
};
use windows::core::{HSTRING, PCWSTR, w};
use wsf_core::clip::{
    Clip, MAX_CLIP_FILES, MAX_PNG, MAX_RICH, Pixels, decode_png, encode_png, image_fits,
};
use wsf_core::protocol::MAX_CLIPBOARD;
use wsf_core::{Clipboard, Error, Result};

use crate::clip_formats::{
    dib_from_pixels, drop_from_paths, html_from_cf, html_to_cf, paths_from_drop,
};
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

/// The registered formats, 0 where the name could not be registered: then
/// that format is neither read nor written.
#[derive(Clone, Copy)]
struct Formats {
    html: u32,
    rtf: u32,
    png: u32,
    drop_effect: u32,
}

impl Formats {
    fn register() -> Formats {
        Formats {
            html: register("HTML Format"),
            rtf: register("Rich Text Format"),
            png: register("PNG"),
            drop_effect: register("Preferred DropEffect"),
        }
    }
}

/// The number of a named format; 0 if it cannot be registered.
fn register(name: &str) -> u32 {
    // SAFETY: a valid, NUL-terminated name that outlives the call.
    unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
}

/// The clipboard's content as it was there: the first of files, text and
/// image that is.
enum Raw {
    Files(Vec<Vec<u16>>),
    Text {
        units: Vec<u16>,
        html: Option<Vec<u8>>,
        rtf: Option<Vec<u8>>,
    },
    Png(Vec<u8>),
    /// Top row first, BGR and a byte without meaning.
    Bitmap {
        width: u32,
        height: u32,
        bgrx: Vec<u8>,
    },
    ImageTooLarge,
}

/// The data of each format to write.
type Blobs = Vec<(u32, Vec<u8>)>;

enum Request {
    Read(mpsc::Sender<Result<Option<Raw>>>),
    Write(Blobs, mpsc::Sender<Result<()>>),
}

struct WindowsClipboard {
    requests: mpsc::Sender<Request>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    formats: Formats,
}

/// The clipboard of this session.
pub fn clipboard() -> Result<Box<dyn Clipboard>> {
    let formats = Formats::register();
    let (requests, queue) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("wsf-clipboard-window".into())
        .spawn(move || window_thread(&queue, &ready_tx, formats))?;
    match ready_rx.recv() {
        Ok(Ok(thread_id)) => Ok(Box::new(WindowsClipboard {
            requests,
            thread_id,
            thread: Some(thread),
            formats,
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

    fn read(&mut self) -> Result<Option<Clip>> {
        self.ask(Request::Read)?.map(clip).transpose()
    }

    fn write(&mut self, clip: &Clip) -> Result<()> {
        let blobs = blobs(clip, self.formats)?;
        self.ask(|reply| Request::Write(blobs, reply))
    }
}

fn clip(raw: Raw) -> Result<Clip> {
    let png = |png| Clip {
        png: Some(png),
        ..Clip::default()
    };
    Ok(match raw {
        Raw::Files(paths) => Clip {
            files: (paths.iter())
                .map(|path| PathBuf::from(OsString::from_wide(path)))
                .collect(),
            ..Clip::default()
        },
        Raw::Text { units, html, rtf } => Clip {
            html: html.as_deref().and_then(html_from_cf),
            rtf,
            ..Clip::text(to_lf(&String::from_utf16_lossy(&units)))
        },
        Raw::Png(data) => png(data),
        Raw::Bitmap {
            width,
            height,
            bgrx: mut data,
        } => {
            for pixel in data.as_chunks_mut::<4>().0 {
                let [b, g, r, _] = *pixel;
                *pixel = [r, g, b, 255];
            }
            png(encode_png(&Pixels {
                width,
                height,
                rgba: data,
            })?)
        }
        Raw::ImageTooLarge => Clip {
            image_too_large: true,
            ..Clip::default()
        },
    })
}

/// The data to put on the clipboard for a clip, the richest format first.
fn blobs(clip: &Clip, formats: Formats) -> Result<Blobs> {
    let mut blobs: Blobs = Vec::new();
    if !clip.files.is_empty() {
        let wide = |path: &PathBuf| path.as_os_str().encode_wide().collect();
        let paths: Vec<Vec<u16>> = clip.files.iter().map(wide).collect();
        blobs.push((CF_HDROP.0.into(), drop_from_paths(&paths)));
        // Without it Explorer could move the files away on paste.
        let copy = DROPEFFECT_COPY.0.to_le_bytes().to_vec();
        blobs.push((formats.drop_effect, copy));
    }
    if let Some(html) = &clip.html {
        blobs.push((formats.html, html_to_cf(html)));
    }
    if let Some(rtf) = &clip.rtf {
        blobs.push((formats.rtf, rtf.iter().copied().chain([0]).collect()));
    }
    if let Some(text) = &clip.text {
        let units = to_crlf(text);
        let units = units.encode_utf16().chain([0]);
        blobs.push((
            CF_UNICODETEXT.0.into(),
            units.flat_map(u16::to_le_bytes).collect(),
        ));
    }
    if let Some(png) = &clip.png {
        blobs.push((CF_DIBV5.0.into(), dib_from_pixels(&decode_png(png)?)));
        blobs.push((formats.png, png.clone()));
    }
    blobs.retain(|(format, _)| *format != 0);
    Ok(blobs)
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

fn window_thread(
    queue: &mpsc::Receiver<Request>,
    ready: &mpsc::Sender<Result<u32>>,
    formats: Formats,
) {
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
    let marks = WINDOWS_MARKS.map(|name| (name, register(name)));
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
                        let _ = reply.send(read(window, &marks, formats));
                    }
                    Request::Write(blobs, reply) => {
                        let _ = reply.send(write(window, &blobs));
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
fn with_data<T>(open: &Opened, format: u32, f: impl FnOnce(&[u8]) -> T) -> Option<T> {
    if !has(open, format) {
        return None;
    }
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

/// Whether the clipboard has data in `format`.
fn has(_open: &Opened, format: u32) -> bool {
    // SAFETY: plain call while the clipboard is open.
    format != 0 && unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

/// The clipboard's content, unless a mark says it is private or a mark cannot
/// be checked.
fn read(window: HWND, marks: &[(&str, u32)], formats: Formats) -> Result<Option<Raw>> {
    let open = open(window)?;
    if marks.iter().any(|&(_, format)| format == 0) {
        return Ok(None);
    }
    let present: Vec<(&str, Option<Vec<u8>>)> = marks
        .iter()
        .filter(|&&(_, format)| has(&open, format))
        .map(|&(name, format)| {
            let data = with_data(&open, format, |b| b[..b.len().min(MARK_BYTES)].to_vec());
            (name, data)
        })
        .collect();
    if windows_secret(present.iter().map(|(name, data)| (*name, data.as_deref()))) {
        return Ok(None);
    }
    let files = with_data(&open, CF_HDROP.0.into(), |data| {
        paths_from_drop(data, MAX_CLIP_FILES + 1)
    });
    if let Some(paths) = files.flatten().filter(|paths| !paths.is_empty()) {
        return Ok(Some(Raw::Files(paths)));
    }
    // UTF-16 up to the first NUL. Every unit is at least one UTF-8 byte, so
    // more units than the limit is too large.
    let units = with_data(&open, CF_UNICODETEXT.0.into(), |bytes| {
        let units = bytes.as_chunks::<2>().0.iter();
        let units = units.map(|&c| u16::from_le_bytes(c));
        let units = units.take_while(|&u| u != 0).take(MAX_CLIPBOARD + 1);
        units.collect::<Vec<u16>>()
    });
    if let Some(units) = units.filter(|units| !units.is_empty()) {
        // One over the limit is left out by the core; its header adds a little.
        let rich = |format: u32| {
            let data = with_data(&open, format, |bytes| {
                (bytes.len() <= MAX_RICH + 4096).then(|| bytes.to_vec())
            });
            data.flatten()
        };
        let (html, mut rtf) = (rich(formats.html), rich(formats.rtf));
        if let Some(rtf) = &mut rtf {
            let end = rtf.iter().position(|b| *b == 0).unwrap_or(rtf.len());
            rtf.truncate(end);
        }
        return Ok(Some(Raw::Text { units, html, rtf }));
    }
    let png = with_data(&open, formats.png, |bytes| {
        (bytes.len() <= MAX_PNG).then(|| bytes.to_vec())
    });
    match png {
        Some(Some(png)) => return Ok(Some(Raw::Png(png))),
        Some(None) => return Ok(Some(Raw::ImageTooLarge)),
        None => {}
    }
    match has(&open, CF_BITMAP.0.into()) {
        true => bitmap(&open).map(Some),
        false => Ok(None),
    }
}

/// The clipboard's `CF_BITMAP`, which Windows makes from any bitmap there.
fn bitmap(_open: &Opened) -> Result<Raw> {
    // SAFETY: the clipboard is open on this thread. The handle stays owned
    // by the clipboard.
    let handle = unsafe { GetClipboardData(CF_BITMAP.0.into()) }
        .map_err(|e| clipboard_error("cannot read the image", e))?;
    let bitmap = HBITMAP(handle.0);
    let mut about = BITMAP::default();
    let size = size_of::<BITMAP>() as i32;
    // SAFETY: a bitmap of the clipboard, and a BITMAP of `size` bytes the call
    // fills.
    let got = unsafe { GetObjectW(HGDIOBJ(bitmap.0), size, Some((&raw mut about).cast())) };
    if got == 0 {
        return Err(clipboard_error("cannot read the image", "no size"));
    }
    let (width, height) = (about.bmWidth.unsigned_abs(), about.bmHeight.unsigned_abs());
    if !image_fits(width, height) {
        return Ok(Raw::ImageTooLarge);
    }
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative: the top row first.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bgrx = vec![0u8; width as usize * height as usize * 4];
    // SAFETY: plain call; the context is deleted below.
    let dc = unsafe { CreateCompatibleDC(None) };
    // SAFETY: `bgrx` has room for `height` rows of `width` 32-bit pixels, which
    // is what `info` asks for; the bitmap is not selected into a context here.
    let rows = unsafe {
        GetDIBits(
            dc,
            bitmap,
            0,
            height,
            Some(bgrx.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    // SAFETY: created above and not used after this.
    let _ = unsafe { DeleteDC(dc) };
    if rows as u32 != height {
        return Err(clipboard_error("cannot read the image", "no pixels"));
    }
    Ok(Raw::Bitmap {
        width,
        height,
        bgrx,
    })
}

/// Memory for the clipboard, freed unless the clipboard took it.
struct Memory(HGLOBAL);

impl Memory {
    fn with(data: &[u8]) -> Result<Memory> {
        // SAFETY: plain allocation.
        let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, data.len()) }
            .map_err(|e| clipboard_error("cannot allocate", e))?;
        let memory = Memory(memory);
        // SAFETY: the object allocated above, unlocked below.
        let to = unsafe { GlobalLock(memory.0) };
        if to.is_null() {
            return Err(clipboard_error("cannot lock", "no memory"));
        }
        // SAFETY: `to` is the start of `data.len()` writable bytes that nothing
        // else uses. Unlocked right after.
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), to.cast::<u8>(), data.len());
            let _ = GlobalUnlock(memory.0);
        }
        Ok(memory)
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: the clipboard did not take the memory; nothing else uses it.
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

/// Replaces the clipboard's content with these formats.
fn write(window: HWND, blobs: &Blobs) -> Result<()> {
    let blobs: Vec<(u32, Memory)> = (blobs.iter())
        .map(|(format, data)| Ok((*format, Memory::with(data)?)))
        .collect::<Result<_>>()?;
    let _open = open(window)?;
    // SAFETY: the clipboard is open on this thread, with `window` as the owner
    // to be.
    unsafe { EmptyClipboard() }.map_err(|e| clipboard_error("cannot empty", e))?;
    for (format, memory) in blobs {
        // SAFETY: as above. On success the clipboard owns the memory.
        unsafe { SetClipboardData(format, Some(HANDLE(memory.0.0))) }
            .map_err(|e| clipboard_error("cannot set the content", e))?;
        std::mem::forget(memory);
    }
    Ok(())
}
