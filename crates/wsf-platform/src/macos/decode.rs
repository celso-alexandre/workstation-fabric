//! Decodes H.264 and HEVC with VideoToolbox, one frame in and its picture
//! out: BGRA in an IOSurface, converted by VideoToolbox with the color
//! description that the stream's parameter sets carry, ready to be the
//! contents of a layer.
//!
//! Everything decoded comes from a peer. The parameter sets are split off in
//! `bitstream` and become the format of the stream; VideoToolbox parses the
//! rest.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, NonNull};
use std::sync::mpsc;

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionCreateFromH264ParameterSets,
    CMVideoFormatDescriptionCreateFromHEVCParameterSets, CMVideoFormatDescriptionGetDimensions,
    CMVideoFormatDescriptionGetPresentationDimensions, kCMBlockBufferAssureMemoryNowFlag,
    kCMFormatDescriptionExtension_FullRangeVideo, kCMFormatDescriptionExtension_YCbCrMatrix,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferGetHeight, CVPixelBufferGetIOSurface,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, kCVPixelBufferIOSurfacePropertiesKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
};
use objc2_video_toolbox::{VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionSession};
use wsf_core::video::{Codec, Decoder, EncodedFrame};
use wsf_core::{Error, Result};

use super::encode::{check, codec_type, failed};
use super::sendable;
use crate::bitstream::split;
use crate::picture::MAX_SIDE;

/// A decoded picture: BGRA in an IOSurface, of the size of the stream.
#[derive(Clone)]
pub struct Picture(pub CFRetained<CVPixelBuffer>);

// SAFETY: VideoToolbox is done with the buffer and does not reuse it while a
// reference is held; its reference count is atomic. The bindings do not mark
// Core Video's types.
unsafe impl Send for Picture {}

struct Session(CFRetained<VTDecompressionSession>);

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the last use of the session.
        unsafe { self.0.invalidate() };
    }
}

impl Session {
    /// Puts out BGRA in IOSurfaces, which layers show without a copy.
    fn new(format: &CMFormatDescription) -> Result<Session> {
        // SAFETY: immutable statics of the framework.
        let (pixel_format, surface) = unsafe {
            (
                kCVPixelBufferPixelFormatTypeKey,
                kCVPixelBufferIOSurfacePropertiesKey,
            )
        };
        let bgra = CFNumber::new_i64(kCVPixelFormatType_32BGRA.into());
        // No properties: IOSurfaces with the defaults.
        let defaults = CFDictionary::<CFString, CFType>::from_slices(&[], &[]);
        let values: [&CFType; 2] = [&bgra, &defaults];
        let pictures = CFDictionary::from_slices(&[pixel_format, surface], &values);
        let mut session = ptr::null_mut();
        // SAFETY: the dictionary has the types that VideoToolbox documents.
        // No callback: every frame is decoded with a handler of its own.
        // `session` is writable.
        let status = unsafe {
            VTDecompressionSession::create(
                None,
                format,
                None,
                Some((*pictures).as_ref()),
                ptr::null(),
                NonNull::from(&mut session),
            )
        };
        check("creating a decoder", status)?;
        let session = NonNull::new(session).ok_or_else(|| failed("creating a decoder", 0))?;
        // SAFETY: a new object that we own.
        Ok(Session(unsafe { CFRetained::from_raw(session) }))
    }

    /// The picture of `sample`, which must come during the call: one picture
    /// for one frame, anything else is damage.
    fn decode(&self, sample: &CMSampleBuffer) -> Result<Picture> {
        let (answer, answers) = mpsc::channel();
        let handler = RcBlock::new(sendable(
            move |status: i32,
                  flags: VTDecodeInfoFlags,
                  image: *mut CVImageBuffer,
                  _: CMTime,
                  _: CMTime| {
                // Never unwinds into VideoToolbox.
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    // SAFETY: null or valid during this call; this keeps it.
                    let image =
                        NonNull::new(image).map(|i| Picture(unsafe { CFRetained::retain(i) }));
                    let _ = answer.send((status, flags, image));
                }));
            },
        ));
        let mut flags = VTDecodeInfoFlags(0);
        // SAFETY: a sample of the session's format. Without flags the decode
        // is synchronous: the handler runs before this returns. The session
        // copies the handler, which only touches what it owns and what it
        // gets. `flags` is writable.
        let status = unsafe {
            self.0.decode_frame_with_output_handler(
                sample,
                VTDecodeFrameFlags(0),
                &mut flags,
                RcBlock::as_ptr(&handler),
            )
        };
        check("decoding", status)?;
        let damaged = |what: &str| Error::Video(format!("VideoToolbox: {what}"));
        let mut answers = answers.try_iter();
        let (status, answered, picture) = answers
            .next()
            .ok_or_else(|| damaged("a frame without its picture"))?;
        if answers.next().is_some() {
            return Err(damaged("more than one picture for a frame"));
        }
        check("decoding a frame", status)?;
        if (flags | answered).contains(VTDecodeInfoFlags::FrameDropped) {
            return Err(damaged("a dropped frame"));
        }
        picture.ok_or_else(|| damaged("a frame without its picture"))
    }
}

