//! Encodes pictures with VideoToolbox: H.264 and HEVC in hardware, one frame
//! in and one out.
//!
//! Every 10 s while it runs, the encoder logs at info level where the time of
//! a picture goes on this Mac's clock: from its presentation time to its
//! arrival here, from there to the encode call, and the call itself.
//!
//! `WSF_MACOS_ENCODER_SPEED=1` asks VideoToolbox to prefer speed over quality.
//! It is a switch for measuring both settings in a real stream, to be removed
//! once that is done.

use std::ffi::c_int;
use std::ptr::{self, NonNull};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_media::{
    CMFormatDescription, CMSampleBuffer, CMTime, CMVideoCodecType,
    CMVideoFormatDescriptionGetDimensions, CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex, kCMSampleAttachmentKey_NotSync,
    kCMTimeInvalid, kCMVideoCodecType_H264, kCMVideoCodecType_HEVC,
};
use objc2_core_video::{
    kCVImageBufferColorPrimaries_ITU_R_709_2, kCVImageBufferTransferFunction_ITU_R_709_2,
    kCVImageBufferYCbCrMatrix_ITU_R_709_2, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_video_toolbox::{
    VTCompressionSession, VTEncodeInfoFlags, VTSessionSetProperty,
    kVTCompressionPropertyKey_AllowFrameReordering, kVTCompressionPropertyKey_AllowOpenGOP,
    kVTCompressionPropertyKey_AverageBitRate, kVTCompressionPropertyKey_ColorPrimaries,
    kVTCompressionPropertyKey_DataRateLimits, kVTCompressionPropertyKey_EnableLTR,
    kVTCompressionPropertyKey_ExpectedFrameRate, kVTCompressionPropertyKey_MaxFrameDelayCount,
    kVTCompressionPropertyKey_MaxKeyFrameInterval,
    kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
    kVTCompressionPropertyKey_ProfileLevel, kVTCompressionPropertyKey_RealTime,
    kVTCompressionPropertyKey_TransferFunction, kVTCompressionPropertyKey_YCbCrMatrix,
    kVTEncodeFrameOptionKey_AcknowledgedLTRTokens, kVTEncodeFrameOptionKey_ForceKeyFrame,
    kVTEncodeFrameOptionKey_ForceLTRRefresh, kVTProfileLevel_H264_High_AutoLevel,
    kVTProfileLevel_HEVC_Main_AutoLevel, kVTSampleAttachmentKey_RequireLTRAcknowledgementToken,
    kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
    kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
};
use wsf_core::video::{
    Chroma, Codec, CodecCaps, DisplayMode, EncodeRequest, Encoded, Encoder, LongTerm, Refresh,
    StreamConfig, Window,
};
use wsf_core::{Error, Result};

use super::capture::{Picture, attachments};
use super::sendable;
use crate::bitstream::annex_b;
use crate::macos_state::bitrate_changed;

/// No frame may be larger than this many average ones.
// ponytail: not measured; raise it if keyframes look coarse, lower it if large
// frames take too long on Wi-Fi.
const LARGEST_FRAME: f64 = 2.0;

/// For a frame that should be there already.
const ANSWER: Duration = Duration::from_secs(1);

/// How often the encoder logs where the time goes.
const REPORT: Duration = Duration::from_secs(10);

/// Whether `WSF_MACOS_ENCODER_SPEED=1` asks for speed over quality.
pub fn speed_from_env() -> bool {
    std::env::var("WSF_MACOS_ENCODER_SPEED").as_deref() == Ok("1")
}

type Status = i32;

fn failed(what: &str, status: Status) -> Error {
    Error::Video(format!("VideoToolbox: {what} failed ({status})"))
}

fn check(what: &str, status: Status) -> Result<()> {
    match status {
        0 => Ok(()),
        status => Err(failed(what, status)),
    }
}

/// An encoded frame from the encoder's thread.
struct Sample(CFRetained<CMSampleBuffer>);

// SAFETY: the encoder is done with the sample, and its reference count is
// atomic. The bindings do not mark Core Media's type.
unsafe impl Send for Sample {}

struct Session(CFRetained<VTCompressionSession>);

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the last use of the session.
        unsafe { self.0.invalidate() };
    }
}

