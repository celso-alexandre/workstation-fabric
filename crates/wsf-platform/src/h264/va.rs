//! The buffers of VA-API's H.264 decoder, declared by hand from `va/va.h` of
//! libva 2.23 (VA-API 1.23) and filled from a [`Plan`]. Compiled on every OS,
//! so that what peers send is tested everywhere up to the driver; only Linux
//! hands them to one (`linux/vaapi/decode.rs`). The field types have the same
//! sizes on every 64-bit system.

use wsf_core::Result;

use super::dpb::{Frame, Kept, Plan, Planned};
use super::syntax::{self, damage};

/// `VA_INVALID_SURFACE`, and `VA_INVALID_ID` of other objects.
pub const INVALID: u32 = u32::MAX;
// `VA_PICTURE_H264_*`
pub const NO_PICTURE: u32 = 1;
pub const SHORT_TERM: u32 = 8;
pub const LONG_TERM: u32 = 16;

/// Raster positions of the zigzag scans of 4x4 and 8x8 blocks (8.5.6):
/// VA-API takes scaling lists in raster order, streams bring them in
/// zigzag order.
const ZIGZAG_4X4: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
#[rustfmt::skip]
const ZIGZAG_8X8: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5,
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// `VAPictureH264`
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureH264 {
    pub surface: u32,
    pub frame_idx: u32,
    pub flags: u32,
    pub top_order: i32,
    pub bottom_order: i32,
    pub reserved: [u32; 4],
}

impl PictureH264 {
    pub const NONE: PictureH264 = PictureH264 {
        surface: INVALID,
        frame_idx: 0,
        flags: NO_PICTURE,
        top_order: 0,
        bottom_order: 0,
        reserved: [0; 4],
    };

    /// A frame kept for reference.
    fn kept(frame: &Frame, surfaces: &[u32]) -> PictureH264 {
        PictureH264 {
            surface: surface(surfaces, frame.surface),
            frame_idx: frame.frame_idx(),
            flags: match frame.kept {
                Kept::Short => SHORT_TERM,
                Kept::Long(_) => LONG_TERM,
            },
            top_order: frame.poc[0],
            bottom_order: frame.poc[1],
            reserved: [0; 4],
        }
    }
}

/// The decoder's surface `index`; `INVALID`, which the driver refuses, for
/// an index a plan never gives.
fn surface(surfaces: &[u32], index: usize) -> u32 {
    surfaces.get(index).copied().unwrap_or(INVALID)
}

/// `VAPictureParameterBufferH264`
#[repr(C)]
#[derive(Debug)]
pub struct PictureParameters {
    pub current: PictureH264,
    pub references: [PictureH264; 16],
    pub width_in_mbs_minus1: u16,
    pub height_in_mbs_minus1: u16,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub num_ref_frames: u8,
    pub seq_fields: u32,
    pub num_slice_groups_minus1: u8,
    pub slice_group_map_type: u8,
    pub slice_group_change_rate_minus1: u16,
    pub pic_init_qp_minus26: i8,
    pub pic_init_qs_minus26: i8,
    pub chroma_qp_index_offset: i8,
    pub second_chroma_qp_index_offset: i8,
    pub pic_fields: u32,
    pub frame_num: u16,
    pub reserved: [u32; 8],
}

/// `VAIQMatrixBufferH264`
#[repr(C)]
#[derive(Debug)]
pub struct IqMatrix {
    pub list4x4: [[u8; 16]; 6],
    pub list8x8: [[u8; 64]; 2],
    pub reserved: [u32; 4],
}

/// `VASliceParameterBufferH264`
#[repr(C)]
#[derive(Debug)]
pub struct SliceParameters {
    pub slice_data_size: u32,
    pub slice_data_offset: u32,
    pub slice_data_flag: u32,
    pub slice_data_bit_offset: u16,
    pub first_mb_in_slice: u16,
    pub slice_type: u8,
    pub direct_spatial_mv_pred_flag: u8,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub cabac_init_idc: u8,
    pub slice_qp_delta: i8,
    pub disable_deblocking_filter_idc: u8,
    pub slice_alpha_c0_offset_div2: i8,
    pub slice_beta_offset_div2: i8,
    pub list0: [PictureH264; 32],
    pub list1: [PictureH264; 32],
    pub luma_log2_weight_denom: u8,
    pub chroma_log2_weight_denom: u8,
    pub luma_weight_l0_flag: u8,
    pub luma_weight_l0: [i16; 32],
    pub luma_offset_l0: [i16; 32],
    pub chroma_weight_l0_flag: u8,
    pub chroma_weight_l0: [[i16; 2]; 32],
    pub chroma_offset_l0: [[i16; 2]; 32],
    /// List 1's weights, all zero without B slices.
    pub luma_weight_l1_flag: u8,
    pub luma_weight_l1: [i16; 32],
    pub luma_offset_l1: [i16; 32],
    pub chroma_weight_l1_flag: u8,
    pub chroma_weight_l1: [[i16; 2]; 32],
    pub chroma_offset_l1: [[i16; 2]; 32],
    pub reserved: [u32; 4],
}

