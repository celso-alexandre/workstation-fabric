//! Feeds the camera of a peer to the OBS Virtual Camera, which call apps can
//! pick. OBS Studio brings it; none of its code is here, only the layout of the
//! memory through which its camera takes pictures (`docs/DECISIONS.md` D87).

use std::mem::offset_of;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, ID3D11RenderTargetView, ID3D11ShaderResourceView,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
    MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RegCloseKey, RegOpenKeyExW,
};
use windows::core::{Error as OsError, PCWSTR, w};
use wsf_core::video::{
    CodecCaps, Presented, Presenter, StreamConfig, VideoSink, VirtualCamera, VirtualCameraState,
};
use wsf_core::{Error, Result};

use super::convert::Converter;
use super::decode::{MfDecoder, Picture};
use super::gpu::{Gpu, create};
use super::mf::MediaFoundation;
use super::present::{FineTimers, Renderer};
use super::viewer::{Sink, decoders};
use crate::camera::{MAX_SIZE, REPEAT, limited};

/// The DirectShow filter that OBS Studio registers.
const FILTER: PCWSTR = w!(r"SOFTWARE\Classes\CLSID\{A3FCE0F5-3493-419F-958A-ABA1250EC20B}");
/// The shared memory that the filter reads. Whoever feeds it creates it.
const MAPPING: PCWSTR = w!("OBSVirtualCamVideo");
/// Always the same size, whatever the peer sends: a call app that has the
/// camera open should not see its size change, and Chromium takes the colors
/// of this camera for BT.709 at this size, but for BT.601 at 1280x720.
const WIDTH: usize = MAX_SIZE.0 as usize;
const HEIGHT: usize = MAX_SIZE.1 as usize;
/// 30 pictures a second, in units of 100 ns.
const INTERVAL: u64 = 333_333;
/// A call app lets go of the memory of the last stream a moment after it ends.
const LETS_GO: Duration = Duration::from_secs(1);

/// Takes the camera of a peer.
pub fn virtual_camera() -> Result<Box<dyn VirtualCamera>> {
    MediaFoundation::get()?;
    Ok(Box::new(ObsCamera))
}

struct ObsCamera;

impl VirtualCamera for ObsCamera {
    fn state(&self) -> VirtualCameraState {
        let mut key = HKEY::default();
        // SAFETY: a constant path, and a live local for the key, which is
        // closed again.
        let found = unsafe {
            let found = RegOpenKeyExW(HKEY_LOCAL_MACHINE, FILTER, None, KEY_READ, &mut key);
            if found == ERROR_SUCCESS {
                let _ = RegCloseKey(key);
            }
            found
        };
        match found == ERROR_SUCCESS {
            true => VirtualCameraState::Ready,
            false => VirtualCameraState::NotInstalled,
        }
    }

