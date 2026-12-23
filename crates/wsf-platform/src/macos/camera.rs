//! Gives the camera of this Mac to a peer, with AVFoundation. Its pictures
//! arrive on a queue of their own; only the newest one is kept. The encoder
//! converts them from the color that the camera names. Only type-checked, never
//! run.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceFormat,
    AVCaptureDeviceInput, AVCaptureOutput, AVCaptureSession, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaType, AVMediaTypeVideo,
};
use objc2_core_media::{CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{
    kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSString};
use wsf_core::video::{
    CameraHost, Capture, Captured, CodecCaps, DisplayMode, Pipeline, StreamConfig, VideoSource,
};
use wsf_core::{CameraProblem, Error, Result};

use super::capture::{Picture, Slot, arrived, describe};
use super::encode::{VideoToolbox, encoders};
use super::sendable;
use crate::camera::{FIRST, Format, NEXT, OBS_UID, STALLED, choose};

/// Gives this device's camera to peers. Opens nothing and asks nothing yet.
pub fn camera_host() -> Result<Box<dyn CameraHost>> {
    video()?;
    Ok(Box::new(MacCamera))
}

struct MacCamera;

impl CameraHost for MacCamera {
    fn encoders(&self) -> Vec<CodecCaps> {
        encoders()
    }

    fn mode(&self) -> Result<Option<DisplayMode>> {
        autoreleasepool(|_| Ok(Device::first()?.map(|device| device.mode)))
    }

    fn open(&mut self, config: &StreamConfig) -> Result<Box<dyn VideoSource>> {
        access()?;
        let encoder = VideoToolbox::new(config)?;
        autoreleasepool(|_| {
            let device = Device::first()?.ok_or_else(|| Error::camera("there is no camera"))?;
            if device.mode != config.mode {
                return Err(Error::camera("the camera was replaced by another"));
            }
            let format = kCVPixelFormatType_420YpCbCr8BiPlanarFullRange;
            // Last, so that nothing else can fail while the camera is on.
            let capture = CameraCapture::start(device, format)?;
            let source = Pipeline::new(capture, encoder, &config.mode);
            Ok(Box::new(source) as Box<dyn VideoSource>)
        })
    }
}

fn video() -> Result<&'static AVMediaType> {
    // SAFETY: an immutable static of the framework.
    unsafe { AVMediaTypeVideo }
        .ok_or_else(|| Error::Unsupported("cameras without AVFoundation".into()))
}

/// Where the user allows it.
pub(super) const SETTINGS: &str = "System Settings > Privacy & Security > Camera";

fn status(video: &AVMediaType) -> AVAuthorizationStatus {
    // SAFETY: a media type that has an authorization.
    unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) }
}

/// Asks the user the first time whether this process may use cameras. An error
/// until there is an answer, whatever it is.
pub(super) fn ask() -> Result<()> {
    match status(video()?) {
        AVAuthorizationStatus::NotDetermined => access(),
        _ => Ok(()),
    }
}

/// Whether this process may use cameras. Asks the user the first time, and is
/// an error until there is an answer.
pub(super) fn access() -> Result<()> {
    let video = video()?;
    let why = match status(video) {
        AVAuthorizationStatus::Authorized => return Ok(()),
        AVAuthorizationStatus::NotDetermined => {
            static ASKED: AtomicBool = AtomicBool::new(false);
            if !ASKED.swap(true, Ordering::Relaxed) {
                // The next request sees the answer in the status.
                let answered = RcBlock::new(sendable(|_: Bool| {}));
                // SAFETY: as above; the block owns nothing.
                unsafe {
                    AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &answered);
                }
            }
            "macOS asks on the screen of this Mac whether the camera may be used".into()
        }
        _ => format!("macOS does not let this program use the camera; allow it in {SETTINGS}"),
    };
    Err(Error::Camera {
        problem: CameraProblem::Blocked,
        why,
    })
}

/// A camera that is found but not on.
pub(super) struct Device {
    device: Retained<AVCaptureDevice>,
    format: Retained<AVCaptureDeviceFormat>,
    /// The shortest time between two pictures.
    interval: CMTime,
    pub mode: DisplayMode,
}

impl Device {
    /// The default camera of the system. `None`: there is none.
    fn first() -> Result<Option<Device>> {
        let video = video()?;
        // The virtual camera would send back what it gets.
        // SAFETY: plain getters of a media type and a device, here and below.
        let real = |device: &Retained<AVCaptureDevice>| unsafe {
            device.uniqueID().to_string() != OBS_UID
        };
        // SAFETY: see above.
        let device = unsafe { AVCaptureDevice::defaultDeviceWithMediaType(video) }.filter(real);
        let device = device.or_else(|| {
            // Its replacement takes a list of kinds, whose names differ
            // between versions of macOS.
            #[expect(deprecated)]
            // SAFETY: see above.
            let all = unsafe { AVCaptureDevice::devicesWithMediaType(video) };
            all.to_vec().into_iter().find(real)
        });
        device.map(Device::of).transpose()
    }

