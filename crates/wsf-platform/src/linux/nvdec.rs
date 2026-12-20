//! Decodes H.264 and HEVC with NVDEC on NVIDIA GPUs, through NVIDIA's own
//! parser: one frame in, its picture out, copied to host memory as NV12.
//!
//! The parser calls back inside `cuvidParseVideoData`: once for a new
//! sequence (the decoder is made there), once to decode the picture and once
//! to show it. Everything they read comes from a peer.

use std::ffi::{c_int, c_uint, c_ulong, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::{Arc, OnceLock};

use wsf_core::video::{Chroma, Codec, CodecCaps, Decoder, EncodedFrame};
use wsf_core::{Error, Result};

use super::cuda::{self, Context, CuResult, DevicePtr, MEMORY_DEVICE, MEMORY_HOST, Memcpy2D};
use super::library::{Blank, library};
use super::present::Picture;
use crate::picture::{Area, Color, MAX_SIDE, Matrix};

// Declarations from dynlink_cuviddec.h and dynlink_nvcuvid.h of
// nv-codec-headers n12.0.16.1 (NVDEC API 12.0). `CUVIDPICPARAMS` stays
// opaque: the parser hands it to the decode callback, which passes it on.

library! {
    Cuvid = c"libnvcuvid.so.1" {
        fn cuvidGetDecoderCaps(*mut DecodeCaps) -> CuResult;
        fn cuvidCreateVideoParser(*mut Handle, *mut ParserParams) -> CuResult;
        fn cuvidParseVideoData(Handle, *mut Packet) -> CuResult;
        fn cuvidDestroyVideoParser(Handle) -> CuResult;
        fn cuvidCreateDecoder(*mut Handle, *mut CreateInfo) -> CuResult;
        fn cuvidDestroyDecoder(Handle) -> CuResult;
        fn cuvidDecodePicture(Handle, *mut c_void) -> CuResult;
        fn cuvidGetDecodeStatus(Handle, c_int, *mut DecodeStatus) -> CuResult;
        fn cuvidMapVideoFrame64(Handle, c_int, *mut DevicePtr, *mut c_uint, *mut ProcParams) -> CuResult;
        fn cuvidUnmapVideoFrame64(Handle, DevicePtr) -> CuResult;
    }
}

type Handle = *mut c_void;

// `cudaVideoCodec`
const CODEC_H264: c_uint = 4;
const CODEC_HEVC: c_uint = 8;
/// `cudaVideoChromaFormat_420`
const CHROMA_420: c_uint = 1;
/// `cudaVideoCreate_PreferCUVID`: the video engines directly.
const PREFER_CUVID: c_ulong = 4;
/// Bit of `cudaVideoSurfaceFormat_NV12` in the caps' output formats.
const NV12_OUTPUT: u16 = 1;
// `CUvideopacketflags`
const TIMESTAMP: c_ulong = 0x02;
const END_OF_PICTURE: c_ulong = 0x08;
// `cuvidDecodeStatus`
const STATUS_ERROR: c_uint = 8;
const STATUS_CONCEALED: c_uint = 9;
/// Pictures the decoder may keep mapped at once; one is copied at a time.
const OUTPUT_SURFACES: c_ulong = 2;
/// Host buffers kept for reuse: the one shown, the one being filled.
const BUFFERS: usize = 2;

/// `CUVIDDECODECAPS`
#[repr(C)]
struct DecodeCaps {
    codec: c_uint,
    chroma_format: c_uint,
    bit_depth_minus8: c_uint,
    reserved1: [c_uint; 3],
    is_supported: u8,
    num_nvdecs: u8,
    output_format_mask: u16,
    max_width: c_uint,
    max_height: c_uint,
    max_mb_count: c_uint,
    min_width: u16,
    min_height: u16,
    /// The histogram's support, counter depth and bins.
    histogram: [u8; 4],
    reserved3: [c_uint; 10],
}

/// `CUVIDDECODECREATEINFO`
#[repr(C)]
struct CreateInfo {
    width: c_ulong,
    height: c_ulong,
    num_decode_surfaces: c_ulong,
    codec: c_uint,
    chroma_format: c_uint,
    creation_flags: c_ulong,
    bit_depth_minus8: c_ulong,
    intra_decode_only: c_ulong,
    max_width: c_ulong,
    max_height: c_ulong,
    reserved1: c_ulong,
    /// Left, top, right, bottom.
    display_area: [i16; 4],
    output_format: c_uint,
    deinterlace_mode: c_uint,
    target_width: c_ulong,
    target_height: c_ulong,
    num_output_surfaces: c_ulong,
    vid_lock: *mut c_void,
    target_rect: [i16; 4],
    enable_histogram: c_ulong,
    reserved2: [c_ulong; 4],
}

/// `CUVIDEOFORMAT`
#[repr(C)]
struct VideoFormat {
    codec: c_uint,
    frame_rate: [c_uint; 2],
    progressive_sequence: u8,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
    min_num_decode_surfaces: u8,
    coded_width: c_uint,
    coded_height: c_uint,
    /// Left, top, right, bottom.
    display_area: [c_int; 4],
    chroma_format: c_uint,
    bitrate: c_uint,
    display_aspect_ratio: [c_int; 2],
    /// `video_signal_description`: a byte of bit fields (`video_format` in
    /// the low three bits, then `video_full_range_flag`), then the color
    /// primaries, the transfer characteristics and the matrix coefficients.
    signal: [u8; 4],
    seqhdr_data_length: c_uint,
}

/// `video_full_range_flag` in the first byte of the signal description.
const FULL_RANGE_BIT: u8 = 1 << 3;

type SequenceCallback = unsafe extern "C" fn(*mut c_void, *mut VideoFormat) -> c_int;
type DecodeCallback = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
type DisplayCallback = unsafe extern "C" fn(*mut c_void, *mut DisplayInfo) -> c_int;

/// `CUVIDPARSERPARAMS`
#[repr(C)]
struct ParserParams {
    codec: c_uint,
    max_num_decode_surfaces: c_uint,
    clock_rate: c_uint,
    error_threshold: c_uint,
    max_display_delay: c_uint,
    /// `bAnnexb` and `uReserved`.
    annex_b: c_uint,
    reserved1: [c_uint; 4],
    user_data: *mut c_void,
    sequence: Option<SequenceCallback>,
    decode: Option<DecodeCallback>,
    display: Option<DisplayCallback>,
    get_operating_point: Option<unsafe extern "C" fn()>,
    get_sei_msg: Option<unsafe extern "C" fn()>,
    reserved2: [*mut c_void; 5],
    ext_video_info: *mut c_void,
}

/// `CUVIDSOURCEDATAPACKET`
#[repr(C)]
struct Packet {
    flags: c_ulong,
    payload_size: c_ulong,
    payload: *const u8,
    timestamp: i64,
}

/// `CUVIDPARSERDISPINFO`
#[repr(C)]
struct DisplayInfo {
    picture_index: c_int,
    progressive_frame: c_int,
    top_field_first: c_int,
    repeat_first_field: c_int,
    timestamp: i64,
}

/// `CUVIDPROCPARAMS`
#[repr(C)]
struct ProcParams {
    progressive_frame: c_int,
    second_field: c_int,
    top_field_first: c_int,
    unpaired_field: c_int,
    /// From `reserved_flags` to `Reserved1`: for raw input only.
    raw: [c_uint; 10],
    output_stream: *mut c_void,
    reserved: [c_uint; 46],
    histogram_dptr: *mut u64,
    reserved2: *mut c_void,
}

/// `CUVIDGETDECODESTATUS`
#[repr(C)]
struct DecodeStatus {
    status: c_uint,
    reserved: [c_uint; 31],
    p_reserved: [*mut c_void; 8],
}

// SAFETY: each is made of integers, nullable pointers, `Option`s of function
// pointers and arrays of these.
unsafe impl Blank for DecodeCaps {}
// SAFETY: as above.
unsafe impl Blank for CreateInfo {}
// SAFETY: as above.
unsafe impl Blank for ParserParams {}
// SAFETY: as above.
unsafe impl Blank for ProcParams {}
// SAFETY: as above.
unsafe impl Blank for DecodeStatus {}

fn codec_id(codec: Codec) -> Option<c_uint> {
    match codec {
        Codec::H264 => Some(CODEC_H264),
        Codec::Hevc => Some(CODEC_HEVC),
        Codec::Av1 | Codec::Synthetic => None,
    }
}

/// What NVDEC decodes of `codec` at 8 bits 4:2:0 to NV12, as the driver says.
/// The context must be current.
fn caps(cuvid: &Cuvid, codec: c_uint) -> Option<DecodeCaps> {
    let mut caps = DecodeCaps::blank();
    caps.codec = codec;
    caps.chroma_format = CHROMA_420;
    // SAFETY: a local that the driver fills in.
    let result = unsafe { (cuvid.cuvidGetDecoderCaps)(&mut caps) };
    let usable = result == 0 && caps.is_supported != 0;
    (usable && caps.output_format_mask & NV12_OUTPUT != 0).then_some(caps)
}

/// What the NVIDIA GPU decodes, looked for once; or why nothing.
pub fn decoders() -> std::result::Result<Vec<CodecCaps>, String> {
    static FOUND: OnceLock<std::result::Result<Vec<CodecCaps>, String>> = OnceLock::new();
    let found = FOUND.get_or_init(|| {
        probe().map_err(|e| match e {
            Error::Unsupported(why) | Error::Video(why) => why,
            e => e.to_string(),
        })
    });
    found.clone()
}

fn probe() -> Result<Vec<CodecCaps>> {
    let cuvid = Cuvid::get()?;
    let (context, name) = Context::new()?;
    let _current = context.push()?;
    let found: Vec<CodecCaps> = [Codec::Hevc, Codec::H264]
        .into_iter()
        .filter_map(|codec| {
            let caps = caps(cuvid, codec_id(codec)?)?;
            Some(CodecCaps {
                codec,
                chroma: Chroma::Yuv420,
                max_width: caps.max_width.min(MAX_SIDE),
                max_height: caps.max_height.min(MAX_SIDE),
                hardware: true,
            })
        })
        .collect();
    tracing::info!("decoding with NVDEC on {name}: {found:?}");
    Ok(found)
}

/// The part of a sequence that the decoder is made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shape {
    coded: (u32, u32),
    crop: Area,
    surfaces: u8,
}

