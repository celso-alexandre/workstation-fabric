//! NVIDIA's H.264 parser as the oracle of `h264::dpb` (D47). Both read the
//! same streams of NVENC; what NVIDIA's parser hands its decoder for each
//! picture (`CUVIDPICPARAMS`) is compared with the plan of `h264::dpb`. Only
//! the parser runs, no decoder. Gated: it needs NVIDIA's driver.

use std::ffi::{c_int, c_uint, c_ulong, c_void};
use std::mem::{offset_of, size_of};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::Arc;

use wsf_core::video::{Chroma, Codec, DisplayMode, EncodeRequest, Encoder, Refresh, StreamConfig};

use super::{CODEC_H264, Cuvid, END_OF_PICTURE, Packet, ParserParams, TIMESTAMP, VideoFormat};
use crate::convert::test_picture;
use crate::h264::dpb::{Kept, Plan, Stream};
use crate::h264::va;
use crate::linux::cuda::Context;
use crate::linux::library::Blank;
use crate::linux::nvenc::NvEncoder;
use crate::linux::pipewire;

/// `CUVIDH264DPBENTRY`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct DpbEntry {
    pic_idx: c_int,
    frame_idx: c_int,
    is_long_term: c_int,
    not_existing: c_int,
    /// 0 unused, 1 top, 2 bottom, 3 both fields.
    used_for_reference: c_int,
    field_order_cnt: [c_int; 2],
}

/// The start of `CUVIDH264PICPARAMS`, up to its scaling matrices. Only read
/// through the parser's pointer, never made.
#[repr(C)]
struct H264Params {
    log2_max_frame_num_minus4: c_int,
    pic_order_cnt_type: c_int,
    /// `log2_max_pic_order_cnt_lsb_minus4` to `direct_8x8_inference_flag`.
    sps: [c_int; 4],
    num_ref_frames: c_int,
    /// `residual_colour_transform_flag`, the bit depths and
    /// `qpprime_y_zero_transform_bypass_flag`.
    bytes: [u8; 4],
    entropy_coding_mode_flag: c_int,
    pic_order_present_flag: c_int,
    num_ref_idx_l0_active_minus1: c_int,
    /// `num_ref_idx_l1_active_minus1` to
    /// `redundant_pic_cnt_present_flag`.
    pps: [c_int; 6],
    transform_8x8_mode_flag: c_int,
    /// `MbaffFrameFlag` to `second_chroma_qp_index_offset`.
    more: [c_int; 4],
    ref_pic_flag: c_int,
    frame_num: c_int,
    curr_field_order_cnt: [c_int; 2],
    dpb: [DpbEntry; 16],
    /// Raster order, as VA-API's.
    weight_scale_4x4: [[u8; 16]; 6],
    weight_scale_8x8: [[u8; 64]; 2],
}

/// The start of `CUVIDPICPARAMS`, up to its H.264 part.
#[repr(C)]
struct PicParams {
    pic_width_in_mbs: c_int,
    frame_height_in_mbs: c_int,
    curr_pic_idx: c_int,
    field_pic_flag: c_int,
    bottom_field_flag: c_int,
    second_field: c_int,
    bitstream_data_len: c_uint,
    bitstream_data: *const u8,
    num_slices: c_uint,
    slice_data_offsets: *const c_uint,
    ref_pic_flag: c_int,
    intra_pic_flag: c_int,
    reserved: [c_uint; 30],
    h264: H264Params,
}

/// What both parsers say of one picture.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    frame_num: i32,
    poc: [i32; 2],
    reference: bool,
    intra: bool,
    slices: u32,
    /// `log2_max_frame_num_minus4`, `pic_order_cnt_type`, `num_ref_frames`,
    /// `entropy_coding_mode_flag`, `transform_8x8_mode_flag` and
    /// `num_ref_idx_l0_active_minus1` of the picture parameter set.
    sets: [i32; 6],
    /// `FrameIdx`, long-term, made up for a gap, order counts; sorted.
    dpb: Vec<(i32, bool, bool, [i32; 2])>,
    scaling: ([[u8; 16]; 6], [[u8; 64]; 2]),
}