    /// With the format that suits best.
    pub fn of(device: Retained<AVCaptureDevice>) -> Result<Device> {
        let mut choices = Vec::new();
        let mut formats = Vec::new();
        // SAFETY: plain getters of a device and its formats, which are video.
        unsafe {
            for format in device.formats().to_vec() {
                let size = CMVideoFormatDescriptionGetDimensions(&format.formatDescription());
                let side = |side| u32::try_from(side).unwrap_or(0);
                for range in format.videoSupportedFrameRateRanges().to_vec() {
                    let (slowest, fastest) = (range.minFrameRate(), range.maxFrameRate());
                    // Any other interval than one the camera names must lie
                    // within them: macOS ends the program over a wrong one.
                    let (rate, interval) = if fastest <= WANTED {
                        (fastest, range.minFrameDuration())
                    } else if slowest >= WANTED {
                        (slowest, range.maxFrameDuration())
                    } else {
                        (WANTED, CMTime::new(1, WANTED as i32))
                    };
                    formats.push(Format {
                        width: side(size.width),
                        height: side(size.height),
                        rate_mhz: (rate * 1000.0).round() as u32,
                    });
                    choices.push((format.clone(), interval));
                }
            }
        }
        let best = choose(&formats)
            .ok_or_else(|| Error::camera("the camera has no picture size that can be sent"))?;
        let Format {
            width,
            height,
            rate_mhz,
        } = formats[best];
        let (format, interval) = choices.swap_remove(best);
        // SAFETY: see above.
        let name = unsafe { device.localizedName() };
        tracing::debug!("camera {name}: {:?}", formats[best]);
        Ok(Device {
            device,
            format,
            interval,
            mode: DisplayMode {
                width,
                height,
                refresh_mhz: rate_mhz,
                scale_milli: 1000,
            },
        })
    }

    /// Unplugged, used by another program, or silent.
    fn problem(&self) -> Error {
        // SAFETY: plain getters.
        let (connected, busy) = unsafe {
            (
                self.device.isConnected(),
                self.device.isInUseByAnotherApplication(),
            )
        };
        match (connected, busy) {
            (false, _) => Error::camera("the camera was unplugged"),
            (true, true) => Error::Camera {
                problem: CameraProblem::Busy,
                why: "the camera is in use by another program".into(),
            },
            (true, false) => Error::camera("the camera gives no pictures"),
        }
    }
}

/// Pictures a second.
const WANTED: f64 = 30.0;

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<Slot>]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Output {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn frame(
            &self,
            _output: &AVCaptureOutput,
            sample: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            if let Some(picture) = arrived(sample) {
                self.ivars().put(picture);
            }
        }
    }
);

/// A camera that is on until this is dropped.
pub(super) struct CameraCapture {
    device: Device,
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    /// The output does not keep it.
    _delegate: Retained<Output>,
    _queue: DispatchRetained<DispatchQueue>,
    slot: Arc<Slot>,
    /// When the last picture came.
    last: Instant,
}

// SAFETY: a capture session may be used from any thread, one call after the
// other, as whoever owns this does. The pictures come on a queue of their own
// and only touch `Slot`.
unsafe impl Send for CameraCapture {}

fn failed(what: &str, error: &NSError) -> Error {
    Error::camera(format!("{what}: {}", describe(error)))
}