/// What the callbacks work on. Boxed: the parser keeps its address.
struct Session {
    cuvid: &'static Cuvid,
    codec: c_uint,
    /// The largest coded size and number of macroblocks the GPU decodes.
    max: (u32, u32, u32),
    /// Null until the first sequence.
    decoder: Handle,
    shape: Option<Shape>,
    color: Color,
    buffers: Vec<Arc<Vec<u8>>>,
    /// The picture shown during this frame, with its timestamp.
    shown: Option<(i64, Picture)>,
    /// Why a callback stopped the parser.
    failed: Option<String>,
}

impl Session {
    /// Checks a new sequence and makes the decoder for it. Returns the
    /// number of decode surfaces for the parser.
    fn sequence(&mut self, format: &VideoFormat) -> std::result::Result<c_int, String> {
        if format.codec != self.codec {
            return Err(format!("a sequence of codec {}", format.codec));
        }
        let depth = (format.bit_depth_luma_minus8, format.bit_depth_chroma_minus8);
        if format.chroma_format != CHROMA_420 || depth != (0, 0) {
            return Err("a sequence other than 8-bit 4:2:0".into());
        }
        let (width, height) = (format.coded_width, format.coded_height);
        let (max_width, max_height, max_blocks) = self.max;
        let blocks = u64::from(width).div_ceil(16) * u64::from(height).div_ceil(16);
        if width == 0
            || height == 0
            || width > max_width.min(MAX_SIDE)
            || height > max_height.min(MAX_SIDE)
            || blocks > u64::from(max_blocks)
        {
            return Err(format!("a coded size of {width}x{height}"));
        }
        let [left, top, right, bottom] = format.display_area;
        let side = |start: c_int, end: c_int, coded: u32| {
            let start = u32::try_from(start).ok()?;
            let len = u32::try_from(end).ok()?.checked_sub(start)?;
            let fits = len > 0 && len % 2 == 0 && start.checked_add(len)? <= coded;
            fits.then_some((start, len))
        };
        let (Some((x, width_shown)), Some((y, height_shown))) =
            (side(left, right, width), side(top, bottom, height))
        else {
            return Err(format!("a display area of {:?}", format.display_area));
        };
        let crop = Area {
            x,
            y,
            width: width_shown,
            height: height_shown,
        };
        let surfaces = format.min_num_decode_surfaces.max(1);
        let shape = Shape {
            coded: (width, height),
            crop,
            surfaces,
        };
        let [described, _, _, matrix] = format.signal;
        self.color = Color {
            matrix: match matrix {
                5 | 6 => Matrix::Bt601,
                _ => Matrix::Bt709,
            },
            full_range: described & FULL_RANGE_BIT != 0,
        };
        if self.shape != Some(shape) || self.decoder.is_null() {
            self.destroy_decoder();
            self.create_decoder(&shape)?;
            self.shape = Some(shape);
        }
        Ok(surfaces.into())
    }

