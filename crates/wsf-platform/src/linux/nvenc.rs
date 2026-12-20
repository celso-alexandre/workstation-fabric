//! Encodes pictures with NVENC on NVIDIA GPUs: H.264 and HEVC, one frame in
//! and one out, each predicted from the one before it. The pictures are copied
//! into input buffers of the encoder in system memory.

use std::collections::VecDeque;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::sync::{Arc, OnceLock};

use wsf_core::video::{
    Chroma, Codec, CodecCaps, DisplayMode, EncodeRequest, Encoded, Encoder, MAX_FRAME_BYTES,
    Refresh, StreamConfig,
};
use wsf_core::{Error, Result};

use super::cuda::Context;
use super::library::{Blank, library};
use super::pipewire::Picture;
use super::vaapi;
use crate::convert::nv12_len;
use crate::macos_state::bitrate_changed;

// Declarations from nvEncodeAPI.h of nv-codec-headers n12.0.16.1 (NVENC API
// 12.0).

library! {
    NvApi = c"libnvidia-encode.so.1" {
        fn NvEncodeAPIGetMaxSupportedVersion(*mut u32) -> Status;
        fn NvEncodeAPICreateInstance(*mut Functions) -> Status;
    }
}

type Status = c_int;
type Handle = *mut c_void;

const API_MAJOR: u32 = 12;
const API_MINOR: u32 = 0;
/// `NVENCAPI_VERSION`
const API_VERSION: u32 = API_MAJOR | API_MINOR << 24;

/// `NVENCAPI_STRUCT_VERSION`
const fn struct_version(version: u32) -> u32 {
    API_VERSION | version << 16 | 0x7 << 28
}

const FUNCTION_LIST_VER: u32 = struct_version(2);
const OPEN_SESSION_VER: u32 = struct_version(1);
const CAPS_PARAM_VER: u32 = struct_version(1);
const PRESET_CONFIG_VER: u32 = struct_version(4) | 1 << 31;
const CONFIG_VER: u32 = struct_version(8) | 1 << 31;
const INITIALIZE_PARAMS_VER: u32 = struct_version(5) | 1 << 31;
const RECONFIGURE_PARAMS_VER: u32 = struct_version(1) | 1 << 31;
const CREATE_INPUT_BUFFER_VER: u32 = struct_version(1);
const CREATE_BITSTREAM_BUFFER_VER: u32 = struct_version(1);
const LOCK_INPUT_BUFFER_VER: u32 = struct_version(1);
const PIC_PARAMS_VER: u32 = struct_version(6) | 1 << 31;
const LOCK_BITSTREAM_VER: u32 = struct_version(2);

/// `NV_ENC_ERR_NEED_MORE_INPUT`
const NEED_MORE_INPUT: Status = 17;
/// `NV_ENC_DEVICE_TYPE_CUDA`
const DEVICE_CUDA: u32 = 1;
// `NV_ENC_CAPS`
const WIDTH_MAX: u32 = 16;
const HEIGHT_MAX: u32 = 17;
/// `NV_ENC_PARAMS_RC_CBR`
const CONSTANT_BITRATE: u32 = 2;
/// `NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY`
const ULTRA_LOW_LATENCY: u32 = 3;
/// `NV_ENC_BUFFER_FORMAT_NV12`
const NV12: u32 = 1;
// `NV_ENC_PIC_FLAGS`
const FORCE_IDR: u32 = 2;
const OUTPUT_PARAMETER_SETS: u32 = 4;
/// `NV_ENC_PIC_STRUCT_FRAME`
const FRAME: u32 = 1;
/// `NV_ENC_PIC_TYPE_IDR`
const IDR: u32 = 3;
/// `NVENC_INFINITE_GOPLENGTH`: keyframes only when asked for.
const INFINITE: u32 = u32::MAX;
/// `NV_ENC_VUI_VIDEO_FORMAT_UNSPECIFIED`
const FORMAT_UNSPECIFIED: u32 = 5;
/// Primaries, transfer and matrix of BT.709.
const BT709: u32 = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Guid(u32, u16, u16, [u8; 8]);

const H264: Guid = Guid(
    0x6bc8_2762,
    0x4e63,
    0x4ca4,
    [0xaa, 0x85, 0x1e, 0x50, 0xf3, 0x21, 0xf6, 0xbf],
);
const HEVC: Guid = Guid(
    0x790c_dc88,
    0x4522,
    0x4d7b,
    [0x94, 0x25, 0xbd, 0xa9, 0x97, 0x5f, 0x76, 0x03],
);
/// `NV_ENC_PRESET_P1_GUID`, the fastest.
const P1: Guid = Guid(
    0xfc0a_8d3e,
    0x45f8,
    0x4cf8,
    [0x80, 0xc7, 0x29, 0x88, 0x71, 0x59, 0x0e, 0xbf],
);

/// The codecs that NVENC encodes here.
const CODECS: [(Codec, Guid); 2] = [(Codec::H264, H264), (Codec::Hevc, HEVC)];
/// Those offered for streams. HEVC decodes to the right pictures, and since
/// D44 a refresh after a loss is a frame predicted from one the viewer has,
/// good in both codecs. But its keyframes, after a bitrate cut, still run out
/// of bits before their bottom: 24 dB where H.264 has 40, and its P frames
/// were no better than those of H.264. See `docs/DECISIONS.md` D34 and D44.
const STREAMED: [Codec; 1] = [Codec::H264];

/// A slot of the function list that is not used.
type Unused = Option<unsafe extern "C" fn()>;