impl Seen {
    fn nvidia(params: &PicParams) -> Seen {
        let h = &params.h264;
        let mut dpb: Vec<_> = (h.dpb.iter())
            .filter(|e| e.used_for_reference != 0 || e.not_existing != 0)
            .map(|e| {
                let order = e.field_order_cnt;
                (e.frame_idx, e.is_long_term != 0, e.not_existing != 0, order)
            })
            .collect();
        dpb.sort();
        Seen {
            frame_num: h.frame_num,
            poc: h.curr_field_order_cnt,
            reference: params.ref_pic_flag != 0,
            intra: params.intra_pic_flag != 0,
            slices: params.num_slices,
            sets: [
                h.log2_max_frame_num_minus4,
                h.pic_order_cnt_type,
                h.num_ref_frames,
                h.entropy_coding_mode_flag,
                h.transform_8x8_mode_flag,
                h.num_ref_idx_l0_active_minus1,
            ],
            dpb,
            scaling: (h.weight_scale_4x4, h.weight_scale_8x8),
        }
    }

    fn ours(plan: &Plan) -> Seen {
        let (sps, pps) = (&plan.sps, &plan.pps);
        let mut dpb: Vec<_> = (plan.refs.iter())
            .map(|f| {
                let long = matches!(f.kept, Kept::Long(_));
                (f.frame_idx() as i32, long, f.non_existing, f.poc)
            })
            .collect();
        dpb.sort();
        let matrix = va::matrix(plan);
        Seen {
            frame_num: plan.current.frame_num as i32,
            poc: plan.current.poc,
            reference: plan.current.reference,
            intra: plan.slices.iter().all(|s| s.header.slice_type == 2),
            slices: plan.slices.len() as u32,
            sets: [
                sps.log2_max_frame_num as i32 - 4,
                sps.poc_type as i32,
                sps.max_num_ref_frames as i32,
                pps.cabac.into(),
                pps.transform_8x8_mode.into(),
                pps.num_ref_idx_l0_default as i32 - 1,
            ],
            dpb,
            scaling: (matrix.list4x4, matrix.list8x8),
        }
    }
}

unsafe extern "C" fn on_sequence(_: *mut c_void, format: *mut VideoFormat) -> c_int {
    // SAFETY: the parser's format, valid during the call.
    let surfaces = unsafe { format.as_ref() }.map_or(1, |f| f.min_num_decode_surfaces.max(1));
    surfaces.into()
}

unsafe extern "C" fn on_decode(data: *mut c_void, params: *mut c_void) -> c_int {
    let read = AssertUnwindSafe(|| {
        // SAFETY: the list that `nvidia` handed to the parser, used by
        // nothing else during the call, and the parser's parameters, valid
        // during it.
        let (seen, params) =
            unsafe { (&mut *data.cast::<Vec<Seen>>(), &*params.cast::<PicParams>()) };
        seen.push(Seen::nvidia(params));
    });
    catch_unwind(read).is_ok().into()
}

