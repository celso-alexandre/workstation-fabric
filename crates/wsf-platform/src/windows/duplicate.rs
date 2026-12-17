//! Captures a monitor with Desktop Duplication, mouse pointer included.
//!
//! Windows gives no picture of the secure desktop (lock screen, permission
//! prompts) to a program of the user, and blacks out protected content.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::Direct3D11::{ID3D11ShaderResourceView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_POINTER_SHAPE_INFO, DXGI_OUTDUPL_POINTER_SHAPE_TYPE,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR,
    DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication,
    IDXGIResource,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::{Error, Interface, Result};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{Capture, Captured, DisplayMode};

use super::convert::{Converter, Pointer, Shape};
use super::gpu::{Gpu, Output, outputs};

/// How long the picture may be gone: a mode change, the secure desktop.
const GONE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_millis(200);
/// How often the place of the monitor is looked up.
const LOOK: Duration = Duration::from_secs(1);
/// Larger than any pointer.
const MAX_POINTER: u32 = 1024;

pub struct DesktopCapture {
    gpu: Gpu,
    /// What DXGI and GDI call the monitor.
    name: String,
    size: (u32, u32),
    converter: Converter,
    duplication: Option<Duplication>,
    /// Since when there is none, and when to try again.
    gone: (Instant, Instant),
    pace: Pace,
    /// The desktop without the pointer.
    desktop: ID3D11Texture2D,
    desktop_view: ID3D11ShaderResourceView,
    pointer: Option<Pointer>,
    /// Of the pointer's upper left corner. `None` while it is hidden, drawn
    /// into the desktop by Windows, or on another monitor.
    place: Option<[i32; 2]>,
    screen: ScreenInfo,
    looked: Instant,
}

struct Duplication {
    output: IDXGIOutputDuplication,
    /// It gave no frame yet.
    fresh: bool,
    /// It gave a frame, which is ours until the next one is asked for.
    holding: bool,
}

impl DesktopCapture {
    /// The monitor `name`, which must have the size of `mode`.
    pub fn start(
        name: &str,
        screen: ScreenInfo,
        mode: &DisplayMode,
    ) -> wsf_core::Result<DesktopCapture> {
        super::dpi_aware();
        let error = |e| super::os_error("desktop capture", e);
        let size = (mode.width, mode.height);
        let output = find(name, size)?.map_err(error)?;
        let gpu = Gpu::hardware(Some(&output.adapter)).map_err(error)?;
        let duplication = duplicate(&gpu, &output).map_err(|e| match e.code() {
            E_INVALIDARG => super::os_error("cannot capture the screen twice at a time", e),
            _ => super::os_error("cannot capture the screen", e),
        })?;
        let desktop = gpu
            .picture(DXGI_FORMAT_B8G8R8A8_UNORM, size, Default::default())
            .map_err(error)?;
        let now = Instant::now();
        Ok(DesktopCapture {
            name: name.into(),
            size,
            converter: Converter::new(gpu.clone(), size.0, size.1).map_err(error)?,
            duplication: Some(duplication),
            gone: (now, now),
            pace: Pace::new(mode.frame_interval(), now),
            desktop_view: gpu.view(&desktop).map_err(error)?,
            desktop,
            pointer: None,
            place: None,
            screen,
            looked: now,
            gpu,
        })
    }

    pub fn gpu(&self) -> &Gpu {
        &self.gpu
    }

    /// Duplicates the monitor again if it is time to. Returns whether it is
    /// duplicated now.
    fn recover(&mut self, now: Instant) -> wsf_core::Result<bool> {
        if self.duplication.is_none() && now >= self.gone.1 {
            let output = find(&self.name, self.size)?;
            match output.and_then(|output| duplicate(&self.gpu, &output)) {
                Ok(duplication) => self.duplication = Some(duplication),
                Err(e) => self.wait(now, e)?,
            }
        }
        Ok(self.duplication.is_some())
    }

    /// There is no picture and trying again at once makes no sense.
    fn wait(&mut self, now: Instant, e: Error) -> wsf_core::Result<()> {
        self.duplication = None;
        if now.duration_since(self.gone.0) >= GONE {
            return Err(super::os_error("the screen is not shown any more", e));
        }
        self.gone.1 = now + RETRY;
        Ok(())
    }

