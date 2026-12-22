//! Streams the screens of an X11 session. The X server gives any program the
//! picture of the screen (MIT-SHM) and tells when it changes (DAMAGE), so
//! nobody is asked here and the peer's view permission is the only gate, as
//! on Windows. X11 has no virtual displays to add.

use std::os::fd::OwnedFd;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    Capture, Captured, CodecCaps, DisplayHost, DisplayMode, DisplayTarget, Pipeline, StreamConfig,
    VideoSource,
};
use wsf_core::{Error, Result};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::damage::{ConnectionExt as _, Damage, ReportLevel};
use x11rb::protocol::randr::{ConnectionExt as _, NotifyMask};
use x11rb::protocol::shm::{ConnectionExt as _, Seg};
use x11rb::protocol::xfixes::{ConnectionExt as _, GetCursorImageReply};
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, ImageOrder, Window};
use x11rb::rust_connection::RustConnection;

use super::host::{LinuxEncoder, encoders};
use super::pipewire::Picture;
use super::{monitor_is_there, to_i16};
use crate::convert::{nv12_len, to_nv12};
use crate::linux_state::cast_mode;

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Video(format!("X11 capture: {e}"))
}

/// Why this X server gives no pictures, if it does not.
pub fn available() -> Result<()> {
    let (conn, screen) = RustConnection::connect(None).map_err(failed)?;
    start(&conn).and_then(|()| blue_first(&conn, screen).map(drop))
}

/// Every extension wants to be asked for its version first.
fn start(conn: &RustConnection) -> Result<()> {
    let missing = |what| move |_| Error::Unsupported(format!("an X server without {what}"));
    let damage = conn.damage_query_version(1, 1).map_err(failed)?;
    damage.reply().map_err(missing("DAMAGE"))?;
    let xfixes = conn.xfixes_query_version(5, 0).map_err(failed)?;
    xfixes.reply().map_err(missing("XFIXES"))?;
    Ok(())
}

/// Whether blue is the first of the four bytes of a pixel, else red. Others
/// are not supported.
fn blue_first(conn: &RustConnection, screen: usize) -> Result<bool> {
    let setup = conn.setup();
    let root = &setup.roots[screen];
    let visuals = root.allowed_depths.iter().flat_map(|d| &d.visuals);
    let visual = visuals
        .into_iter()
        .find(|v| v.visual_id == root.root_visual);
    let masks = visual.map(|v| (v.red_mask, v.green_mask, v.blue_mask));
    let mut formats = setup.pixmap_formats.iter();
    let four = formats.any(|f| f.depth == root.root_depth && f.bits_per_pixel == 32);
    match masks {
        Some((0xff_0000, 0xff00, 0xff))
            if four && setup.image_byte_order == ImageOrder::LSB_FIRST =>
        {
            Ok(true)
        }
        Some((0xff, 0xff00, 0xff_0000))
            if four && setup.image_byte_order == ImageOrder::LSB_FIRST =>
        {
            Ok(false)
        }
        _ => Err(Error::Unsupported(format!(
            "streaming an X11 screen with colours of {} bits",
            root.root_depth
        ))),
    }
}

/// The refresh rate of the monitor at the place of `screen`.
fn refresh_mhz(screen: &ScreenInfo) -> Option<u32> {
    let (conn, number) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots[number].root;
    conn.randr_query_version(1, 5).ok()?.reply().ok()?;
    let found = conn.randr_get_screen_resources_current(root).ok()?;
    let found = found.reply().ok()?;
    let place = (screen.x, screen.y, screen.width, screen.height);
    let mode = found.crtcs.iter().find_map(|&crtc| {
        let crtc = conn.randr_get_crtc_info(crtc, found.config_timestamp);
        let crtc = crtc.ok()?.reply().ok()?;
        let (width, height) = (crtc.width.into(), crtc.height.into());
        (place == (crtc.x.into(), crtc.y.into(), width, height)).then_some(crtc.mode)
    })?;
    let mode = found.modes.iter().find(|m| m.id == mode)?;
    let pixels = u64::from(mode.htotal) * u64::from(mode.vtotal);
    let rate = (u64::from(mode.dot_clock) * 1000).checked_div(pixels)?;
    u32::try_from(rate).ok().filter(|&rate| rate > 0)
}

