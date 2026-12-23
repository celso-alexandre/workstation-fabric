//! Feeds the camera of a peer to the OBS Virtual Camera, which call apps can
//! pick. OBS Studio brings it as a camera extension; none of its code is here,
//! only the name of its device (`docs/DECISIONS.md` D87). Like the camera of
//! any program it is a Core Media I/O device, with one stream that apps read
//! and one, the sink, that takes pictures.

use std::ffi::c_void;
use std::process::Command;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMClock, CMSampleBuffer, CMSampleTimingInfo, CMSimpleQueue, CMTime,
    CMVideoFormatDescriptionCreateForImageBuffer, kCMTimeInvalid,
};
use objc2_core_media_io::{
    CMIODeviceStartStream, CMIODeviceStopStream, CMIOObjectGetPropertyData,
    CMIOObjectGetPropertyDataSize, CMIOObjectID, CMIOObjectPropertyAddress,
    CMIOStreamCopyBufferQueue, CMIOStreamID, kCMIODevicePropertyDeviceUID,
    kCMIODevicePropertyStreams, kCMIOHardwarePropertyDevices, kCMIOObjectPropertyElementMain,
    kCMIOObjectPropertyScopeGlobal, kCMIOObjectSystemObject, kCMIOStreamPropertyDirection,
};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetWidth, CVPixelBufferPool,
    kCVPixelBufferHeightKey, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_video_toolbox::{
    VTPixelTransferSession, VTSessionSetProperty, kVTPixelTransferPropertyKey_ScalingMode,
    kVTScalingMode_Letterbox,
};
use wsf_core::video::{
    CodecCaps, Player, Presented, Presenter, StreamConfig, VideoSink, VirtualCamera,
    VirtualCameraState,
};
use wsf_core::{Error, Result};

use super::camera::{SETTINGS, ask};
use super::decode::{Picture, VtDecoder};
use super::viewer::decoders;
use crate::camera::{MAX_SIZE, OBS_UID, REPEAT, limited, sink};

/// How long an answer about the installed cameras holds: the service asks for
/// every snapshot, and the answer may come from another process.
const HOLDS: Duration = Duration::from_secs(3);
/// macOS writes it when a system extension is installed, allowed or removed.
const EXTENSIONS: &str = "/Library/SystemExtensions/db.plist";
/// How long after that its camera may take to be listed.
const SETTLES: Duration = Duration::from_secs(60);
/// Pictures that may wait for the extension. More would only be late.
const WAITING: i32 = 2;

/// Takes the camera of a peer.
pub fn virtual_camera() -> Result<Box<dyn VirtualCamera>> {
    if decoders().is_empty() {
        return Err(Error::Unsupported(
            "using cameras of peers: VideoToolbox decodes neither H.264 nor HEVC in hardware on this Mac".into(),
        ));
    }
    Ok(Box::new(ObsCamera::default()))
}

#[derive(Default)]
struct ObsCamera {
    looked: Mutex<Option<Looked>>,
}

/// What the last look for the camera found.
struct Looked {
    at: Instant,
    /// Whether this process can feed it.
    found: bool,
    state: VirtualCameraState,
}

impl VirtualCamera for ObsCamera {
    fn state(&self) -> VirtualCameraState {
        let mut looked = self.looked.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(last) = &*looked {
            let age = last.at.elapsed();
            if age < HOLDS || !last.found && !outdated(age, extensions_changed()) {
                return last.state.clone();
            }
        }
        let found = find();
        let state = match found {
            // Turning the camera on says what to do about the second.
            Ok(_) | Err(NotFound::HiddenHere) => VirtualCameraState::Ready,
            Err(NotFound::Missing) => VirtualCameraState::NotInstalled,
        };
        *looked = Some(Looked {
            at: Instant::now(),
            found: found.is_ok(),
            state: state.clone(),
        });
        state
    }

    fn check(&self) -> Result<()> {
        find()?;
        // Whether the sink needs the camera permission is not documented. So
        // macOS asks while its user is here; after a no the start still tries.
        ask()
    }

