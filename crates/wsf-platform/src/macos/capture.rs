//! Captures a display with ScreenCaptureKit. Its frames arrive on a queue of
//! their own; only the newest one is kept.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_core_foundation::{CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGDirectDisplayID, CGPreflightScreenCaptureAccess, kCGColorSpaceSRGB,
    kCGDisplayStreamYCbCrMatrix_ITU_R_709_2,
};
use objc2_core_media::{CMClock, CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVAttachmentMode, CVPixelBuffer, kCVImageBufferColorPrimaries_ITU_R_709_2,
    kCVImageBufferColorPrimariesKey, kCVImageBufferTransferFunction_ITU_R_709_2,
    kCVImageBufferTransferFunctionKey, kCVImageBufferYCbCrMatrix_ITU_R_709_2,
    kCVImageBufferYCbCrMatrixKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamDelegate, SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{Capture, Captured, DisplayMode};
use wsf_core::{Error, Result};

use super::sendable;

/// Surfaces in use at once: the pipeline keeps the last picture, one waits
/// here, and one is being filled.
const SURFACES: isize = 3;
/// How long ScreenCaptureKit may take to see a new display.
const FOUND: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(100);
/// For ScreenCaptureKit to answer. It asks a system service.
const ANSWER: Duration = Duration::from_secs(10);
const STOPPED: Duration = Duration::from_secs(2);

/// A picture on the GPU, `420f`.
pub struct Picture {
    pub buffer: CFRetained<CVPixelBuffer>,
    /// Its presentation time, on this Mac's clock.
    pub presented: Instant,
    /// When it reached this process.
    pub arrived: Instant,
}

// SAFETY: nothing writes to the buffer any more, and its reference count is
// atomic. The bindings do not mark Core Video's types.
unsafe impl Send for Picture {}

#[derive(Default)]
pub(super) struct State {
    pub newest: Option<Captured<Picture>>,
    /// Why macOS ended the stream.
    pub stopped: Option<String>,
}

#[derive(Default)]
pub(super) struct Slot {
    state: Mutex<State>,
    changed: Condvar,
}

impl Slot {
    /// Releases the picture that nobody took.
    pub fn put(&self, picture: Captured<Picture>) {
        self.lock().newest = Some(picture);
        self.changed.notify_one();
    }

    /// Waits for a picture or the end.
    pub fn wait(&self, timeout: Duration) -> MutexGuard<'_, State> {
        let nothing = |state: &mut State| state.newest.is_none() && state.stopped.is_none();
        let waited = (self.changed).wait_timeout_while(self.lock(), timeout, nothing);
        waited.unwrap_or_else(|e| e.into_inner()).0
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Arc<Slot>]
    struct Output;

    unsafe impl NSObjectProtocol for Output {}

    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn frame(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            if kind != SCStreamOutputType::Screen {
                return;
            }
            if let Some(picture) = picture(sample) {
                self.ivars().put(picture);
            }
        }
    }

    unsafe impl SCStreamDelegate for Output {
        #[unsafe(method(stream:didStopWithError:))]
        fn stopped(&self, _stream: &SCStream, error: &NSError) {
            let slot = self.ivars();
            slot.lock().stopped = Some(describe(error));
            slot.changed.notify_one();
        }
    }
);

/// The picture of a sample that has a new one.
fn picture(sample: &CMSampleBuffer) -> Option<Captured<Picture>> {
    // SAFETY: an immutable static of the framework.
    let status = attachments(sample)?.get(unsafe { SCStreamFrameInfoStatus }.as_ref())?;
    let status = SCFrameStatus(status.downcast_ref::<CFNumber>()?.as_isize()?);
    // The first sample of a stream is `Started`. On a display where nothing
    // moves no other one may follow, so it counts if it has a picture.
    if status != SCFrameStatus::Complete && status != SCFrameStatus::Started {
        return None;
    }
    let picture = arrived(sample)?;
    tag(&picture.frame.buffer);
    Some(picture)
}

