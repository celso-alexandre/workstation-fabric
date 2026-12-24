//! Gives the first camera of this PC to a peer. A thread of its own reads the
//! pictures and keeps the newest, so that a slow encoder never adds delay.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    E_ACCESSDENIED, E_FAIL, ERROR_BUSY, ERROR_DEVICE_NOT_CONNECTED, ERROR_NO_SYSTEM_RESOURCES,
    ERROR_SHARING_VIOLATION,
};
use windows::Win32::Graphics::Direct3D11::{ID3D11ShaderResourceView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaSource, IMFMediaType, IMFSourceReader, IMFSourceReaderEx,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_E_HW_MFT_FAILED_START_STREAMING,
    MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED, MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_ENDOFSTREAM, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
};
use windows::core::{Error as OsError, Interface};
use wsf_core::video::{
    CameraHost, Capture, Captured, CodecCaps, DisplayMode, Pipeline, StreamConfig, VideoSource,
};
use wsf_core::{CameraProblem, Error, Result};

use super::convert::Converter;
use super::decode::pair;
use super::encode::{MfEncoder, encoders};
use super::gpu::{Gpu, outputs};
use super::mf::{Cameras, MediaFoundation, bytes};
use super::present::FineTimers;
use crate::camera::{FIRST, Format, NEXT, OBS_CAMERA, STALLED, choose};

/// The reading thread ends after the picture it waits for.
const PATIENCE: Duration = Duration::from_millis(500);
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Gives this device's camera to peers. Opens nothing yet.
pub fn camera_host() -> Result<Box<dyn CameraHost>> {
    Cameras::get()?;
    Ok(Box::new(WindowsCamera))
}

struct WindowsCamera;

impl CameraHost for WindowsCamera {
    fn encoders(&self) -> Vec<CodecCaps> {
        encoders()
    }

    fn mode(&self) -> Result<Option<DisplayMode>> {
        Ok(Device::first()?.map(|device| device.mode))
    }

    fn open(&mut self, config: &StreamConfig) -> Result<Box<dyn VideoSource>> {
        let device = Device::first()?.ok_or_else(|| Error::camera("there is no camera"))?;
        if device.mode != config.mode {
            return Err(Error::camera("the camera was replaced by another"));
        }
        // One of the adapters that `encoders` tested.
        let outputs = outputs().map_err(|e| super::os_error("Direct3D 11 device", e))?;
        let gpu = Gpu::hardware(outputs.first().map(|output| &output.adapter))
            .map_err(|e| super::os_error("Direct3D 11 device", e))?;
        let kbps = config.max_bitrate_kbps;
        let encoder = MfEncoder::new(&gpu, config.codec, &config.mode, kbps)?;
        // Last, so that nothing else can fail while the camera is on.
        let capture = CameraCapture::start(gpu, device)?;
        Ok(Box::new(Pipeline::new(capture, encoder, &config.mode)))
    }
}

/// What went wrong with a camera, in words.
fn problem(e: OsError) -> Error {
    let code = e.code();
    let busy = [
        ERROR_BUSY,
        ERROR_NO_SYSTEM_RESOURCES,
        ERROR_SHARING_VIOLATION,
    ];
    let (problem, why) = if code == E_ACCESSDENIED {
        let why = "Windows does not let this program use the camera; allow it in Settings > \
                   Privacy & security > Camera, also for desktop apps";
        (CameraProblem::Blocked, why)
    } else if code == MF_E_HW_MFT_FAILED_START_STREAMING
        || code == MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED
        || busy.iter().any(|busy| code == busy.to_hresult())
    {
        (
            CameraProblem::Busy,
            "the camera is in use by another program",
        )
    } else if code == MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED
        || code == ERROR_DEVICE_NOT_CONNECTED.to_hresult()
    {
        (CameraProblem::Other, "the camera was unplugged")
    } else {
        return Error::camera(format!("the camera does not work: {e}"));
    };
    Error::Camera {
        problem,
        why: why.into(),
    }
}

/// Turned off when dropped, whoever else still holds it.
struct Webcam(IMFMediaSource);

// SAFETY: media sources may be used from any thread of the multithreaded
// apartment, in which `MediaFoundation::get` puts all threads that choose no
// other.
unsafe impl Send for Webcam {}

