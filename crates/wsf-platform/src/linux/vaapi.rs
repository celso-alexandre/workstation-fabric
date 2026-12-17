//! Encodes pictures with VA-API: H.264 in hardware, one frame in and one out,
//! each predicted from the one before it.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::fs::File;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use wsf_core::video::{
    Chroma, Codec, CodecCaps, DisplayMode, EncodeRequest, Encoded, Encoder, MAX_FRAME_BYTES,
    Refresh, StreamConfig,
};
use wsf_core::{Error, Result};

use super::library::library;
use super::pipewire::Picture;
use crate::convert::nv12_len;
use crate::h264::{self, COUNTER_BITS, Profile, Sequence};
use crate::macos_state::bitrate_changed;

/// The rate control may keep this many average frames. Less makes keyframes
/// coarse, more delays what follows a large frame.
// ponytail: not measured
const BUFFERED_FRAMES: u32 = 2;
/// Drivers divide the bits between keyframes by this. It forces none.
const KEYFRAME_DISTANCE: u32 = 1024;
/// For drivers that do not say: what every H.264 encoder in use takes.
const USUAL_SIDE: u32 = 4096;

// Declarations from va/{va,va_drm,va_enc_h264}.h.

library! {
    Api = c"libva.so.2" {
        fn vaErrorStr(Status) -> *const c_char;
        fn vaSetInfoCallback(Handle, *const c_void, *mut c_void) -> *const c_void;
        fn vaInitialize(Handle, *mut c_int, *mut c_int) -> Status;
        fn vaTerminate(Handle) -> Status;
        fn vaQueryVendorString(Handle) -> *const c_char;
        fn vaGetConfigAttributes(Handle, c_int, c_int, *mut Attribute, c_int) -> Status;
        fn vaCreateConfig(Handle, c_int, c_int, *mut Attribute, c_int, *mut Id) -> Status;
        fn vaDestroyConfig(Handle, Id) -> Status;
        fn vaCreateSurfaces(
            Handle, c_uint, c_uint, c_uint, *mut Id, c_uint, *mut SurfaceAttribute, c_uint,
        ) -> Status;
        fn vaDestroySurfaces(Handle, *mut Id, c_int) -> Status;
        fn vaCreateContext(
            Handle, Id, c_int, c_int, c_int, *mut Id, c_int, *mut Id,
        ) -> Status;
        fn vaDestroyContext(Handle, Id) -> Status;
        fn vaCreateBuffer(
            Handle, Id, c_int, c_uint, c_uint, *mut c_void, *mut Id,
        ) -> Status;
        fn vaDestroyBuffer(Handle, Id) -> Status;
        fn vaMapBuffer(Handle, Id, *mut *mut c_void) -> Status;
        fn vaUnmapBuffer(Handle, Id) -> Status;
        fn vaCreateImage(Handle, *mut ImageFormat, c_int, c_int, *mut Image) -> Status;
        fn vaDestroyImage(Handle, Id) -> Status;
        fn vaPutImage(
            Handle, Id, Id, c_int, c_int, c_uint, c_uint, c_int, c_int, c_uint, c_uint,
        ) -> Status;
        fn vaBeginPicture(Handle, Id, Id) -> Status;
        fn vaRenderPicture(Handle, Id, *mut Id, c_int) -> Status;
        fn vaEndPicture(Handle, Id) -> Status;
        fn vaSyncSurface(Handle, Id) -> Status;
    }
}

library! {
    DrmApi = c"libva-drm.so.2" {
        fn vaGetDisplayDRM(c_int) -> Handle;
    }
}

type Handle = *mut c_void;
type Status = c_int;
type Id = u32;

const INVALID: Id = u32::MAX;
const NOT_SUPPORTED: u32 = 0x8000_0000;
const YUV420: u32 = 1;
const PROGRESSIVE: c_int = 1;
const NV12: u32 = u32::from_le_bytes(*b"NV12");

/// `VAEntrypointEncSlice` and `VAEntrypointEncSliceLP`
const ENTRYPOINTS: [c_int; 2] = [6, 8];
/// With their `VAProfile`, the best one first.
const PROFILES: [(Profile, c_int); 3] = [
    (Profile::High, 7),
    (Profile::Main, 6),
    (Profile::ConstrainedBaseline, 13),
];

// `VAConfigAttribType`
const RT_FORMAT: c_int = 0;
const RATE_CONTROL: c_int = 5;
const PACKED_HEADERS: c_int = 10;
const MAX_WIDTH: c_int = 18;
const MAX_HEIGHT: c_int = 19;
const QUALITY_RANGE: c_int = 21;

/// `VA_RC_CBR`
const CONSTANT_BITRATE: u32 = 2;
// `VA_ENC_PACKED_HEADER_*`
const PACKED_SEQUENCE: u32 = 1;
const PACKED_PICTURE: u32 = 2;
const PACKED_SLICE: u32 = 4;

// `VABufferType`
const CODED: c_int = 21;
const SEQUENCE: c_int = 22;
const PICTURE: c_int = 23;
const SLICE: c_int = 24;
const PACKED_HEADER: c_int = 25;
const PACKED_DATA: c_int = 26;
const MISC: c_int = 27;

// `VAEncMiscParameterType`
const FRAME_RATE: u32 = 0;
const RATE: u32 = 1;
const HRD: u32 = 5;
const QUALITY: u32 = 6;

// `VA_PICTURE_H264_*`
const NO_PICTURE: u32 = 1;
const SHORT_TERM: u32 = 8;

/// `VA_CODED_BUF_STATUS_BAD_BITSTREAM`
const BAD_BITSTREAM: u32 = 0x8000;

#[repr(C)]
#[derive(Clone, Copy)]
struct Attribute {
    kind: c_int,
    value: u32,
}

#[repr(C)]
struct SurfaceAttribute {
    kind: c_int,
    flags: u32,
    value_kind: c_int,
    value: GenericValue,
}