/// The format of a stream from its own parameter sets, with lengths of 4
/// bytes in front of its units. Its sizes are checked against `MAX_SIDE`
/// before a session is made for it.
fn format(codec: Codec, sets: &[&[u8]]) -> Result<CFRetained<CMFormatDescription>> {
    let pointers: Vec<NonNull<u8>> = sets.iter().map(|&set| NonNull::from(set).cast()).collect();
    let sizes: Vec<usize> = sets.iter().map(|set| set.len()).collect();
    let (pointers_at, sizes_at) = (
        NonNull::from(pointers.as_slice()).cast(),
        NonNull::from(sizes.as_slice()).cast(),
    );
    let mut format = ptr::null();
    // SAFETY: both arrays have one entry per set, and they and the sets live
    // through the call, which only reads them. `format` is writable.
    let status = unsafe {
        match codec {
            Codec::Hevc => CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                None,
                sets.len(),
                pointers_at,
                sizes_at,
                4,
                None,
                NonNull::from(&mut format),
            ),
            _ => CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                sets.len(),
                pointers_at,
                sizes_at,
                4,
                NonNull::from(&mut format),
            ),
        }
    };
    check("reading the parameter sets", status)?;
    let format =
        NonNull::new(format.cast_mut()).ok_or_else(|| failed("reading the parameter sets", 0))?;
    // SAFETY: a new object that we own.
    let format = unsafe { CFRetained::from_raw(format) };
    // SAFETY: plain getters of a video format.
    let (coded, shown) = unsafe {
        (
            CMVideoFormatDescriptionGetDimensions(&format),
            CMVideoFormatDescriptionGetPresentationDimensions(&format, false, true),
        )
    };
    let side = 1.0..=f64::from(MAX_SIDE);
    let sides = [coded.width, coded.height].map(f64::from).into_iter();
    if !sides
        .chain([shown.width, shown.height])
        .all(|v| side.contains(&v))
    {
        return Err(Error::Video(format!(
            "a picture of {}x{} ({}x{} coded), more than {MAX_SIDE} pixels per side",
            shown.width, shown.height, coded.width, coded.height
        )));
    }
    Ok(format)
}

/// The size of the pictures of a format, as shown.
fn shown_size(format: &CMFormatDescription) -> (usize, usize) {
    // SAFETY: plain getter of a video format.
    let shown = unsafe { CMVideoFormatDescriptionGetPresentationDimensions(format, false, true) };
    (shown.width.round() as usize, shown.height.round() as usize)
}

/// One sample of a frame's units, in memory of its own.
fn sample(format: &CMFormatDescription, data: &[u8]) -> Result<CFRetained<CMSampleBuffer>> {
    let mut block = ptr::null_mut();
    // SAFETY: Core Media allocates a block of `data.len()` bytes at once, so
    // nothing of the peer's frame stays referenced. `block` is writable.
    let status = unsafe {
        CMBlockBuffer::create_with_memory_block(
            None,
            ptr::null_mut(),
            data.len(),
            None,
            ptr::null(),
            0,
            data.len(),
            kCMBlockBufferAssureMemoryNowFlag,
            NonNull::from(&mut block),
        )
    };
    check("allocating a frame", status)?;
    let block = NonNull::new(block).ok_or_else(|| failed("allocating a frame", 0))?;
    // SAFETY: a new object that we own.
    let block = unsafe { CFRetained::from_raw(block) };
    // SAFETY: copies `data` into the block, which has its length.
    let status = unsafe {
        CMBlockBuffer::replace_data_bytes(NonNull::from(data).cast(), &block, 0, data.len())
    };
    check("copying a frame", status)?;
    let mut sample = ptr::null_mut();
    let size = data.len();
    // SAFETY: one sample of `size` bytes, all of the block, of this format and
    // without times. `sample` is writable.
    let status = unsafe {
        CMSampleBuffer::create_ready(
            None,
            Some(&block),
            Some(format),
            1,
            0,
            ptr::null(),
            1,
            &size,
            NonNull::from(&mut sample),
        )
    };
    check("making a sample", status)?;
    let sample = NonNull::new(sample).ok_or_else(|| failed("making a sample", 0))?;
    // SAFETY: a new object that we own.
    Ok(unsafe { CFRetained::from_raw(sample) })
}