    fn decoders(&self) -> Vec<CodecCaps> {
        limited(decoders())
    }

    fn open(&self, config: &StreamConfig) -> Result<Box<dyn VideoSink>> {
        let decoder = VtDecoder::new(config.codec)?;
        Ok(Box::new(Player::new(decoder, CameraPresenter::open()?)))
    }
}

/// How long ago the system extensions changed. `None`: not known.
fn extensions_changed() -> Option<Duration> {
    let changed = std::fs::metadata(EXTENSIONS).and_then(|file| file.modified());
    changed.ok()?.elapsed().ok()
}

/// Whether a look of `age` ago may have missed a camera, with the extensions
/// changed `changed` ago: it was before the change or too soon after it.
fn outdated(age: Duration, changed: Option<Duration>) -> bool {
    changed.is_none_or(|changed| changed < age + SETTLES)
}

#[derive(Debug, Clone, Copy)]
enum NotFound {
    Missing,
    /// Other programs see it, this process does not.
    HiddenHere,
}

impl From<NotFound> for Error {
    fn from(why: NotFound) -> Error {
        Error::camera(match why {
            NotFound::Missing => {
                "the OBS Virtual Camera is not installed, or its camera extension is not allowed in \
                 System Settings; it comes with OBS Studio"
            }
            NotFound::HiddenHere => {
                "macOS does not show the OBS Virtual Camera to this program yet; quit Workstation \
                 Fabric from its icon in the menu bar, then open it again"
            }
        })
    }
}

fn address(selector: u32) -> CMIOObjectPropertyAddress {
    CMIOObjectPropertyAddress {
        mSelector: selector,
        mScope: kCMIOObjectPropertyScopeGlobal,
        mElement: kCMIOObjectPropertyElementMain,
    }
}

/// A property that is a list of numbers, or one. Empty if there is none.
fn numbers(object: CMIOObjectID, selector: u32) -> Vec<u32> {
    let address = address(selector);
    let (mut size, mut used) = (0, 0);
    // SAFETY: writable locals, and a buffer of the size that is passed.
    unsafe {
        if CMIOObjectGetPropertyDataSize(object, &address, 0, ptr::null(), &mut size) != 0 {
            return Vec::new();
        }
        let mut list = vec![0_u32; size as usize / size_of::<u32>()];
        let status = CMIOObjectGetPropertyData(
            object,
            &address,
            0,
            ptr::null(),
            size_of_val(list.as_slice()) as u32,
            &mut used,
            list.as_mut_ptr().cast(),
        );
        // It may have become shorter meanwhile.
        list.truncate(if status == 0 { used as usize / 4 } else { 0 });
        list
    }
}

fn uid(device: CMIOObjectID) -> Option<String> {
    let mut uid: *mut CFString = ptr::null_mut();
    // SAFETY: this property is one string, which the caller releases.
    unsafe {
        let status = CMIOObjectGetPropertyData(
            device,
            &address(kCMIODevicePropertyDeviceUID),
            0,
            ptr::null(),
            size_of_val(&uid) as u32,
            &mut 0,
            (&raw mut uid).cast(),
        );
        let uid = NonNull::new(uid).filter(|_| status == 0)?;
        Some(CFRetained::from_raw(uid).to_string())
    }
}

/// Whether macOS lists the camera, asked by a process of its own. That takes a
/// tenth of a second.
fn listed() -> bool {
    let cameras = Command::new("/usr/sbin/system_profiler")
        .arg("SPCameraDataType")
        .output();
    cameras.is_ok_and(|cameras| String::from_utf8_lossy(&cameras.stdout).contains(OBS_UID))
}

/// The device of OBS and its sink.
///
/// A process keeps the cameras that Core Media I/O finds at its first use: an
/// extension that is allowed later stays hidden until the process ends. So
/// this one does not use it for the lookup before macOS lists the camera.
fn find() -> std::result::Result<(CMIOObjectID, CMIOStreamID), NotFound> {
    static LISTED: AtomicBool = AtomicBool::new(false);
    if !LISTED.load(Ordering::Relaxed) {
        if !listed() {
            return Err(NotFound::Missing);
        }
        LISTED.store(true, Ordering::Relaxed);
    }
    look_up().ok_or_else(|| match listed() {
        true => NotFound::HiddenHere,
        false => NotFound::Missing,
    })
}