/// The picture of a sample that has one.
pub(super) fn arrived(sample: &CMSampleBuffer) -> Option<Captured<Picture>> {
    // SAFETY: plain getters of a valid sample, and the clock of the host.
    let (buffer, age) = unsafe {
        let age = CMClock::host_time_clock().time().seconds()
            - sample.presentation_time_stamp().seconds();
        (sample.image_buffer()?, age)
    };
    let now = Instant::now();
    let age = Duration::try_from_secs_f64(age).unwrap_or_default();
    let presented = now.checked_sub(age).unwrap_or(now);
    Some(Captured {
        frame: Picture {
            buffer,
            presented,
            arrived: now,
        },
        at: presented,
    })
}

/// What is attached to the first sample.
pub fn attachments(sample: &CMSampleBuffer) -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
    // SAFETY: the array holds one dictionary with string keys per sample.
    unsafe {
        let all = sample.sample_attachments_array(false)?;
        CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(all).get(0)
    }
}

/// Says BT.709 as the session of the encoder does, which would convert the
/// picture if the two disagreed.
pub(super) fn tag(buffer: &CVPixelBuffer) {
    // SAFETY: immutable statics of the framework; each value is one of those
    // its key takes.
    unsafe {
        for (key, value) in [
            (
                kCVImageBufferYCbCrMatrixKey,
                kCVImageBufferYCbCrMatrix_ITU_R_709_2,
            ),
            (
                kCVImageBufferColorPrimariesKey,
                kCVImageBufferColorPrimaries_ITU_R_709_2,
            ),
            (
                kCVImageBufferTransferFunctionKey,
                kCVImageBufferTransferFunction_ITU_R_709_2,
            ),
        ] {
            buffer.set_attachment(key, value, CVAttachmentMode::ShouldPropagate);
        }
    }
}

pub(super) fn describe(error: &NSError) -> String {
    format!("{} ({})", error.localizedDescription(), error.code())
}

fn failed(what: &str, why: &str) -> Error {
    let hint = match CGPreflightScreenCaptureAccess() {
        true => "",
        false => {
            "; macOS reports no permission to record the screen, see the lines `wsf run` printed at start"
        }
    };
    Error::Video(format!("cannot capture the display: {what}: {why}{hint}"))
}

/// Handed over from a completion handler.
struct Handed(Retained<SCDisplay>);

// SAFETY: an immutable description of a display. The handler gives up its only
// reference here, and the count is atomic.
unsafe impl Send for Handed {}

/// The display as ScreenCaptureKit knows it, `None` if it does not.
fn shareable(id: CGDirectDisplayID) -> Result<Option<Retained<SCDisplay>>> {
    let (answer, answers) = mpsc::channel();
    let handler = RcBlock::new(sendable(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            // SAFETY: each is null or valid during this call.
            let (content, error) = unsafe { (content.as_ref(), error.as_ref()) };
            let found = content.map(|content| {
                // SAFETY: plain getters, here and below.
                let displays = unsafe { content.displays() }.to_vec();
                let wanted = |display: &Retained<SCDisplay>| {
                    // SAFETY: see above.
                    unsafe { display.displayID() == id }
                };
                displays.into_iter().find(wanted).map(Handed)
            });
            let _ = answer.send(found.ok_or_else(|| error.map(describe).unwrap_or_default()));
        },
    ));
    // SAFETY: the handler only touches what it owns and what it gets.
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, true, &handler,
        );
    }
    match answers.recv_timeout(ANSWER) {
        Ok(Ok(display)) => Ok(display.map(|display| display.0)),
        Ok(Err(why)) => Err(failed("no list of displays", &why)),
        Err(_) => Err(failed("no list of displays", "no answer")),
    }
}

fn find(id: CGDirectDisplayID) -> Result<Retained<SCDisplay>> {
    let start = Instant::now();
    loop {
        if let Some(display) = shareable(id)? {
            return Ok(display);
        }
        if start.elapsed() >= FOUND {
            return Err(failed("not in the list of displays", &id.to_string()));
        }
        std::thread::sleep(POLL);
    }
}

fn configuration(mode: &DisplayMode) -> Retained<SCStreamConfiguration> {
    // SAFETY: plain setters. The two strings, which are not retained, are
    // statics.
    unsafe {
        let configuration = SCStreamConfiguration::new();
        configuration.setWidth(mode.width as usize);
        configuration.setHeight(mode.height as usize);
        configuration.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        configuration.setColorMatrix(kCGDisplayStreamYCbCrMatrix_ITU_R_709_2);
        configuration.setColorSpaceName(kCGColorSpaceSRGB);
        configuration.setQueueDepth(SURFACES);
        configuration.setMinimumFrameInterval(CMTime::new(1_000, mode.refresh_mhz as i32));
        configuration.setShowsCursor(true);
        configuration
    }
}