/// `NV_ENCODE_API_FUNCTION_LIST`, with the functions in use.
#[repr(C)]
#[allow(clippy::type_complexity)]
struct Functions {
    version: u32,
    reserved: u32,
    _open_encode_session_to_get_encode_profile_guids: [Unused; 4],
    get_encode_guids: Option<unsafe extern "C" fn(Handle, *mut Guid, u32, *mut u32) -> Status>,
    _get_input_format_count_and_formats: [Unused; 2],
    get_encode_caps:
        Option<unsafe extern "C" fn(Handle, Guid, *mut CapsParam, *mut c_int) -> Status>,
    _get_encode_preset_count_to_config: [Unused; 3],
    initialize_encoder: Option<unsafe extern "C" fn(Handle, *mut InitializeParams) -> Status>,
    create_input_buffer: Option<unsafe extern "C" fn(Handle, *mut CreateInputBuffer) -> Status>,
    destroy_input_buffer: Option<unsafe extern "C" fn(Handle, Handle) -> Status>,
    create_bitstream_buffer:
        Option<unsafe extern "C" fn(Handle, *mut CreateBitstreamBuffer) -> Status>,
    destroy_bitstream_buffer: Option<unsafe extern "C" fn(Handle, Handle) -> Status>,
    encode_picture: Option<unsafe extern "C" fn(Handle, *mut PicParams) -> Status>,
    lock_bitstream: Option<unsafe extern "C" fn(Handle, *mut LockBitstream) -> Status>,
    unlock_bitstream: Option<unsafe extern "C" fn(Handle, Handle) -> Status>,
    lock_input_buffer: Option<unsafe extern "C" fn(Handle, *mut LockInputBuffer) -> Status>,
    unlock_input_buffer: Option<unsafe extern "C" fn(Handle, Handle) -> Status>,
    _get_encode_stats_to_unmap_input_resource: [Unused; 6],
    destroy_encoder: Option<unsafe extern "C" fn(Handle) -> Status>,
    invalidate_ref_frames: Option<unsafe extern "C" fn(Handle, u64) -> Status>,
    open_encode_session_ex:
        Option<unsafe extern "C" fn(*mut OpenSessionParams, *mut Handle) -> Status>,
    _register_and_unregister_resource: [Unused; 2],
    reconfigure_encoder: Option<unsafe extern "C" fn(Handle, *mut ReconfigureParams) -> Status>,
    _reserved1_to_run_motion_estimation_only: [Unused; 4],
    get_last_error_string: Option<unsafe extern "C" fn(Handle) -> *const c_char>,
    _set_io_cuda_streams: Unused,
    get_encode_preset_config_ex:
        Option<unsafe extern "C" fn(Handle, Guid, Guid, u32, *mut PresetConfig) -> Status>,
    /// `nvEncGetSequenceParamEx` and `reserved2`.
    _rest: [Unused; 278],
}

/// `NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS`
#[repr(C)]
struct OpenSessionParams {
    version: u32,
    device_type: u32,
    device: *mut c_void,
    reserved: *mut c_void,
    api_version: u32,
    reserved1: [u32; 253],
    reserved2: [*mut c_void; 64],
}

/// `NV_ENC_CAPS_PARAM`
#[repr(C)]
struct CapsParam {
    version: u32,
    caps_to_query: u32,
    reserved: [u32; 62],
}

/// `NV_ENC_RC_PARAMS`
#[repr(C)]
#[derive(Clone, Copy)]
struct RcParams {
    version: u32,
    rate_control_mode: u32,
    const_qp: [u32; 3],
    average_bit_rate: u32,
    max_bit_rate: u32,
    vbv_buffer_size: u32,
    vbv_initial_delay: u32,
    rest: [u32; 23],
}

/// `NV_ENC_CONFIG_H264_VUI_PARAMETERS`, also that of HEVC.
#[repr(C)]
#[derive(Clone, Copy)]
struct Vui {
    overscan_info_present_flag: u32,
    overscan_info: u32,
    video_signal_type_present_flag: u32,
    video_format: u32,
    video_full_range_flag: u32,
    colour_description_present_flag: u32,
    colour_primaries: u32,
    transfer_characteristics: u32,
    colour_matrix: u32,
    rest: [u32; 19],
}

/// `NV_ENC_CONFIG_H264`
#[repr(C)]
#[derive(Clone, Copy)]
struct H264Config {
    flags: u32,
    level: u32,
    idr_period: u32,
    /// From `separateColourPlaneFlag` to `intraRefreshCnt`.
    before_references: [u32; 12],
    max_num_ref_frames: u32,
    slice_mode_and_data: [u32; 2],
    vui: Vui,
    rest: [u32; 274],
    reserved2: [*mut c_void; 64],
}

/// `NV_ENC_CONFIG_HEVC`
#[repr(C)]
#[derive(Clone, Copy)]
struct HevcConfig {
    /// Level, tier, the sizes of coding units and the flags.
    head: [u32; 5],
    idr_period: u32,
    intra_refresh: [u32; 2],
    max_num_ref_frames_in_dpb: u32,
    /// From `ltrNumFrames` to `maxTemporalLayersMinus1`.
    before_vui: [u32; 7],
    vui: Vui,
    rest: [u32; 218],
    reserved2: [*mut c_void; 64],
}

/// `NV_ENC_CODEC_CONFIG`, with the members in use; H.264 is the largest.
#[repr(C)]
#[derive(Clone, Copy)]
union CodecConfig {
    h264: H264Config,
    hevc: HevcConfig,
}

/// `NV_ENC_CONFIG`
#[repr(C)]
#[derive(Clone, Copy)]
struct Config {
    version: u32,
    profile: Guid,
    gop_length: u32,
    frame_interval_p: i32,
    mono_chrome_encoding: u32,
    frame_field_mode: u32,
    mv_precision: u32,
    rc: RcParams,
    codec: CodecConfig,
    reserved: [u32; 278],
    reserved2: [*mut c_void; 64],
}

/// `NV_ENC_PRESET_CONFIG`
#[repr(C)]
struct PresetConfig {
    version: u32,
    config: Config,
    reserved1: [u32; 255],
    reserved2: [*mut c_void; 64],
}

/// `NV_ENC_INITIALIZE_PARAMS`
#[repr(C)]
struct InitializeParams {
    version: u32,
    encode_guid: Guid,
    preset_guid: Guid,
    encode_width: u32,
    encode_height: u32,
    dar_width: u32,
    dar_height: u32,
    frame_rate_num: u32,
    frame_rate_den: u32,
    enable_encode_async: u32,
    enable_ptd: u32,
    flags: u32,
    priv_data_size: u32,
    priv_data: *mut c_void,
    encode_config: *mut Config,
    max_encode_width: u32,
    max_encode_height: u32,
    max_me_hint_counts_per_block: [u32; 8],
    tuning_info: u32,
    buffer_format: u32,
    reserved: [u32; 287],
    reserved2: [*mut c_void; 64],
}

/// `NV_ENC_RECONFIGURE_PARAMS`
#[repr(C)]
struct ReconfigureParams {
    version: u32,
    init: InitializeParams,
    /// `resetEncoder` and `forceIDR`.
    flags: u32,
}

/// `NV_ENC_CREATE_INPUT_BUFFER`
#[repr(C)]
struct CreateInputBuffer {
    version: u32,
    width: u32,
    height: u32,
    memory_heap: u32,
    buffer_fmt: u32,
    reserved: u32,
    input_buffer: Handle,
    sys_mem_buffer: *mut c_void,
    reserved1: [u32; 57],
    reserved2: [*mut c_void; 63],
}

/// `NV_ENC_CREATE_BITSTREAM_BUFFER`
#[repr(C)]
struct CreateBitstreamBuffer {
    version: u32,
    size: u32,
    memory_heap: u32,
    reserved: u32,
    bitstream_buffer: Handle,
    bitstream_buffer_ptr: *mut c_void,
    reserved1: [u32; 58],
    reserved2: [*mut c_void; 64],
}