impl Drop for Webcam {
    fn drop(&mut self) {
        // SAFETY: plain call. A second one fails harmlessly.
        let _ = unsafe { self.0.Shutdown() };
    }
}

/// Moves to the reading thread.
struct Reader(IMFSourceReader);

// SAFETY: as for `Webcam`; only one thread uses it at a time.
unsafe impl Send for Reader {}

/// A camera that is found but not on: that takes the first `ReadSample`.
struct Device {
    /// Dropped first, while the camera still answers.
    reader: Reader,
    webcam: Webcam,
    native: IMFMediaType,
    mode: DisplayMode,
}

impl Device {
    /// `None`: there is no camera.
    fn first() -> Result<Option<Device>> {
        let (mf, cameras) = (MediaFoundation::get()?, Cameras::get()?);
        let list = cameras.list(mf).map_err(problem)?;
        // The virtual camera would send back what it gets.
        match list.into_iter().find(|camera| name(camera) != OBS_CAMERA) {
            Some(camera) => Device::open(mf, cameras, &camera).map(Some),
            None => Ok(None),
        }
    }

    fn open(mf: &MediaFoundation, cameras: &Cameras, camera: &IMFActivate) -> Result<Device> {
        // SAFETY: returns a new reference.
        let source = unsafe { camera.ActivateObject::<IMFMediaSource>() };
        let webcam = Webcam(source.map_err(problem)?);
        let reader = || {
            let attributes = mf.attributes()?;
            // It converts to RGB with the color matrix of the camera.
            // SAFETY: plain call on an object that we own.
            unsafe {
                attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            }
            cameras.reader(&webcam.0, &attributes)
        };
        let reader = reader().map_err(problem)?;
        let natives: Vec<_> = (0..)
            // SAFETY: returns a new reference; it fails after the last type.
            .map_while(|i| unsafe { reader.GetNativeMediaType(VIDEO, i) }.ok())
            .collect();
        let formats: Vec<_> = natives.iter().map(format).collect();
        let Some(best) = choose(&formats) else {
            return Err(Error::camera(
                "the camera has no picture size that can be sent",
            ));
        };
        let Format {
            width,
            height,
            rate_mhz,
        } = formats[best];
        tracing::debug!("camera {:?}: {:?}", name(camera), formats[best]);
        Ok(Device {
            reader: Reader(reader),
            webcam,
            native: natives[best].clone(),
            mode: DisplayMode {
                width,
                height,
                refresh_mhz: rate_mhz,
                scale_milli: 1000,
            },
        })
    }

    /// Chooses the format of the camera itself and rows from the top down of
    /// 32-bit RGB as what the reader makes of it.
    fn configure(&self, mf: &MediaFoundation) -> windows::core::Result<()> {
        let reader = &self.reader.0;
        let (width, height) = (self.mode.width, self.mode.height);
        // SAFETY: plain calls on objects that we own; the setters copy their
        // arguments.
        unsafe {
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO, true)?;
            let native = reader.cast::<IMFSourceReaderEx>()?;
            native.SetNativeMediaType(VIDEO, &self.native)?;
            let rgb = mf.video_type(&MFVideoFormat_RGB32)?;
            rgb.SetUINT64(&MF_MT_FRAME_SIZE, pair(width, height))?;
            rgb.SetUINT64(&MF_MT_FRAME_RATE, pair(self.mode.refresh_mhz, 1000))?;
            rgb.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
            rgb.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            // Without it RGB rows go from the bottom up.
            rgb.SetUINT32(&MF_MT_DEFAULT_STRIDE, width * 4)?;
            reader.SetCurrentMediaType(VIDEO, None, &rgb)?;
            let set = reader.GetCurrentMediaType(VIDEO)?;
            if set.GetUINT64(&MF_MT_FRAME_SIZE)? != pair(width, height)
                || set.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(width * 4) != width * 4
            {
                return Err(OsError::new(E_FAIL, "its pictures cannot be converted"));
            }
            Ok(())
        }
    }
}

fn name(camera: &IMFActivate) -> String {
    let (mut name, mut len) = ([0; 256], 0);
    // SAFETY: fills the buffer up to its end.
    let found = unsafe {
        camera.GetString(
            &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
            &mut name,
            Some(&mut len),
        )
    };
    let len = found.map_or(0, |()| len as usize);
    String::from_utf16_lossy(&name[..len])
}