impl Session {
    /// With rate control for low latency where the encoder has it, else set up
    /// to behave the same. Says which of the two it is. `speed`: prefer speed
    /// over quality.
    fn open(
        codec: Codec,
        width: u32,
        height: u32,
        fps: f64,
        speed: bool,
    ) -> Result<(Session, bool)> {
        match Session::create(codec, width, height, fps, true, speed) {
            Ok(session) => Ok((session, true)),
            Err(e) => {
                tracing::debug!("{codec:?} without low latency rate control: {e}");
                let session = Session::create(codec, width, height, fps, false, speed)?;
                Ok((session, false))
            }
        }
    }

    fn create(
        codec: Codec,
        width: u32,
        height: u32,
        fps: f64,
        low_latency: bool,
        speed: bool,
    ) -> Result<Session> {
        let yes = CFBoolean::new(true);
        // SAFETY: immutable statics of the frameworks.
        let (hardware, latency, format) = unsafe {
            (
                kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder,
                kVTVideoEncoderSpecification_EnableLowLatencyRateControl,
                kCVPixelBufferPixelFormatTypeKey,
            )
        };
        let count = 1 + usize::from(low_latency);
        let encoder =
            CFDictionary::from_slices(&[hardware, latency][..count], &[yes, yes][..count]);
        let pixels = CFNumber::new_i64(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange.into());
        let pictures = CFDictionary::from_slices(&[format], &[&*pixels]);
        let mut session = ptr::null_mut();
        // SAFETY: both dictionaries have the types that VideoToolbox documents.
        // No callback: frames are encoded with a handler each. `session` is
        // writable.
        let status = unsafe {
            VTCompressionSession::create(
                None,
                width as i32,
                height as i32,
                codec_type(codec)?,
                Some((*encoder).as_ref()),
                Some((*pictures).as_ref()),
                None,
                None,
                ptr::null_mut(),
                NonNull::from(&mut session),
            )
        };
        check("creating an encoder", status)?;
        let session = NonNull::new(session).ok_or_else(|| failed("creating an encoder", 0))?;
        // SAFETY: a new object that we own.
        let session = Session(unsafe { CFRetained::from_raw(session) });
        session.configure(codec, fps, low_latency, speed)?;
        // SAFETY: plain call.
        check("starting the encoder", unsafe {
            session.0.prepare_to_encode_frames()
        })?;
        Ok(session)
    }

    fn configure(&self, codec: Codec, fps: f64, low_latency: bool, speed: bool) -> Result<()> {
        let (yes, no) = (CFBoolean::new(true), CFBoolean::new(false));
        let (fps, none, never) = (
            CFNumber::new_f64(fps),
            CFNumber::new_i32(0),
            CFNumber::new_i32(i32::MAX),
        );
        // SAFETY: immutable statics of the frameworks.
        let (reordering, delay, open_gop) = unsafe {
            (
                kVTCompressionPropertyKey_AllowFrameReordering,
                kVTCompressionPropertyKey_MaxFrameDelayCount,
                kVTCompressionPropertyKey_AllowOpenGOP,
            )
        };
        // SAFETY: as above.
        let wishes: [(&CFString, &CFType); 8] = unsafe {
            [
                (kVTCompressionPropertyKey_RealTime, yes),
                (kVTCompressionPropertyKey_ExpectedFrameRate, &fps),
                (
                    kVTCompressionPropertyKey_ProfileLevel,
                    match codec {
                        Codec::Hevc => kVTProfileLevel_HEVC_Main_AutoLevel,
                        _ => kVTProfileLevel_H264_High_AutoLevel,
                    },
                ),
                (kVTCompressionPropertyKey_MaxKeyFrameInterval, &never),
                (
                    kVTCompressionPropertyKey_ColorPrimaries,
                    kCVImageBufferColorPrimaries_ITU_R_709_2,
                ),
                (
                    kVTCompressionPropertyKey_TransferFunction,
                    kCVImageBufferTransferFunction_ITU_R_709_2,
                ),
                (
                    kVTCompressionPropertyKey_YCbCrMatrix,
                    kCVImageBufferYCbCrMatrix_ITU_R_709_2,
                ),
                // Without it no frame gets a token, and every refresh is a
                // keyframe.
                (kVTCompressionPropertyKey_EnableLTR, yes),
            ]
        };
        if !low_latency {
            // Frames must leave in the order in which they come.
            check("turning off frame reordering", self.set(reordering, no))?;
            self.prefer(delay, &none);
            self.prefer(open_gop, no);
        }
        for (key, value) in wishes {
            self.prefer(key, value);
        }
        if speed {
            // SAFETY: an immutable static of the framework.
            let key = unsafe { kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality };
            self.prefer(key, yes);
        }
        Ok(())
    }