/// The picture parameters. `surfaces` are the decoder's, by index.
pub fn picture(plan: &Plan, surfaces: &[u32]) -> PictureParameters {
    let (sps, pps, current) = (&*plan.sps, &*plan.pps, &plan.current);
    let mut references = [PictureH264::NONE; 16];
    for (slot, frame) in references.iter_mut().zip(&plan.refs) {
        *slot = PictureH264::kept(frame, surfaces);
    }
    let seq_fields = 1 // chroma_format_idc: 4:2:0
        | u32::from(sps.gaps_allowed) << 3
        | 1 << 4 // frame_mbs_only_flag
        | u32::from(sps.direct_8x8_inference) << 6
        // MinLumaBiPredSize8x8 (A.3.3.2), as FFmpeg sets it.
        | u32::from(sps.level_idc >= 31) << 7
        | (sps.log2_max_frame_num - 4) << 8
        | sps.poc_type << 12
        | (sps.log2_max_poc_lsb - 4) << 14
        | u32::from(sps.delta_pic_order_always_zero) << 18;
    let pic_fields = u32::from(pps.cabac)
        | u32::from(pps.weighted_pred) << 1
        | pps.weighted_bipred_idc << 2
        | u32::from(pps.transform_8x8_mode) << 4
        | u32::from(pps.constrained_intra_pred) << 6
        | u32::from(pps.bottom_field_pic_order_in_frame_present) << 7
        | u32::from(pps.deblocking_filter_control_present) << 8
        | u32::from(pps.redundant_pic_cnt_present) << 9
        | u32::from(current.reference) << 10;
    // Every value below was checked against its range when it was parsed.
    PictureParameters {
        current: PictureH264 {
            surface: surface(surfaces, current.surface),
            frame_idx: current.frame_num,
            flags: if current.reference { SHORT_TERM } else { 0 },
            top_order: current.poc[0],
            bottom_order: current.poc[1],
            reserved: [0; 4],
        },
        references,
        width_in_mbs_minus1: (sps.width_mbs - 1) as u16,
        height_in_mbs_minus1: (sps.height_mbs - 1) as u16,
        bit_depth_luma_minus8: 0,
        bit_depth_chroma_minus8: 0,
        num_ref_frames: sps.max_num_ref_frames as u8,
        seq_fields,
        num_slice_groups_minus1: 0,
        slice_group_map_type: 0,
        slice_group_change_rate_minus1: 0,
        pic_init_qp_minus26: pps.pic_init_qp_minus26 as i8,
        pic_init_qs_minus26: pps.pic_init_qs_minus26 as i8,
        chroma_qp_index_offset: pps.chroma_qp_index_offset as i8,
        second_chroma_qp_index_offset: pps.second_chroma_qp_index_offset as i8,
        pic_fields,
        frame_num: current.frame_num as u16,
        reserved: [0; 8],
    }
}

/// The scaling lists in raster order.
pub fn matrix(plan: &Plan) -> IqMatrix {
    let lists = syntax::lists(&plan.sps, &plan.pps);
    let mut matrix = IqMatrix {
        list4x4: [[0; 16]; 6],
        list8x8: [[0; 64]; 2],
        reserved: [0; 4],
    };
    for (raster, list) in matrix.list4x4.iter_mut().zip(&lists) {
        for (i, &at) in ZIGZAG_4X4.iter().enumerate() {
            raster[at] = list[i];
        }
    }
    for (raster, list) in matrix.list8x8.iter_mut().zip(&lists[6..]) {
        for (i, &at) in ZIGZAG_8X8.iter().enumerate() {
            raster[at] = list[i];
        }
    }
    matrix
}