/// The value of a `VAGenericValue`.
#[repr(C)]
union GenericValue {
    integer: i32,
    _pointer: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ImageFormat {
    fourcc: u32,
    byte_order: u32,
    bits_per_pixel: u32,
    rest: [u32; 9],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Image {
    id: Id,
    format: ImageFormat,
    buffer: Id,
    width: u16,
    height: u16,
    data_size: u32,
    num_planes: u32,
    pitches: [u32; 3],
    offsets: [u32; 3],
    rest: [u32; 7],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PictureH264 {
    surface: Id,
    frame_idx: u32,
    flags: u32,
    top_order: i32,
    bottom_order: i32,
    reserved: [u32; 4],
}

impl PictureH264 {
    const NONE: PictureH264 = PictureH264 {
        surface: INVALID,
        frame_idx: 0,
        flags: NO_PICTURE,
        top_order: 0,
        bottom_order: 0,
        reserved: [0; 4],
    };

    fn new(surface: Id, picture: &h264::Picture, flags: u32) -> PictureH264 {
        let order = picture.number.wrapping_mul(2).cast_signed();
        PictureH264 {
            surface,
            frame_idx: picture.frame_num(),
            flags,
            top_order: order,
            bottom_order: order,
            reserved: [0; 4],
        }
    }
}

/// `VAEncSequenceParameterBufferH264`
#[repr(C)]
struct SequenceH264 {
    seq_parameter_set_id: u8,
    level_idc: u8,
    intra_period: u32,
    intra_idr_period: u32,
    ip_period: u32,
    bits_per_second: u32,
    max_num_ref_frames: u32,
    width_in_mbs: u16,
    height_in_mbs: u16,
    seq_fields: u32,
    bit_depth_luma_minus8: u8,
    bit_depth_chroma_minus8: u8,
    num_ref_frames_in_order_cycle: u8,
    offset_for_non_ref_pic: i32,
    offset_for_top_to_bottom_field: i32,
    offset_for_ref_frame: [i32; 256],
    frame_cropping_flag: u8,
    crop_left: u32,
    crop_right: u32,
    crop_top: u32,
    crop_bottom: u32,
    vui_parameters_present_flag: u8,
    vui_fields: u32,
    aspect_ratio_idc: u8,
    sar_width: u32,
    sar_height: u32,
    num_units_in_tick: u32,
    time_scale: u32,
    reserved: [u32; 4],
}

impl SequenceH264 {
    /// The same as [`Sequence::sps`] writes.
    fn new(sequence: &Sequence, kbps: u32) -> SequenceH264 {
        let (across, down) = sequence.macroblocks();
        let (right, bottom) = sequence.crop();
        let (tick, scale) = sequence.timing();
        let counter = COUNTER_BITS - 4;
        SequenceH264 {
            seq_parameter_set_id: 0,
            level_idc: sequence.level,
            intra_period: KEYFRAME_DISTANCE,
            intra_idr_period: KEYFRAME_DISTANCE,
            ip_period: 1,
            bits_per_second: kbps.saturating_mul(1000),
            max_num_ref_frames: 1,
            width_in_mbs: across as u16,
            height_in_mbs: down as u16,
            // chroma_format_idc, frame_mbs_only_flag,
            // direct_8x8_inference_flag and the bits of both counters.
            seq_fields: 1 | 1 << 2 | 1 << 5 | counter << 6 | counter << 12,
            bit_depth_luma_minus8: 0,
            bit_depth_chroma_minus8: 0,
            num_ref_frames_in_order_cycle: 0,
            offset_for_non_ref_pic: 0,
            offset_for_top_to_bottom_field: 0,
            offset_for_ref_frame: [0; 256],
            frame_cropping_flag: u8::from((right, bottom) != (0, 0)),
            crop_left: 0,
            crop_right: right,
            crop_top: 0,
            crop_bottom: bottom,
            vui_parameters_present_flag: 1,
            // timing_info_present_flag, bitstream_restriction_flag, the two
            // log2_max_mv_length and motion_vectors_over_pic_boundaries_flag.
            vui_fields: 1 << 1 | 1 << 2 | 15 << 3 | 15 << 8 | 1 << 15,
            aspect_ratio_idc: 0,
            sar_width: 0,
            sar_height: 0,
            num_units_in_tick: tick,
            time_scale: scale,
            reserved: [0; 4],
        }
    }
}

/// `VAEncPictureParameterBufferH264`
#[repr(C)]
struct PictureParameters {
    current: PictureH264,
    references: [PictureH264; 16],
    coded: Id,
    pic_parameter_set_id: u8,
    seq_parameter_set_id: u8,
    last_picture: u8,
    frame_num: u16,
    pic_init_qp: u8,
    num_ref_idx_l0_active_minus1: u8,
    num_ref_idx_l1_active_minus1: u8,
    chroma_qp_index_offset: i8,
    second_chroma_qp_index_offset: i8,
    pic_fields: u32,
    reserved: [u32; 4],
}

impl PictureParameters {
    /// The same as [`Sequence::pps`] writes.
    fn new(
        sequence: &Sequence,
        picture: &h264::Picture,
        current: PictureH264,
        reference: PictureH264,
        coded: Id,
    ) -> PictureParameters {
        let mut references = [PictureH264::NONE; 16];
        references[0] = reference;
        PictureParameters {
            current,
            references,
            coded,
            pic_parameter_set_id: 0,
            seq_parameter_set_id: 0,
            last_picture: 0,
            frame_num: picture.frame_num() as u16,
            pic_init_qp: 26,
            num_ref_idx_l0_active_minus1: 0,
            num_ref_idx_l1_active_minus1: 0,
            chroma_qp_index_offset: 0,
            second_chroma_qp_index_offset: 0,
            // idr_pic_flag, reference_pic_flag, entropy_coding_mode_flag,
            // transform_8x8_mode_flag, deblocking_filter_control_present_flag.
            pic_fields: u32::from(picture.number == 0)
                | 1 << 1
                | u32::from(sequence.cabac) << 3
                | u32::from(sequence.profile == Profile::High) << 8
                | 1 << 9,
            reserved: [0; 4],
        }
    }
}

/// `VAEncSliceParameterBufferH264`
#[repr(C)]
struct SliceParameters {
    macroblock_address: u32,
    num_macroblocks: u32,
    macroblock_info: Id,
    slice_type: u8,
    pic_parameter_set_id: u8,
    idr_pic_id: u16,
    pic_order_cnt_lsb: u16,
    delta_pic_order_cnt_bottom: i32,
    delta_pic_order_cnt: [i32; 2],
    direct_spatial_mv_pred_flag: u8,
    num_ref_idx_active_override_flag: u8,
    num_ref_idx_l0_active_minus1: u8,
    num_ref_idx_l1_active_minus1: u8,
    references: [PictureH264; 32],
    references_b: [PictureH264; 32],
    /// The whole prediction weight table, unused.
    weights: [i16; 389],
    cabac_init_idc: u8,
    slice_qp_delta: i8,
    disable_deblocking_filter_idc: u8,
    slice_alpha_c0_offset_div2: i8,
    slice_beta_offset_div2: i8,
    reserved: [u32; 4],
}

impl SliceParameters {
    /// The same as [`Sequence::slice_header`] writes.
    fn new(sequence: &Sequence, picture: &h264::Picture, reference: PictureH264) -> Self {
        let (across, down) = sequence.macroblocks();
        let mut references = [PictureH264::NONE; 32];
        references[0] = reference;
        SliceParameters {
            macroblock_address: 0,
            num_macroblocks: across * down,
            macroblock_info: INVALID,
            slice_type: if picture.number == 0 { 2 } else { 0 },
            pic_parameter_set_id: 0,
            idr_pic_id: picture.idr_id,
            pic_order_cnt_lsb: picture.order_lsb() as u16,
            delta_pic_order_cnt_bottom: 0,
            delta_pic_order_cnt: [0; 2],
            direct_spatial_mv_pred_flag: 0,
            num_ref_idx_active_override_flag: 0,
            num_ref_idx_l0_active_minus1: 0,
            num_ref_idx_l1_active_minus1: 0,
            references,
            references_b: [PictureH264::NONE; 32],
            weights: [0; 389],
            cabac_init_idc: 0,
            slice_qp_delta: 0,
            disable_deblocking_filter_idc: 0,
            slice_alpha_c0_offset_div2: 0,
            slice_beta_offset_div2: 0,
            reserved: [0; 4],
        }
    }
}

/// `VAEncPackedHeaderParameterBuffer`
#[repr(C)]
struct PackedHeader {
    kind: u32,
    bit_length: u32,
    has_emulation_bytes: u8,
    reserved: [u32; 4],
}

/// `VAEncMiscParameterBuffer` with its data, which is all 32-bit numbers and
/// zero where nothing is said here.
#[repr(C)]
struct Misc<const N: usize> {
    kind: u32,
    data: [u32; N],
}

/// `VACodedBufferSegment`
#[repr(C)]
struct Segment {
    size: u32,
    bit_offset: u32,
    status: u32,
    reserved: u32,
    data: *const u8,
    next: *const Segment,
    more: [u32; 4],
}

/// An open driver.
struct Display {
    api: &'static Api,
    handle: Handle,
    _node: File,
}

impl Drop for Display {
    fn drop(&mut self) {
        // SAFETY: the last use of the display.
        unsafe { (self.api.vaTerminate)(self.handle) };
    }
}

impl Display {
    fn open(path: &Path) -> Result<Display> {
        let name = path.display();
        let (api, drm) = (Api::get()?, DrmApi::get()?);
        let node = File::options().read(true).write(true).open(path);
        let node = node.map_err(|e| {
            let hint = match e.kind() {
                ErrorKind::PermissionDenied => {
                    "; add your user to the `render` group and log in again"
                }
                _ => "",
            };
            Error::Unsupported(format!("cannot open {name}: {e}{hint}"))
        })?;
        // SAFETY: an open render node, which lives as long as the display.
        let handle = unsafe { (drm.vaGetDisplayDRM)(node.as_raw_fd()) };
        if handle.is_null() {
            return Err(Error::Unsupported(format!("no VA-API on {name}")));
        }
        let display = Display {
            api,
            handle,
            _node: node,
        };
        // SAFETY: a new display. No callback: libva would print to the
        // console. The two versions are written to locals.
        let status = unsafe {
            (api.vaSetInfoCallback)(handle, ptr::null(), ptr::null_mut());
            (api.vaInitialize)(handle, &mut 0, &mut 0)
        };
        display
            .check("loading the driver", status)
            .map_err(|e| Error::Unsupported(format!("{name}: {e}")))?;
        Ok(display)
    }

    fn check(&self, what: &str, status: Status) -> Result<()> {
        if status == 0 {
            return Ok(());
        }
        // SAFETY: returns a static string for every number.
        let why = unsafe { CStr::from_ptr((self.api.vaErrorStr)(status)) };
        Err(Error::Video(format!(
            "VA-API: {what} failed ({status:#x}, {})",
            why.to_string_lossy()
        )))
    }

    /// The values of attributes, `None` for those that are not supported.
    fn attributes<const N: usize>(
        &self,
        profile: c_int,
        entrypoint: c_int,
        kinds: [c_int; N],
    ) -> Result<[Option<u32>; N]> {
        let mut attributes = kinds.map(|kind| Attribute { kind, value: 0 });
        // SAFETY: an array of N attributes, whose values are written.
        let status = unsafe {
            let list = attributes.as_mut_ptr();
            (self.api.vaGetConfigAttributes)(self.handle, profile, entrypoint, list, N as c_int)
        };
        self.check("asking for an encoder", status)?;
        Ok(attributes.map(|a| (a.value & NOT_SUPPORTED == 0).then_some(a.value)))
    }

    fn vendor(&self) -> String {
        // SAFETY: null or a string that lives as long as the display.
        unsafe {
            let vendor = (self.api.vaQueryVendorString)(self.handle);
            match vendor.is_null() {
                true => "unknown driver".into(),
                false => CStr::from_ptr(vendor).to_string_lossy().into_owned(),
            }
        }
    }
}

/// An encoder that works.
#[derive(Debug, Clone)]
struct Found {
    node: PathBuf,
    profile: Profile,
    va_profile: c_int,
    entrypoint: c_int,
    /// The headers that the driver wants to have written.
    packed: u32,
    max: (u32, u32),
    /// The fastest quality level.
    fastest: Option<u32>,
}

/// The encoder of this device, looked for once.
fn found() -> Result<&'static Found> {
    static FOUND: OnceLock<std::result::Result<Found, String>> = OnceLock::new();
    let look = || find().inspect_err(|why| tracing::warn!("no H.264 encoder: {why}"));
    let found = FOUND.get_or_init(look).as_ref();
    found.map_err(|why| Error::Unsupported(format!("no H.264 encoder: {why}")))
}

fn find() -> std::result::Result<Found, String> {
    let entries = std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten();
    let nodes = entries.map(|entry| entry.path()).filter(|path| {
        let name = path.file_name().and_then(|name| name.to_str());
        name.is_some_and(|name| name.starts_with("renderD"))
    });
    let mut nodes: Vec<PathBuf> = nodes.collect();
    nodes.sort();
    let mut reasons = Vec::new();
    for node in nodes {
        match search(&node) {
            Ok(found) => return Ok(found),
            Err(e) => reasons.push(e.to_string()),
        }
    }
    match reasons.is_empty() {
        true => Err("no render node in /dev/dri".into()),
        false => Err(reasons.join("; ")),
    }
}

fn search(node: &Path) -> Result<Found> {
    let display = Rc::new(Display::open(node)?);
    let mut reason = None;
    for (profile, va_profile) in PROFILES {
        for entrypoint in ENTRYPOINTS {
            let asked = [
                RT_FORMAT,
                RATE_CONTROL,
                PACKED_HEADERS,
                MAX_WIDTH,
                MAX_HEIGHT,
                QUALITY_RANGE,
            ];
            // An error: the driver does not have this one.
            let Ok([format, rate_control, packed, width, height, quality]) =
                display.attributes(va_profile, entrypoint, asked)
            else {
                continue;
            };
            let has = |value: Option<u32>, bit| value.unwrap_or(0) & bit != 0;
            if !has(format, YUV420) || !has(rate_control, CONSTANT_BITRATE) {
                continue;
            }
            let found = Found {
                node: node.to_owned(),
                profile,
                va_profile,
                entrypoint,
                packed: packed.unwrap_or(0) & (PACKED_SEQUENCE | PACKED_PICTURE | PACKED_SLICE),
                max: (width.unwrap_or(USUAL_SIDE), height.unwrap_or(USUAL_SIDE)),
                fastest: quality.filter(|level| *level > 1),
            };
            match probe(&display, &found) {
                Ok(()) => {
                    let vendor = display.vendor();
                    tracing::info!("encoding with {vendor}: {found:?}");
                    return Ok(found);
                }
                Err(e) => {
                    reason.get_or_insert(e);
                }
            }
        }
    }
    Err(reason.unwrap_or_else(|| {
        let (node, vendor) = (node.display(), display.vendor());
        Error::Unsupported(format!("{node}: {vendor} has no H.264 encoder"))
    }))
}

/// Encodes one gray picture: only that shows whether the parameter sets are
/// there, which the viewer needs in front of every keyframe.
fn probe(display: &Rc<Display>, found: &Found) -> Result<()> {
    let mode = DisplayMode {
        width: 640,
        height: 480,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    };
    let mut encoder = VaEncoder::open(display.clone(), found, &mode, 5_000)?;
    let gray = vec![128; nv12_len(mode.width, mode.height)];
    let request = EncodeRequest {
        frame: 0,
        bitrate_kbps: 5_000,
        refresh: Refresh::Keyframe,
        acked: None,
    };
    let data = encoder.run(&gray, &request)?.unwrap_or_default();
    if has_parameter_sets(&data) {
        return Ok(());
    }
    Err(Error::Unsupported(format!(
        "{} writes no parameter sets and takes none",
        display.vendor()
    )))
}

/// Whether an SPS and a PPS are in front of the first slice.
fn has_parameter_sets(data: &[u8]) -> bool {
    let units = data.windows(4).filter(|w| w[..3] == [0, 0, 1]);
    let kinds = units.map(|unit| unit[3] & 31);
    let before: Vec<u8> = kinds.take_while(|kind| !(1..=5).contains(kind)).collect();
    before.contains(&7) && before.contains(&8)
}

/// What this device encodes in hardware.
pub fn encoders() -> Vec<CodecCaps> {
    let caps = |found: &Found| CodecCaps {
        codec: Codec::H264,
        chroma: Chroma::Yuv420,
        max_width: found.max.0,
        max_height: found.max.1,
        hardware: true,
    };
    found().iter().map(|found| caps(found)).collect()
}

/// A buffer of the driver.
struct Buffer {
    display: Rc<Display>,
    id: Id,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: our buffer, used for the last time.
        unsafe { (self.display.api.vaDestroyBuffer)(self.display.handle, self.id) };
    }
}

pub struct VaEncoder {
    display: Rc<Display>,
    found: Found,
    mode: DisplayMode,
    sequence: Sequence,
    // Each is `INVALID` until it exists.
    config: Id,
    context: Id,
    /// The picture to encode, and two that are predicted from in turn.
    surfaces: [Id; 3],
    image: Image,
    coded: Option<Buffer>,
    next: h264::Picture,
    /// The picture before, its surface and the number of its frame.
    last: Option<(h264::Picture, usize, u32)>,
    /// Set last, in kbit/s.
    bitrate: u32,
}

// SAFETY: libva takes calls from any thread, and `&mut self` keeps ours in
// sequence. The pointers are handles of the driver, not of a thread. All
// references to the display are in here and move together.
unsafe impl Send for VaEncoder {}

impl VaEncoder {
    pub fn new(config: &StreamConfig) -> Result<VaEncoder> {
        if (config.codec, config.chroma) != (Codec::H264, Chroma::Yuv420) {
            return Err(Error::Unsupported(format!(
                "encoding {:?} {:?} on Linux",
                config.codec, config.chroma
            )));
        }
        let found = found()?;
        let display = Rc::new(Display::open(&found.node)?);
        VaEncoder::open(display, found, &config.mode, config.max_bitrate_kbps)
    }