    fn check(&self) -> Result<()> {
        if self.state() != VirtualCameraState::Ready {
            return Err(Error::camera(NOT_INSTALLED));
        }
        let start = Instant::now();
        while exists(MAPPING) {
            if start.elapsed() >= LETS_GO {
                return Err(in_use());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }

    fn decoders(&self) -> Vec<CodecCaps> {
        limited(decoders())
    }

    fn open(&self, config: &StreamConfig) -> Result<Box<dyn VideoSink>> {
        let gpu = Gpu::hardware(None).map_err(|e| super::os_error("Direct3D 11 device", e))?;
        let decoder = MfDecoder::new(gpu.clone(), config.codec, &config.mode)?;
        let presenter = CameraPresenter::open(gpu.clone(), MAPPING)?;
        Ok(Box::new(Sink::new(gpu, decoder, presenter)))
    }
}

const NOT_INSTALLED: &str = "the OBS Virtual Camera is not installed; it comes with OBS Studio";

fn in_use() -> Error {
    Error::camera("the OBS Virtual Camera is in use by another program, such as OBS")
}

fn exists(name: PCWSTR) -> bool {
    // SAFETY: a terminated string; the handle is closed again.
    unsafe {
        match OpenFileMappingW(FILE_MAP_READ.0, false, name) {
            Ok(mapping) => {
                let _ = CloseHandle(mapping);
                true
            }
            Err(_) => false,
        }
    }
}

/// Draws pictures of any size, on black, into the shared memory. The size and
/// the colors come from each picture, not from what the peer announced.
struct CameraPresenter {
    gpu: Gpu,
    renderer: Renderer,
    target: ID3D11RenderTargetView,
    drawn: ID3D11ShaderResourceView,
    converter: Converter,
    /// Where the CPU can read the result.
    readable: ID3D11Texture2D,
    shared: Shared,
    _timers: FineTimers,
}

impl CameraPresenter {
    fn open(gpu: Gpu, name: PCWSTR) -> Result<CameraPresenter> {
        let shared = Shared::create(name)?;
        let new = || {
            let bgra = gpu.picture(
                DXGI_FORMAT_B8G8R8A8_UNORM,
                MAX_SIZE,
                D3D11_BIND_RENDER_TARGET,
            )?;
            let device = &gpu.device;
            Ok(CameraPresenter {
                renderer: Renderer::new(gpu.clone())?,
                // SAFETY: a view of a live texture.
                target: create(|new| unsafe {
                    device.CreateRenderTargetView(&bgra, None, Some(new))
                })?,
                drawn: gpu.view(&bgra)?,
                converter: Converter::new(gpu.clone(), MAX_SIZE.0, MAX_SIZE.1)?,
                readable: gpu.texture(&D3D11_TEXTURE2D_DESC {
                    Width: MAX_SIZE.0,
                    Height: MAX_SIZE.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                })?,
                gpu: gpu.clone(),
                shared,
                _timers: FineTimers::new(),
            })
        };
        new().map_err(|e: OsError| super::os_error("Direct3D 11 pictures", e))
    }

    fn write(&mut self, picture: &Picture) -> windows::core::Result<()> {
        let (width, height) = MAX_SIZE;
        self.renderer.draw(picture, &self.target, width, height)?;
        let context = &self.gpu.context;
        // The converter could not read what is still bound to be drawn into.
        // SAFETY: plain call.
        unsafe { context.OMSetRenderTargets(None, None) };
        let nv12 = self.converter.convert(&self.drawn, None);
        // SAFETY: both textures are NV12 of one size on this device. The
        // mapped rows, luma and then chroma, are valid until Unmap.
        unsafe {
            context.CopyResource(&self.readable, &nv12);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&self.readable, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let len = pitch * (HEIGHT * 3 / 2 - 1) + WIDTH;
            let rows = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len);
            self.shared.publish(rows, pitch, nanoseconds());
            context.Unmap(&self.readable, 0);
        }
        Ok(())
    }
}

impl Presenter for CameraPresenter {
    type Frame = Picture;

    fn present(&mut self, picture: &Picture) -> Result<Presented> {
        self.write(picture)
            .map_err(|e| super::os_error("cannot feed the virtual camera", e))?;
        Ok(Presented::Shown)
    }