/// Zeros for what the type does not say, which `choose` skips.
fn format(native: &IMFMediaType) -> Format {
    // SAFETY: plain calls that copy values out.
    let (size, rate) = unsafe {
        (
            native.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0),
            native.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0),
        )
    };
    let (pictures, seconds) = (rate >> 32, u64::from(rate as u32));
    let rate_mhz = (pictures * 1000).checked_div(seconds).unwrap_or(0);
    Format {
        width: (size >> 32) as u32,
        height: size as u32,
        rate_mhz: u32::try_from(rate_mhz).unwrap_or(0),
    }
}

/// The bytes of a picture and when it came.
type Picture = (Vec<u8>, Instant);

/// The newest picture that nobody took yet, or why there are no more.
#[derive(Default)]
struct Slot {
    newest: Mutex<Option<Result<Picture>>>,
    changed: Condvar,
    stop: AtomicBool,
}

impl Slot {
    fn put(&self, picture: Result<Picture>) {
        *self.newest.lock().unwrap_or_else(|e| e.into_inner()) = Some(picture);
        self.changed.notify_all();
    }

    fn wait(&self, timeout: Duration) -> MutexGuard<'_, Option<Result<Picture>>> {
        let newest = self.newest.lock().unwrap_or_else(|e| e.into_inner());
        let waited = (self.changed).wait_timeout_while(newest, timeout, |n| n.is_none());
        waited.unwrap_or_else(|e| e.into_inner()).0
    }
}

/// A camera that is on.
struct CameraCapture {
    gpu: Gpu,
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    converter: Converter,
    width: u32,
    slot: Arc<Slot>,
    /// Disconnected once the reading thread let go of the camera.
    reading: mpsc::Receiver<()>,
    /// When the last picture came.
    last: Instant,
    /// Dropped after `drop` below, which waits for the thread.
    _webcam: Webcam,
    _timers: FineTimers,
}

impl CameraCapture {
    /// Returns once the first picture is there.
    fn start(gpu: Gpu, device: Device) -> Result<CameraCapture> {
        let error = |e| super::os_error("camera pictures", e);
        let size = (device.mode.width, device.mode.height);
        let texture = gpu.picture(DXGI_FORMAT_B8G8R8A8_UNORM, size, Default::default());
        let texture = texture.map_err(error)?;
        let view = gpu.view(&texture).map_err(error)?;
        let converter = Converter::new(gpu.clone(), size.0, size.1).map_err(error)?;
        device.configure(MediaFoundation::get()?).map_err(problem)?;
        let Device { reader, webcam, .. } = device;
        let slot = Arc::new(Slot::default());
        let (ended, reading) = mpsc::channel();
        let shared = slot.clone();
        let thread = std::thread::Builder::new().name("wsf-camera".into());
        thread.spawn(move || {
            // Dropped last.
            let _ended: mpsc::Sender<()> = ended;
            read(reader, &shared, size.0 as usize * size.1 as usize * 4);
        })?;
        let capture = CameraCapture {
            gpu,
            texture,
            view,
            converter,
            width: size.0,
            slot,
            reading,
            last: Instant::now(),
            _webcam: webcam,
            _timers: FineTimers::new(),
        };
        let mut first = capture.slot.wait(FIRST);
        if !matches!(*first, Some(Ok(_))) {
            let failed = first.take().and_then(Result::err);
            return Err(failed.unwrap_or_else(no_pictures));
        }
        drop(first);
        Ok(capture)
    }
}

fn no_pictures() -> Error {
    Error::camera("the camera gives no pictures")
}

/// The reading thread. Turns the camera on, and lets go of it at the end.
fn read(reader: Reader, slot: &Slot, size: usize) {
    while !slot.stop.load(Ordering::Relaxed) {
        match next(&reader.0, size) {
            Ok(Some(picture)) => slot.put(Ok((picture, Instant::now()))),
            Ok(None) => {}
            Err(e) => return slot.put(Err(problem(e))),
        }
    }
}