    fn open(
        display: Rc<Display>,
        found: &Found,
        mode: &DisplayMode,
        kbps: u32,
    ) -> Result<VaEncoder> {
        let sequence = Sequence::new(found.profile, mode, kbps)
            .ok_or_else(|| Error::Unsupported(format!("no level of H.264 for {mode:?}")))?;
        let mut encoder = VaEncoder {
            display,
            found: found.clone(),
            mode: *mode,
            sequence,
            config: INVALID,
            context: INVALID,
            surfaces: [INVALID; 3],
            image: Image {
                id: INVALID,
                ..Image::default()
            },
            coded: None,
            next: h264::Picture {
                number: 0,
                idr_id: 0,
            },
            last: None,
            bitrate: 0,
        };
        encoder.create()?;
        Ok(encoder)
    }

    /// Width and height of the coded picture.
    fn coded_size(&self) -> (u32, u32) {
        let (across, down) = self.sequence.macroblocks();
        (across * 16, down * 16)
    }

    fn create(&mut self) -> Result<()> {
        let display = self.display.clone();
        let (api, handle) = (display.api, display.handle);
        let (width, height) = self.coded_size();
        let attribute = |kind, value| Attribute { kind, value };
        let mut attributes = vec![
            attribute(RT_FORMAT, YUV420),
            attribute(RATE_CONTROL, CONSTANT_BITRATE),
        ];
        if self.found.packed != 0 {
            attributes.push(attribute(PACKED_HEADERS, self.found.packed));
        }
        // `VASurfaceAttribPixelFormat`, settable, an integer.
        let mut format = SurfaceAttribute {
            kind: 1,
            flags: 2,
            value_kind: 1,
            value: GenericValue {
                integer: NV12.cast_signed(),
            },
        };
        let mut image_format = ImageFormat {
            fourcc: NV12,
            // `VA_LSB_FIRST`
            byte_order: 1,
            bits_per_pixel: 12,
            rest: [0; 9],
        };
        let Found {
            va_profile,
            entrypoint,
            ..
        } = self.found;
        // SAFETY: an initialized display. Every pointer is to a local or a
        // field that lives through the call, and every length is that of its
        // array. What is created is destroyed in `drop`.
        unsafe {
            let status = (api.vaCreateConfig)(
                handle,
                va_profile,
                entrypoint,
                attributes.as_mut_ptr(),
                attributes.len() as c_int,
                &mut self.config,
            );
            display.check("creating a configuration", status)?;
            let surfaces = self.surfaces.as_mut_ptr();
            let status =
                (api.vaCreateSurfaces)(handle, YUV420, width, height, surfaces, 3, &mut format, 1);
            display.check("creating surfaces", status)?;
            let status = (api.vaCreateContext)(
                handle,
                self.config,
                width as c_int,
                height as c_int,
                PROGRESSIVE,
                surfaces,
                3,
                &mut self.context,
            );
            display.check("creating an encoder", status)?;
            let status = (api.vaCreateImage)(
                handle,
                &mut image_format,
                width as c_int,
                height as c_int,
                &mut self.image,
            );
            display.check("creating an image", status)?;
        }
        // No larger than the picture itself, and room for the headers.
        let size = nv12_len(width, height) as u32 + (1 << 16);
        self.coded = Some(self.buffer::<u8>(CODED, size, None)?);
        Ok(())
    }