    fn create_decoder(&mut self, shape: &Shape) -> std::result::Result<(), String> {
        let (width, height) = shape.coded;
        let Area {
            x,
            y,
            width: shown_width,
            height: shown_height,
        } = shape.crop;
        let mut info = CreateInfo::blank();
        (info.width, info.height) = (width.into(), height.into());
        (info.max_width, info.max_height) = (width.into(), height.into());
        info.num_decode_surfaces = shape.surfaces.into();
        info.codec = self.codec;
        info.chroma_format = CHROMA_420;
        info.creation_flags = PREFER_CUVID;
        // At most `MAX_SIDE`, so each fits.
        let short = |v: u32| v as i16;
        info.display_area = [
            short(x),
            short(y),
            short(x + shown_width),
            short(y + shown_height),
        ];
        // NV12, without deinterlacing, at the size shown.
        (info.target_width, info.target_height) = (shown_width.into(), shown_height.into());
        info.num_output_surfaces = OUTPUT_SURFACES;
        let mut decoder = ptr::null_mut();
        // SAFETY: the description lives through the call, the decoder is
        // written to a local. The context is current.
        let result = unsafe { (self.cuvid.cuvidCreateDecoder)(&mut decoder, &mut info) };
        match result {
            0 => {
                self.decoder = decoder;
                Ok(())
            }
            _ => Err(format!("no decoder for {width}x{height} ({result})")),
        }
    }