/// What NVIDIA's parser hands its decoder for each picture of `frames`.
fn nvidia(frames: &[&[u8]]) -> Vec<Seen> {
    let cuvid = Cuvid::get().unwrap();
    let (context, _) = Context::new().unwrap();
    let _current = context.push().unwrap();
    let mut seen: Box<Vec<Seen>> = Box::default();
    let mut params = ParserParams::blank();
    params.codec = CODEC_H264;
    params.max_num_decode_surfaces = 1;
    params.max_display_delay = 0;
    params.user_data = ptr::from_mut(&mut *seen).cast();
    params.sequence = Some(on_sequence);
    params.decode = Some(on_decode);
    let mut parser = ptr::null_mut();
    // SAFETY: the parameters live through the call; the list they point to
    // lives until the parser is destroyed below.
    let result = unsafe { (cuvid.cuvidCreateVideoParser)(&mut parser, &mut params) };
    assert_eq!(result, 0, "no parser");
    for (n, frame) in frames.iter().enumerate() {
        let mut packet = Packet {
            flags: END_OF_PICTURE | TIMESTAMP,
            payload_size: frame.len() as c_ulong,
            payload: frame.as_ptr(),
            timestamp: n as i64,
        };
        // SAFETY: our parser; the packet and its data live through the call.
        let result = unsafe { (cuvid.cuvidParseVideoData)(parser, &mut packet) };
        assert_eq!(result, 0, "frame {n}");
        assert_eq!(seen.len(), n + 1, "one picture for frame {n}");
    }
    // SAFETY: our parser, used for the last time.
    unsafe { (cuvid.cuvidDestroyVideoParser)(parser) };
    *seen
}

/// Sizes and offsets that gcc 15 printed on x86_64 for dynlink_cuviddec.h
/// of nv-codec-headers n12.0.16.1 (commit 451da996).
#[test]
fn structs_are_laid_out_as_in_c() {
    assert_eq!(size_of::<DpbEntry>(), 28);
    assert_eq!(offset_of!(DpbEntry, frame_idx), 4);
    assert_eq!(offset_of!(DpbEntry, is_long_term), 8);
    assert_eq!(offset_of!(DpbEntry, not_existing), 12);
    assert_eq!(offset_of!(DpbEntry, used_for_reference), 16);
    assert_eq!(offset_of!(DpbEntry, field_order_cnt), 20);
    assert_eq!(offset_of!(H264Params, pic_order_cnt_type), 4);
    assert_eq!(offset_of!(H264Params, num_ref_frames), 24);
    assert_eq!(offset_of!(H264Params, entropy_coding_mode_flag), 32);
    assert_eq!(offset_of!(H264Params, num_ref_idx_l0_active_minus1), 40);
    assert_eq!(offset_of!(H264Params, transform_8x8_mode_flag), 68);
    assert_eq!(offset_of!(H264Params, ref_pic_flag), 88);
    assert_eq!(offset_of!(H264Params, frame_num), 92);
    assert_eq!(offset_of!(H264Params, curr_field_order_cnt), 96);
    assert_eq!(offset_of!(H264Params, dpb), 104);
    assert_eq!(offset_of!(H264Params, weight_scale_4x4), 552);
    assert_eq!(offset_of!(H264Params, weight_scale_8x8), 648);
    // The real struct is 984 bytes; this is its start.
    assert!(size_of::<H264Params>() <= 984);
    assert_eq!(offset_of!(PicParams, curr_pic_idx), 8);
    assert_eq!(offset_of!(PicParams, bitstream_data_len), 24);
    assert_eq!(offset_of!(PicParams, bitstream_data), 32);
    assert_eq!(offset_of!(PicParams, num_slices), 40);
    assert_eq!(offset_of!(PicParams, slice_data_offsets), 48);
    assert_eq!(offset_of!(PicParams, ref_pic_flag), 56);
    assert_eq!(offset_of!(PicParams, intra_pic_flag), 60);
    assert_eq!(offset_of!(PicParams, h264), 184);
    assert!(size_of::<PicParams>() <= 4280);
}