    /// Waits for a change that shows. Returns when it happened.
    fn acquire(&mut self, timeout: Duration) -> Result<Option<Instant>> {
        let Some(duplication) = &mut self.duplication else {
            return Ok(None);
        };
        let output = duplication.output.clone();
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        let milliseconds = timeout.as_micros().div_ceil(1000) as u32;
        // SAFETY: plain calls with pointers to live values. The frame before
        // is kept until here because Windows then only notes what changes
        // instead of copying all of it. No reference to its texture is left.
        unsafe {
            if std::mem::take(&mut duplication.holding) {
                output.ReleaseFrame()?;
            }
            match output.AcquireNextFrame(milliseconds, &mut info, &mut resource) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    return Ok(None);
                }
                acquired => acquired?,
            }
        }
        duplication.holding = true;
        // Without a present time only the pointer changed. The first frame is
        // all there is until something else changes.
        let first = std::mem::take(&mut duplication.fresh);
        let changed = info.LastPresentTime != 0 || first;
        if changed {
            let frame: ID3D11Texture2D = resource.ok_or_else(Error::empty)?.cast()?;
            // SAFETY: both textures belong to this device and have the size
            // of the monitor, which `find` checked.
            unsafe { self.gpu.context.CopyResource(&self.desktop, &frame) };
        }
        let before = self.place;
        if info.LastMouseUpdateTime != 0 {
            let position = info.PointerPosition;
            let place = [position.Position.x, position.Position.y];
            self.place = position.Visible.as_bool().then_some(place);
            if info.PointerShapeBufferSize != 0 {
                self.pointer = self.shape(&output, info.PointerShapeBufferSize)?;
            }
        }
        let shows = changed || before.is_some() || self.place.is_some();
        let at = info.LastPresentTime.max(info.LastMouseUpdateTime);
        Ok(shows.then(|| instant(at)))
    }

    fn shape(&self, output: &IDXGIOutputDuplication, size: u32) -> Result<Option<Pointer>> {
        let mut data = vec![0_u8; size as usize];
        let mut info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
        // SAFETY: the buffer has the length that is passed; the rest are live
        // locals.
        unsafe {
            let data = data.as_mut_ptr().cast();
            output.GetFramePointerShape(size, data, &mut 0, &mut info)?;
        }
        let shape = pointer_shape(&info, &data);
        shape
            .map(|shape| self.converter.pointer(&shape))
            .transpose()
    }
}

impl Capture for DesktopCapture {
    type Frame = ID3D11Texture2D;

    fn next_frame(
        &mut self,
        timeout: Duration,
    ) -> wsf_core::Result<Option<Captured<ID3D11Texture2D>>> {
        let end = Instant::now() + timeout;
        if self.looked.elapsed() >= LOOK {
            self.looked = Instant::now();
            let mut monitors = super::monitors().unwrap_or_default().into_iter();
            if let Some((_, screen)) = monitors.find(|(name, _)| *name == self.name) {
                self.screen = screen;
            }
        }
        // Meanwhile Windows gathers what changes.
        sleep_until(self.pace.due.min(end));
        loop {
            let now = Instant::now();
            if !self.recover(now)? {
                sleep_until(end);
                return Ok(None);
            }
            match self.acquire(end.saturating_duration_since(now)) {
                Ok(Some(at)) => {
                    self.pace.took(Instant::now());
                    let pointer = self.pointer.as_ref().zip(self.place);
                    let frame = self.converter.convert(&self.desktop_view, pointer);
                    return Ok(Some(Captured { frame, at }));
                }
                Ok(None) if Instant::now() >= end => return Ok(None),
                Ok(None) => {}
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    if self.duplication.take().is_some_and(|d| !d.fresh) {
                        self.gone = (now, now);
                    } else {
                        self.wait(now, e)?;
                    }
                }
                Err(e) => return Err(super::os_error("cannot capture the screen", e)),
            }
        }
    }

    fn screen(&self) -> Option<ScreenInfo> {
        Some(self.screen)
    }
}

/// Keeps the pictures close to the refresh rate, over which the encoder spreads
/// its bitrate: the pointer may move far more often. Up to half an interval is
/// saved up, and the interval is a little short, so that the pictures of a
/// display that is not exactly on time never wait.
struct Pace {
    interval: Duration,
    due: Instant,
}