    fn set(&self, key: &CFString, value: &CFType) -> Status {
        // SAFETY: the session is one, and every caller pairs the key with a
        // value of the type that VideoToolbox documents for it.
        unsafe { VTSessionSetProperty(&self.0, key, Some(value)) }
    }

    /// Sets a property that the stream can do without.
    fn prefer(&self, key: &CFString, value: &CFType) {
        let status = self.set(key, value);
        if status != 0 {
            tracing::debug!("VideoToolbox does not take {key} ({status})");
        }
    }
}

fn codec_type(codec: Codec) -> Result<CMVideoCodecType> {
    match codec {
        Codec::H264 => Ok(kCMVideoCodecType_H264),
        Codec::Hevc => Ok(kCMVideoCodecType_HEVC),
        Codec::Av1 | Codec::Synthetic => {
            Err(Error::Unsupported(format!("encoding {codec:?} on macOS")))
        }
    }
}

/// What this Mac encodes in hardware, tried once.
pub fn encoders() -> Vec<CodecCaps> {
    static ENCODERS: OnceLock<Vec<CodecCaps>> = OnceLock::new();
    // The largest sizes are those that Apple's chips are said to take.
    let codecs = [
        (Codec::Hevc, [(8192, 4320), (3840, 2160), (1920, 1080)]),
        (Codec::H264, [(4096, 2304), (3840, 2160), (1920, 1080)]),
    ];
    let probe = || {
        let opens = |codec, &(width, height): &(u32, u32)| {
            autoreleasepool(|_| Session::open(codec, width, height, 60.0, false).is_ok())
        };
        let caps = codecs.into_iter().filter_map(|(codec, sizes)| {
            let (max_width, max_height) = sizes.into_iter().find(|size| opens(codec, size))?;
            Some(CodecCaps {
                codec,
                chroma: Chroma::Yuv420,
                max_width,
                max_height,
                hardware: true,
            })
        });
        caps.collect()
    };
    ENCODERS.get_or_init(probe).clone()
}

pub struct VideoToolbox {
    session: Session,
    codec: Codec,
    mode: DisplayMode,
    /// Set last, in kbit/s.
    bitrate: u32,
    references: LongTerm<CFRetained<CFNumber>>,
    start: Instant,
    timing: Timing,
}

// SAFETY: a session has no thread of its own to which calls are bound, and
// `&mut self` keeps ours in sequence. Its handler shares only a channel.
unsafe impl Send for VideoToolbox {}

/// Where the time of a picture goes, on this Mac's clock.
struct Timing {
    /// From the presentation time to the arrival here.
    delivered: Window,
    /// From the arrival to the start of the encode call.
    waited: Window,
    /// The encode call, to the finished sample.
    encoded: Window,
    /// Arrival of the last picture encoded, which tells a refinement.
    last: Option<Instant>,
    reported: Instant,
}

impl Timing {
    fn new() -> Self {
        Timing {
            delivered: Window::default(),
            waited: Window::default(),
            encoded: Window::default(),
            last: None,
            reported: Instant::now(),
        }
    }

    /// One encode call from `begun` to `finished`. A picture encoded again
    /// counts only in the call.
    fn record(&mut self, picture: &Picture, begun: Instant, finished: Instant) {
        if self.last != Some(picture.arrived) {
            self.last = Some(picture.arrived);
            let delivered = picture.arrived.saturating_duration_since(picture.presented);
            self.delivered.push(delivered);
            self.waited
                .push(begun.saturating_duration_since(picture.arrived));
        }
        self.encoded.push(finished.saturating_duration_since(begun));
        if self.reported.elapsed() >= REPORT {
            self.reported = Instant::now();
            tracing::info!(
                target: "wsf_platform",
                "on the Mac's clock: presentation to arrival {}, arrival to encode {}, encode call {}",
                self.delivered.summary(),
                self.waited.summary(),
                self.encoded.summary(),
            );
        }
    }
}

impl VideoToolbox {
    pub fn new(config: &StreamConfig) -> Result<VideoToolbox> {
        VideoToolbox::with_speed(config, speed_from_env())
    }