pub struct X11Host;

impl DisplayHost for X11Host {
    fn encoders(&self) -> Vec<CodecCaps> {
        encoders()
    }

    fn can_extend(&self) -> bool {
        false
    }

    fn mode(&self, screen: &ScreenInfo) -> Result<DisplayMode> {
        if encoders().is_empty() {
            return Err(Error::Unsupported("no video encoder".into()));
        }
        // The encoders want even sides.
        let size = (screen.width & !1, screen.height & !1);
        Ok(cast_mode(screen, size, refresh_mhz(screen)))
    }

    fn open(
        &mut self,
        target: &DisplayTarget,
        config: &StreamConfig,
        _key: u64,
    ) -> Result<(ScreenInfo, Box<dyn VideoSource>)> {
        let DisplayTarget::Screen(screen) = target else {
            return Err(Error::Unsupported(
                "a virtual display in an X11 session (log in to a Wayland session)".into(),
            ));
        };
        let size = (config.mode.width, config.mode.height);
        let capture = ScreenCapture::open(screen, size)?;
        let encoder = LinuxEncoder::new(config)?;
        let source = Pipeline::new(capture, encoder, &config.mode);
        Ok((*screen, Box::new(source)))
    }
}

/// Memory that the X server writes pictures to.
struct Shared {
    data: NonNull<u8>,
    len: usize,
    segment: Seg,
}

// SAFETY: the mapping belongs to this value alone, and any thread may use it.
unsafe impl Send for Shared {}

impl Shared {
    fn new(conn: &RustConnection, len: usize) -> Result<Shared> {
        let version = conn.shm_query_version().map_err(failed)?;
        let version = version.reply().map_err(failed)?;
        if (version.major_version, version.minor_version) < (1, 2) {
            return Err(failed("no shared memory by file descriptor"));
        }
        let segment = conn.generate_id().map_err(failed)?;
        let size = u32::try_from(len).map_err(failed)?;
        let made = conn.shm_create_segment(segment, size, false);
        let fd: OwnedFd = made.map_err(failed)?.reply().map_err(failed)?.shm_fd;
        let (prot, flags) = (ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED);
        // SAFETY: a new mapping, at an address the system picks.
        let data = unsafe { mmap(std::ptr::null_mut(), len, prot, flags, &fd, 0) };
        let data = data.map_err(failed)?;
        let data = NonNull::new(data.cast()).ok_or_else(|| failed("no mapping"))?;
        Ok(Shared { data, len, segment })
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the mapping has this length and lives as long as this value.
        // The X server writes to it only between a request and its reply.
        unsafe { std::slice::from_raw_parts_mut(self.data.as_ptr(), self.len) }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: mapped by `new` with this length, and no slice is left.
        let _ = unsafe { munmap(self.data.as_ptr().cast(), self.len) };
    }
}

/// The picture of one monitor, with the pointer.
pub struct ScreenCapture {
    conn: RustConnection,
    root: Window,
    screen: ScreenInfo,
    size: (u32, u32),
    blue_first: bool,
    /// None over a network: the pictures come as messages then.
    shared: Option<Shared>,
    damage: Damage,
    /// Something was drawn since the last picture.
    drawn: bool,
    /// The place and the number of the pointer in the last picture.
    pointer: Option<(i16, i16, u32)>,
    /// When the last picture was taken.
    taken: Option<Instant>,
    /// The one at the encoder, and others to write to.
    pictures: Vec<Arc<Picture>>,
}