/// `NV_ENC_LOCK_INPUT_BUFFER`
#[repr(C)]
struct LockInputBuffer {
    version: u32,
    flags: u32,
    input_buffer: Handle,
    buffer_data_ptr: *mut c_void,
    pitch: u32,
    reserved1: [u32; 251],
    reserved2: [*mut c_void; 64],
}

/// `NV_ENC_PIC_PARAMS`
#[repr(C)]
struct PicParams {
    version: u32,
    input_width: u32,
    input_height: u32,
    input_pitch: u32,
    encode_pic_flags: u32,
    frame_idx: u32,
    input_time_stamp: u64,
    input_duration: u64,
    input_buffer: Handle,
    output_bitstream: Handle,
    completion_event: *mut c_void,
    buffer_fmt: u32,
    picture_struct: u32,
    picture_type: u32,
    /// From the parameters of the codec on, all zero.
    rest: [u64; 410],
}

/// `NV_ENC_LOCK_BITSTREAM`
#[repr(C)]
struct LockBitstream {
    version: u32,
    flags: u32,
    output_bitstream: Handle,
    slice_offsets: *mut u32,
    frame_idx: u32,
    hw_encode_status: u32,
    num_slices: u32,
    bitstream_size_in_bytes: u32,
    output_time_stamp: u64,
    output_duration: u64,
    bitstream_buffer_ptr: *mut c_void,
    picture_type: u32,
    rest: [u32; 241],
    reserved2: [*mut c_void; 64],
}

// SAFETY: each is made of integers, nullable pointers, `Option`s of function
// pointers and arrays and unions of these.
unsafe impl Blank for Functions {}
// SAFETY: as above.
unsafe impl Blank for OpenSessionParams {}
// SAFETY: as above.
unsafe impl Blank for CapsParam {}
// SAFETY: as above.
unsafe impl Blank for Config {}
// SAFETY: as above.
unsafe impl Blank for PresetConfig {}
// SAFETY: as above.
unsafe impl Blank for InitializeParams {}
// SAFETY: as above.
unsafe impl Blank for ReconfigureParams {}
// SAFETY: as above.
unsafe impl Blank for CreateInputBuffer {}
// SAFETY: as above.
unsafe impl Blank for CreateBitstreamBuffer {}
// SAFETY: as above.
unsafe impl Blank for LockInputBuffer {}
// SAFETY: as above.
unsafe impl Blank for PicParams {}
// SAFETY: as above.
unsafe impl Blank for LockBitstream {}

/// A function of the list, or an error from the calling function.
macro_rules! call {
    ($api:expr, $function:ident) => {
        $api.$function.ok_or_else(|| {
            Error::Unsupported(format!(
                "an NVIDIA driver without {}",
                stringify!($function)
            ))
        })?
    };
}

/// The message of an error, without the words that its kind adds.
fn reason(e: Error) -> String {
    match e {
        Error::Unsupported(why) | Error::Video(why) => why,
        e => e.to_string(),
    }
}

/// The functions of NVENC, looked for once.
fn functions() -> Result<&'static Functions> {
    static FUNCTIONS: OnceLock<std::result::Result<Functions, String>> = OnceLock::new();
    let load = || {
        let api = NvApi::get().map_err(reason)?;
        let mut version = 0;
        // SAFETY: writes the version to a local.
        let status = unsafe { (api.NvEncodeAPIGetMaxSupportedVersion)(&mut version) };
        if status != 0 || version < (API_MAJOR << 4 | API_MINOR) {
            return Err(format!(
                "the NVIDIA driver offers NVENC {}.{}; {API_MAJOR}.{API_MINOR} or later is needed",
                version >> 4,
                version & 15
            ));
        }
        let mut list = Functions::blank();
        list.version = FUNCTION_LIST_VER;
        // SAFETY: a list of the version that the driver fills in.
        let status = unsafe { (api.NvEncodeAPICreateInstance)(&mut list) };
        match status {
            0 => Ok(list),
            _ => Err(format!("NVENC: no function list ({status})")),
        }
    };
    let functions = FUNCTIONS.get_or_init(load).as_ref();
    functions.map_err(|why| Error::Unsupported(why.clone()))
}

/// An encode session.
struct Session {
    api: &'static Functions,
    handle: Handle,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(destroy) = self.api.destroy_encoder
            && !self.handle.is_null()
        {
            // SAFETY: our session, used for the last time. Its buffers are
            // gone.
            unsafe { destroy(self.handle) };
        }
    }
}

impl Session {
    fn open(context: &Context) -> Result<Session> {
        let api = functions()?;
        let mut params = OpenSessionParams::blank();
        params.version = OPEN_SESSION_VER;
        params.device_type = DEVICE_CUDA;
        params.device = context.handle;
        params.api_version = API_VERSION;
        let mut session = Session {
            api,
            handle: ptr::null_mut(),
        };
        // SAFETY: the parameters live through the call, the session is written
        // to the field. A session that failed to open is destroyed too.
        let status =
            unsafe { call!(api, open_encode_session_ex)(&mut params, &mut session.handle) };
        let opened = session.check("opening a session", status);
        opened.map_err(|e| Error::Unsupported(reason(e)))?;
        Ok(session)
    }

    fn check(&self, what: &str, status: Status) -> Result<()> {
        if status == 0 {
            return Ok(());
        }
        let why = match self.api.get_last_error_string {
            // SAFETY: a string of the session, or null; copied at once.
            Some(last) if !self.handle.is_null() => unsafe {
                let why = last(self.handle);
                match why.is_null() {
                    true => String::new(),
                    false => CStr::from_ptr(why).to_string_lossy().into_owned(),
                }
            },
            _ => String::new(),
        };
        let why = format!("NVENC: {what} failed ({status}) {why}");
        Err(Error::Video(why.trim_end().to_owned()))
    }

    /// The codecs of the encoder.
    fn codecs(&self) -> Result<Vec<Guid>> {
        let mut guids = [Guid(0, 0, 0, [0; 8]); 16];
        let mut count = 0;
        // SAFETY: room for 16, the count is written to a local.
        let status = unsafe {
            let list = guids.as_mut_ptr();
            call!(self.api, get_encode_guids)(self.handle, list, 16, &mut count)
        };
        self.check("asking for codecs", status)?;
        Ok(guids[..(count as usize).min(16)].to_vec())
    }

    fn caps(&self, codec: Guid, query: u32) -> Result<u32> {
        let mut params = CapsParam::blank();
        params.version = CAPS_PARAM_VER;
        params.caps_to_query = query;
        let mut value = 0;
        // SAFETY: the parameters and the value are locals.
        let status = unsafe {
            call!(self.api, get_encode_caps)(self.handle, codec, &mut params, &mut value)
        };
        self.check("asking for limits", status)?;
        Ok(value.max(0) as u32)
    }
}