    /// A buffer of `size` bytes, with the content of `data`, if there is any.
    fn buffer<T>(&self, kind: c_int, size: u32, data: Option<&[T]>) -> Result<Buffer> {
        let display = &self.display;
        let mut id = INVALID;
        debug_assert!(data.is_none_or(|data| size_of_val(data) == size as usize));
        let data = data.map_or(ptr::null_mut(), |data| data.as_ptr().cast_mut().cast());
        // SAFETY: the driver copies `size` bytes from `data`, or none from
        // null.
        let status = unsafe {
            let create = display.api.vaCreateBuffer;
            create(display.handle, self.context, kind, size, 1, data, &mut id)
        };
        display.check("creating a buffer", status)?;
        Ok(Buffer {
            display: display.clone(),
            id,
        })
    }

    fn parameters<T>(&self, kind: c_int, value: &T) -> Result<Buffer> {
        let size = size_of::<T>() as u32;
        self.buffer(kind, size, Some(std::slice::from_ref(value)))
    }

    fn misc<const N: usize>(&self, kind: u32, values: &[u32]) -> Result<Buffer> {
        let mut data = [0; N];
        data[..values.len()].copy_from_slice(values);
        self.parameters(MISC, &Misc { kind, data })
    }

    /// What tells the driver about a new bitrate.
    fn rate(&self, kbps: u32) -> Result<[Buffer; 3]> {
        let (bits, buffered, window) = rate(&self.mode, kbps);
        // A fraction, the denominator in the upper half.
        let framerate = 100 << 16 | (self.mode.refresh_mhz / 10);
        // `disable_bit_stuffing`: a page at rest takes no bandwidth.
        let flags = 1 << 2;
        Ok([
            self.misc::<15>(RATE, &[bits, 100, window, 0, 0, 0, flags])?,
            self.misc::<6>(HRD, &[buffered / 4 * 3, buffered])?,
            self.misc::<6>(FRAME_RATE, &[framerate])?,
        ])
    }