    fn destroy_decoder(&mut self) {
        if !self.decoder.is_null() {
            // SAFETY: our decoder, used for the last time. The context is
            // current.
            unsafe { (self.cuvid.cuvidDestroyDecoder)(self.decoder) };
            self.decoder = ptr::null_mut();
        }
        self.shape = None;
    }

    fn decode(&mut self, params: *mut c_void) -> std::result::Result<c_int, String> {
        if self.decoder.is_null() {
            return Err("a picture before its sequence".into());
        }
        // SAFETY: the parameters as the parser gave them, for our decoder.
        let result = unsafe { (self.cuvid.cuvidDecodePicture)(self.decoder, params) };
        match result {
            0 => Ok(1),
            _ => Err(format!("decoding failed ({result})")),
        }
    }

    fn display(&mut self, info: &DisplayInfo) -> std::result::Result<c_int, String> {
        let (Some(shape), false) = (self.shape, self.decoder.is_null()) else {
            return Err("a picture without a decoder".into());
        };
        if self.shown.is_some() {
            return Err("a second picture in one frame".into());
        }
        let mut params = ProcParams::blank();
        params.progressive_frame = info.progressive_frame;
        params.top_field_first = info.top_field_first;
        params.unpaired_field = c_int::from(info.repeat_first_field < 0);
        let (mut frame, mut pitch) = (0, 0);
        // SAFETY: our decoder; the address and pitch are written to locals.
        // The context is current.
        let result = unsafe {
            let index = info.picture_index;
            (self.cuvid.cuvidMapVideoFrame64)(
                self.decoder,
                index,
                &mut frame,
                &mut pitch,
                &mut params,
            )
        };
        if result != 0 {
            return Err(format!("mapping a picture failed ({result})"));
        }
        let copied = self.copy(info.picture_index, frame, pitch, shape.crop);
        // SAFETY: the frame mapped above, not used after this.
        let result = unsafe { (self.cuvid.cuvidUnmapVideoFrame64)(self.decoder, frame) };
        let picture = copied?;
        if result != 0 {
            return Err(format!("unmapping a picture failed ({result})"));
        }
        self.shown = Some((info.timestamp, picture));
        Ok(1)
    }