/// The parameters of one slice, whose unit is the slice data buffer.
pub fn slice(planned: &Planned, surfaces: &[u32]) -> Result<SliceParameters> {
    let header = &planned.header;
    let mut list0 = [PictureH264::NONE; 32];
    for (slot, frame) in list0.iter_mut().zip(&planned.list0) {
        *slot = PictureH264::kept(frame, surfaces);
    }
    let first_mb = u16::try_from(header.first_mb)
        .map_err(|_| damage("a slice that VA-API cannot address (first_mb_in_slice)"))?;
    let mut parameters = SliceParameters {
        // At most 16 MiB a frame.
        slice_data_size: planned.nal.len() as u32,
        slice_data_offset: 0,
        // `VA_SLICE_DATA_FLAG_ALL`
        slice_data_flag: 0,
        // At most 8 + 8 * MAX_HEADER.
        slice_data_bit_offset: header.data_bit_offset as u16,
        first_mb_in_slice: first_mb,
        slice_type: header.slice_type,
        direct_spatial_mv_pred_flag: 0,
        num_ref_idx_l0_active_minus1: header.num_ref_idx_l0_active.saturating_sub(1) as u8,
        num_ref_idx_l1_active_minus1: 0,
        cabac_init_idc: header.cabac_init_idc as u8,
        slice_qp_delta: header.slice_qp_delta as i8,
        disable_deblocking_filter_idc: header.disable_deblocking_filter_idc as u8,
        slice_alpha_c0_offset_div2: header.slice_alpha_c0_offset_div2 as i8,
        slice_beta_offset_div2: header.slice_beta_offset_div2 as i8,
        list0,
        list1: [PictureH264::NONE; 32],
        luma_log2_weight_denom: 0,
        chroma_log2_weight_denom: 0,
        luma_weight_l0_flag: 0,
        luma_weight_l0: [0; 32],
        luma_offset_l0: [0; 32],
        chroma_weight_l0_flag: 0,
        chroma_weight_l0: [[0; 2]; 32],
        chroma_offset_l0: [[0; 2]; 32],
        luma_weight_l1_flag: 0,
        luma_weight_l1: [0; 32],
        luma_offset_l1: [0; 32],
        chroma_weight_l1_flag: 0,
        chroma_weight_l1: [[0; 2]; 32],
        chroma_offset_l1: [[0; 2]; 32],
        reserved: [0; 4],
    };
    if let Some(weights) = &header.weights {
        let p = &mut parameters;
        p.luma_log2_weight_denom = weights.luma_log2_denom;
        p.chroma_log2_weight_denom = weights.chroma_log2_denom;
        p.luma_weight_l0_flag = weights.luma_given.into();
        p.chroma_weight_l0_flag = weights.chroma_given.into();
        for i in 0..32 {
            [p.luma_weight_l0[i], p.luma_offset_l0[i]] = weights.luma[i];
            for j in 0..2 {
                [p.chroma_weight_l0[i][j], p.chroma_offset_l0[i][j]] = weights.chroma[i][j];
            }
        }
    }
    Ok(parameters)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::dpb::Stream;
    use crate::h264::syntax::Marking;
    use crate::h264::syntax::tests::{Head, Pic, Seq};
    use std::mem::{offset_of, size_of};

    /// Sizes and offsets that gcc 15 printed on x86_64 for `va/va.h` of
    /// libva 2.23.
    #[test]
    fn structs_are_laid_out_as_in_c() {
        assert_eq!(size_of::<PictureH264>(), 36);
        assert_eq!(offset_of!(PictureH264, frame_idx), 4);
        assert_eq!(offset_of!(PictureH264, flags), 8);
        assert_eq!(offset_of!(PictureH264, top_order), 12);
        assert_eq!(offset_of!(PictureH264, bottom_order), 16);
        assert_eq!(offset_of!(PictureH264, reserved), 20);

        type P = PictureParameters;
        assert_eq!(size_of::<P>(), 672);
        assert_eq!(offset_of!(P, references), 36);
        assert_eq!(offset_of!(P, width_in_mbs_minus1), 612);
        assert_eq!(offset_of!(P, height_in_mbs_minus1), 614);
        assert_eq!(offset_of!(P, bit_depth_luma_minus8), 616);
        assert_eq!(offset_of!(P, bit_depth_chroma_minus8), 617);
        assert_eq!(offset_of!(P, num_ref_frames), 618);
        assert_eq!(offset_of!(P, seq_fields), 620);
        assert_eq!(offset_of!(P, num_slice_groups_minus1), 624);
        assert_eq!(offset_of!(P, slice_group_map_type), 625);
        assert_eq!(offset_of!(P, slice_group_change_rate_minus1), 626);
        assert_eq!(offset_of!(P, pic_init_qp_minus26), 628);
        assert_eq!(offset_of!(P, pic_init_qs_minus26), 629);
        assert_eq!(offset_of!(P, chroma_qp_index_offset), 630);
        assert_eq!(offset_of!(P, second_chroma_qp_index_offset), 631);
        assert_eq!(offset_of!(P, pic_fields), 632);
        assert_eq!(offset_of!(P, frame_num), 636);
        assert_eq!(offset_of!(P, reserved), 640);

        assert_eq!(size_of::<IqMatrix>(), 240);
        assert_eq!(offset_of!(IqMatrix, list8x8), 96);
        assert_eq!(offset_of!(IqMatrix, reserved), 224);

        type S = SliceParameters;
        assert_eq!(size_of::<S>(), 3128);
        assert_eq!(offset_of!(S, slice_data_offset), 4);
        assert_eq!(offset_of!(S, slice_data_flag), 8);
        assert_eq!(offset_of!(S, slice_data_bit_offset), 12);
        assert_eq!(offset_of!(S, first_mb_in_slice), 14);
        assert_eq!(offset_of!(S, slice_type), 16);
        assert_eq!(offset_of!(S, direct_spatial_mv_pred_flag), 17);
        assert_eq!(offset_of!(S, num_ref_idx_l0_active_minus1), 18);
        assert_eq!(offset_of!(S, num_ref_idx_l1_active_minus1), 19);
        assert_eq!(offset_of!(S, cabac_init_idc), 20);
        assert_eq!(offset_of!(S, slice_qp_delta), 21);
        assert_eq!(offset_of!(S, disable_deblocking_filter_idc), 22);
        assert_eq!(offset_of!(S, slice_alpha_c0_offset_div2), 23);
        assert_eq!(offset_of!(S, slice_beta_offset_div2), 24);
        assert_eq!(offset_of!(S, list0), 28);
        assert_eq!(offset_of!(S, list1), 1180);
        assert_eq!(offset_of!(S, luma_log2_weight_denom), 2332);
        assert_eq!(offset_of!(S, chroma_log2_weight_denom), 2333);
        assert_eq!(offset_of!(S, luma_weight_l0_flag), 2334);
        assert_eq!(offset_of!(S, luma_weight_l0), 2336);
        assert_eq!(offset_of!(S, luma_offset_l0), 2400);
        assert_eq!(offset_of!(S, chroma_weight_l0_flag), 2464);
        assert_eq!(offset_of!(S, chroma_weight_l0), 2466);
        assert_eq!(offset_of!(S, chroma_offset_l0), 2594);
        assert_eq!(offset_of!(S, luma_weight_l1_flag), 2722);
        assert_eq!(offset_of!(S, luma_weight_l1), 2724);
        assert_eq!(offset_of!(S, luma_offset_l1), 2788);
        assert_eq!(offset_of!(S, chroma_weight_l1_flag), 2852);
        assert_eq!(offset_of!(S, chroma_weight_l1), 2854);
        assert_eq!(offset_of!(S, chroma_offset_l1), 2982);
        assert_eq!(offset_of!(S, reserved), 3112);

        // `VA_INVALID_SURFACE` and the flags, as the headers define them.
        assert_eq!(
            (INVALID, NO_PICTURE, SHORT_TERM, LONG_TERM),
            (u32::MAX, 1, 8, 16)
        );
    }

    /// A stream of `units` per frame through a new decoder state.
    fn plans(frames: &[Vec<Vec<u8>>]) -> Vec<Plan> {
        let mut stream = Stream::default();
        let frame = |units: &Vec<Vec<u8>>| {
            let data: Vec<u8> = units
                .iter()
                .flat_map(|u| [&[0, 0, 0, 1][..], u].concat())
                .collect();
            stream.frame(&data).unwrap()
        };
        frames.iter().map(frame).collect()
    }

    /// The bit fields with the values that a C program set in the unions of
    /// `VAPictureParameterBufferH264` before it printed them.
    #[test]
    fn bit_fields_are_those_of_c() {
        let surfaces: Vec<u32> = (100..120).collect();
        // gaps, direct_8x8, level 4.0, log2_max_frame_num 16, order counts of
        // type 2 (the C program also set log2_max_pic_order_cnt_lsb_minus4 5
        // and delta_pic_order_always_zero_flag, which type 2 does not have;
        // they are added below), and CABAC, weighted prediction, bipred 2,
        // 8x8 transform, constrained intra, bottom field order present,
        // deblocking control, redundant counts, a reference picture.
        let seq = Seq {
            gaps: true,
            log2_frame_num: 16,
            poc_type: 2,
            ..Seq::default()
        };
        let pic = Pic {
            cabac: true,
            weighted: true,
            bipred_idc: 2,
            bottom_present: true,
            deblocking: true,
            redundant: true,
            extension: Some((true, None)),
            ..Pic::default()
        };
        let idr = Head::default().write(&seq, &pic).0;
        let plan = &plans(&[vec![seq.sps(), pic.pps(), idr]])[0];
        let mut parameters = picture(plan, &surfaces);
        // log2_max_pic_order_cnt_lsb_minus4 5, delta_pic_order_always_zero.
        parameters.seq_fields |= 5 << 14 | 1 << 18;
        assert_eq!(parameters.seq_fields, 0x56cd9);
        // constrained_intra_pred_flag, which the writer leaves out.
        assert_eq!(parameters.pic_fields | 1 << 6, 0x7db);

        let seq = Seq {
            log2_frame_num: 8,
            log2_poc_lsb: 8,
            ..Seq::default()
        };
        let pic = Pic {
            cabac: true,
            deblocking: true,
            extension: Some((true, None)),
            ..Pic::default()
        };
        let p = Head::p(1).write(&seq, &pic).0;
        let idr = Head::default().write(&seq, &pic).0;
        let plan = &plans(&[vec![seq.sps(), pic.pps(), idr], vec![p]])[1];
        let parameters = picture(plan, &surfaces);
        // The C program had no direct_8x8_inference_flag, nor level 4.0.
        assert_eq!(parameters.seq_fields & !(1 << 6 | 1 << 7), 0x10411);
        // Nor a reference picture.
        assert_eq!(parameters.pic_fields & !(1 << 10), 0x111);
        assert_eq!(parameters.pic_init_qp_minus26, 2);
        assert_eq!(parameters.pic_init_qs_minus26, -3);
        assert_eq!(
            (
                parameters.chroma_qp_index_offset,
                parameters.second_chroma_qp_index_offset
            ),
            (1, -2)
        );
        assert_eq!(
            (
                parameters.width_in_mbs_minus1,
                parameters.height_in_mbs_minus1
            ),
            (3, 1)
        );
        assert_eq!((parameters.num_ref_frames, parameters.frame_num), (4, 1));
        // The IDR picture before, kept as a short-term frame.
        let idr = PictureH264 {
            surface: 100,
            frame_idx: 0,
            flags: SHORT_TERM,
            top_order: 0,
            bottom_order: 0,
            reserved: [0; 4],
        };
        assert_eq!(parameters.references[0], idr);
        assert_eq!(parameters.references[1], PictureH264::NONE);
        let current = PictureH264 {
            surface: 101,
            frame_idx: 1,
            top_order: 2,
            bottom_order: 2,
            ..idr
        };
        assert_eq!(parameters.current, current);
    }

    /// Scaling lists in raster order: the zigzag scan of 8.5.6 (figure 8-8)
    /// read back from a list whose values count up in scan order.
    #[test]
    fn scaling_lists_reach_va_api_in_raster_order() {
        let counting = |size: usize| Some([vec![-7], vec![1; size - 1]].concat());
        let seq = Seq {
            scaling: Some(vec![
                counting(16),
                None,
                None,
                None,
                None,
                None,
                counting(64),
                None,
            ]),
            ..Seq::default()
        };
        let pic = Pic::default();
        let idr = Head::default().write(&seq, &pic).0;
        let plan = &plans(&[vec![seq.sps(), pic.pps(), idr.clone()]])[0];
        let matrix = matrix(plan);
        // Rows of the 4x4 block: the scan goes right, down-left, down, ...
        #[rustfmt::skip]
        let rows = [
            1, 2, 6, 7,
            3, 5, 8, 13,
            4, 9, 12, 14,
            10, 11, 15, 16,
        ];
        assert_eq!(matrix.list4x4[0], rows);
        // Lists 1 and 2 repeat list 0; 3 is the default for inter blocks,
        // which is symmetric.
        assert_eq!(matrix.list4x4[2], rows);
        #[rustfmt::skip]
        let inter = [10, 14, 20, 24, 14, 20, 24, 27, 20, 24, 27, 30, 24, 27, 30, 34];
        assert_eq!(matrix.list4x4[3], inter);
        // The first two rows of the 8x8 block, and the last.
        let row = |y: usize| &matrix.list8x8[0][y * 8..][..8];
        assert_eq!(row(0), [1, 2, 6, 7, 15, 16, 28, 29]);
        assert_eq!(row(1), [3, 5, 8, 14, 17, 27, 30, 43]);
        assert_eq!(row(7), [36, 37, 49, 50, 58, 59, 63, 64]);
        // Without lists: flat.
        let plan = &plans(&[vec![Seq::default().sps(), pic.pps(), idr]])[0];
        assert_eq!(super::matrix(plan).list8x8, [[16; 64]; 2]);
    }

    /// A P slice with a long-term reference, weights and a list
    /// modification, as VA-API gets it.
    #[test]
    fn slices_carry_their_list_and_weights() {
        let surfaces: Vec<u32> = (40..60).collect();
        let seq = Seq::default();
        let pic = Pic {
            weighted: true,
            deblocking: true,
            ..Pic::default()
        };
        let long = Head {
            marking: Marking::Idr { long_term: true },
            ..Head::default()
        };
        let p1 = Head::p(1);
        let p2 = Head {
            num_active: Some(2),
            // The long-term frame first.
            modifications: Some(vec![(2, 0)]),
            weights: vec![(Some([-3, 7]), None), (None, Some([1, -2, 3, -4]))],
            deblocking: (2, -6, 5),
            qp_delta: -9,
            ..Head::p(2)
        };
        let unit = |head: &Head| head.write(&seq, &pic).0;
        let plan = &plans(&[
            vec![seq.sps(), pic.pps(), unit(&long)],
            vec![unit(&p1)],
            vec![unit(&p2)],
        ])[2];
        let planned = &plan.slices[0];
        let parameters = slice(planned, &surfaces).unwrap();
        let (unit, bits) = p2.write(&seq, &pic);
        assert_eq!(parameters.slice_data_size as usize, unit.len());
        assert_eq!(parameters.slice_data_bit_offset as u32, 8 + bits);
        assert_eq!(
            (
                parameters.slice_type,
                parameters.num_ref_idx_l0_active_minus1
            ),
            (0, 1)
        );
        assert_eq!(
            (
                parameters.slice_qp_delta,
                parameters.disable_deblocking_filter_idc,
                parameters.slice_alpha_c0_offset_div2,
                parameters.slice_beta_offset_div2
            ),
            (-9, 2, -6, 5)
        );
        // The IDR picture is long-term 0 on surface 0; frame 1 short-term on 1.
        let long = PictureH264 {
            surface: 40,
            frame_idx: 0,
            flags: LONG_TERM,
            top_order: 0,
            bottom_order: 0,
            reserved: [0; 4],
        };
        let short = PictureH264 {
            surface: 41,
            frame_idx: 1,
            flags: SHORT_TERM,
            top_order: 2,
            bottom_order: 2,
            reserved: [0; 4],
        };
        assert_eq!(parameters.list0[..3], [long, short, PictureH264::NONE]);
        assert!(parameters.list1.iter().all(|p| *p == PictureH264::NONE));
        assert_eq!(
            (
                parameters.luma_log2_weight_denom,
                parameters.chroma_log2_weight_denom
            ),
            (5, 4)
        );
        assert_eq!(
            (
                parameters.luma_weight_l0_flag,
                parameters.chroma_weight_l0_flag
            ),
            (1, 1)
        );
        assert_eq!(parameters.luma_weight_l0[..2], [-3, 32]);
        assert_eq!(parameters.luma_offset_l0[..2], [7, 0]);
        assert_eq!(parameters.chroma_weight_l0[..2], [[16, 16], [1, 3]]);
        assert_eq!(parameters.chroma_offset_l0[..2], [[0, 0], [-2, -4]]);
        let picture = picture(plan, &surfaces);
        assert_eq!(picture.references[..2], [long, short]);
    }
}