/// 60 frames of NVENC at 1280x720 with a keyframe at 0, and at `refresh`
/// what the source sends there.
fn nvenc(refresh: (u32, Refresh)) -> Vec<(u32, Vec<u8>, Option<u32>)> {
    let (width, height) = (1280, 720);
    let config = StreamConfig {
        codec: Codec::H264,
        chroma: Chroma::Yuv420,
        mode: DisplayMode {
            width,
            height,
            refresh_mhz: 60_000,
            scale_milli: 1000,
        },
        max_bitrate_kbps: 20_000,
    };
    let mut encoder = NvEncoder::new(&config).unwrap();
    (0..60)
        .map(|n| {
            let request = EncodeRequest {
                frame: n,
                bitrate_kbps: 20_000,
                refresh: match n {
                    0 => Refresh::Keyframe,
                    n if n == refresh.0 => refresh.1,
                    _ => Refresh::None,
                },
                acked: None,
            };
            let picture = Arc::new(pipewire::Picture(test_picture(width, height, n)));
            let encoded = encoder.encode(&picture, &request).unwrap().unwrap();
            (n, encoded.data, encoded.reference)
        })
        .collect()
}

/// NVENC's streams through NVIDIA's parser and through `h264::dpb`: for
/// every picture the same frame_num, order counts, reference flag, slices,
/// parameter sets, scaling lists and frames kept, with those made up for a
/// gap. One stream has a keyframe in the middle; the other the refresh of
/// D44 (frame 39 never given, frame 40 predicted from 38), whose list 0
/// must start with the picture of frame 38. Uses the GPU's driver; shows
/// and records nothing.
#[test]
#[ignore = "uses NVIDIA's driver; set WSF_LIVE_GPU_TESTS=1"]
fn gpu_nvidia_parser_agrees() {
    if std::env::var("WSF_LIVE_GPU_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set WSF_LIVE_GPU_TESTS=1 to use the GPU");
        return;
    }
    for (name, refresh, lost) in [
        ("keyframe at 30", (30, Refresh::Keyframe), None),
        ("refresh from 38 at 40", (40, Refresh::From(38)), Some(39)),
    ] {
        let stream = nvenc(refresh);
        let given: Vec<_> = (stream.iter())
            .filter(|(n, _, _)| Some(*n) != lost)
            .collect();
        let frames: Vec<&[u8]> = given.iter().map(|(_, data, _)| data.as_slice()).collect();
        let theirs = nvidia(&frames);
        let mut ours = Stream::default();
        let mut surfaces = Vec::new();
        let mut gaps = 0;
        for ((n, _, reference), (data, nvidia)) in given.iter().zip(frames.iter().zip(&theirs)) {
            let plan = ours
                .frame(data)
                .unwrap_or_else(|e| panic!("{name}, frame {n}: {e}"));
            let seen = Seen::ours(&plan);
            gaps += seen.dpb.iter().filter(|e| e.2).count();
            if *n == 0 {
                let slice = &plan.slices[0].header;
                println!(
                    "{name}: log2_max_frame_num_minus4, pic_order_cnt_type, num_ref_frames, CABAC, 8x8 transform, num_ref_idx_l0_default_active_minus1: {:?}; header of the IDR slice {} bits",
                    seen.sets, slice.data_bit_offset
                );
            }
            println!(
                "{name}, frame {n}: frame_num {}, order {:?}, {} slice(s), kept {:?}",
                seen.frame_num, seen.poc, seen.slices, seen.dpb
            );
            assert_eq!(&seen, nvidia, "{name}, frame {n}");
            surfaces.push((*n, plan.current.surface, plan.current.frame_num));
            // The refresh predicts from the frame it names (D44).
            if refresh.1 != Refresh::Keyframe && *n == refresh.0 {
                assert_eq!(*reference, Some(38));
                let first = plan.slices[0].list0[0];
                let named = surfaces.iter().find(|(given, _, _)| *given == 38);
                let &(_, surface, frame_num) = named.unwrap();
                assert_eq!((first.surface, first.frame_num), (surface, frame_num));
                assert!(!first.non_existing);
                println!("{name}: list 0 of frame {n} starts with frame 38 ({first:?})");
            }
        }
        println!(
            "{name}: {} pictures agree, {gaps} entries made up for gaps",
            theirs.len()
        );
    }
}