    fn header(&self, kind: u32, (data, bits): (Vec<u8>, u32)) -> Result<[Buffer; 2]> {
        let header = PackedHeader {
            kind,
            bit_length: bits,
            has_emulation_bytes: 1,
            reserved: [0; 4],
        };
        Ok([
            self.parameters(PACKED_HEADER, &header)?,
            self.buffer(PACKED_DATA, data.len() as u32, Some(&data))?,
        ])
    }

    /// Copies the picture into the image and from there to the surface.
    fn upload(&self, nv12: &[u8]) -> Result<()> {
        let display = &self.display;
        let (api, handle, image) = (display.api, display.handle, &self.image);
        let (width, height) = (self.mode.width as usize, self.mode.height as usize);
        let (coded_width, coded_height) = self.coded_size();
        let mut mapped = ptr::null_mut();
        // SAFETY: the buffer of our image; the address is written to a local.
        let status = unsafe { (api.vaMapBuffer)(handle, image.buffer, &mut mapped) };
        display.check("mapping the image", status)?;
        // SAFETY: the image has this many bytes until it is unmapped.
        let target = unsafe {
            std::slice::from_raw_parts_mut(mapped.cast::<u8>(), image.data_size as usize)
        };
        let (luma, chroma) = nv12.split_at(width * height);
        let planes = [
            (luma, height, coded_height as usize),
            (chroma, height / 2, coded_height as usize / 2),
        ];
        let mut complete = true;
        for (plane, (source, rows, coded_rows)) in planes.into_iter().enumerate() {
            let (offset, pitch) = (image.offsets[plane] as usize, image.pitches[plane] as usize);
            for row in 0..coded_rows {
                // What is cut off at the bottom repeats the last row.
                let from = &source[row.min(rows - 1) * width..][..width];
                match target
                    .get_mut(offset + row * pitch..)
                    .and_then(|t| t.get_mut(..width))
                {
                    Some(to) => to.copy_from_slice(from),
                    None => complete = false,
                }
            }
        }
        // SAFETY: `target` is not used any more. Image and surface have the
        // coded size.
        let (unmapped, put) = unsafe {
            (
                (api.vaUnmapBuffer)(handle, image.buffer),
                (api.vaPutImage)(
                    handle,
                    self.surfaces[0],
                    image.id,
                    0,
                    0,
                    coded_width,
                    coded_height,
                    0,
                    0,
                    coded_width,
                    coded_height,
                ),
            )
        };
        display.check("unmapping the image", unmapped)?;
        display.check("uploading the picture", put)?;
        match complete {
            true => Ok(()),
            false => Err(Error::Video("VA-API: an image without room".into())),
        }
    }