/// What the NVIDIA GPU encodes, looked for once.
fn found() -> &'static [CodecCaps] {
    static FOUND: OnceLock<Vec<CodecCaps>> = OnceLock::new();
    FOUND.get_or_init(|| {
        probe().unwrap_or_else(|why| {
            tracing::debug!("no NVENC: {why}");
            Vec::new()
        })
    })
}

fn probe() -> Result<Vec<CodecCaps>> {
    let (context, name) = Context::new()?;
    let session = Session::open(&context)?;
    let offered = session.codecs()?;
    let mut caps = Vec::new();
    let streamed =
        |(codec, guid): &(Codec, Guid)| STREAMED.contains(codec) && offered.contains(guid);
    for (codec, guid) in CODECS.into_iter().filter(streamed) {
        caps.push(CodecCaps {
            codec,
            chroma: Chroma::Yuv420,
            max_width: session.caps(guid, WIDTH_MAX)?,
            max_height: session.caps(guid, HEIGHT_MAX)?,
            hardware: true,
        });
    }
    tracing::info!("encoding with NVENC on {name}: {caps:?}");
    Ok(caps)
}

/// What the NVIDIA GPU encodes. Starts CUDA the first time.
pub fn encoders() -> Vec<CodecCaps> {
    found().to_vec()
}

fn set_rate(rc: &mut RcParams, mode: &DisplayMode, kbps: u32) {
    // The same as VA-API: with one frame, a large keyframe runs out of bits
    // before its bottom.
    let (bits, buffered, _) = vaapi::rate(mode, kbps);
    rc.rate_control_mode = CONSTANT_BITRATE;
    rc.average_bit_rate = bits;
    rc.max_bit_rate = bits;
    rc.vbv_buffer_size = buffered;
    rc.vbv_initial_delay = buffered;
}

/// How many earlier frames the encoder keeps, so that a refresh can predict
/// from one the viewer has (D44): as many as level 5.1 allows at this size,
/// at most 16 for H.264 and 15 for HEVC, whose count includes the picture
/// being decoded.
fn references(codec: Codec, mode: &DisplayMode) -> u32 {
    let (width, height) = (u64::from(mode.width), u64::from(mode.height));
    let frames = match codec {
        Codec::Hevc => {
            // MaxLumaPs of level 5.1; maxDpbPicBuf is 6.
            const LUMA: u64 = 8_912_896;
            let size = width * height;
            let dpb = match size {
                s if s <= LUMA / 4 => 16,
                s if s <= LUMA / 2 => 12,
                s if s <= LUMA * 3 / 4 => 8,
                _ => 6,
            };
            dpb - 1
        }
        // MaxDpbMbs of level 5.1, in macroblocks of 16x16.
        _ => (184_320 / (width.div_ceil(16) * height.div_ceil(16)).max(1)).min(16),
    };
    frames.max(1) as u32
}

/// Changes the preset into what a stream needs: no keyframe unless asked for,
/// no B frames, earlier frames kept for refreshes, constant bitrate, full
/// range BT.709.
fn configure(config: &mut Config, codec: Codec, mode: &DisplayMode, kbps: u32) {
    config.gop_length = INFINITE;
    config.frame_interval_p = 1;
    set_rate(&mut config.rc, mode, kbps);
    // SAFETY: the member of the codec; the preset filled it in.
    let (idr_period, kept, vui) = unsafe {
        match codec {
            Codec::Hevc => {
                let hevc = &mut config.codec.hevc;
                (
                    &mut hevc.idr_period,
                    &mut hevc.max_num_ref_frames_in_dpb,
                    &mut hevc.vui,
                )
            }
            _ => {
                let h264 = &mut config.codec.h264;
                (
                    &mut h264.idr_period,
                    &mut h264.max_num_ref_frames,
                    &mut h264.vui,
                )
            }
        }
    };
    *idr_period = INFINITE;
    *kept = references(codec, mode);
    vui.video_signal_type_present_flag = 1;
    vui.video_format = FORMAT_UNSPECIFIED;
    vui.video_full_range_flag = 1;
    vui.colour_description_present_flag = 1;
    vui.colour_primaries = BT709;
    vui.transfer_characteristics = BT709;
    vui.colour_matrix = BT709;
}

fn initialize(codec: Guid, mode: &DisplayMode, config: &mut Config) -> InitializeParams {
    let mut params = InitializeParams::blank();
    params.version = INITIALIZE_PARAMS_VER;
    params.encode_guid = codec;
    params.preset_guid = P1;
    params.tuning_info = ULTRA_LOW_LATENCY;
    (params.encode_width, params.encode_height) = (mode.width, mode.height);
    (params.dar_width, params.dar_height) = (mode.width, mode.height);
    (params.frame_rate_num, params.frame_rate_den) = (mode.refresh_mhz, 1000);
    params.enable_ptd = 1;
    params.encode_config = config;
    params
}

pub struct NvEncoder {
    // The session goes before its context.
    session: Session,
    _context: Context,
    codec: Guid,
    mode: DisplayMode,
    /// Boxed: the encoder may keep its address.
    config: Box<Config>,
    // Null until they exist.
    input: Handle,
    output: Handle,
    /// Set last, in kbit/s.
    bitrate: u32,
    /// The number of the frame before.
    last: Option<u32>,
    /// Frames since the last keyframe that the encoder may still predict
    /// from, oldest first, at most `references` of them.
    kept: VecDeque<u32>,
    references: usize,
}

// SAFETY: NVENC takes calls from any thread, and `&mut self` keeps ours in
// sequence. The context is current on no thread; NVENC makes it current for
// each call. The pointers are handles of the driver, not of a thread.
unsafe impl Send for NvEncoder {}

impl NvEncoder {
    pub fn new(config: &StreamConfig) -> Result<NvEncoder> {
        let codec = CODECS.into_iter().find(|(codec, _)| *codec == config.codec);
        let (Some((_, codec)), Chroma::Yuv420) = (codec, config.chroma) else {
            return Err(Error::Unsupported(format!(
                "encoding {:?} {:?} with NVENC",
                config.codec, config.chroma
            )));
        };
        let (mode, kbps) = (config.mode, config.max_bitrate_kbps);
        let (context, _) = Context::new()?;
        let session = Session::open(&context)?;
        let api = session.api;
        let mut preset = PresetConfig::blank();
        preset.version = PRESET_CONFIG_VER;
        preset.config.version = CONFIG_VER;
        // SAFETY: the preset is a local that the driver fills in.
        let status = unsafe {
            call!(api, get_encode_preset_config_ex)(
                session.handle,
                codec,
                P1,
                ULTRA_LOW_LATENCY,
                &mut preset,
            )
        };
        session.check("asking for a preset", status)?;
        let mut encoder = NvEncoder {
            session,
            _context: context,
            codec,
            mode,
            config: Box::new(preset.config),
            input: ptr::null_mut(),
            output: ptr::null_mut(),
            bitrate: kbps,
            last: None,
            kept: VecDeque::new(),
            references: references(config.codec, &mode) as usize,
        };
        configure(&mut encoder.config, config.codec, &mode, kbps);
        encoder.create()?;
        Ok(encoder)
    }