impl Pace {
    fn new(interval: Duration, now: Instant) -> Pace {
        Pace {
            interval: interval * 7 / 8,
            due: now,
        }
    }

    fn took(&mut self, now: Instant) {
        self.due = (self.due + self.interval).max(now + self.interval / 2);
    }
}

fn sleep_until(at: Instant) {
    std::thread::sleep(at.saturating_duration_since(Instant::now()));
}

/// When the performance counter showed this.
fn instant(counter: i64) -> Instant {
    let (mut now, mut per_second) = (0, 0);
    // SAFETY: both write to live locals. They do not fail since Windows XP.
    unsafe {
        let _ = QueryPerformanceCounter(&mut now);
        let _ = QueryPerformanceFrequency(&mut per_second);
    }
    let age = now.saturating_sub(counter).max(0) as f64 / per_second.max(1) as f64;
    let now = Instant::now();
    // The first frame of a still desktop is older. It counts as new.
    let age = if age < 1.0 { age } else { 0.0 };
    now.checked_sub(Duration::from_secs_f64(age)).unwrap_or(now)
}

/// The monitor if it can be captured as it is. The outer error is final, the
/// inner one may pass.
fn find(name: &str, (width, height): (u32, u32)) -> wsf_core::Result<Result<Output>> {
    let output = match outputs() {
        Ok(outputs) => outputs
            .into_iter()
            .find(|output| super::device_name(&output.desc.DeviceName) == name),
        Err(e) => return Ok(Err(e)),
    };
    let Some(output) = output else {
        return Ok(Err(Error::new(
            DXGI_ERROR_ACCESS_LOST,
            "the monitor is not connected",
        )));
    };
    let turned = output.desc.Rotation;
    if turned != DXGI_MODE_ROTATION_IDENTITY && turned != DXGI_MODE_ROTATION_UNSPECIFIED {
        let what = "streaming a screen that is rotated in the display settings";
        return Err(wsf_core::Error::Unsupported(what.into()));
    }
    let area = output.desc.DesktopCoordinates;
    let now = (area.right - area.left, area.bottom - area.top);
    if now != (width as i32, height as i32) {
        return Err(wsf_core::Error::Video(format!(
            "the screen changed from {width}x{height} to {}x{}",
            now.0, now.1
        )));
    }
    Ok(Ok(output))
}

fn duplicate(gpu: &Gpu, output: &Output) -> Result<Duplication> {
    let device = &gpu.device;
    // SAFETY: plain calls that return new objects.
    let output = unsafe {
        // In a high dynamic range mode the first converts to this format
        // itself.
        match output.output.cast::<IDXGIOutput5>() {
            Ok(output) => output.DuplicateOutput1(device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM]),
            Err(_) => output
                .output
                .cast::<IDXGIOutput1>()?
                .DuplicateOutput(device),
        }
    }?;
    Ok(Duplication {
        output,
        fresh: true,
        holding: false,
    })
}