    /// Copies a mapped picture of the size shown into a host buffer, unless
    /// the decoder found it damaged.
    fn copy(
        &mut self,
        index: c_int,
        frame: DevicePtr,
        pitch: c_uint,
        crop: Area,
    ) -> std::result::Result<Picture, String> {
        let mut status = DecodeStatus::blank();
        // SAFETY: our decoder; the status is written to a local. Mapped, so
        // the decode is finished.
        let result = unsafe { (self.cuvid.cuvidGetDecodeStatus)(self.decoder, index, &mut status) };
        if result != 0 || matches!(status.status, STATUS_ERROR | STATUS_CONCEALED) {
            return Err(format!(
                "a damaged picture (status {}, {result})",
                status.status
            ));
        }
        let (width, height) = (crop.width as usize, crop.height as usize);
        let pitch = pitch as usize;
        // The chroma plane follows the luma plane of the output surface, as
        // in NVIDIA's samples.
        let luma_rows = (height + 1) & !1;
        let chroma = pitch.checked_mul(luma_rows);
        let end = pitch
            .checked_mul(luma_rows + height / 2)
            .and_then(|len| frame.checked_add(len as u64));
        let (Some(chroma), Some(_), true) = (chroma, end, pitch >= width) else {
            return Err(format!("a pitch of {pitch} for {width}x{height}"));
        };
        let color = self.color;
        let buffer = self.buffer();
        let data = Arc::get_mut(buffer).ok_or("no free buffer")?;
        data.resize(width * height * 3 / 2, 0);
        let (luma, uv) = data.split_at_mut(width * height);
        for (offset, target, rows) in [(0, luma, height), (chroma, uv, height / 2)] {
            let mut copy = Memcpy2D::blank();
            copy.src_memory_type = MEMORY_DEVICE;
            copy.src_device = frame + offset as u64;
            copy.src_pitch = pitch;
            copy.dst_memory_type = MEMORY_HOST;
            copy.dst_host = target.as_mut_ptr().cast();
            copy.dst_pitch = width;
            copy.width_in_bytes = width;
            copy.height = rows;
            // SAFETY: the mapped surface holds `rows` rows of `pitch` bytes
            // from the plane's start (checked above), and the target
            // `rows` rows of `width`. The context is current.
            unsafe { cuda::copy(&copy) }?;
        }
        Ok(Picture {
            nv12: buffer.clone(),
            width: crop.width,
            height: crop.height,
            crop: Area {
                x: 0,
                y: 0,
                width: crop.width,
                height: crop.height,
            },
            color,
        })
    }

    /// A buffer that nothing else holds: the presenter keeps the one shown.
    fn buffer(&mut self) -> &mut Arc<Vec<u8>> {
        let free = self
            .buffers
            .iter_mut()
            .position(|b| Arc::get_mut(b).is_some());
        let index = match free {
            Some(index) => index,
            None if self.buffers.len() < BUFFERS => {
                self.buffers.push(Arc::default());
                self.buffers.len() - 1
            }
            None => {
                self.buffers[0] = Arc::default();
                0
            }
        };
        &mut self.buffers[index]
    }
}

/// Runs a callback on the session. Never unwinds into the parser: a panic or
/// an error is kept and stops it.
fn callback<T>(
    data: *mut c_void,
    argument: *mut T,
    run: impl FnOnce(&mut Session, *mut T) -> std::result::Result<c_int, String>,
) -> c_int {
    if data.is_null() {
        return 0;
    }
    // SAFETY: `data` is the session that `NvDecoder::parse` handed to the
    // parser, and nothing else uses it during the call.
    let session = unsafe { &mut *data.cast::<Session>() };
    // After a refusal nothing more of the frame reaches the decoder: after a
    // refused sequence it would still be the one made for the sequence
    // before, of another size.
    if session.failed.is_some() {
        return 0;
    }
    match catch_unwind(AssertUnwindSafe(|| run(session, argument))) {
        Ok(Ok(result)) => result,
        Ok(Err(why)) => {
            session.failed.get_or_insert(why);
            0
        }
        Err(_) => {
            session.failed = Some("a callback panicked".into());
            0
        }
    }
}

unsafe extern "C" fn on_sequence(data: *mut c_void, format: *mut VideoFormat) -> c_int {
    callback(data, format, |session, format| {
        // SAFETY: the parser's format, valid during the call.
        let format = unsafe { format.as_ref() }.ok_or("no format")?;
        let checked = session.sequence(format);
        if checked.is_err() {
            // Made for the sequence before; never used for this one.
            session.destroy_decoder();
        }
        checked
    })
}