impl CameraCapture {
    /// Returns once the first picture is there. The pictures have the pixel
    /// format `pixels`.
    pub fn start(device: Device, pixels: u32) -> Result<CameraCapture> {
        let camera = device.device.clone();
        // SAFETY: plain calls on objects that this makes and keeps. What may be
        // added is asked first, because macOS ends the program otherwise.
        let (session, output) = unsafe {
            let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&camera)
                .map_err(|e| failed("the camera cannot be opened", &e))?;
            let session = AVCaptureSession::new();
            let output = AVCaptureVideoDataOutput::new();
            if !session.canAddInput(&input) || !session.canAddOutput(&output) {
                return Err(Error::camera("macOS does not connect the camera"));
            }
            session.addInput(&input);
            session.addOutput(&output);
            let offered = output.availableVideoCVPixelFormatTypes().to_vec();
            if !offered.iter().any(|offered| offered.as_u32() == pixels) {
                return Err(Error::camera("macOS cannot convert the camera's pictures"));
            }
            output.setVideoSettings(Some(&settings(pixels, &device.mode)));
            output.setAlwaysDiscardsLateVideoFrames(true);
            (session, output)
        };
        let slot = Arc::new(Slot::default());
        let delegate = Output::alloc().set_ivars(slot.clone());
        // SAFETY: the initializer of NSObject.
        let delegate: Retained<Output> = unsafe { msg_send![super(delegate), init] };
        // A serial queue keeps the pictures in order.
        let queue = DispatchQueue::new("wsf-camera", None);
        // SAFETY: the delegate and the queue are kept as long as the output.
        unsafe {
            let delegate = ProtocolObject::from_ref(&*delegate);
            output.setSampleBufferDelegate_queue(Some(delegate), Some(&queue));
        }
        // From here on dropping it turns the camera off.
        let capture = CameraCapture {
            device,
            session,
            output,
            _delegate: delegate,
            _queue: queue,
            slot,
            last: Instant::now(),
        };
        // The session chooses a format of its own when it starts unless the
        // camera is locked until then.
        // SAFETY: a format and an interval that this camera named; the lock is
        // held for both and given back.
        unsafe {
            camera
                .lockForConfiguration()
                .map_err(|e| failed("the camera cannot be set up", &e))?;
            camera.setActiveFormat(&capture.device.format);
            camera.setActiveVideoMinFrameDuration(capture.device.interval);
            capture.session.startRunning();
            camera.unlockForConfiguration();
        }
        if capture.slot.wait(FIRST).newest.is_none() {
            return Err(capture.device.problem());
        }
        Ok(capture)
    }
}

/// What the output makes of the camera's pictures.
fn settings(pixels: u32, mode: &DisplayMode) -> Retained<NSDictionary<NSString, AnyObject>> {
    // SAFETY: immutable statics of the framework.
    let keys: [&NSString; 3] = unsafe {
        [
            kCVPixelBufferPixelFormatTypeKey.as_ref(),
            kCVPixelBufferWidthKey.as_ref(),
            kCVPixelBufferHeightKey.as_ref(),
        ]
    };
    let values = [pixels, mode.width, mode.height].map(NSNumber::new_u32);
    let values = values.each_ref().map(|value| -> &AnyObject { value });
    NSDictionary::from_slices(&keys, &values)
}

impl Capture for CameraCapture {
    type Frame = Picture;

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<Picture>>> {
        if let Some(picture) = self.slot.wait(timeout.max(NEXT)).newest.take() {
            self.last = Instant::now();
            return Ok(Some(picture));
        }
        // SAFETY: plain getter.
        let connected = unsafe { self.device.device.isConnected() };
        match connected && self.last.elapsed() < STALLED {
            true => Ok(None),
            false => Err(self.device.problem()),
        }
    }
}

impl Drop for CameraCapture {
    fn drop(&mut self) {
        // SAFETY: plain calls. The first returns once the camera is stopped.
        autoreleasepool(|_| unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None, None);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::decode::VtDecoder;
    use super::super::video_tests::{live_camera, read};
    use super::*;
    use wsf_core::video::{Decoder, EncodeRequest, EncodedFrame, Refresh};

    /// Turns the camera on once for each codec, for about three seconds. macOS
    /// asks whether the terminal may use it the first time; run it again then.
    /// Stores nothing.
    #[test]
    #[ignore = "turns the camera on; set WSF_LIVE_CAMERA_TESTS=1"]
    fn live_camera_gives_pictures_and_goes_off() {
        if !live_camera() {
            return;
        }
        let mut host = camera_host().unwrap();
        let mode = host.mode().unwrap().expect("a camera");
        for caps in host.encoders() {
            println!("{mode:?}, {caps:?}");
            let config = StreamConfig {
                codec: caps.codec,
                chroma: caps.chroma,
                mode,
                max_bitrate_kbps: 8_000,
            };
            let start = Instant::now();
            let mut source = host.open(&config).unwrap();
            println!("on after {:?}", start.elapsed());
            let mut decoder = VtDecoder::new(config.codec).unwrap();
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
                last = decoder.decode(&encoded).unwrap();
                frame += 1;
            }
            let rate = f64::from(frame) / start.elapsed().as_secs_f64();
            println!("{rate:.1} pictures a second");
            let most = f64::from(mode.refresh_mhz) / 1000.0 * 1.1;
            assert!(rate <= most, "more than the camera gives");
            let (width, height, bgra) = read(&last.expect("a picture"));
            assert_eq!((width, height), (mode.width, mode.height));
            let green = || bgra.iter().skip(1).step_by(4);
            let (min, max) = (green().min().unwrap(), green().max().unwrap());
            println!("green from {min} to {max}");
            assert!(max - min > 8, "one flat color: is the lens covered?");
            let start = Instant::now();
            drop(source);
            println!("off after {:?}", start.elapsed());
        }
    }
}