    /// One frame. `None`: the encoder skipped it.
    fn run(&mut self, nv12: &[u8], request: &EncodeRequest) -> Result<Option<Vec<u8>>> {
        if nv12.len() != nv12_len(self.mode.width, self.mode.height) {
            return Err(Error::Video("a picture of another size".into()));
        }
        // It can only predict from the picture before, so every refresh is a
        // keyframe.
        if request.refresh != Refresh::None || self.last.is_none() {
            self.next.number = 0;
            self.last = None;
        }
        self.upload(nv12)?;
        let picture = self.next;
        let idr = picture.number == 0;
        let (surface, reference) = match &self.last {
            Some((last, surface, _)) => (
                3 - surface,
                PictureH264::new(self.surfaces[*surface], last, SHORT_TERM),
            ),
            None => (1, PictureH264::NONE),
        };
        let coded = self.coded.as_ref().map_or(INVALID, |coded| coded.id);
        let mut buffers = Vec::with_capacity(16);
        if idr {
            let sequence = SequenceH264::new(&self.sequence, request.bitrate_kbps);
            buffers.push(self.parameters(SEQUENCE, &sequence)?);
            if let Some(fastest) = self.found.fastest {
                buffers.push(self.misc::<5>(QUALITY, &[fastest])?);
            }
        }
        if idr || bitrate_changed(self.bitrate, request.bitrate_kbps) {
            buffers.extend(self.rate(request.bitrate_kbps)?);
            self.bitrate = request.bitrate_kbps;
        }
        let current = PictureH264::new(self.surfaces[surface], &picture, 0);
        let parameters =
            PictureParameters::new(&self.sequence, &picture, current, reference, coded);
        buffers.push(self.parameters(PICTURE, &parameters)?);
        let whole = |unit: Vec<u8>| {
            let bits = unit.len() as u32 * 8;
            (unit, bits)
        };
        if idr && self.found.packed & PACKED_SEQUENCE != 0 {
            buffers.extend(self.header(1, whole(self.sequence.sps()))?);
        }
        if idr && self.found.packed & PACKED_PICTURE != 0 {
            buffers.extend(self.header(2, whole(self.sequence.pps()))?);
        }
        if self.found.packed & PACKED_SLICE != 0 {
            buffers.extend(self.header(3, self.sequence.slice_header(&picture))?);
        }
        let slice = SliceParameters::new(&self.sequence, &picture, reference);
        buffers.push(self.parameters(SLICE, &slice)?);

        let data = self.render(&buffers)?;
        if data.is_empty() {
            return Ok(None);
        }
        self.last = Some((picture, surface, request.frame));
        self.next.number += 1;
        if idr {
            self.next.idr_id ^= 1;
        }
        Ok(Some(data))
    }