unsafe extern "C" fn on_decode(data: *mut c_void, params: *mut c_void) -> c_int {
    callback(data, params, |session, params| match params.is_null() {
        true => Err("no picture parameters".into()),
        false => session.decode(params),
    })
}

unsafe extern "C" fn on_display(data: *mut c_void, info: *mut DisplayInfo) -> c_int {
    callback(data, info, |session, info| {
        // SAFETY: the parser's description, valid during the call. Null
        // marks the end of a stream, which is never asked for.
        match unsafe { info.as_ref() } {
            Some(info) => session.display(info),
            None => Ok(1),
        }
    })
}

pub struct NvDecoder {
    /// Null until the first frame and after an error.
    parser: Handle,
    /// From `Box::into_raw`, freed in `drop`. Only ever used through this
    /// pointer, which the parser keeps too.
    session: *mut Session,
    /// Goes after the parser and the decoder.
    context: Context,
    /// Whether a keyframe gave a picture since the decoder was made or last
    /// failed.
    started: bool,
}

// SAFETY: NVDEC takes calls from any thread, and `&mut self` keeps ours in
// sequence. The context is current on no thread; each call makes it current
// on its own. The pointers are handles of the driver, not of a thread.
unsafe impl Send for NvDecoder {}

impl NvDecoder {
    pub fn new(codec: Codec, chroma: Chroma) -> Result<NvDecoder> {
        let cuvid = Cuvid::get()?;
        let unsupported =
            || Error::Unsupported(format!("decoding {codec:?} {chroma:?} with NVDEC"));
        let id = codec_id(codec).filter(|_| chroma == Chroma::Yuv420);
        let id = id.ok_or_else(unsupported)?;
        let (context, _) = Context::new()?;
        let caps = {
            let _current = context.push()?;
            caps(cuvid, id).ok_or_else(unsupported)?
        };
        let session = Session {
            cuvid,
            codec: id,
            max: (caps.max_width, caps.max_height, caps.max_mb_count),
            decoder: ptr::null_mut(),
            shape: None,
            color: Color {
                matrix: Matrix::Bt709,
                full_range: false,
            },
            buffers: Vec::new(),
            shown: None,
            failed: None,
        };
        Ok(NvDecoder {
            parser: ptr::null_mut(),
            session: Box::into_raw(Box::new(session)),
            context,
            started: false,
        })
    }

    /// Between calls of the parser.
    fn session(&mut self) -> &mut Session {
        // SAFETY: live until `drop`; the parser uses it only during calls of
        // ours, and `&mut self` keeps this borrow apart from them.
        unsafe { &mut *self.session }
    }

    /// Hands one frame to the parser, which must show its picture during
    /// the call.
    fn parse(&mut self, frame: &EncodedFrame) -> Result<Picture> {
        let failed = |why: String| Error::Video(format!("NVDEC: {why}"));
        if frame.data.is_empty() {
            return Err(failed("an empty frame".into()));
        }
        let session = self.session();
        let (cuvid, codec) = (session.cuvid, session.codec);
        (session.shown, session.failed) = (None, None);
        let result = {
            let _current = self.context.push()?;
            if self.parser.is_null() {
                let mut params = ParserParams::blank();
                params.codec = codec;
                // The sequence callback sets the real number.
                params.max_num_decode_surfaces = 1;
                // Each picture is shown as soon as it is decoded.
                params.max_display_delay = 0;
                params.user_data = self.session.cast();
                params.sequence = Some(on_sequence);
                params.decode = Some(on_decode);
                params.display = Some(on_display);
                // SAFETY: the parameters live through the call; the session
                // they point to lives as long as the parser (`drop`).
                let result =
                    unsafe { (cuvid.cuvidCreateVideoParser)(&mut self.parser, &mut params) };
                if result != 0 {
                    self.parser = ptr::null_mut();
                    return Err(failed(format!("no parser ({result})")));
                }
            }
            let mut packet = Packet {
                flags: END_OF_PICTURE | TIMESTAMP,
                payload_size: frame.data.len() as c_ulong,
                payload: frame.data.as_ptr(),
                timestamp: frame.frame.into(),
            };
            // SAFETY: our parser; the packet and its data live through the
            // call. The callbacks get the session, which nothing else touches
            // meanwhile.
            unsafe { (cuvid.cuvidParseVideoData)(self.parser, &mut packet) }
        };
        let session = self.session();
        if let Some(why) = session.failed.take() {
            return Err(failed(why));
        }
        if result != 0 {
            return Err(failed(format!("parsing failed ({result})")));
        }
        match session.shown.take() {
            Some((shown, picture)) if shown == i64::from(frame.frame) => Ok(picture),
            Some((shown, _)) => Err(failed(format!("the picture of frame {shown}"))),
            None => Err(failed("no picture".into())),
        }
    }