/// As this process sees them.
fn look_up() -> Option<(CMIOObjectID, CMIOStreamID)> {
    let devices = numbers(kCMIOObjectSystemObject, kCMIOHardwarePropertyDevices);
    let is_obs = |device: &CMIOObjectID| uid(*device).as_deref() == Some(OBS_UID);
    let device = devices.into_iter().find(is_obs)?;
    let streams = numbers(device, kCMIODevicePropertyStreams);
    let direction = |stream: &CMIOStreamID| {
        let direction = numbers(*stream, kCMIOStreamPropertyDirection);
        direction.first().copied()
    };
    let directions: Vec<_> = streams.iter().map(direction).collect();
    tracing::debug!("OBS Virtual Camera: streams {streams:?}, directions {directions:?}");
    Some((device, streams[sink(&directions)?]))
}

/// The sink stream, started.
struct Sink {
    device: CMIOObjectID,
    stream: CMIOStreamID,
    queue: CFRetained<CMSimpleQueue>,
}

/// Core Media I/O calls it when the extension took a picture.
unsafe extern "C-unwind" fn taken(_: CMIOStreamID, _: *mut c_void, _: *mut c_void) {}

impl Sink {
    fn start() -> Result<Sink> {
        let (device, stream) = find()?;
        let failed = |status: i32| {
            Error::camera(format!(
                "the OBS Virtual Camera does not start ({status}); allow this program in \
                 {SETTINGS}, and the camera extension of OBS where System Settings lists \
                 extensions"
            ))
        };
        let mut queue = ptr::null_mut();
        // SAFETY: a stream of the device; the callback touches nothing, and
        // `queue` is writable.
        let status =
            unsafe { CMIOStreamCopyBufferQueue(stream, Some(taken), ptr::null_mut(), &mut queue) };
        let queue = NonNull::new(queue).filter(|_| status == 0);
        let queue = queue.ok_or_else(|| failed(status))?;
        // SAFETY: a copy that the caller releases.
        let queue = unsafe { CFRetained::from_raw(queue) };
        // SAFETY: a stream of the device.
        match unsafe { CMIODeviceStartStream(device, stream) } {
            0 => Ok(Sink {
                device,
                stream,
                queue,
            }),
            status => Err(failed(status)),
        }
    }

    /// Hands a picture over unless enough of them wait.
    fn push(&self, sample: CFRetained<CMSampleBuffer>) {
        // SAFETY: the queue takes samples. The one who takes it out releases
        // the reference that goes in; if none goes in it is released here.
        unsafe {
            if self.queue.count() >= WAITING {
                return;
            }
            let sample = CFRetained::into_raw(sample);
            if self.queue.enqueue(sample.cast()) != 0 {
                drop(CFRetained::from_raw(sample));
            }
        }
    }
}

impl Drop for Sink {
    /// At most `WAITING` pictures that nobody took stay allocated: whether the
    /// other end still reads the queue after this is not known.
    fn drop(&mut self) {
        // SAFETY: the stream was started by `start`.
        let status = unsafe { CMIODeviceStopStream(self.device, self.stream) };
        if status != 0 {
            tracing::debug!("the OBS Virtual Camera does not stop ({status})");
        }
    }
}

fn check(what: &str, status: i32) -> Result<()> {
    match status {
        0 => Ok(()),
        status => Err(Error::camera(format!("{what} failed ({status})"))),
    }
}

/// A new object that a Core Foundation call wrote.
///
/// # Safety
/// `object` must be null or a reference that the caller owns.
unsafe fn owned<T>(what: &str, status: i32, object: *mut T) -> Result<CFRetained<T>>
where
    T: objc2_core_foundation::Type,
{
    check(what, status)?;
    let object = NonNull::new(object).ok_or_else(|| Error::camera(format!("{what} failed")))?;
    // SAFETY: the caller vouches for it.
    Ok(unsafe { CFRetained::from_raw(object) })
}