    /// Encodes with these parameters and waits for the result.
    fn render(&self, buffers: &[Buffer]) -> Result<Vec<u8>> {
        let display = &self.display;
        let (api, handle) = (display.api, display.handle);
        let mut ids: Vec<Id> = buffers.iter().map(|buffer| buffer.id).collect();
        // SAFETY: our context and surface, and buffers that live until the
        // encoder is done. A picture that was begun is always ended.
        let (begun, rendered, done) = unsafe {
            let begun = (api.vaBeginPicture)(handle, self.context, self.surfaces[0]);
            display.check("beginning a picture", begun)?;
            let (list, count) = (ids.as_mut_ptr(), ids.len() as c_int);
            (
                (api.vaRenderPicture)(handle, self.context, list, count),
                (api.vaEndPicture)(handle, self.context),
                (api.vaSyncSurface)(handle, self.surfaces[0]),
            )
        };
        display.check("describing a picture", begun)?;
        display.check("encoding a picture", rendered)?;
        display.check("waiting for a picture", done)?;

        let coded = self.coded.as_ref().map_or(INVALID, |coded| coded.id);
        let mut segment: *mut c_void = ptr::null_mut();
        // SAFETY: the buffer that the picture went to.
        let status = unsafe { (api.vaMapBuffer)(handle, coded, &mut segment) };
        display.check("mapping a frame", status)?;
        // SAFETY: mapped, so a list of segments that is valid until it is
        // unmapped, and not used after that.
        let (data, status) = unsafe {
            let data = collect(segment.cast());
            (data, (api.vaUnmapBuffer)(handle, coded))
        };
        display.check("unmapping a frame", status)?;
        data
    }
}

/// Puts the parts of a coded frame together.
///
/// # Safety
/// `segment` must be null or start a list of valid segments.
unsafe fn collect(mut segment: *const Segment) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    // SAFETY: the caller says so; each segment names its bytes and the next.
    while let Some(part) = unsafe { segment.as_ref() } {
        if part.status & BAD_BITSTREAM != 0 {
            return Err(Error::Video("VA-API: a damaged frame".into()));
        }
        let (size, skip) = (part.size as usize, part.bit_offset as usize / 8);
        if size > 0 && !part.data.is_null() {
            if data.len() + size > MAX_FRAME_BYTES {
                return Err(Error::Video("VA-API: a frame that is too large".into()));
            }
            // SAFETY: see above; the data starts `bit_offset` bits later.
            let bytes = unsafe { std::slice::from_raw_parts(part.data.add(skip), size) };
            data.extend_from_slice(bytes);
        }
        segment = part.next;
    }
    Ok(data)
}

/// Bits per second, bits in the buffer of the rate control and its length in
/// milliseconds.
fn rate(mode: &DisplayMode, kbps: u32) -> (u32, u32, u32) {
    let bits = kbps.saturating_mul(1000);
    let frames = mode.frame_interval() * BUFFERED_FRAMES;
    let buffered = (f64::from(bits) * frames.as_secs_f64()) as u32;
    (bits, buffered, frames.as_millis().max(1) as u32)
}

impl Encoder for VaEncoder {
    type Frame = Arc<Picture>;

    fn encode(
        &mut self,
        picture: &Arc<Picture>,
        request: &EncodeRequest,
    ) -> Result<Option<Encoded>> {
        let before = self.last.as_ref().map(|(_, _, frame)| *frame);
        let data = self.run(&picture.0, request)?;
        // Only a keyframe leaves the next picture with number 1.
        let reference = before.filter(|_| self.next.number > 1);
        Ok(data.map(|data| Encoded { data, reference }))
    }
}