impl ScreenCapture {
    /// Captures `screen`, less a last odd column or row that is not in `size`.
    pub fn open(screen: &ScreenInfo, size: (u32, u32)) -> Result<ScreenCapture> {
        if size.0 > screen.width || size.1 > screen.height {
            return Err(failed("the screen is smaller than the stream"));
        }
        let (conn, number) = RustConnection::connect(None).map_err(failed)?;
        start(&conn)?;
        let blue_first = blue_first(&conn, number)?;
        let root = conn.setup().roots[number].root;
        let damage = conn.generate_id().map_err(failed)?;
        let watched = conn.damage_create(damage, root, ReportLevel::NON_EMPTY);
        watched.map_err(failed)?.check().map_err(failed)?;
        let _ = conn.randr_select_input(root, NotifyMask::SCREEN_CHANGE);
        let shared = Shared::new(&conn, size.0 as usize * size.1 as usize * 4);
        if let Err(e) = &shared {
            tracing::debug!("pictures without shared memory: {e}");
        }
        Ok(ScreenCapture {
            conn,
            root,
            screen: *screen,
            size,
            blue_first,
            shared: shared.ok(),
            damage,
            drawn: true,
            pointer: None,
            taken: None,
            pictures: Vec::new(),
        })
    }

    /// Whether the next picture will differ, and the pointer in it.
    fn news(&mut self) -> Result<Option<GetCursorImageReply>> {
        let pointer = self.conn.xfixes_get_cursor_image().map_err(failed)?;
        let pointer = pointer.reply().map_err(failed)?;
        // After the reply: events that came before it are read by then.
        while let Some(event) = self.conn.poll_for_event().map_err(failed)? {
            match event {
                Event::DamageNotify(_) => self.drawn = true,
                Event::RandrScreenChangeNotify(_) if !monitor_is_there(&self.screen) => {
                    return Err(failed("the monitor changed"));
                }
                _ => {}
            }
        }
        let moved = self.pointer != Some((pointer.x, pointer.y, pointer.cursor_serial));
        Ok((self.drawn || moved).then_some(pointer))
    }

    fn take(&mut self, pointer: &GetCursorImageReply) -> Result<Arc<Picture>> {
        // Before the picture is read: what is drawn from now on is news.
        self.drawn = false;
        let again = self
            .conn
            .damage_subtract(self.damage, x11rb::NONE, x11rb::NONE);
        again.map_err(failed)?;
        self.pointer = Some((pointer.x, pointer.y, pointer.cursor_serial));
        let (x, y) = (to_i16(self.screen.x), to_i16(self.screen.y));
        let side = |v: u32| u16::try_from(v).map_err(failed);
        let (width, height) = (side(self.size.0)?, side(self.size.1)?);
        let (all, format) = (!0, ImageFormat::Z_PIXMAP);
        let mut sent;
        let pixels = match &mut self.shared {
            Some(shared) => {
                let (kind, segment) = (format.into(), shared.segment);
                let got = self
                    .conn
                    .shm_get_image(self.root, x, y, width, height, all, kind, segment, 0);
                got.map_err(failed)?.reply().map_err(failed)?;
                shared.bytes()
            }
            None => {
                let got = self
                    .conn
                    .get_image(format, self.root, x, y, width, height, all);
                sent = got.map_err(failed)?.reply().map_err(failed)?.data;
                sent.as_mut_slice()
            }
        };
        let stride = self.size.0 as usize * 4;
        if pixels.len() < stride * self.size.1 as usize {
            return Err(failed("a picture that is too short"));
        }
        let corner = (
            i32::from(pointer.x) - i32::from(pointer.xhot) - self.screen.x,
            i32::from(pointer.y) - i32::from(pointer.yhot) - self.screen.y,
        );
        let image = (pointer.cursor_image.as_slice(), pointer.width.into());
        draw_pointer(pixels, stride, image, corner, self.blue_first);
        let free = self
            .pictures
            .iter_mut()
            .position(|p| Arc::get_mut(p).is_some());
        let index = free.unwrap_or_else(|| {
            let empty = vec![0; nv12_len(self.size.0, self.size.1)];
            self.pictures.push(Arc::new(Picture(empty)));
            self.pictures.len() - 1
        });
        if let Some(Picture(nv12)) = Arc::get_mut(&mut self.pictures[index]) {
            to_nv12(pixels, stride, self.size, self.blue_first, nv12);
        }
        Ok(self.pictures[index].clone())
    }