    fn repeat_after(&self) -> Duration {
        REPEAT
    }
}

/// The time of the performance counter, which all processes share.
fn nanoseconds() -> u64 {
    let (mut now, mut per_second) = (0, 0);
    // SAFETY: both write to live locals. They do not fail since Windows XP.
    unsafe {
        let _ = QueryPerformanceCounter(&mut now);
        let _ = QueryPerformanceFrequency(&mut per_second);
    }
    (now as u128 * 1_000_000_000 / per_second.max(1) as u128) as u64
}

const STARTING: u32 = 1;
const READY: u32 = 2;
const STOPPING: u32 = 3;
const FRAMES: usize = 3;
/// Before the pixels of a frame: its time, in a block of this size.
const ALIGNMENT: usize = 32;

/// The start of the shared memory.
#[repr(C)]
struct Header {
    write_idx: u32,
    read_idx: u32,
    state: u32,
    offsets: [u32; FRAMES],
    kind: u32,
    width: u32,
    height: u32,
    interval: u64,
    reserved: [u32; 8],
}

const FIRST: usize = size_of::<Header>().next_multiple_of(ALIGNMENT);
const FRAME: usize = (ALIGNMENT + WIDTH * HEIGHT * 3 / 2).next_multiple_of(ALIGNMENT);
const SIZE: usize = FIRST + FRAMES * FRAME;

/// The memory that the filter reads in every program that has the camera open.
/// Only atomics and raw writes touch it, because they read at the same time.
struct Shared {
    mapping: HANDLE,
    view: *mut u8,
    written: u32,
}

// SAFETY: the memory and the handle belong to this value alone and work on any
// thread.
unsafe impl Send for Shared {}

impl Shared {
    fn create(name: PCWSTR) -> Result<Shared> {
        let error = |e| super::os_error("memory of the virtual camera", e);
        // SAFETY: a terminated string. The error code is that of the call
        // before it.
        let (mapping, before) = unsafe {
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                SIZE as u32,
                name,
            );
            (mapping, GetLastError())
        };
        // Closed when this fails from here on.
        let mut shared = Shared {
            mapping: mapping.map_err(error)?,
            view: null_mut(),
            written: 0,
        };
        if before == ERROR_ALREADY_EXISTS {
            return Err(in_use());
        }
        // SAFETY: the whole of a mapping that we own.
        let view = unsafe { MapViewOfFile(shared.mapping, FILE_MAP_ALL_ACCESS, 0, 0, SIZE) };
        if view.Value.is_null() {
            return Err(error(OsError::from_thread()));
        }
        shared.view = view.Value.cast();
        // SAFETY: the view is large enough and aligned to pages. Nobody reads
        // the rest while the state is 0.
        unsafe {
            shared.view.cast::<Header>().write(Header {
                write_idx: 0,
                read_idx: 0,
                state: 0,
                offsets: [0, 1, 2].map(|n| (FIRST + n * FRAME) as u32),
                kind: 0,
                width: MAX_SIZE.0,
                height: MAX_SIZE.1,
                interval: INTERVAL,
                reserved: [0; 8],
            });
        }
        shared.set(offset_of!(Header, state), STARTING);
        Ok(shared)
    }

    /// After everything written before it.
    fn set(&self, offset: usize, value: u32) {
        // SAFETY: a field of the header, aligned, which is only accessed
        // atomically from the first state on.
        let field = unsafe { AtomicU32::from_ptr(self.view.add(offset).cast()) };
        field.store(value, Ordering::Release);
    }