/// Scales pictures onto black in the size of the virtual camera.
struct Scaler {
    session: CFRetained<VTPixelTransferSession>,
    /// Pictures come back once the extension let go of them.
    pictures: CFRetained<CVPixelBufferPool>,
}

impl Scaler {
    fn new() -> Result<Scaler> {
        let mut session = ptr::null_mut();
        let mut pictures = ptr::null_mut();
        let number = |n: u32| CFNumber::new_i64(n.into());
        let (format, width, height) = (
            number(kCVPixelFormatType_32BGRA),
            number(MAX_SIZE.0),
            number(MAX_SIZE.1),
        );
        // No properties: IOSurfaces, which other processes can read, with the
        // defaults.
        let surface = CFDictionary::<CFString, CFType>::from_slices(&[], &[]);
        let values: [&CFType; 4] = [&format, &width, &height, &surface];
        // SAFETY: the statics are immutable, each value has the type that its
        // key takes, and the results are writable locals.
        unsafe {
            let keys = [
                kCVPixelBufferPixelFormatTypeKey,
                kCVPixelBufferWidthKey,
                kCVPixelBufferHeightKey,
                kCVPixelBufferIOSurfacePropertiesKey,
            ];
            let attributes = CFDictionary::from_slices(&keys, &values);
            let status = CVPixelBufferPool::create(
                None,
                None,
                Some((*attributes).as_ref()),
                NonNull::from(&mut pictures),
            );
            let pictures = owned("allocating pictures", status, pictures)?;
            let status = VTPixelTransferSession::create(None, NonNull::from(&mut session));
            let session = owned("creating a scaler", status, session)?;
            let status = VTSessionSetProperty(
                &session,
                kVTPixelTransferPropertyKey_ScalingMode,
                Some(kVTScalingMode_Letterbox),
            );
            check("setting up the scaler", status)?;
            Ok(Scaler { session, pictures })
        }
    }

    fn scale(&self, picture: &CVPixelBuffer) -> Result<CFRetained<CVPixelBuffer>> {
        let mut scaled = ptr::null_mut();
        // SAFETY: a writable local, then two pictures that are ours.
        unsafe {
            let new = NonNull::from(&mut scaled);
            let status = CVPixelBufferPool::create_pixel_buffer(None, &self.pictures, new);
            let scaled = owned("allocating a picture", status, scaled)?;
            let status = self.session.transfer_image(picture, &scaled);
            check("scaling a picture", status)?;
            Ok(scaled)
        }
    }
}

impl Drop for Scaler {
    fn drop(&mut self) {
        // SAFETY: the last use of the session.
        unsafe { self.session.invalidate() };
    }
}

/// Hands decoded pictures to the extension, always in its own size: that is the
/// one format it has.
struct CameraPresenter {
    sink: Sink,
    /// Made for the first picture that needs it.
    scaler: Option<Scaler>,
}

// SAFETY: the objects belong to no thread, and `&mut self` keeps the calls in
// sequence. The queue is made for use from two threads.
unsafe impl Send for CameraPresenter {}

impl CameraPresenter {
    fn open() -> Result<CameraPresenter> {
        Ok(CameraPresenter {
            sink: Sink::start()?,
            scaler: None,
        })
    }

    fn show(&mut self, picture: &CFRetained<CVPixelBuffer>) -> Result<()> {
        let size = (
            CVPixelBufferGetWidth(picture),
            CVPixelBufferGetHeight(picture),
        );
        let picture = if size == (MAX_SIZE.0 as usize, MAX_SIZE.1 as usize) {
            picture.clone()
        } else {
            let scaler = match self.scaler.take() {
                Some(scaler) => scaler,
                None => Scaler::new()?,
            };
            self.scaler.insert(scaler).scale(picture)?
        };
        self.sink.push(stamped(&picture)?);
        Ok(())
    }
}