impl Drop for VaEncoder {
    fn drop(&mut self) {
        let (api, handle) = (self.display.api, self.display.handle);
        self.coded = None;
        // SAFETY: each is ours or was never made, and is used for the last
        // time, in reverse order.
        unsafe {
            if self.image.id != INVALID {
                (api.vaDestroyImage)(handle, self.image.id);
            }
            if self.context != INVALID {
                (api.vaDestroyContext)(handle, self.context);
            }
            if self.surfaces[0] != INVALID {
                (api.vaDestroySurfaces)(handle, self.surfaces.as_mut_ptr(), 3);
            }
            if self.config != INVALID {
                (api.vaDestroyConfig)(handle, self.config);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    const MODE: DisplayMode = DisplayMode {
        width: 1920,
        height: 1080,
        refresh_mhz: 59_951,
        scale_milli: 1000,
    };

    /// Sizes and offsets that a C compiler printed for the headers of libva
    /// 2.23 on x86_64. Every field has the same size on other 64-bit systems.
    #[test]
    fn structs_are_laid_out_as_in_c() {
        assert_eq!(size_of::<Attribute>(), 8);
        assert_eq!(size_of::<SurfaceAttribute>(), 24);
        assert_eq!(offset_of!(SurfaceAttribute, value_kind), 8);
        assert_eq!(offset_of!(SurfaceAttribute, value), 16);
        assert_eq!(size_of::<Image>(), 120);
        assert_eq!(offset_of!(Image, buffer), 52);
        assert_eq!(offset_of!(Image, data_size), 60);
        assert_eq!(offset_of!(Image, pitches), 68);
        assert_eq!(offset_of!(Image, offsets), 80);
        assert_eq!(size_of::<PictureH264>(), 36);
        assert_eq!(offset_of!(PictureH264, top_order), 12);
        assert_eq!(size_of::<Segment>(), 48);
        assert_eq!(offset_of!(Segment, status), 8);
        assert_eq!(offset_of!(Segment, data), 16);
        assert_eq!(offset_of!(Segment, next), 24);
        assert_eq!(size_of::<PackedHeader>(), 28);
        assert_eq!(offset_of!(PackedHeader, has_emulation_bytes), 8);
        // Type, then rate control, HRD or frame rate, quality level.
        assert_eq!(size_of::<Misc<15>>(), 4 + 60);
        assert_eq!(size_of::<Misc<6>>(), 4 + 24);
        assert_eq!(size_of::<Misc<5>>(), 4 + 20);

        assert_eq!(size_of::<SequenceH264>(), 1132);
        assert_eq!(offset_of!(SequenceH264, level_idc), 1);
        assert_eq!(offset_of!(SequenceH264, intra_period), 4);
        assert_eq!(offset_of!(SequenceH264, bits_per_second), 16);
        assert_eq!(offset_of!(SequenceH264, width_in_mbs), 24);
        assert_eq!(offset_of!(SequenceH264, seq_fields), 28);
        assert_eq!(offset_of!(SequenceH264, offset_for_ref_frame), 44);
        assert_eq!(offset_of!(SequenceH264, frame_cropping_flag), 1068);
        assert_eq!(offset_of!(SequenceH264, crop_left), 1072);
        assert_eq!(offset_of!(SequenceH264, vui_fields), 1092);
        assert_eq!(offset_of!(SequenceH264, num_units_in_tick), 1108);
        assert_eq!(offset_of!(SequenceH264, time_scale), 1112);

        assert_eq!(size_of::<PictureParameters>(), 648);
        assert_eq!(offset_of!(PictureParameters, references), 36);
        assert_eq!(offset_of!(PictureParameters, coded), 612);
        assert_eq!(offset_of!(PictureParameters, frame_num), 620);
        assert_eq!(offset_of!(PictureParameters, pic_init_qp), 622);
        assert_eq!(offset_of!(PictureParameters, pic_fields), 628);

        assert_eq!(size_of::<SliceParameters>(), 3140);
        assert_eq!(offset_of!(SliceParameters, slice_type), 12);
        assert_eq!(offset_of!(SliceParameters, idr_pic_id), 14);
        assert_eq!(offset_of!(SliceParameters, pic_order_cnt_lsb), 16);
        assert_eq!(offset_of!(SliceParameters, references), 36);
        assert_eq!(offset_of!(SliceParameters, references_b), 1188);
        assert_eq!(offset_of!(SliceParameters, weights), 2340);
        assert_eq!(offset_of!(SliceParameters, cabac_init_idc), 3118);
        assert_eq!(offset_of!(SliceParameters, slice_beta_offset_div2), 3122);
    }

    /// The bit fields as a C compiler filled them with the same values.
    #[test]
    fn bit_fields_are_those_of_c() {
        let sequence = Sequence::new(Profile::High, &MODE, 20_000).unwrap();
        let parameters = SequenceH264::new(&sequence, 20_000);
        assert_eq!(parameters.seq_fields, 0x4125);
        assert_eq!(parameters.vui_fields, 0x8f7e);
        assert_eq!(
            (parameters.width_in_mbs, parameters.height_in_mbs),
            (120, 68)
        );
        assert_eq!((parameters.crop_right, parameters.crop_bottom), (0, 4));
        let idr = h264::Picture {
            number: 0,
            idr_id: 1,
        };
        let none = PictureH264::NONE;
        let fields = PictureParameters::new(&sequence, &idr, none, none, 7).pic_fields;
        assert_eq!(fields, 0x30b);
    }

    #[test]
    fn the_rate_control_buffers_two_frames() {
        let (bits, buffered, window) = rate(&MODE, 59_951);
        assert_eq!((bits, window), (59_951_000, 33));
        assert!(buffered.abs_diff(2_000_000) < 10, "{buffered}");
    }

    #[test]
    fn parameter_sets_are_looked_for_in_front_of_the_slice() {
        let complete = [
            &[0, 0, 0, 1, 0x67, 1][..],
            &[0, 0, 1, 0x68, 1],
            &[0, 0, 1, 0x65, 9, 9],
        ];
        assert!(has_parameter_sets(&complete.concat()));
        assert!(!has_parameter_sets(&complete[1..].concat()));
        assert!(!has_parameter_sets(
            &[complete[2], complete[0], complete[1]].concat()
        ));
        assert!(!has_parameter_sets(&[]));
    }

    /// Encodes generated pictures. Uses the GPU, shows and records nothing.
    #[test]
    #[ignore = "uses the GPU; set WSF_LIVE_GPU_TESTS=1"]
    fn gpu_encodes_h264() {
        if std::env::var("WSF_LIVE_GPU_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_GPU_TESTS=1 to use the GPU");
            return;
        }
        println!("{:?}", found().unwrap());
        let config = StreamConfig {
            codec: Codec::H264,
            chroma: Chroma::Yuv420,
            mode: MODE,
            max_bitrate_kbps: 20_000,
        };
        let mut encoder = VaEncoder::new(&config).unwrap();
        let mut sizes = Vec::new();
        for frame in 0..120_u32 {
            let stripes = |i: usize| ((i / 64) as u32 + frame) as u8;
            let picture = (0..nv12_len(MODE.width, MODE.height)).map(stripes);
            let request = EncodeRequest {
                frame,
                bitrate_kbps: if frame < 60 { 20_000 } else { 5_000 },
                refresh: match frame {
                    0 => Refresh::Keyframe,
                    40 => Refresh::From(38),
                    _ => Refresh::None,
                },
                acked: None,
            };
            let picture = Arc::new(Picture(picture.collect()));
            let encoded = encoder.encode(&picture, &request).unwrap();
            let encoded = encoded.expect("a frame for every picture");
            let keyframe = frame == 0 || frame == 40;
            assert_eq!(encoded.reference, (!keyframe).then(|| frame - 1));
            assert_eq!(has_parameter_sets(&encoded.data), keyframe, "{frame}");
            sizes.push(encoded.data.len());
        }
        println!("bytes per frame: {sizes:?}");
    }
}