    fn create(&mut self) -> Result<()> {
        let (api, session) = (self.session.api, &self.session);
        let mut init = initialize(self.codec, &self.mode, &mut self.config);
        let mut input = CreateInputBuffer::blank();
        input.version = CREATE_INPUT_BUFFER_VER;
        (input.width, input.height) = (self.mode.width, self.mode.height);
        input.buffer_fmt = NV12;
        let mut output = CreateBitstreamBuffer::blank();
        output.version = CREATE_BITSTREAM_BUFFER_VER;
        // SAFETY: the parameters live through each call, and the
        // configuration as long as the encoder. The buffers are written to
        // locals and destroyed in `drop`.
        unsafe {
            let status = call!(api, initialize_encoder)(session.handle, &mut init);
            session.check("starting the encoder", status)?;
            let status = call!(api, create_input_buffer)(session.handle, &mut input);
            session.check("creating an input buffer", status)?;
            self.input = input.input_buffer;
            let status = call!(api, create_bitstream_buffer)(session.handle, &mut output);
            session.check("creating an output buffer", status)?;
            self.output = output.bitstream_buffer;
        }
        Ok(())
    }

    /// A new bitrate, without a keyframe.
    fn reconfigure(&mut self, kbps: u32) -> Result<()> {
        let mut config = *self.config;
        set_rate(&mut config.rc, &self.mode, kbps);
        let mut params = ReconfigureParams::blank();
        params.version = RECONFIGURE_PARAMS_VER;
        params.init = initialize(self.codec, &self.mode, &mut config);
        let session = &self.session;
        // SAFETY: the parameters and the configuration live through the call.
        let status =
            unsafe { call!(session.api, reconfigure_encoder)(session.handle, &mut params) };
        session.check("changing the bitrate", status)?;
        *self.config = config;
        self.bitrate = kbps;
        Ok(())
    }

    /// Copies the picture into the input buffer. Returns the pitch.
    fn upload(&self, nv12: &[u8]) -> Result<u32> {
        let session = &self.session;
        let mut lock = LockInputBuffer::blank();
        lock.version = LOCK_INPUT_BUFFER_VER;
        lock.input_buffer = self.input;
        // SAFETY: our buffer; the address and pitch are written to the local.
        let status = unsafe { call!(session.api, lock_input_buffer)(session.handle, &mut lock) };
        session.check("locking the input buffer", status)?;
        let width = self.mode.width as usize;
        let (pitch, rows) = (lock.pitch as usize, self.mode.height as usize * 3 / 2);
        if pitch >= width && !lock.buffer_data_ptr.is_null() {
            // SAFETY: locked, an NV12 picture of our size whose rows, chroma
            // included, start `pitch` bytes apart. Not used after the unlock.
            let target = unsafe {
                std::slice::from_raw_parts_mut(lock.buffer_data_ptr.cast(), pitch * rows)
            };
            for (row, to) in nv12.chunks_exact(width).zip(target.chunks_mut(pitch)) {
                to[..width].copy_from_slice(row);
            }
        }
        // SAFETY: our locked buffer.
        let status = unsafe { call!(session.api, unlock_input_buffer)(session.handle, self.input) };
        session.check("unlocking the input buffer", status)?;
        match pitch >= width {
            true => Ok(lock.pitch),
            false => Err(Error::Video(format!("NVENC: a pitch of {pitch}"))),
        }
    }

    /// The encoded frame and its picture type.
    fn download(&self) -> Result<(Vec<u8>, u32)> {
        let session = &self.session;
        let mut lock = LockBitstream::blank();
        lock.version = LOCK_BITSTREAM_VER;
        lock.output_bitstream = self.output;
        // SAFETY: our buffer; waits for the frame, then writes where it is to
        // the local.
        let status = unsafe { call!(session.api, lock_bitstream)(session.handle, &mut lock) };
        session.check("waiting for a frame", status)?;
        let size = lock.bitstream_size_in_bytes as usize;
        let data = match size <= MAX_FRAME_BYTES && !lock.bitstream_buffer_ptr.is_null() {
            // SAFETY: locked, so this many bytes are there until the unlock.
            true => Ok(unsafe {
                std::slice::from_raw_parts(lock.bitstream_buffer_ptr.cast(), size).to_vec()
            }),
            false => Err(Error::Video(format!("NVENC: a frame of {size} bytes"))),
        };
        // SAFETY: our locked buffer, not used any more.
        let status = unsafe { call!(session.api, unlock_bitstream)(session.handle, self.output) };
        session.check("unlocking a frame", status)?;
        Ok((data?, lock.picture_type))
    }
}

impl Encoder for NvEncoder {
    type Frame = Arc<Picture>;

    fn encode(
        &mut self,
        picture: &Arc<Picture>,
        request: &EncodeRequest,
    ) -> Result<Option<Encoded>> {
        let (width, height) = (self.mode.width, self.mode.height);
        if picture.0.len() != nv12_len(width, height) {
            return Err(Error::Video("a picture of another size".into()));
        }
        if bitrate_changed(self.bitrate, request.bitrate_kbps) {
            self.reconfigure(request.bitrate_kbps)?;
        }
        let pitch = self.upload(&picture.0)?;
        let mut params = PicParams::blank();
        params.version = PIC_PARAMS_VER;
        (params.input_width, params.input_height) = (width, height);
        params.input_pitch = pitch;
        // A refresh from a frame that the encoder still keeps predicts from
        // it, once the frames after it are taken out of use. Any other refresh
        // is a keyframe.
        let mut from = match request.refresh {
            Refresh::From(frame) if self.kept.contains(&frame) => Some(frame),
            _ => None,
        };
        if let Some(kept) = from {
            // A driver that cannot drop a reference gets a keyframe instead.
            let session = &self.session;
            let dropped = self
                .kept
                .iter()
                .filter(|&&frame| frame > kept)
                .all(|&gone| {
                    let invalidate = session.api.invalidate_ref_frames;
                    // SAFETY: plain call; the frame is named by its time stamp.
                    let status = invalidate.map(|f| unsafe { f(session.handle, gone.into()) });
                    if status != Some(0) {
                        tracing::debug!("NVENC could not drop frame {gone} ({status:?})");
                    }
                    status == Some(0)
                });
            match dropped {
                true => self.kept.retain(|&frame| frame <= kept),
                false => from = None,
            }
        }
        if from.is_none() && request.refresh != Refresh::None {
            params.encode_pic_flags = FORCE_IDR | OUTPUT_PARAMETER_SETS;
        }
        params.input_time_stamp = request.frame.into();
        params.input_buffer = self.input;
        params.output_bitstream = self.output;
        params.buffer_fmt = NV12;
        params.picture_struct = FRAME;
        let session = &self.session;
        // SAFETY: the parameters live through the call, the buffers are ours.
        let status = unsafe { call!(session.api, encode_picture)(session.handle, &mut params) };
        if status == NEED_MORE_INPUT {
            return Ok(None);
        }
        session.check("encoding a picture", status)?;
        let (data, picture_type) = self.download()?;
        let keyframe = picture_type == IDR;
        let reference = (!keyframe).then(|| from.or(self.last)).flatten();
        if keyframe {
            self.kept.clear();
        }
        self.kept.push_back(request.frame);
        if self.kept.len() > self.references {
            self.kept.pop_front();
        }
        self.last = Some(request.frame);
        Ok(Some(Encoded { data, reference }))
    }
}