/// A picture as a sample with the time of now.
fn stamped(picture: &CVPixelBuffer) -> Result<CFRetained<CMSampleBuffer>> {
    let (mut format, mut sample) = (ptr::null(), ptr::null_mut());
    // SAFETY: the results are writable locals; the format is the one of this
    // picture; the clock and the invalid time are statics of the framework.
    unsafe {
        let status =
            CMVideoFormatDescriptionCreateForImageBuffer(None, picture, NonNull::from(&mut format));
        let format = owned("describing a picture", status, format.cast_mut())?;
        let mut timing = CMSampleTimingInfo {
            duration: CMTime::new(1, 30),
            presentationTimeStamp: CMClock::host_time_clock().time(),
            decodeTimeStamp: kCMTimeInvalid,
        };
        let status = CMSampleBuffer::create_ready_with_image_buffer(
            None,
            picture,
            &format,
            NonNull::from(&mut timing),
            NonNull::from(&mut sample),
        );
        owned("making a sample", status, sample)
    }
}

impl Presenter for CameraPresenter {
    type Frame = Picture;

    fn present(&mut self, picture: &Picture) -> Result<Presented> {
        autoreleasepool(|_| self.show(&picture.0))?;
        Ok(Presented::Shown)
    }

    fn repeat_after(&self) -> Duration {
        REPEAT
    }
}

#[cfg(test)]
mod tests {
    use super::super::camera::{CameraCapture, Device, access};
    use super::super::video_tests::{live_camera, read};
    use super::*;
    use objc2_av_foundation::AVCaptureDevice;
    use objc2_core_video::{
        CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow,
        CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    };
    use objc2_foundation::NSString;
    use wsf_core::video::Capture;

    const WHITE: [u8; 3] = [255; 3];
    const BLACK: [u8; 3] = [0; 3];
    const GRAY: [u8; 3] = [128; 3];
    const BLUE: [u8; 3] = [200, 40, 20];
    const RED: [u8; 3] = [20, 30, 210];
    /// Bars that hold the number of a picture, the highest bit on the left.
    const BITS: usize = 12;

    /// The color, blue first, at a place in sixteenths of the picture: the bars
    /// at the top, a blue patch at the bottom left and a red one at the bottom
    /// right, on gray.
    fn color(n: usize, (x, y): (f64, f64)) -> [u8; 3] {
        match (x, y) {
            (x, y) if (2.0..14.0).contains(&x) && (1.0..5.0).contains(&y) => {
                match n >> (BITS - 1 - (x - 2.0) as usize) & 1 {
                    1 => WHITE,
                    _ => BLACK,
                }
            }
            (x, y) if x < 5.0 && y >= 12.0 => BLUE,
            (x, y) if x >= 11.0 && y >= 12.0 => RED,
            _ => GRAY,
        }
    }