pub struct VtDecoder {
    codec: Codec,
    /// The parameter sets that `format` came from.
    sets: Vec<Vec<u8>>,
    format: Option<CFRetained<CMFormatDescription>>,
    /// Made by a keyframe; dropped after damage, so that the next keyframe
    /// starts anew.
    session: Option<Session>,
}

// SAFETY: a session has no thread of its own to which calls are bound, and
// `&mut self` keeps ours in sequence. Its handlers share only a channel. The
// format is immutable.
unsafe impl Send for VtDecoder {}

impl VtDecoder {
    pub fn new(codec: Codec) -> Result<VtDecoder> {
        codec_type(codec)
            .map_err(|_| Error::Unsupported(format!("decoding {codec:?} on macOS")))?;
        Ok(VtDecoder {
            codec,
            sets: Vec::new(),
            format: None,
            session: None,
        })
    }

    fn run(&mut self, frame: &EncodedFrame) -> Result<Picture> {
        let split = split(&frame.data, self.codec)?;
        // As the peer says, and as its slices show: a frame named a keyframe
        // without an IDR or IRAP slice cannot start a session.
        let keyframe = frame.reference.is_none() && split.keyframe;
        if split.new_format(&self.sets) {
            if !keyframe {
                return Err(Error::Video(
                    "new parameter sets in a frame other than a keyframe".into(),
                ));
            }
            let format = format(self.codec, &split.parameter_sets)?;
            let session = self.session.as_ref();
            // SAFETY: plain call on a session and a format.
            let accepted =
                session.is_some_and(|s| unsafe { s.0.can_accept_format_description(&format) });
            if !accepted {
                self.session = None;
            }
            self.sets = split
                .parameter_sets
                .iter()
                .map(|set| set.to_vec())
                .collect();
            self.format = Some(format);
        }
        let format = self.format.as_deref();
        let format = format.ok_or_else(|| Error::Video("no parameter sets yet".into()))?;
        let session = match self.session.take() {
            Some(session) => session,
            None if keyframe => {
                let session = Session::new(format)?;
                log_format(self.codec, format);
                session
            }
            None => return Err(Error::Video("no keyframe since the decoder started".into())),
        };
        let sample = sample(format, &split.data)?;
        let picture = session.decode(&sample)?;
        self.session = Some(session);
        let buffer = &picture.0;
        let size = (
            CVPixelBufferGetWidth(buffer),
            CVPixelBufferGetHeight(buffer),
        );
        let usable = CVPixelBufferGetPixelFormatType(buffer) == kCVPixelFormatType_32BGRA
            && CVPixelBufferGetIOSurface(Some(buffer)).is_some()
            && size == shown_size(format);
        if !usable {
            let (width, height) = shown_size(format);
            return Err(Error::Video(format!(
                "VideoToolbox gave a picture of {}x{} for a stream of {width}x{height}",
                size.0, size.1
            )));
        }
        Ok(picture)
    }
}

/// What Core Media read from the stream's color description, which
/// VideoToolbox converts with.
fn log_format(codec: Codec, format: &CMFormatDescription) {
    // SAFETY: immutable statics of the framework; plain getters.
    let (full_range, matrix) = unsafe {
        (
            format.extension(kCMFormatDescriptionExtension_FullRangeVideo),
            format.extension(kCMFormatDescriptionExtension_YCbCrMatrix),
        )
    };
    let (width, height) = shown_size(format);
    tracing::info!(
        "VideoToolbox {codec:?} decoder for {width}x{height}: full range {full_range:?}, matrix {matrix:?}"
    );
}

impl Decoder for VtDecoder {
    type Frame = Picture;

    /// The picture of this frame. Frames other than keyframes are refused
    /// until a keyframe gave a picture.
    fn decode(&mut self, frame: &EncodedFrame) -> Result<Option<Picture>> {
        if self.session.is_none() && frame.reference.is_some() {
            return Err(Error::Video("no keyframe since the decoder started".into()));
        }
        let decoded = autoreleasepool(|_| self.run(frame));
        if decoded.is_err() {
            self.session = None;
        }
        decoded.map(Some)
    }
}