/// Runs until it is dropped.
pub struct ScreenCapture {
    display: CGDirectDisplayID,
    stream: Retained<SCStream>,
    /// Apple does not say that the stream keeps these.
    _output: Retained<Output>,
    _queue: DispatchRetained<DispatchQueue>,
    slot: Arc<Slot>,
}

// SAFETY: the stream is started when it is made and stopped when it is dropped,
// one after the other, by whoever owns it. ScreenCaptureKit does its work in a
// system process and answers on its own queues; nothing here belongs to a
// thread. `Output` and `Slot` are `Send` themselves.
unsafe impl Send for ScreenCapture {}

impl ScreenCapture {
    pub fn start(id: CGDirectDisplayID, mode: &DisplayMode) -> Result<ScreenCapture> {
        autoreleasepool(|_| {
            let display = find(id)?;
            let capture = ScreenCapture::new(id, &display, mode)?;
            let (answer, answers) = mpsc::channel();
            let handler = RcBlock::new(sendable(move |error: *mut NSError| {
                // SAFETY: null or valid during this call.
                let _ = answer.send(unsafe { error.as_ref() }.map(describe));
            }));
            // SAFETY: the handler only touches what it owns and what it gets.
            unsafe {
                capture
                    .stream
                    .startCaptureWithCompletionHandler(Some(&handler))
            };
            match answers.recv_timeout(ANSWER) {
                Ok(None) => Ok(capture),
                Ok(Some(why)) => Err(failed("no start", &why)),
                Err(_) => Err(failed("no start", "no answer")),
            }
        })
    }

    fn new(id: CGDirectDisplayID, display: &SCDisplay, mode: &DisplayMode) -> Result<Self> {
        let slot = Arc::new(Slot::default());
        let output = Output::alloc().set_ivars(slot.clone());
        // SAFETY: the initializer of NSObject.
        let output: Retained<Output> = unsafe { msg_send![super(output), init] };
        // SAFETY: an initializer with the types of its declaration.
        let filter = unsafe {
            SCContentFilter::initWithDisplay_excludingWindows(
                SCContentFilter::alloc(),
                display,
                &NSArray::new(),
            )
        };
        // New in macOS 14.
        if filter.respondsToSelector(sel!(pointPixelScale)) {
            // SAFETY: plain getters of an existing method.
            let (scale, area) = unsafe { (filter.pointPixelScale(), filter.contentRect()) };
            tracing::debug!(
                "capturing {:.0}x{:.0} points with {scale} pixels each as {}x{}",
                area.size.width,
                area.size.height,
                mode.width,
                mode.height,
            );
        }
        // A serial queue keeps the frames in order.
        let queue = DispatchQueue::new("wsf-frames", None);
        // SAFETY: initializer and method with the types of their declaration.
        let (stream, added) = unsafe {
            let stream = SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                &filter,
                &configuration(mode),
                Some(ProtocolObject::from_ref(&*output)),
            );
            let added = stream.addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(&*output),
                SCStreamOutputType::Screen,
                Some(&queue),
            );
            (stream, added)
        };
        added.map_err(|e| failed("no output", &describe(&e)))?;
        Ok(ScreenCapture {
            display: id,
            stream,
            _output: output,
            _queue: queue,
            slot,
        })
    }
}

impl Capture for ScreenCapture {
    type Frame = Picture;

    fn screen(&self) -> Option<ScreenInfo> {
        Some(super::screen_info(self.display))
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<Picture>>> {
        let mut state = self.slot.wait(timeout);
        match &state.stopped {
            Some(why) => Err(failed("macOS ended it", why)),
            None => Ok(state.newest.take()),
        }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        let (answer, answers) = mpsc::channel();
        let handler = RcBlock::new(sendable(move |_: *mut NSError| {
            let _ = answer.send(());
        }));
        // SAFETY: the handler only touches what it owns. A stream that has
        // stopped already answers with an error.
        autoreleasepool(|_| unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(&handler));
        });
        if answers.recv_timeout(STOPPED).is_err() {
            let id = self.display;
            tracing::debug!("no confirmation that the capture of display {id} ended");
        }
    }
}