    /// Until the X server says something.
    fn wait(&self, time: Duration) -> Result<()> {
        self.conn.flush().map_err(failed)?;
        let mut ready = [PollFd::new(self.conn.stream(), PollFlags::IN)];
        let time = Timespec::try_from(time).map_err(failed)?;
        match poll(&mut ready, Some(&time)) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(e) => Err(failed(e)),
        }
    }
}

impl Capture for ScreenCapture {
    type Frame = Arc<Picture>;

    /// `timeout` is the time between two pictures, which this keeps.
    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<Arc<Picture>>>> {
        let end = Instant::now() + timeout;
        if let Some(taken) = self.taken {
            std::thread::sleep((taken + timeout).saturating_duration_since(Instant::now()));
        }
        let mut news = self.news()?;
        if news.is_none() {
            self.wait(end.saturating_duration_since(Instant::now()))?;
            news = self.news()?;
        }
        let Some(pointer) = news else {
            return Ok(None);
        };
        let at = Instant::now();
        self.taken = Some(at);
        let frame = self.take(&pointer)?;
        Ok(Some(Captured { frame, at }))
    }
}

/// Draws a pointer, whose colours are multiplied by its opacity already, with
/// its corner at `(x, y)` of a picture; any part of it may be outside.
fn draw_pointer(
    pixels: &mut [u8],
    stride: usize,
    (image, width): (&[u32], usize),
    (x, y): (i32, i32),
    blue_first: bool,
) {
    if width == 0 || stride == 0 {
        return;
    }
    let rows = image.chunks_exact(width).zip(y..);
    let rows = rows.filter_map(|(row, y)| Some((row, usize::try_from(y).ok()?)));
    for (row, y) in rows {
        let line = pixels.chunks_exact_mut(stride).nth(y);
        let Some((line, _)) = line.map(<[u8]>::as_chunks_mut::<4>) else {
            return;
        };
        for (&color, x) in row.iter().zip(x..) {
            let Some(pixel) = usize::try_from(x).ok().and_then(|x| line.get_mut(x)) else {
                continue;
            };
            let [blue, green, red, opacity] = color.to_le_bytes();
            let over = match blue_first {
                true => [blue, green, red],
                false => [red, green, blue],
            };
            for (below, over) in pixel.iter_mut().zip(over) {
                let left = u32::from(*below) * (255 - u32::from(opacity)) / 255;
                *below = u8::try_from(left + u32::from(over)).unwrap_or(u8::MAX);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_covers_what_is_under_it_and_ends_at_the_edges() {
        // 3 by 2 pixels, all 100.
        let mut pixels = vec![100; 24];
        // Solid red, nothing, half of a white: 2 by 2, one column outside.
        let image = [0xffff_0000, 0x0000_0000, 0xffff_0000, 0x8080_8080];
        draw_pointer(&mut pixels, 12, (&image, 2), (2, 0), true);
        assert_eq!(pixels[8..11], [0, 0, 255]);
        assert_eq!(pixels[..8], [100; 8]);
        let mut pixels = vec![100; 24];
        draw_pointer(&mut pixels, 12, (&image, 2), (-1, -1), true);
        assert_eq!(pixels[..3], [177; 3]);
        assert_eq!(pixels[4..], [100; 20]);
        // Red first.
        let mut pixels = vec![100; 24];
        draw_pointer(&mut pixels, 12, (&image, 2), (0, 1), false);
        assert_eq!(pixels[12..15], [255, 0, 0]);
    }
}