/// Waits for a picture of `size` bytes. `None`: there was a gap.
fn next(reader: &IMFSourceReader, size: usize) -> windows::core::Result<Option<Vec<u8>>> {
    let (mut flags, mut sample) = (0, None);
    // SAFETY: writes to two live locals.
    unsafe { reader.ReadSample(VIDEO, 0, None, Some(&mut flags), None, Some(&mut sample)) }?;
    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
        return Err(MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED.into());
    }
    let Some(sample) = sample else {
        return Ok(None);
    };
    let picture = bytes(&sample)?;
    match picture.len() == size {
        true => Ok(Some(picture)),
        false => Err(OsError::new(E_FAIL, "its pictures changed")),
    }
}

impl Capture for CameraCapture {
    type Frame = ID3D11Texture2D;

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<ID3D11Texture2D>>> {
        let newest = self.slot.wait(timeout.max(NEXT)).take();
        let Some(picture) = newest else {
            return match self.last.elapsed() < STALLED {
                true => Ok(None),
                false => Err(no_pictures()),
            };
        };
        let (picture, at) = picture?;
        self.last = at;
        // SAFETY: the picture fills the texture without gaps, as `next`
        // checked.
        unsafe {
            let (context, data) = (&self.gpu.context, picture.as_ptr().cast());
            context.UpdateSubresource(&self.texture, 0, None, data, self.width * 4, 0);
        }
        let frame = self.converter.convert(&self.view, None);
        Ok(Some(Captured { frame, at }))
    }
}

impl Drop for CameraCapture {
    /// The camera is off when this and the fields are gone.
    fn drop(&mut self) {
        self.slot.stop.store(true, Ordering::Relaxed);
        // A camera that gives nothing keeps the thread; turning it off, which
        // comes next, ends that.
        let _ = self.reading.recv_timeout(PATIENCE);
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode::MfDecoder;
    use super::super::video_tests::{live_camera, read_picture};
    use super::*;
    use wsf_core::video::{Decoder, EncodeRequest, EncodedFrame, Refresh};

    /// Turns the first camera on twice for about three seconds. Stores
    /// nothing.
    #[test]
    #[ignore = "turns the camera on; set WSF_LIVE_CAMERA_TESTS=1"]
    fn live_camera_gives_pictures_and_goes_off() {
        if !live_camera() {
            return;
        }
        let list = Cameras::get().unwrap();
        let list = list.list(MediaFoundation::get().unwrap()).unwrap();
        eprintln!("cameras: {:?}", list.iter().map(name).collect::<Vec<_>>());
        let mut host = camera_host().unwrap();
        let mode = host.mode().unwrap().expect("a camera");
        for caps in host.encoders() {
            eprintln!("{mode:?}, {caps:?}");
            let config = StreamConfig {
                codec: caps.codec,
                chroma: caps.chroma,
                mode,
                max_bitrate_kbps: 8_000,
            };
            let start = Instant::now();
            let mut source = host.open(&config).unwrap();
            eprintln!("on after {:?}", start.elapsed());
            let gpu = Gpu::hardware(None).unwrap();
            let mut decoder = MfDecoder::new(gpu.clone(), config.codec, &mode).unwrap();
            let (start, mut frame, mut last) = (Instant::now(), 0, None);
            while start.elapsed() < Duration::from_secs(3) {
                let request = EncodeRequest {
                    frame,
                    bitrate_kbps: 8_000,
                    refresh: match frame {
                        0 => Refresh::Keyframe,
                        _ => Refresh::None,
                    },
                    acked: None,
                };
                let Some(next) = source.next(&request).unwrap() else {
                    continue;
                };
                let encoded = EncodedFrame {
                    frame,
                    capture: Duration::ZERO,
                    reference: next.encoded.reference,
                    data: next.encoded.data,
                };
                last = decoder.decode(&encoded).unwrap().or(last);
                frame += 1;
            }
            let rate = f64::from(frame) / start.elapsed().as_secs_f64();
            eprintln!("{rate:.1} pictures a second");
            let most = f64::from(mode.refresh_mhz) / 1000.0 * 1.1;
            assert!(rate <= most, "more than the camera gives");
            let picture = read_picture(&gpu, &last.expect("a picture"));
            let luma = &picture[..(mode.width * mode.height) as usize];
            let (min, max) = (luma.iter().min().unwrap(), luma.iter().max().unwrap());
            eprintln!("luma from {min} to {max}");
            assert!(max - min > 8, "one flat color: is the lens covered?");
            let start = Instant::now();
            drop(source);
            eprintln!("off after {:?}", start.elapsed());
        }
    }
}