    /// Drops the parser and the decoder; the next keyframe starts anew.
    fn reset(&mut self) {
        self.started = false;
        // SAFETY: live until `drop`, and the parser is not running.
        let session = unsafe { &mut *self.session };
        if !self.parser.is_null() {
            // SAFETY: our parser, used for the last time.
            unsafe { (session.cuvid.cuvidDestroyVideoParser)(self.parser) };
            self.parser = ptr::null_mut();
        }
        if let Ok(_current) = self.context.push() {
            session.destroy_decoder();
        }
    }
}

impl Decoder for NvDecoder {
    type Frame = Picture;

    /// The picture of this frame. Frames other than keyframes are refused
    /// until a keyframe gave a picture.
    fn decode(&mut self, frame: &EncodedFrame) -> Result<Option<Picture>> {
        if !self.started && frame.reference.is_some() {
            return Err(Error::Video("no keyframe since the decoder started".into()));
        }
        match self.parse(frame) {
            Ok(picture) => {
                self.started = true;
                Ok(Some(picture))
            }
            Err(e) => {
                self.reset();
                Err(e)
            }
        }
    }
}

impl Drop for NvDecoder {
    fn drop(&mut self) {
        // The context goes after this.
        self.reset();
        // SAFETY: from `Box::into_raw`; the parser that kept it is gone.
        drop(unsafe { Box::from_raw(self.session) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Sizes and offsets that gcc 15 printed on x86_64 for
    /// dynlink_cuviddec.h and dynlink_nvcuvid.h of nv-codec-headers
    /// n12.0.16.1 (commit 451da996), NVDEC API 12.0.
    #[test]
    fn structs_are_laid_out_as_in_c() {
        assert_eq!(size_of::<DecodeCaps>(), 88);
        assert_eq!(offset_of!(DecodeCaps, chroma_format), 4);
        assert_eq!(offset_of!(DecodeCaps, bit_depth_minus8), 8);
        assert_eq!(offset_of!(DecodeCaps, is_supported), 24);
        assert_eq!(offset_of!(DecodeCaps, output_format_mask), 26);
        assert_eq!(offset_of!(DecodeCaps, max_width), 28);
        assert_eq!(offset_of!(DecodeCaps, max_height), 32);
        assert_eq!(offset_of!(DecodeCaps, max_mb_count), 36);
        assert_eq!(offset_of!(DecodeCaps, min_width), 40);
        assert_eq!(offset_of!(DecodeCaps, min_height), 42);

        assert_eq!(size_of::<CreateInfo>(), 176);
        assert_eq!(offset_of!(CreateInfo, height), 8);
        assert_eq!(offset_of!(CreateInfo, num_decode_surfaces), 16);
        assert_eq!(offset_of!(CreateInfo, codec), 24);
        assert_eq!(offset_of!(CreateInfo, chroma_format), 28);
        assert_eq!(offset_of!(CreateInfo, creation_flags), 32);
        assert_eq!(offset_of!(CreateInfo, bit_depth_minus8), 40);
        assert_eq!(offset_of!(CreateInfo, max_width), 56);
        assert_eq!(offset_of!(CreateInfo, max_height), 64);
        assert_eq!(offset_of!(CreateInfo, display_area), 80);
        assert_eq!(offset_of!(CreateInfo, output_format), 88);
        assert_eq!(offset_of!(CreateInfo, deinterlace_mode), 92);
        assert_eq!(offset_of!(CreateInfo, target_width), 96);
        assert_eq!(offset_of!(CreateInfo, target_height), 104);
        assert_eq!(offset_of!(CreateInfo, num_output_surfaces), 112);
        assert_eq!(offset_of!(CreateInfo, vid_lock), 120);
        assert_eq!(offset_of!(CreateInfo, target_rect), 128);
        assert_eq!(offset_of!(CreateInfo, enable_histogram), 136);

        assert_eq!(size_of::<VideoFormat>(), 64);
        assert_eq!(offset_of!(VideoFormat, frame_rate), 4);
        assert_eq!(offset_of!(VideoFormat, progressive_sequence), 12);
        assert_eq!(offset_of!(VideoFormat, bit_depth_luma_minus8), 13);
        assert_eq!(offset_of!(VideoFormat, bit_depth_chroma_minus8), 14);
        assert_eq!(offset_of!(VideoFormat, min_num_decode_surfaces), 15);
        assert_eq!(offset_of!(VideoFormat, coded_width), 16);
        assert_eq!(offset_of!(VideoFormat, coded_height), 20);
        assert_eq!(offset_of!(VideoFormat, display_area), 24);
        assert_eq!(offset_of!(VideoFormat, chroma_format), 40);
        assert_eq!(offset_of!(VideoFormat, bitrate), 44);
        assert_eq!(offset_of!(VideoFormat, display_aspect_ratio), 48);
        assert_eq!(offset_of!(VideoFormat, signal), 56);
        assert_eq!(offset_of!(VideoFormat, seqhdr_data_length), 60);
        // With only `video_full_range_flag` set, the first byte was 8; with
        // `video_format` 5 and `matrix_coefficients` 6 the bytes were 5 0 0 6.
        assert_eq!(FULL_RANGE_BIT, 8);

        assert_eq!(size_of::<ParserParams>(), 136);
        assert_eq!(offset_of!(ParserParams, max_num_decode_surfaces), 4);
        assert_eq!(offset_of!(ParserParams, clock_rate), 8);
        assert_eq!(offset_of!(ParserParams, error_threshold), 12);
        assert_eq!(offset_of!(ParserParams, max_display_delay), 16);
        assert_eq!(offset_of!(ParserParams, reserved1), 24);
        assert_eq!(offset_of!(ParserParams, user_data), 40);
        assert_eq!(offset_of!(ParserParams, sequence), 48);
        assert_eq!(offset_of!(ParserParams, decode), 56);
        assert_eq!(offset_of!(ParserParams, display), 64);
        assert_eq!(offset_of!(ParserParams, get_operating_point), 72);
        assert_eq!(offset_of!(ParserParams, get_sei_msg), 80);
        assert_eq!(offset_of!(ParserParams, reserved2), 88);
        assert_eq!(offset_of!(ParserParams, ext_video_info), 128);

        assert_eq!(size_of::<Packet>(), 32);
        assert_eq!(offset_of!(Packet, payload_size), 8);
        assert_eq!(offset_of!(Packet, payload), 16);
        assert_eq!(offset_of!(Packet, timestamp), 24);

        assert_eq!(size_of::<DisplayInfo>(), 24);
        assert_eq!(offset_of!(DisplayInfo, progressive_frame), 4);
        assert_eq!(offset_of!(DisplayInfo, top_field_first), 8);
        assert_eq!(offset_of!(DisplayInfo, repeat_first_field), 12);
        assert_eq!(offset_of!(DisplayInfo, timestamp), 16);

        assert_eq!(size_of::<ProcParams>(), 264);
        assert_eq!(offset_of!(ProcParams, second_field), 4);
        assert_eq!(offset_of!(ProcParams, top_field_first), 8);
        assert_eq!(offset_of!(ProcParams, unpaired_field), 12);
        assert_eq!(offset_of!(ProcParams, raw), 16);
        assert_eq!(offset_of!(ProcParams, output_stream), 56);
        assert_eq!(offset_of!(ProcParams, reserved), 64);
        assert_eq!(offset_of!(ProcParams, histogram_dptr), 248);
        assert_eq!(offset_of!(ProcParams, reserved2), 256);

        assert_eq!(size_of::<DecodeStatus>(), 192);
        assert_eq!(offset_of!(DecodeStatus, reserved), 4);
        assert_eq!(offset_of!(DecodeStatus, p_reserved), 128);
    }

    /// The enum values as the same C program printed them.
    #[test]
    fn constants_are_those_of_the_headers() {
        assert_eq!((CODEC_H264, CODEC_HEVC), (4, 8));
        assert_eq!((END_OF_PICTURE, TIMESTAMP), (8, 2));
        assert_eq!((STATUS_ERROR, STATUS_CONCEALED), (8, 9));
        assert_eq!(PREFER_CUVID, 4);
    }
}