impl Drop for NvEncoder {
    fn drop(&mut self) {
        let (api, handle) = (self.session.api, self.session.handle);
        // SAFETY: each is ours or null, and is used for the last time. The
        // session and then the context go after this.
        unsafe {
            if let Some(destroy) = api.destroy_input_buffer
                && !self.input.is_null()
            {
                destroy(handle, self.input);
            }
            if let Some(destroy) = api.destroy_bitstream_buffer
                && !self.output.is_null()
            {
                destroy(handle, self.output);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitstream::has_parameter_sets;
    use crate::convert::test_picture;
    use crate::linux::nvdec::NvDecoder;
    use std::mem::{offset_of, size_of};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use wsf_core::video::{Decoder, EncodedFrame};

    /// Sizes and offsets that gcc 15 printed on x86_64 for nvEncodeAPI.h of
    /// nv-codec-headers n12.0.16.1 (commit 451da996), NVENC API 12.0.
    #[test]
    fn structs_are_laid_out_as_in_c() {
        assert_eq!(size_of::<Guid>(), 16);
        assert_eq!(size_of::<Functions>(), 2552);
        assert_eq!(offset_of!(Functions, get_encode_guids), 40);
        assert_eq!(offset_of!(Functions, get_encode_caps), 64);
        assert_eq!(offset_of!(Functions, initialize_encoder), 96);
        assert_eq!(offset_of!(Functions, create_input_buffer), 104);
        assert_eq!(offset_of!(Functions, destroy_input_buffer), 112);
        assert_eq!(offset_of!(Functions, create_bitstream_buffer), 120);
        assert_eq!(offset_of!(Functions, destroy_bitstream_buffer), 128);
        assert_eq!(offset_of!(Functions, encode_picture), 136);
        assert_eq!(offset_of!(Functions, lock_bitstream), 144);
        assert_eq!(offset_of!(Functions, unlock_bitstream), 152);
        assert_eq!(offset_of!(Functions, lock_input_buffer), 160);
        assert_eq!(offset_of!(Functions, unlock_input_buffer), 168);
        assert_eq!(offset_of!(Functions, destroy_encoder), 224);
        assert_eq!(offset_of!(Functions, open_encode_session_ex), 240);
        assert_eq!(offset_of!(Functions, reconfigure_encoder), 264);
        assert_eq!(offset_of!(Functions, get_last_error_string), 304);
        assert_eq!(offset_of!(Functions, get_encode_preset_config_ex), 320);
        // `nvEncGetSequenceParamEx`, then `reserved2` at 336.
        assert_eq!(offset_of!(Functions, _rest), 328);

        assert_eq!(size_of::<OpenSessionParams>(), 1552);
        assert_eq!(offset_of!(OpenSessionParams, device_type), 4);
        assert_eq!(offset_of!(OpenSessionParams, device), 8);
        assert_eq!(offset_of!(OpenSessionParams, api_version), 24);
        assert_eq!(size_of::<CapsParam>(), 256);
        assert_eq!(offset_of!(CapsParam, caps_to_query), 4);

        assert_eq!(size_of::<RcParams>(), 128);
        assert_eq!(offset_of!(RcParams, rate_control_mode), 4);
        assert_eq!(offset_of!(RcParams, average_bit_rate), 20);
        assert_eq!(offset_of!(RcParams, max_bit_rate), 24);
        assert_eq!(offset_of!(RcParams, vbv_buffer_size), 28);
        assert_eq!(offset_of!(RcParams, vbv_initial_delay), 32);
        assert_eq!(size_of::<Vui>(), 112);
        assert_eq!(offset_of!(Vui, video_signal_type_present_flag), 8);
        assert_eq!(offset_of!(Vui, video_format), 12);
        assert_eq!(offset_of!(Vui, video_full_range_flag), 16);
        assert_eq!(offset_of!(Vui, colour_description_present_flag), 20);
        assert_eq!(offset_of!(Vui, colour_primaries), 24);
        assert_eq!(offset_of!(Vui, transfer_characteristics), 28);
        assert_eq!(offset_of!(Vui, colour_matrix), 32);
        assert_eq!(size_of::<H264Config>(), 1792);
        assert_eq!(offset_of!(H264Config, idr_period), 8);
        assert_eq!(offset_of!(H264Config, max_num_ref_frames), 60);
        assert_eq!(offset_of!(H264Config, vui), 72);
        assert_eq!(offset_of!(H264Config, rest), 184);
        assert_eq!(offset_of!(H264Config, reserved2), 1280);
        assert_eq!(size_of::<HevcConfig>(), 1560);
        assert_eq!(offset_of!(HevcConfig, idr_period), 20);
        assert_eq!(offset_of!(HevcConfig, max_num_ref_frames_in_dpb), 32);
        assert_eq!(offset_of!(HevcConfig, vui), 64);
        assert_eq!(offset_of!(HevcConfig, rest), 176);
        assert_eq!(offset_of!(HevcConfig, reserved2), 1048);
        assert_eq!(size_of::<CodecConfig>(), 1792);
        assert_eq!(size_of::<Config>(), 3584);
        assert_eq!(offset_of!(Config, profile), 4);
        assert_eq!(offset_of!(Config, gop_length), 20);
        assert_eq!(offset_of!(Config, frame_interval_p), 24);
        assert_eq!(offset_of!(Config, rc), 40);
        assert_eq!(offset_of!(Config, codec), 168);
        assert_eq!(offset_of!(Config, reserved), 1960);
        assert_eq!(offset_of!(Config, reserved2), 3072);
        assert_eq!(size_of::<PresetConfig>(), 5128);
        assert_eq!(offset_of!(PresetConfig, config), 8);
        assert_eq!(offset_of!(PresetConfig, reserved1), 3592);

        assert_eq!(size_of::<InitializeParams>(), 1808);
        assert_eq!(offset_of!(InitializeParams, encode_guid), 4);
        assert_eq!(offset_of!(InitializeParams, preset_guid), 20);
        assert_eq!(offset_of!(InitializeParams, encode_width), 36);
        assert_eq!(offset_of!(InitializeParams, encode_height), 40);
        assert_eq!(offset_of!(InitializeParams, dar_width), 44);
        assert_eq!(offset_of!(InitializeParams, dar_height), 48);
        assert_eq!(offset_of!(InitializeParams, frame_rate_num), 52);
        assert_eq!(offset_of!(InitializeParams, frame_rate_den), 56);
        assert_eq!(offset_of!(InitializeParams, enable_ptd), 64);
        assert_eq!(offset_of!(InitializeParams, priv_data), 80);
        assert_eq!(offset_of!(InitializeParams, encode_config), 88);
        assert_eq!(offset_of!(InitializeParams, max_encode_width), 96);
        assert_eq!(
            offset_of!(InitializeParams, max_me_hint_counts_per_block),
            104
        );
        assert_eq!(offset_of!(InitializeParams, tuning_info), 136);
        assert_eq!(offset_of!(InitializeParams, buffer_format), 140);
        assert_eq!(offset_of!(InitializeParams, reserved), 144);
        assert_eq!(offset_of!(InitializeParams, reserved2), 1296);
        assert_eq!(size_of::<ReconfigureParams>(), 1824);
        assert_eq!(offset_of!(ReconfigureParams, init), 8);
        assert_eq!(offset_of!(ReconfigureParams, flags), 1816);

        assert_eq!(size_of::<CreateInputBuffer>(), 776);
        assert_eq!(offset_of!(CreateInputBuffer, width), 4);
        assert_eq!(offset_of!(CreateInputBuffer, height), 8);
        assert_eq!(offset_of!(CreateInputBuffer, buffer_fmt), 16);
        assert_eq!(offset_of!(CreateInputBuffer, input_buffer), 24);
        assert_eq!(size_of::<CreateBitstreamBuffer>(), 776);
        assert_eq!(offset_of!(CreateBitstreamBuffer, bitstream_buffer), 16);
        assert_eq!(size_of::<LockInputBuffer>(), 1544);
        assert_eq!(offset_of!(LockInputBuffer, input_buffer), 8);
        assert_eq!(offset_of!(LockInputBuffer, buffer_data_ptr), 16);
        assert_eq!(offset_of!(LockInputBuffer, pitch), 24);
        assert_eq!(size_of::<PicParams>(), 3360);
        assert_eq!(offset_of!(PicParams, input_width), 4);
        assert_eq!(offset_of!(PicParams, input_height), 8);
        assert_eq!(offset_of!(PicParams, input_pitch), 12);
        assert_eq!(offset_of!(PicParams, encode_pic_flags), 16);
        assert_eq!(offset_of!(PicParams, input_time_stamp), 24);
        assert_eq!(offset_of!(PicParams, input_buffer), 40);
        assert_eq!(offset_of!(PicParams, output_bitstream), 48);
        assert_eq!(offset_of!(PicParams, buffer_fmt), 64);
        assert_eq!(offset_of!(PicParams, picture_struct), 68);
        assert_eq!(offset_of!(PicParams, picture_type), 72);
        assert_eq!(offset_of!(PicParams, rest), 80);
        assert_eq!(size_of::<LockBitstream>(), 1544);
        assert_eq!(offset_of!(LockBitstream, output_bitstream), 8);
        assert_eq!(offset_of!(LockBitstream, bitstream_size_in_bytes), 36);
        assert_eq!(offset_of!(LockBitstream, bitstream_buffer_ptr), 56);
        assert_eq!(offset_of!(LockBitstream, picture_type), 64);
    }

    /// The version macros as the same C program printed them.
    #[test]
    fn versions_are_those_of_the_header() {
        assert_eq!(API_VERSION, 0xc);
        assert_eq!(FUNCTION_LIST_VER, 0x7002_000c);
        assert_eq!(OPEN_SESSION_VER, 0x7001_000c);
        assert_eq!(CAPS_PARAM_VER, 0x7001_000c);
        assert_eq!(PRESET_CONFIG_VER, 0xf004_000c);
        assert_eq!(CONFIG_VER, 0xf008_000c);
        assert_eq!(INITIALIZE_PARAMS_VER, 0xf005_000c);
        assert_eq!(RECONFIGURE_PARAMS_VER, 0xf001_000c);
        assert_eq!(CREATE_INPUT_BUFFER_VER, 0x7001_000c);
        assert_eq!(CREATE_BITSTREAM_BUFFER_VER, 0x7001_000c);
        assert_eq!(LOCK_INPUT_BUFFER_VER, 0x7001_000c);
        assert_eq!(PIC_PARAMS_VER, 0xf006_000c);
        assert_eq!(LOCK_BITSTREAM_VER, 0x7002_000c);
    }

    const MODE: DisplayMode = DisplayMode {
        width: 1278,
        height: 720,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    };

    #[test]
    fn the_configuration_asks_for_a_stream() {
        for codec in [Codec::H264, Codec::Hevc] {
            let mut config = Config::blank();
            configure(&mut config, codec, &MODE, 12_000);
            assert_eq!((config.gop_length, config.frame_interval_p), (u32::MAX, 1));
            let rc = config.rc;
            assert_eq!(rc.rate_control_mode, 2, "constant bitrate");
            assert_eq!(
                (rc.average_bit_rate, rc.max_bit_rate),
                (12_000_000, 12_000_000)
            );
            // Two frames at 60 Hz.
            assert_eq!(rc.vbv_buffer_size, rc.vbv_initial_delay);
            assert!(
                rc.vbv_buffer_size.abs_diff(400_000) < 10,
                "{}",
                rc.vbv_buffer_size
            );
            // SAFETY: the member that `configure` wrote.
            let (idr_period, references, vui) = unsafe {
                match codec {
                    Codec::Hevc => {
                        let hevc = config.codec.hevc;
                        (hevc.idr_period, hevc.max_num_ref_frames_in_dpb, hevc.vui)
                    }
                    _ => {
                        let h264 = config.codec.h264;
                        (h264.idr_period, h264.max_num_ref_frames, h264.vui)
                    }
                }
            };
            // At 1278x720 level 5.1 lets a decoder keep 16 frames (H.264)
            // and 16 pictures with the current one (HEVC).
            let kept = if codec == Codec::Hevc { 15 } else { 16 };
            assert_eq!((idr_period, references), (u32::MAX, kept), "{codec:?}");
            let colors = [
                vui.video_signal_type_present_flag,
                vui.video_format,
                vui.video_full_range_flag,
                vui.colour_description_present_flag,
                vui.colour_primaries,
                vui.transfer_characteristics,
                vui.colour_matrix,
            ];
            assert_eq!(
                colors,
                [1, 5, 1, 1, 1, 1, 1],
                "{codec:?}: full range BT.709"
            );
        }
        let mut config = Config::blank();
        let init = initialize(HEVC, &MODE, &mut config);
        assert_eq!((init.encode_width, init.encode_height), (1278, 720));
        assert_eq!((init.frame_rate_num, init.frame_rate_den), (60_000, 1000));
        assert_eq!(
            (init.preset_guid, init.tuning_info, init.enable_ptd),
            (P1, 3, 1)
        );
        assert_eq!(init.encode_config, &raw mut config);
    }

    /// One stream: sizes of the frames and the time each encode took.
    type Run = (Vec<Encoded>, Vec<Duration>);

    const FRAMES: u32 = 60;
    const CUT: u32 = 20;
    const REFRESH: u32 = 40;

    /// Encodes generated pictures on another thread than the one that opened
    /// the encoder, with a lower bitrate from frame 20 and a refresh at 40.
    fn run(config: StreamConfig, after: u32) -> Run {
        let DisplayMode { width, height, .. } = config.mode;
        let pictures: Vec<_> = (0..FRAMES)
            .map(|n| Arc::new(Picture(test_picture(width, height, n))))
            .collect();
        let encoder = NvEncoder::new(&config).unwrap();
        let encode = move || {
            let mut encoder = encoder;
            let mut times = Vec::new();
            let frames = (0..FRAMES).map(|frame| {
                let request = EncodeRequest {
                    frame,
                    bitrate_kbps: if frame < CUT {
                        config.max_bitrate_kbps
                    } else {
                        after
                    },
                    refresh: match frame {
                        0 => Refresh::Keyframe,
                        REFRESH => Refresh::From(REFRESH - 2),
                        _ => Refresh::None,
                    },
                    acked: None,
                };
                let start = Instant::now();
                let encoded = encoder.encode(&pictures[frame as usize], &request).unwrap();
                times.push(start.elapsed());
                encoded.expect("a frame for every picture")
            });
            (frames.collect(), times)
        };
        std::thread::spawn(encode).join().unwrap()
    }

    /// The frames that level 5.1 lets a decoder keep: H.264's MaxDpbMbs and
    /// HEVC's maxDpbPicBuf rule (whose count includes the current picture).
    #[test]
    fn references_fit_level_5_1() {
        let at = |codec, width, height| {
            let mode = DisplayMode {
                width,
                height,
                ..MODE
            };
            references(codec, &mode)
        };
        assert_eq!(at(Codec::H264, 1920, 1080), 16);
        assert_eq!(at(Codec::H264, 2560, 1440), 12);
        assert_eq!(at(Codec::H264, 3840, 2160), 5);
        assert_eq!(at(Codec::Hevc, 1920, 1080), 15);
        assert_eq!(at(Codec::Hevc, 2560, 1440), 11);
        assert_eq!(at(Codec::Hevc, 3840, 2160), 5);
    }

    /// Decodes `frames` with NVDEC as a viewer that lost frame `lost` does,
    /// and returns the worst luma, in dB, of the pictures from the refresh on.
    fn decoded_without(
        codec: Codec,
        (width, height): (u32, u32),
        frames: &[Encoded],
        lost: u32,
    ) -> f64 {
        let mut decoder = NvDecoder::new(codec, Chroma::Yuv420).unwrap();
        let mut worst = f64::MAX;
        for (n, encoded) in (0..).zip(frames).filter(|(n, _)| *n != lost) {
            let frame = EncodedFrame {
                frame: n,
                capture: Duration::ZERO,
                reference: encoded.reference,
                data: encoded.data.clone(),
            };
            let picture = decoder.decode(&frame).unwrap().expect("a picture");
            let luma = (width * height) as usize;
            let original = test_picture(width, height, n);
            let squares: f64 = (picture.nv12[..luma].iter().zip(&original[..luma]))
                .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
                .sum();
            let db = 10.0 * (255.0 * 255.0 * luma as f64 / squares.max(1e-9)).log10();
            if n > lost {
                worst = worst.min(db);
            }
        }
        worst
    }

    /// Encodes generated pictures. Uses the GPU, shows and records nothing.
    /// With `WSF_NVENC_OUT`, writes each stream of a codec that is offered
    /// there, for the decode check on Windows: every frame behind its length
    /// as 4 bytes, little endian.
    #[test]
    #[ignore = "uses the GPU; set WSF_LIVE_GPU_TESTS=1"]
    fn gpu_nvenc_encodes() {
        if std::env::var("WSF_LIVE_GPU_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_GPU_TESTS=1 to use the GPU");
            return;
        }
        println!("{:?}", encoders());
        let out = std::env::var_os("WSF_NVENC_OUT").map(PathBuf::from);
        for codec in [Codec::H264, Codec::Hevc] {
            for (width, height, before, after) in
                [(1278, 720, 16_000, 6_000), (1920, 1080, 30_000, 12_000)]
            {
                let mode = DisplayMode {
                    width,
                    height,
                    ..MODE
                };
                let config = StreamConfig {
                    codec,
                    chroma: Chroma::Yuv420,
                    mode,
                    max_bitrate_kbps: before,
                };
                let (frames, mut times) = run(config, after);
                let mut file = Vec::new();
                for (n, encoded) in (0..).zip(&frames) {
                    // The refresh predicts from the frame it names (D44).
                    let reference = match n {
                        0 => None,
                        REFRESH => Some(REFRESH - 2),
                        n => Some(n - 1),
                    };
                    assert_eq!(encoded.reference, reference, "{codec:?} {n}");
                    let sets = has_parameter_sets(&encoded.data, codec);
                    assert_eq!(sets, n == 0, "{codec:?} {n}");
                    file.extend((encoded.data.len() as u32).to_le_bytes());
                    file.extend(&encoded.data);
                }
                let worst = decoded_without(codec, (width, height), &frames, REFRESH - 1);
                assert!(worst > 35.0, "{codec:?} {width}x{height}: {worst} dB");
                let sizes: Vec<usize> = frames.iter().map(|f| f.data.len()).collect();
                let mean = |part: &[usize]| part.iter().sum::<usize>() / part.len();
                let (high, low) = (
                    mean(&sizes[1..CUT as usize]),
                    mean(&sizes[CUT as usize..REFRESH as usize]),
                );
                times.sort();
                println!(
                    "{codec:?} {width}x{height}: {high} bytes per frame at {before} kbit/s, {low} at {after}; keyframe {} bytes, refresh {} bytes, then at least {worst:.1} dB without frame {}; encode median {:?}, slowest {:?}",
                    sizes[0],
                    sizes[REFRESH as usize],
                    REFRESH - 1,
                    times[times.len() / 2],
                    times[times.len() - 1],
                );
                assert!(low * 10 < high * 7, "{codec:?} {width}x{height}: {sizes:?}");
                if let Some(out) = out.as_ref().filter(|_| STREAMED.contains(&codec)) {
                    let name = format!("{codec:?}-{width}x{height}.frames").to_lowercase();
                    std::fs::write(out.join(name), file).unwrap();
                }
            }
        }
    }
}