    /// `speed`: prefer speed over quality.
    pub fn with_speed(config: &StreamConfig, speed: bool) -> Result<VideoToolbox> {
        let StreamConfig { codec, mode, .. } = *config;
        if config.chroma != Chroma::Yuv420 {
            return Err(Error::Unsupported("encoding 4:4:4 on macOS".into()));
        }
        let fps = f64::from(mode.refresh_mhz) / 1000.0;
        let (session, low_latency) =
            autoreleasepool(|_| Session::open(codec, mode.width, mode.height, fps, speed))?;
        let rate_control = if low_latency {
            "with low latency rate control"
        } else {
            "without low latency rate control"
        };
        tracing::info!(
            target: "wsf_platform",
            "VideoToolbox {codec:?} encoder {rate_control}, speed over quality {speed}"
        );
        Ok(VideoToolbox {
            session,
            codec,
            mode,
            bitrate: 0,
            references: LongTerm::default(),
            start: Instant::now(),
            timing: Timing::new(),
        })
    }

    fn set_bitrate(&mut self, kbps: u32) -> Result<()> {
        if !bitrate_changed(self.bitrate, kbps) {
            return Ok(());
        }
        let bits = f64::from(kbps) * 1000.0;
        let frame = self.mode.frame_interval().as_secs_f64();
        let bytes = CFNumber::new_i64((bits / 8.0 * frame * LARGEST_FRAME) as i64);
        let limits = CFArray::from_objects(&[&*bytes, &*CFNumber::new_f64(frame)]);
        // SAFETY: immutable statics of the framework.
        let (average, largest) = unsafe {
            (
                kVTCompressionPropertyKey_AverageBitRate,
                kVTCompressionPropertyKey_DataRateLimits,
            )
        };
        let status = self.session.set(average, &CFNumber::new_i64(bits as i64));
        check("setting the bitrate", status)?;
        self.session.prefer(largest, &limits);
        self.bitrate = kbps;
        Ok(())
    }

    fn run(&mut self, picture: &Picture, request: &EncodeRequest) -> Result<Option<Encoded>> {
        let called = Instant::now();
        self.set_bitrate(request.bitrate_kbps)?;
        let (tokens, refresh) = self.references.prepare(request);
        let options = options(&tokens, refresh);
        let (answer, answers) = mpsc::channel();
        let handler = RcBlock::new(sendable(
            move |status: Status, flags: VTEncodeInfoFlags, sample: *mut CMSampleBuffer| {
                // SAFETY: null or valid during this call; this keeps it.
                let sample = NonNull::new(sample).map(|s| Sample(unsafe { CFRetained::retain(s) }));
                let _ = answer.send((status, flags, sample));
            },
        ));
        // The same picture can come twice, so the time is that of the call. It
        // must grow with every frame.
        let time = self.start.elapsed().as_nanos() as i64;
        // SAFETY: the options have the types that VideoToolbox documents. The
        // session copies the handler, which only touches what it owns and what
        // it gets. `kCMTimeInvalid` is an immutable static: no duration, and
        // no end to the frames to complete.
        let (begun, completed) = unsafe {
            (
                self.session.0.encode_frame_with_output_handler(
                    &picture.buffer,
                    CMTime::new(time, 1_000_000_000),
                    kCMTimeInvalid,
                    options.as_deref().map(|options| options.as_ref()),
                    ptr::null_mut(),
                    RcBlock::as_ptr(&handler),
                ),
                self.session.0.complete_frames(kCMTimeInvalid),
            )
        };
        check("encoding", begun)?;
        check("completing a frame", completed)?;
        // It came before `complete_frames` returned.
        let (status, flags, sample) = answers
            .recv_timeout(ANSWER)
            .map_err(|_| Error::Video("VideoToolbox returned no frame".into()))?;
        self.timing.record(picture, called, Instant::now());
        check("encoding a frame", status)?;
        let Some(Sample(sample)) = sample else {
            return Ok(None);
        };
        if flags.contains(VTEncodeInfoFlags::FrameDropped) {
            return Ok(None);
        }
        let attachments = attachments(&sample);
        let attached = |key| attachments.as_ref().and_then(|a| a.get(key));
        // SAFETY: immutable statics of the frameworks.
        let (not_sync, token) = unsafe {
            (
                attached(kCMSampleAttachmentKey_NotSync),
                attached(kVTSampleAttachmentKey_RequireLTRAcknowledgementToken),
            )
        };
        let keyframe = !not_sync
            .and_then(|value| value.downcast::<CFBoolean>().ok())
            .is_some_and(|not_sync| not_sync.as_bool());
        let data = self.access_unit(&sample, keyframe)?;
        let token = token.and_then(|token| token.downcast().ok());
        let reference = self
            .references
            .encoded(request.frame, refresh, keyframe, token);
        Ok(Some(Encoded { data, reference }))
    }