    /// Writes the next frame and makes it the one to read. `rows`: those of the
    /// luma, then those of the chroma, `pitch` bytes apart.
    fn publish(&mut self, rows: &[u8], pitch: usize, time: u64) {
        assert!(pitch >= WIDTH && rows.len() >= pitch * (HEIGHT * 3 / 2 - 1) + WIDTH);
        self.written = self.written.wrapping_add(1);
        self.set(offset_of!(Header, write_idx), self.written);
        let start = FIRST + self.written as usize % FRAMES * FRAME;
        // SAFETY: the frame lies in the view, its start is aligned, and each
        // row was just checked to be there. Readers are at another frame.
        unsafe {
            let frame = self.view.add(start);
            frame.cast::<u64>().write(time);
            for (n, row) in rows.chunks(pitch).take(HEIGHT * 3 / 2).enumerate() {
                let to = frame.add(ALIGNMENT + n * WIDTH);
                copy_nonoverlapping(row.as_ptr(), to, WIDTH);
            }
        }
        self.set(offset_of!(Header, read_idx), self.written);
        self.set(offset_of!(Header, state), READY);
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: the view and the handle are ours and not used after.
        unsafe {
            if !self.view.is_null() {
                self.set(offset_of!(Header, state), STOPPING);
                let view = MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view.cast(),
                };
                let _ = UnmapViewOfFile(view);
            }
            let _ = CloseHandle(self.mapping);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode::{Color, Matrix};
    use super::super::video_tests::{Source, encoded, live_camera, mode, warp_picture, whole};
    use super::*;
    use windows::core::HSTRING;
    use wsf_core::video::{Chroma, Codec, EncodedFrame};

    /// Another view of the memory, as the filter has it.
    struct Reader {
        mapping: HANDLE,
        view: *const u8,
    }

    impl Reader {
        fn open(name: PCWSTR) -> Reader {
            // SAFETY: a terminated string and a handle that we own.
            unsafe {
                let mapping = OpenFileMappingW(FILE_MAP_READ.0, false, name).unwrap();
                let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0).Value;
                assert!(!view.is_null());
                let view = view.cast_const().cast();
                Reader { mapping, view }
            }
        }

        fn u32(&self, at: usize) -> u32 {
            // SAFETY: aligned and within the header.
            unsafe { self.view.add(at).cast::<u32>().read_volatile() }
        }

        fn u64(&self, at: usize) -> u64 {
            // SAFETY: aligned and within the view.
            unsafe { self.view.add(at).cast::<u64>().read_volatile() }
        }

        /// The time and the pixels of the frame that may be read now.
        fn frame(&self) -> (u64, Vec<u8>) {
            let start = self.u32(12 + self.u32(4) as usize % 3 * 4) as usize;
            assert_eq!(start % 32, 0);
            let mut pixels = vec![0; 1920 * 1080 * 3 / 2];
            // SAFETY: the frame lies in the view. Nothing writes meanwhile.
            unsafe {
                let from = self.view.add(start + 32);
                copy_nonoverlapping(from, pixels.as_mut_ptr(), pixels.len());
            }
            (self.u64(start), pixels)
        }
    }