    fn drawn(n: usize, width: usize, height: usize) -> Picture {
        let mut buffer = ptr::null_mut();
        let flags = CVPixelBufferLockFlags(0);
        let surface = CFDictionary::<CFString, CFType>::from_slices(&[], &[]);
        let surface: [&CFType; 1] = [&surface];
        // SAFETY: an immutable static with a value of its type and a writable
        // local, then a picture that is locked while its rows are written.
        unsafe {
            let key = kCVPixelBufferIOSurfacePropertiesKey;
            let attributes = CFDictionary::from_slices(&[key], &surface);
            let status = CVPixelBufferCreate(
                None,
                width,
                height,
                kCVPixelFormatType_32BGRA,
                Some((*attributes).as_ref()),
                NonNull::from(&mut buffer),
            );
            let buffer = owned("a test picture", status, buffer).unwrap();
            assert_eq!(CVPixelBufferLockBaseAddress(&buffer, flags), 0);
            let base = CVPixelBufferGetBaseAddress(&buffer).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRow(&buffer);
            for y in 0..height {
                let row = std::slice::from_raw_parts_mut(base.add(y * stride), width * 4);
                for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let sixteenth = |at, side| at as f64 * 16.0 / side as f64;
                    let [b, g, r] = color(n, (sixteenth(x, width), sixteenth(y, height)));
                    *pixel = [b, g, r, 255];
                }
            }
            CVPixelBufferUnlockBaseAddress(&buffer, flags);
            Picture(buffer)
        }
    }

    #[test]
    fn looks_again_once_an_extension_is_allowed() {
        let secs = Duration::from_secs;
        // OBS was allowed after the last look, then shortly before it.
        assert!(outdated(secs(600), Some(secs(5))));
        assert!(outdated(secs(5), Some(secs(10))));
        // Nothing changed since: no process every few seconds.
        assert!(!outdated(secs(5), Some(secs(600))));
        assert!(outdated(secs(5), None));
    }

    /// Feeds numbered pictures to the sink and reads them back from the stream
    /// that call apps read. Needs OBS Studio with its camera extension allowed,
    /// and the camera permission of the terminal, which macOS asks for the first
    /// time; run it again then. Stores nothing.
    #[test]
    #[ignore = "feeds the OBS Virtual Camera; set WSF_LIVE_CAMERA_TESTS=1"]
    fn live_obs_camera_gives_back_what_it_gets() {
        if !live_camera() {
            return;
        }
        println!("device and sink stream: {:?}", find());
        virtual_camera().unwrap().check().unwrap();
        access().unwrap();
        for (width, height) in [(1920, 1080), (1280, 720)] {
            let mut presenter = CameraPresenter::open().unwrap();
            let start = Instant::now();
            let mut n = 0;
            let mut feed = |presenter: &mut CameraPresenter| {
                presenter.present(&drawn(n, width, height)).unwrap();
                n += 1;
            };
            feed(&mut presenter);
            // SAFETY: plain lookup.
            let device =
                unsafe { AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(OBS_UID)) };
            let device = Device::of(device.expect("the camera that apps see")).unwrap();
            println!("read as {:?}", device.mode);
            let mut capture = CameraCapture::start(device, kCVPixelFormatType_32BGRA).unwrap();
            println!("first picture after {:?}", start.elapsed());
            let (mut numbers, mut checked) = (Vec::new(), 0);
            for _ in 0..90 {
                feed(&mut presenter);
                let Some(got) = capture.next_frame(Duration::ZERO).unwrap() else {
                    continue;
                };
                let (w, h, bgra) = read(&Picture(got.frame.buffer));
                assert_eq!((w, h), MAX_SIZE);
                // In sixteenths, as `color` takes them.
                let at = |x: f64, y: f64| {
                    let place = |at: f64, side: u32| (at * f64::from(side) / 16.0) as usize;
                    let start = (place(y, h) * w as usize + place(x, w)) * 4;
                    [bgra[start], bgra[start + 1], bgra[start + 2]]
                };
                let near = |found: [u8; 3], wanted: [u8; 3]| {
                    let mut pairs = found.iter().zip(wanted);
                    pairs.all(|(a, b)| a.abs_diff(b) <= 24)
                };
                // The placeholder of the camera has no patches.
                if !near(at(8.0, 14.0), GRAY) {
                    continue;
                }
                let (blue, red) = (at(2.0, 14.0), at(14.0, 14.0));
                if checked == 0 {
                    println!("blue patch {blue:?}, red patch {red:?} (blue, green, red)");
                }
                // Turned or mirrored they are elsewhere.
                assert!(near(blue, BLUE) && near(red, RED), "{blue:?}, {red:?}");
                checked += 1;
                let bit = |number: usize, i: usize| {
                    number << 1 | usize::from(at(2.5 + i as f64, 3.0)[1] > 128)
                };
                numbers.push((0..BITS).fold(0, bit));
            }
            println!("{width}x{height}: numbers {numbers:?}");
            numbers.dedup();
            assert!(numbers.is_sorted(), "backwards");
            assert!(numbers.len() > 20, "the pictures do not advance");
            drop(capture);
            drop(presenter);
        }
    }
}