    fn access_unit(&self, sample: &CMSampleBuffer, keyframe: bool) -> Result<Vec<u8>> {
        let empty = || Error::Video("VideoToolbox returned an empty frame".into());
        // SAFETY: plain getters of a valid sample. The bytes go into a buffer
        // of their length.
        let (format, data) = unsafe {
            let format = sample.format_description().ok_or_else(empty)?;
            let block = sample.data_buffer().ok_or_else(empty)?;
            let mut data = vec![0_u8; block.data_length()];
            let to = NonNull::from(data.as_mut_slice()).cast();
            check("reading a frame", block.copy_data_bytes(0, data.len(), to))?;
            (format, data)
        };
        let (sets, length_size) = self.parameter_sets(&format)?;
        if !keyframe {
            return annex_b(&[], &data, length_size);
        }
        // SAFETY: plain getter of a valid video format.
        let size = unsafe { CMVideoFormatDescriptionGetDimensions(&format) };
        if (size.width, size.height) != (self.mode.width as i32, self.mode.height as i32) {
            return Err(Error::Video(format!(
                "VideoToolbox encodes {}x{} instead of {}x{}",
                size.width, size.height, self.mode.width, self.mode.height
            )));
        }
        annex_b(&sets, &data, length_size)
    }

    /// The parameter sets and the size of the lengths between the units.
    fn parameter_sets<'a>(
        &self,
        format: &'a CMFormatDescription,
    ) -> Result<(Vec<&'a [u8]>, usize)> {
        // SAFETY: takes a valid format of its codec, writes to the locals and
        // returns a pointer into the format, which outlives `'a`.
        let read = |index: usize| unsafe {
            let (mut set, mut len, mut count, mut length_size) = (ptr::null(), 0, 0, 0 as c_int);
            let get = match self.codec {
                Codec::Hevc => CMVideoFormatDescriptionGetHEVCParameterSetAtIndex,
                _ => CMVideoFormatDescriptionGetH264ParameterSetAtIndex,
            };
            let status = get(
                format,
                index,
                &mut set,
                &mut len,
                &mut count,
                &mut length_size,
            );
            check("reading the parameter sets", status)?;
            let set: &'a [u8] = match set.is_null() {
                true => &[],
                false => std::slice::from_raw_parts(set, len),
            };
            Ok::<_, Error>((set, count, length_size as usize))
        };
        let (first, count, length_size) = read(0)?;
        let mut sets = vec![first];
        for index in 1..count {
            sets.push(read(index)?.0);
        }
        Ok((sets, length_size))
    }
}

impl Encoder for VideoToolbox {
    type Frame = Picture;

    fn encode(&mut self, picture: &Picture, request: &EncodeRequest) -> Result<Option<Encoded>> {
        autoreleasepool(|_| self.run(picture, request))
    }
}

/// The options of one frame.
fn options(
    tokens: &[CFRetained<CFNumber>],
    refresh: Refresh,
) -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
    let yes: &CFType = CFBoolean::new(true);
    let acknowledged = CFArray::from_retained_objects(tokens);
    // SAFETY: immutable statics of the framework.
    let (tokens_key, keyframe, long_term) = unsafe {
        (
            kVTEncodeFrameOptionKey_AcknowledgedLTRTokens,
            kVTEncodeFrameOptionKey_ForceKeyFrame,
            kVTEncodeFrameOptionKey_ForceLTRRefresh,
        )
    };
    let mut options: Vec<(&CFString, &CFType)> = Vec::new();
    match refresh {
        Refresh::None => {}
        Refresh::From(_) => options.push((long_term, yes)),
        Refresh::Keyframe => options.push((keyframe, yes)),
    }
    // A keyframe ends all references.
    if !tokens.is_empty() && refresh != Refresh::Keyframe {
        options.push((tokens_key, &*acknowledged));
    }
    let (keys, values): (Vec<_>, Vec<_>) = options.into_iter().unzip();
    (!keys.is_empty()).then(|| CFDictionary::from_slices(&keys, &values))
}