    impl Drop for Reader {
        fn drop(&mut self) {
            // SAFETY: ours and not used after.
            unsafe {
                let view = MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view.cast_mut().cast(),
                };
                let _ = UnmapViewOfFile(view);
                let _ = CloseHandle(self.mapping);
            }
        }
    }

    /// Never the one of the real camera.
    fn test_name(what: &str) -> HSTRING {
        format!("wsf-test-camera-{what}-{}", std::process::id()).into()
    }

    /// The numbers are the ones of the filter, not of `Header`.
    #[test]
    fn the_shared_memory_is_as_the_filter_reads_it() {
        let name = test_name("layout");
        let name = PCWSTR(name.as_ptr());
        assert!(!exists(name));
        let mut shared = Shared::create(name).unwrap();
        let reader = Reader::open(name);
        assert!(exists(name));
        let second = Shared::create(name).err().unwrap().to_string();
        assert!(second.contains("in use by another program"), "{second}");
        assert_eq!([0, 4, 8].map(|at| reader.u32(at)), [0, 0, 1]);
        assert_eq!([24, 28, 32].map(|at| reader.u32(at)), [0, 1920, 1080]);
        assert_eq!(reader.u64(40), 333_333);

        // Rows with a gap between them, which must not get into the frame.
        let pitch = 2048;
        let mut last = Vec::new();
        for n in 1..=4 {
            let row = |row: usize| {
                let mut bytes = vec![0xee; pitch];
                bytes[..1920].fill((row + n) as u8);
                bytes
            };
            let rows = (0..1620).flat_map(row).collect::<Vec<_>>();
            shared.publish(&rows, pitch, n as u64 * 1000);
            let index = n as u32;
            assert_eq!([0, 4, 8].map(|at| reader.u32(at)), [index, index, 2]);
            let (time, pixels) = reader.frame();
            assert_eq!(time, n as u64 * 1000);
            let whole = pixels
                .chunks(1920)
                .enumerate()
                .all(|(row, bytes)| bytes.iter().all(|b| *b == (row + n) as u8));
            assert!(whole, "frame {n}");
            // A reader of the frame before is not disturbed.
            let starts = [0, 1, 2].map(|i| reader.u32(12 + i * 4));
            if n > 1 {
                assert_eq!(reader.u64(starts[(n - 1) % 3] as usize), last[n - 2]);
            }
            last.push(time);
        }
        drop(shared);
        assert_eq!(reader.u32(8), 3, "stopping");
        drop(reader);
        assert!(!exists(name));
    }

    /// A picture in full range, as a Mac sends it, of another shape than the
    /// camera and with a border that belongs to the codec.
    #[test]
    fn pictures_arrive_in_the_colors_and_the_size_of_the_camera() {
        const WHITE: [u8; 3] = [255, 128, 128];
        const RED: [u8; 3] = [54, 99, 255];
        const GREEN: [u8; 3] = [182, 30, 12];
        let color = |x: u32, y: u32| match (y < 36, x < 24) {
            (false, _) => GREEN,
            (true, true) => WHITE,
            (true, false) => RED,
        };
        let gpu = Gpu::warp();
        let picture = warp_picture(
            &gpu,
            (48, 48),
            whole(48, 36),
            Color {
                matrix: Matrix::Bt709,
                full_range: true,
            },
            |x, y| color(x, y)[0],
            |x, y| {
                let [_, cb, cr] = color(x * 2, y * 2);
                [cb, cr]
            },
        );
        let name = test_name("colors");
        let name = PCWSTR(name.as_ptr());
        let mut presenter = CameraPresenter::open(gpu, name).unwrap();
        let reader = Reader::open(name);
        // Twice, as a still picture is shown again.
        for n in 1..=2 {
            presenter.present(&picture).unwrap();
            assert_eq!(reader.u32(4), n);
            let (_, pixels) = reader.frame();
            // 4:3 in the middle: 1440 columns. Limited range from here on.
            for (x, y, expected) in [
                (120, 540, [16, 128, 128]),
                (600, 540, [235, 128, 128]),
                (1300, 10, [63, 102, 240]),
                (1300, 1070, [63, 102, 240]),
                (1800, 540, [16, 128, 128]),
            ] {
                let chroma = 1920 * (1080 + y / 2) + x / 2 * 2;
                let found = [pixels[1920 * y + x], pixels[chroma], pixels[chroma + 1]];
                let close = found.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2);
                assert!(close, "{x},{y}: {found:?}, not {expected:?}");
            }
        }
    }

    /// A gradient above a checkerboard with a bright box that moves, for 30
    /// seconds. A call app shows it if it opens the camera meanwhile. Without
    /// OBS's own virtual camera ever started, apps can open this one only while
    /// it is fed.
    #[test]
    #[ignore = "feeds the OBS Virtual Camera; set WSF_LIVE_CAMERA_TESTS=1"]
    fn live_obs_camera_shows_generated_pictures() {
        if !live_camera() {
            return;
        }
        let camera = virtual_camera().unwrap();
        camera.check().unwrap();
        let mode = mode(1280, 720, 30);
        let config = StreamConfig {
            codec: Codec::H264,
            chroma: Chroma::Yuv420,
            mode,
            max_bitrate_kbps: 8_000,
        };
        let frames = encoded(&Source::new(&mode), &mode, true, 60);
        let mut sink = camera.open(&config).unwrap();
        let reader = Reader::open(MAPPING);
        assert!(camera.check().is_err(), "in use now");
        eprintln!("open the OBS Virtual Camera in a call app now");
        let start = Instant::now();
        for (n, frame) in (0..900).zip(frames.iter().cycle()) {
            let frame = EncodedFrame {
                frame: n,
                ..frame.clone()
            };
            if sink.decode(&frame).unwrap() {
                sink.present().unwrap();
            }
            let due = start + mode.frame_interval() * (n + 1);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        assert!(reader.u32(4) > 850, "{} pictures", reader.u32(4));
        drop(sink);
        assert_eq!(reader.u32(8), 3, "stopping");
    }
}