/// What a pointer shape covers and flips. `None` if its bytes are not what its
/// description says.
pub fn pointer_shape(info: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, data: &[u8]) -> Option<Shape> {
    const COVER: u8 = 255;
    let kind = DXGI_OUTDUPL_POINTER_SHAPE_TYPE(info.Type as i32);
    let monochrome = kind == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME;
    // A monochrome shape has two masks, one above the other.
    let (width, height) = (info.Width, info.Height / if monochrome { 2 } else { 1 });
    let sizes = 1..=MAX_POINTER;
    if !sizes.contains(&width) || !sizes.contains(&height) {
        return None;
    }
    let row = |y: u32| data.get(y as usize * info.Pitch as usize..);
    let bit = |x: u32, y: u32| Some(row(y)?.get(x as usize / 8)? >> (7 - x % 8) & 1 == 1);
    let pixel = |x: u32, y: u32| row(y)?.get(x as usize * 4..)?.first_chunk::<4>().copied();
    let (mut colors, mut flips) = (Vec::new(), Vec::new());
    for (y, x) in (0..height).flat_map(|y| (0..width).map(move |x| (y, x))) {
        let nothing = [0; 4];
        let (color, flip) = match kind {
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME => match (bit(x, y)?, bit(x, y + height)?) {
                (false, false) => ([0, 0, 0, COVER], nothing),
                (false, true) => ([255, 255, 255, COVER], nothing),
                (true, false) => (nothing, nothing),
                (true, true) => (nothing, [255; 4]),
            },
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR => (pixel(x, y)?, nothing),
            DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR => match pixel(x, y)? {
                [b, g, r, 0] => ([b, g, r, COVER], nothing),
                flip => (nothing, flip),
            },
            _ => return None,
        };
        colors.extend(color);
        flips.extend(flip);
    }
    colors.extend(flips);
    Some(Shape {
        width,
        height,
        pixels: colors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(kind: i32, width: u32, height: u32, pitch: u32) -> DXGI_OUTDUPL_POINTER_SHAPE_INFO {
        DXGI_OUTDUPL_POINTER_SHAPE_INFO {
            Type: kind as u32,
            Width: width,
            Height: height,
            Pitch: pitch,
            ..Default::default()
        }
    }

    #[test]
    fn pointer_shapes_cover_or_flip() {
        // 10 columns in rows of 4 bytes, one row of each mask: black, white,
        // nothing, flipped, and so on; the last two flipped.
        let data = [0b0011_0011, 0b1111_1111, 9, 9, 0b0101_0101, 0b1111_1111];
        let shape = pointer_shape(&info(1, 10, 2, 4), &data).unwrap();
        assert_eq!((shape.width, shape.height), (10, 1));
        let (colors, flips) = shape.pixels.as_chunks::<4>().0.split_at(10);
        let (none, all) = ([0; 4], [255; 4]);
        assert_eq!(colors[..4], [[0, 0, 0, 255], all, none, none]);
        assert_eq!(flips[..4], [none, none, none, all]);
        assert_eq!((colors[9], flips[9]), (none, all));

        // Two rows of two pixels with a gap between the rows.
        let pixels = [[1, 2, 3, 0], [4, 5, 6, 255], [0; 4], [7, 8, 9, 0], [9; 4]];
        let data = pixels.as_flattened();
        let shape = pointer_shape(&info(2, 2, 2, 12), data).unwrap();
        let (colors, flips) = shape.pixels.as_chunks::<4>().0.split_at(4);
        assert_eq!(colors, [pixels[0], pixels[1], pixels[3], pixels[4]]);
        assert_eq!(flips, [none; 4]);

        let shape = pointer_shape(&info(4, 2, 1, 8), data).unwrap();
        let (colors, flips) = shape.pixels.as_chunks::<4>().0.split_at(2);
        assert_eq!(colors, [[1, 2, 3, 255], none]);
        assert_eq!(flips, [none, [4, 5, 6, 255]]);
    }

    #[test]
    fn pointer_shapes_without_all_their_bytes_are_refused() {
        let data = [0; 64];
        assert!(pointer_shape(&info(2, 4, 4, 16), &data).is_some());
        for wrong in [
            info(2, 4, 4, 17),
            info(2, 4, 5, 16),
            info(1, 8, 130, 1),
            info(1, 8, 1, 1),
            info(2, 0, 4, 16),
            info(2, u32::MAX, u32::MAX, u32::MAX),
            info(3, 4, 4, 16),
        ] {
            assert_eq!(pointer_shape(&wrong, &data), None, "{wrong:?}");
        }
    }

    #[test]
    fn pictures_on_time_do_not_wait_and_pointer_moves_do() {
        let ms = Duration::from_millis;
        let start = Instant::now();
        let mut pace = Pace::new(ms(10), start);
        // A still hour, then pictures of a display that is 5 % faster than it
        // says, up to 2 ms late.
        let first = start + Duration::from_secs(3600);
        for n in 0..1000 {
            let late = ms(u64::from(n * 7 % 3));
            let arrives = first + ms(10) * n * 19 / 20 + late;
            assert!(pace.due <= arrives, "picture {n}");
            pace.took(arrives);
        }
        // The pointer moves all the time.
        let from = pace.due;
        for _ in 0..80 {
            pace.took(pace.due);
        }
        assert_eq!(pace.due - from, ms(700));
    }
}
