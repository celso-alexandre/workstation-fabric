//! Parameter sets and slice headers of H.264 streams from peers (ITU-T H.264,
//! 7.3 and 7.4), for decoders that leave parsing to the application (VA-API,
//! D47). Frames of 8-bit 4:2:0 with I and P slices only; everything else is
//! refused as damage. Every value is read with its range checked, and nothing
//! is read past the end of a unit.

use std::sync::Arc;

use wsf_core::{Error, Result};

use crate::picture::{Area, Color, MAX_SIDE, Matrix};

/// The most frames a sequence keeps for reference.
pub const MAX_REFS: u32 = 16;
/// The most escaped bytes read for one slice header. The largest weight
/// table, list modification and marking stay under 2 KiB, and VA-API counts
/// the bits of a header in 16 bits.
pub const MAX_HEADER: usize = 4096;
/// The most memory management operations in one slice: two for each kept
/// frame and a few more.
pub const MAX_MMCO: usize = 2 * MAX_REFS as usize + 4;
const MAX_SPS: u32 = 31;
const MAX_PPS: u32 = 255;
/// Macroblocks along one side of the largest picture.
const MAX_MBS: u32 = MAX_SIDE / 16;
const MAX_I32: i32 = i32::MAX;

/// What is wrong with a frame from a peer.
pub fn damage(what: impl std::fmt::Display) -> Error {
    Error::Video(format!("H.264 from the peer: {what}"))
}

/// The payload of a unit without its emulation prevention bytes (7.4.1), at
/// most `limit` escaped bytes of it.
fn unescape(escaped: &[u8], limit: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(escaped.len().min(limit));
    let mut zeros = 0;
    for &byte in escaped.iter().take(limit) {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// Reads bits, the first one highest.
pub struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, at: 0 }
    }

    /// Bits read so far.
    pub fn position(&self) -> usize {
        self.at
    }

    fn bit(&mut self) -> Result<u32> {
        let byte = self.data.get(self.at / 8);
        let byte = byte.ok_or_else(|| damage("a unit that ends too early"))?;
        let bit = byte >> (7 - self.at % 8) & 1;
        self.at += 1;
        Ok(bit.into())
    }

    /// `u(n)`, at most 32 bits.
    pub fn bits(&mut self, count: u32) -> Result<u32> {
        (0..count).try_fold(0, |value: u32, _| Ok(value << 1 | self.bit()?))
    }

    pub fn flag(&mut self) -> Result<bool> {
        Ok(self.bit()? == 1)
    }

    /// `ue(v)`, at most `max`.
    pub fn ue(&mut self, max: u32, what: &str) -> Result<u32> {
        let out_of_range = || damage(format!("{what} out of range"));
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return Err(out_of_range());
            }
        }
        let value = (1_u64 << zeros) - 1 + u64::from(self.bits(zeros)?);
        u32::try_from(value)
            .ok()
            .filter(|value| *value <= max)
            .ok_or_else(out_of_range)
    }

    /// `se(v)`, from `min` to `max`.
    pub fn se(&mut self, min: i32, max: i32, what: &str) -> Result<i32> {
        let code = i64::from(self.ue(u32::MAX, what)?);
        let value = if code % 2 == 1 {
            (code + 1) / 2
        } else {
            -code / 2
        };
        i32::try_from(value)
            .ok()
            .filter(|value| (min..=max).contains(value))
            .ok_or_else(|| damage(format!("{what} out of range")))
    }

    /// Whether data comes before the stop bit, the last bit set (7.2).
    fn more_rbsp_data(&self) -> bool {
        let Some(last) = self.data.iter().rposition(|&byte| byte != 0) else {
            return false;
        };
        let stop = last * 8 + 7 - self.data[last].trailing_zeros() as usize;
        self.at < stop
    }
}

/// A scaling list in zigzag order (7.3.2.1.1.1); 4x4 lists use the first 16.
pub type List = [u8; 64];
/// 4x4 for intra Y, Cb, Cr and inter Y, Cb, Cr, then 8x8 for intra and
/// inter Y.
pub type Lists = [List; 8];

const fn widen(list: [u8; 16]) -> List {
    let mut out = [0; 64];
    let mut i = 0;
    while i < 16 {
        out[i] = list[i];
        i += 1;
    }
    out
}

/// Tables 7-3 and 7-4.
const INTRA_4X4: List = widen([
    6, 13, 13, 20, 20, 20, 28, 28, 28, 28, 32, 32, 32, 37, 37, 42,
]);
const INTER_4X4: List = widen([
    10, 14, 14, 20, 20, 20, 24, 24, 24, 24, 27, 27, 27, 30, 30, 34,
]);
#[rustfmt::skip]
const INTRA_8X8: List = [
    6, 10, 10, 13, 11, 13, 16, 16, 16, 16, 18, 18, 18, 18, 18, 23,
    23, 23, 23, 23, 23, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27,
    27, 27, 27, 27, 29, 29, 29, 29, 29, 29, 29, 31, 31, 31, 31, 31,
    31, 33, 33, 33, 33, 33, 36, 36, 36, 36, 38, 38, 38, 40, 40, 42,
];
#[rustfmt::skip]
const INTER_8X8: List = [
    9, 13, 13, 15, 13, 15, 17, 17, 17, 17, 19, 19, 19, 19, 19, 21,
    21, 21, 21, 21, 21, 22, 22, 22, 22, 22, 22, 22, 24, 24, 24, 24,
    24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 27, 27, 27, 27, 27,
    27, 28, 28, 28, 28, 28, 30, 30, 30, 30, 32, 32, 32, 33, 33, 35,
];
/// The default lists, also where a stream asks for them.
pub const DEFAULT: Lists = [
    INTRA_4X4, INTRA_4X4, INTRA_4X4, INTER_4X4, INTER_4X4, INTER_4X4, INTRA_8X8, INTER_8X8,
];
pub const FLAT: Lists = [[16; 64]; 8];

/// One list of `size` entries (7.3.2.1.1.1).
fn scaling_list(r: &mut Reader, size: usize, default: &List) -> Result<List> {
    let mut list = [0; 64];
    let (mut last, mut next) = (8, 8);
    for (j, entry) in list.iter_mut().enumerate().take(size) {
        if next != 0 {
            let delta = r.se(-128, 127, "delta_scale")?;
            next = (last + delta + 256) % 256;
            if j == 0 && next == 0 {
                return Ok(*default);
            }
        }
        if next != 0 {
            last = next;
        }
        *entry = last as u8;
    }
    Ok(list)
}

/// The first `count` lists, each where it is given.
fn scaling_lists(r: &mut Reader, count: usize) -> Result<[Option<List>; 8]> {
    let mut given = [None; 8];
    for (i, slot) in given.iter_mut().enumerate().take(count) {
        if r.flag()? {
            let size = if i < 6 { 16 } else { 64 };
            *slot = Some(scaling_list(r, size, &DEFAULT[i])?);
        }
    }
    Ok(given)
}

/// Lists that are not given take those of `base` (0, 3, 6 and 7) or the one
/// before: fall-back rule A with the default lists, B with the sequence's
/// (table 7-2).
fn resolve(given: &[Option<List>; 8], base: &Lists) -> Lists {
    let mut lists = FLAT;
    for i in 0..8 {
        lists[i] = match given[i] {
            Some(list) => list,
            None if matches!(i, 0 | 3 | 6 | 7) => base[i],
            None => lists[i - 1],
        };
    }
    lists
}

/// A sequence parameter set (7.3.2.1.1) with what VA-API and the decoding
/// process need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sps {
    pub level_idc: u8,
    /// `None`: flat.
    pub scaling: Option<Lists>,
    pub log2_max_frame_num: u32,
    pub poc_type: u32,
    pub log2_max_poc_lsb: u32,
    pub delta_pic_order_always_zero: bool,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    /// At most 255.
    pub offset_for_ref_frame: Vec<i32>,
    pub max_num_ref_frames: u32,
    pub gaps_allowed: bool,
    pub width_mbs: u32,
    pub height_mbs: u32,
    pub direct_8x8_inference: bool,
    /// The part shown, in pixels.
    pub crop: Area,
    pub color: Color,
}

impl Sps {
    fn parse(r: &mut Reader) -> Result<(u32, Sps)> {
        let profile_idc = r.bits(8)?;
        r.bits(8)?; // constraint_set flags
        let level_idc = r.bits(8)? as u8;
        let id = r.ue(MAX_SPS, "seq_parameter_set_id")?;
        // Constrained Baseline, Main and High: what `wsf` sources send. Others
        // bring tools this decoder does not describe to VA-API.
        if !matches!(profile_idc, 66 | 77 | 100) {
            return Err(damage(format!("profile_idc {profile_idc}")));
        }
        let mut scaling = None;
        if profile_idc == 100 {
            match r.ue(3, "chroma_format_idc")? {
                1 => {}
                0 => return Err(damage("a monochrome sequence")),
                2 => return Err(damage("4:2:2 chroma")),
                _ => return Err(damage("4:4:4 chroma")),
            }
            let luma = r.ue(6, "bit_depth_luma_minus8")?;
            let chroma = r.ue(6, "bit_depth_chroma_minus8")?;
            if (luma, chroma) != (0, 0) {
                return Err(damage("more than 8 bits per sample"));
            }
            if r.flag()? {
                return Err(damage(
                    "lossless coding (qpprime_y_zero_transform_bypass_flag)",
                ));
            }
            if r.flag()? {
                scaling = Some(resolve(&scaling_lists(r, 8)?, &DEFAULT));
            }
        }
        let log2_max_frame_num = r.ue(12, "log2_max_frame_num_minus4")? + 4;
        let poc_type = r.ue(2, "pic_order_cnt_type")?;
        let mut sps = Sps {
            level_idc,
            scaling,
            log2_max_frame_num,
            poc_type,
            log2_max_poc_lsb: 4,
            delta_pic_order_always_zero: false,
            offset_for_non_ref_pic: 0,
            offset_for_top_to_bottom_field: 0,
            offset_for_ref_frame: Vec::new(),
            max_num_ref_frames: 0,
            gaps_allowed: false,
            width_mbs: 0,
            height_mbs: 0,
            direct_8x8_inference: false,
            crop: Area {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            },
            color: Color {
                matrix: Matrix::Bt709,
                full_range: false,
            },
        };
        match poc_type {
            0 => sps.log2_max_poc_lsb = r.ue(12, "log2_max_pic_order_cnt_lsb_minus4")? + 4,
            1 => {
                sps.delta_pic_order_always_zero = r.flag()?;
                sps.offset_for_non_ref_pic = r.se(-MAX_I32, MAX_I32, "offset_for_non_ref_pic")?;
                sps.offset_for_top_to_bottom_field =
                    r.se(-MAX_I32, MAX_I32, "offset_for_top_to_bottom_field")?;
                let cycle = r.ue(255, "num_ref_frames_in_pic_order_cnt_cycle")?;
                for _ in 0..cycle {
                    let offset = r.se(-MAX_I32, MAX_I32, "offset_for_ref_frame")?;
                    sps.offset_for_ref_frame.push(offset);
                }
            }
            _ => {}
        }
        sps.max_num_ref_frames = r.ue(MAX_REFS, "max_num_ref_frames")?;
        sps.gaps_allowed = r.flag()?;
        sps.width_mbs = r.ue(MAX_MBS - 1, "the picture width")? + 1;
        sps.height_mbs = r.ue(MAX_MBS - 1, "the picture height")? + 1;
        if !r.flag()? {
            return Err(damage("interlaced coding (frame_mbs_only_flag 0)"));
        }
        sps.direct_8x8_inference = r.flag()?;
        let (width, height) = (sps.width_mbs * 16, sps.height_mbs * 16);
        // In units of two pixels for 4:2:0 frames.
        let [mut left, mut right, mut top, mut bottom] = [0; 4];
        if r.flag()? {
            for offset in [&mut left, &mut right, &mut top, &mut bottom] {
                *offset = r.ue(MAX_SIDE, "a frame cropping offset")?;
            }
        }
        if 2 * (left + right) >= width || 2 * (top + bottom) >= height {
            return Err(damage("cropping larger than the picture"));
        }
        sps.crop = Area {
            x: 2 * left,
            y: 2 * top,
            width: width - 2 * (left + right),
            height: height - 2 * (top + bottom),
        };
        if r.flag()? {
            sps.color = Self::vui_color(r)?;
        }
        Ok((id, sps))
    }

    /// The video usability information up to the color description (E.1.1);
    /// the rest is not needed.
    fn vui_color(r: &mut Reader) -> Result<Color> {
        if r.flag()? && r.bits(8)? == 255 {
            r.bits(32)?; // sar_width, sar_height
        }
        if r.flag()? {
            r.flag()?; // overscan_appropriate_flag
        }
        let mut color = Color {
            matrix: Matrix::Bt709,
            full_range: false,
        };
        if r.flag()? {
            r.bits(3)?; // video_format
            color.full_range = r.flag()?;
            if r.flag()? {
                r.bits(16)?; // colour_primaries, transfer_characteristics
                if matches!(r.bits(8)?, 5 | 6) {
                    color.matrix = Matrix::Bt601;
                }
            }
        }
        Ok(color)
    }
}

/// A picture parameter set (7.3.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pps {
    pub sps_id: u32,
    pub cabac: bool,
    pub bottom_field_pic_order_in_frame_present: bool,
    pub num_ref_idx_l0_default: u32,
    pub weighted_pred: bool,
    pub weighted_bipred_idc: u32,
    pub pic_init_qp_minus26: i32,
    pub pic_init_qs_minus26: i32,
    pub chroma_qp_index_offset: i32,
    pub second_chroma_qp_index_offset: i32,
    pub deblocking_filter_control_present: bool,
    pub constrained_intra_pred: bool,
    pub redundant_pic_cnt_present: bool,
    pub transform_8x8_mode: bool,
    /// The lists given, resolved against the sequence when a picture uses
    /// them.
    pub scaling: Option<[Option<List>; 8]>,
}

impl Pps {
    fn parse(r: &mut Reader) -> Result<(u32, Pps)> {
        let id = r.ue(MAX_PPS, "pic_parameter_set_id")?;
        let sps_id = r.ue(MAX_SPS, "seq_parameter_set_id")?;
        let cabac = r.flag()?;
        let bottom_field_pic_order_in_frame_present = r.flag()?;
        if r.ue(7, "num_slice_groups_minus1")? > 0 {
            return Err(damage("slice groups (FMO)"));
        }
        let num_ref_idx_l0_default = r.ue(31, "num_ref_idx_l0_default_active_minus1")? + 1;
        r.ue(31, "num_ref_idx_l1_default_active_minus1")?;
        let weighted_pred = r.flag()?;
        let weighted_bipred_idc = r.bits(2)?;
        if weighted_bipred_idc == 3 {
            return Err(damage("weighted_bipred_idc 3"));
        }
        let pic_init_qp_minus26 = r.se(-26, 25, "pic_init_qp_minus26")?;
        let pic_init_qs_minus26 = r.se(-26, 25, "pic_init_qs_minus26")?;
        let chroma_qp_index_offset = r.se(-12, 12, "chroma_qp_index_offset")?;
        let mut pps = Pps {
            sps_id,
            cabac,
            bottom_field_pic_order_in_frame_present,
            num_ref_idx_l0_default,
            weighted_pred,
            weighted_bipred_idc,
            pic_init_qp_minus26,
            pic_init_qs_minus26,
            chroma_qp_index_offset,
            second_chroma_qp_index_offset: chroma_qp_index_offset,
            deblocking_filter_control_present: r.flag()?,
            constrained_intra_pred: r.flag()?,
            redundant_pic_cnt_present: r.flag()?,
            transform_8x8_mode: false,
            scaling: None,
        };
        if r.more_rbsp_data() {
            pps.transform_8x8_mode = r.flag()?;
            if r.flag()? {
                let count = 6 + 2 * usize::from(pps.transform_8x8_mode);
                pps.scaling = Some(scaling_lists(r, count)?);
            }
            pps.second_chroma_qp_index_offset = r.se(-12, 12, "second_chroma_qp_index_offset")?;
        }
        Ok((id, pps))
    }
}

/// The scaling lists of a picture (7.4.2.1.1, 7.4.2.2).
pub fn lists(sps: &Sps, pps: &Pps) -> Lists {
    match (&pps.scaling, &sps.scaling) {
        (Some(given), Some(sequence)) => resolve(given, sequence),
        (Some(given), None) => resolve(given, &DEFAULT),
        (None, Some(sequence)) => *sequence,
        (None, None) => FLAT,
    }
}

/// The parameter sets given so far, by id.
#[derive(Debug, Default)]
pub struct Sets {
    sps: Vec<Option<Arc<Sps>>>,
    pps: Vec<Option<Arc<Pps>>>,
}

impl Sets {
    /// Adds a sequence or picture parameter set, a whole unit.
    pub fn add(&mut self, unit: &[u8]) -> Result<()> {
        let (&header, payload) = unit.split_first().ok_or_else(|| damage("an empty unit"))?;
        let rbsp = unescape(payload, usize::MAX);
        let r = &mut Reader::new(&rbsp);
        if header & 31 == 7 {
            let (id, sps) = Sps::parse(r)?;
            put(&mut self.sps, id, sps);
        } else {
            let (id, pps) = Pps::parse(r)?;
            put(&mut self.pps, id, pps);
        }
        Ok(())
    }

    /// The picture parameter set `id` and the sequence it names.
    pub fn get(&self, id: u32) -> Result<(Arc<Sps>, Arc<Pps>)> {
        let pps = find(&self.pps, id)
            .ok_or_else(|| damage("a picture parameter set that was not given"))?;
        let sps = find(&self.sps, pps.sps_id)
            .ok_or_else(|| damage("a sequence parameter set that was not given"))?;
        Ok((sps, pps))
    }
}

fn find<T>(list: &[Option<Arc<T>>], id: u32) -> Option<Arc<T>> {
    list.get(id as usize).cloned().flatten()
}

fn put<T>(list: &mut Vec<Option<Arc<T>>>, id: u32, value: T) {
    let id = id as usize;
    if list.len() <= id {
        list.resize(id + 1, None);
    }
    list[id] = Some(Arc::new(value));
}

/// Explicit weights of a P slice (7.3.3.2), with the inferred ones where a
/// reference has none, as VA-API wants them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Weights {
    pub luma_log2_denom: u8,
    pub chroma_log2_denom: u8,
    /// Whether any reference has luma, or chroma, weights.
    pub luma_given: bool,
    pub chroma_given: bool,
    /// Weight and offset of each reference.
    pub luma: [[i16; 2]; 32],
    /// Of Cb and Cr.
    pub chroma: [[[i16; 2]; 2]; 32],
}

fn pred_weight_table(r: &mut Reader, count: u32) -> Result<Weights> {
    let luma_log2_denom = r.ue(7, "luma_log2_weight_denom")? as u8;
    let chroma_log2_denom = r.ue(7, "chroma_log2_weight_denom")? as u8;
    let mut weights = Weights {
        luma_log2_denom,
        chroma_log2_denom,
        luma_given: false,
        chroma_given: false,
        luma: [[1 << luma_log2_denom, 0]; 32],
        chroma: [[[1 << chroma_log2_denom, 0]; 2]; 32],
    };
    let pair = |r: &mut Reader| -> Result<[i16; 2]> {
        let weight = r.se(-128, 127, "a prediction weight")? as i16;
        Ok([weight, r.se(-128, 127, "a prediction offset")? as i16])
    };
    for i in 0..count as usize {
        if r.flag()? {
            weights.luma_given = true;
            weights.luma[i] = pair(r)?;
        }
        if r.flag()? {
            weights.chroma_given = true;
            weights.chroma[i] = [pair(r)?, pair(r)?];
        }
    }
    Ok(weights)
}

/// How a reference picture marks the frames kept for reference (7.3.3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marking {
    /// Not a reference picture.
    None,
    Idr {
        long_term: bool,
    },
    /// The sliding window.
    Window,
    Adaptive(Vec<Mmco>),
}

/// `memory_management_control_operation` 1 to 6 with their values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mmco {
    /// `difference_of_pic_nums_minus1`
    ForgetShort(u32),
    /// `long_term_pic_num`
    ForgetLong(u32),
    /// `difference_of_pic_nums_minus1`, `long_term_frame_idx`
    ShortToLong(u32, u32),
    /// `max_long_term_frame_idx_plus1`
    MaxLong(u32),
    ForgetAll,
    /// `long_term_frame_idx`
    CurrentToLong(u32),
}

fn marking(r: &mut Reader, idr: bool, max_pic_num: u32) -> Result<Marking> {
    if idr {
        r.flag()?; // no_output_of_prior_pics_flag: nothing waits for output
        return Ok(Marking::Idr {
            long_term: r.flag()?,
        });
    }
    if !r.flag()? {
        return Ok(Marking::Window);
    }
    let mut operations = Vec::new();
    loop {
        let operation = r.ue(6, "memory_management_control_operation")?;
        if operation == 0 {
            return Ok(Marking::Adaptive(operations));
        }
        if operations.len() == MAX_MMCO {
            return Err(damage(format!(
                "more than {MAX_MMCO} memory management operations"
            )));
        }
        let mut difference = || r.ue(max_pic_num - 1, "difference_of_pic_nums_minus1");
        operations.push(match operation {
            1 => Mmco::ForgetShort(difference()?),
            2 => Mmco::ForgetLong(r.ue(MAX_REFS - 1, "long_term_pic_num")?),
            3 => {
                let difference = difference()?;
                Mmco::ShortToLong(difference, r.ue(MAX_REFS - 1, "long_term_frame_idx")?)
            }
            4 => Mmco::MaxLong(r.ue(MAX_REFS, "max_long_term_frame_idx_plus1")?),
            5 => Mmco::ForgetAll,
            _ => Mmco::CurrentToLong(r.ue(MAX_REFS - 1, "long_term_frame_idx")?),
        });
    }
}

/// A slice header (7.3.3) of an I or P slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slice {
    pub nal_ref_idc: u8,
    pub idr: bool,
    pub first_mb: u32,
    /// `slice_type % 5`: 0 for P, 2 for I.
    pub slice_type: u8,
    pub pps_id: u32,
    pub frame_num: u32,
    pub idr_pic_id: u32,
    pub poc_lsb: u32,
    pub delta_poc_bottom: i32,
    pub delta_poc: [i32; 2],
    pub redundant_pic_cnt: u32,
    /// References in list 0; none for I slices.
    pub num_ref_idx_l0_active: u32,
    /// `modification_of_pic_nums_idc` 0, 1 or 2, with its value.
    pub modifications: Vec<(u32, u32)>,
    pub weights: Option<Box<Weights>>,
    pub marking: Marking,
    pub cabac_init_idc: u32,
    pub slice_qp_delta: i32,
    pub disable_deblocking_filter_idc: u32,
    pub slice_alpha_c0_offset_div2: i32,
    pub slice_beta_offset_div2: i32,
    /// Bits from the start of the unit, its header byte included, to the
    /// slice data, without emulation prevention bytes: VA-API's
    /// `slice_data_bit_offset`.
    pub data_bit_offset: u32,
}

impl Slice {
    /// Whether `other` belongs to the same picture (7.4.1.2.4).
    pub fn same_picture(&self, other: &Slice) -> bool {
        let key = |s: &Slice| {
            (
                s.nal_ref_idc == 0,
                s.idr,
                s.pps_id,
                s.frame_num,
                s.idr_pic_id,
                s.poc_lsb,
                s.delta_poc_bottom,
                s.delta_poc,
            )
        };
        key(self) == key(other) && self.marking == other.marking
    }
}

/// Parses the header of a slice, a whole unit with its header byte, against
/// the parameter sets given so far.
pub fn slice(unit: &[u8], sets: &Sets) -> Result<Slice> {
    let (&header, payload) = unit.split_first().ok_or_else(|| damage("an empty unit"))?;
    let nal_ref_idc = header >> 5 & 3;
    let idr = header & 31 == 5;
    if idr && nal_ref_idc == 0 {
        return Err(damage("an IDR picture that is not a reference"));
    }
    let rbsp = unescape(payload, MAX_HEADER);
    let r = &mut Reader::new(&rbsp);
    let first_mb = r.ue(MAX_MBS * MAX_MBS - 1, "first_mb_in_slice")?;
    let slice_type = (r.ue(9, "slice_type")? % 5) as u8;
    match slice_type {
        0 | 2 => {}
        1 => return Err(damage("a B slice")),
        _ => return Err(damage("an SP or SI slice")),
    }
    if idr && slice_type != 2 {
        return Err(damage("a P slice in an IDR picture"));
    }
    let pps_id = r.ue(MAX_PPS, "pic_parameter_set_id")?;
    let (sps, pps) = sets.get(pps_id)?;
    if first_mb >= sps.width_mbs * sps.height_mbs {
        return Err(damage("first_mb_in_slice out of range"));
    }
    if slice_type == 0 && sps.max_num_ref_frames == 0 {
        return Err(damage("a P slice in a sequence that keeps no frames"));
    }
    let frame_num = r.bits(sps.log2_max_frame_num)?;
    if idr && frame_num != 0 {
        return Err(damage("an IDR picture with a frame_num"));
    }
    let max_pic_num = 1 << sps.log2_max_frame_num;
    let mut slice = Slice {
        nal_ref_idc,
        idr,
        first_mb,
        slice_type,
        pps_id,
        frame_num,
        idr_pic_id: if idr { r.ue(65535, "idr_pic_id")? } else { 0 },
        poc_lsb: 0,
        delta_poc_bottom: 0,
        delta_poc: [0; 2],
        redundant_pic_cnt: 0,
        num_ref_idx_l0_active: 0,
        modifications: Vec::new(),
        weights: None,
        marking: Marking::None,
        cabac_init_idc: 0,
        slice_qp_delta: 0,
        disable_deblocking_filter_idc: 0,
        slice_alpha_c0_offset_div2: 0,
        slice_beta_offset_div2: 0,
        data_bit_offset: 0,
    };
    let bottom = pps.bottom_field_pic_order_in_frame_present;
    if sps.poc_type == 0 {
        slice.poc_lsb = r.bits(sps.log2_max_poc_lsb)?;
        if bottom {
            slice.delta_poc_bottom = r.se(-MAX_I32, MAX_I32, "delta_pic_order_cnt_bottom")?;
        }
    }
    if sps.poc_type == 1 && !sps.delta_pic_order_always_zero {
        slice.delta_poc[0] = r.se(-MAX_I32, MAX_I32, "delta_pic_order_cnt")?;
        if bottom {
            slice.delta_poc[1] = r.se(-MAX_I32, MAX_I32, "delta_pic_order_cnt")?;
        }
    }
    if pps.redundant_pic_cnt_present {
        slice.redundant_pic_cnt = r.ue(127, "redundant_pic_cnt")?;
    }
    if slice_type == 0 {
        slice.num_ref_idx_l0_active = pps.num_ref_idx_l0_default;
        if r.flag()? {
            slice.num_ref_idx_l0_active = r.ue(31, "num_ref_idx_l0_active_minus1")? + 1;
        }
        if slice.num_ref_idx_l0_active > MAX_REFS {
            return Err(damage("more than 16 references for a frame"));
        }
        if r.flag()? {
            loop {
                let idc = r.ue(3, "modification_of_pic_nums_idc")?;
                if idc == 3 {
                    break;
                }
                if slice.modifications.len() == slice.num_ref_idx_l0_active as usize {
                    return Err(damage("more list modifications than references"));
                }
                let value = match idc {
                    2 => r.ue(MAX_REFS - 1, "long_term_pic_num")?,
                    _ => r.ue(max_pic_num - 1, "abs_diff_pic_num_minus1")?,
                };
                slice.modifications.push((idc, value));
            }
        }
        if pps.weighted_pred {
            let weights = pred_weight_table(r, slice.num_ref_idx_l0_active)?;
            slice.weights = Some(Box::new(weights));
        }
    }
    if nal_ref_idc != 0 {
        slice.marking = marking(r, idr, max_pic_num)?;
    }
    if pps.cabac && slice_type != 2 {
        slice.cabac_init_idc = r.ue(2, "cabac_init_idc")?;
    }
    // SliceQPY from 0 to 51.
    let qp = pps.pic_init_qp_minus26;
    slice.slice_qp_delta = r.se(-26 - qp, 25 - qp, "slice_qp_delta")?;
    if pps.deblocking_filter_control_present {
        slice.disable_deblocking_filter_idc = r.ue(2, "disable_deblocking_filter_idc")?;
        if slice.disable_deblocking_filter_idc != 1 {
            slice.slice_alpha_c0_offset_div2 = r.se(-6, 6, "slice_alpha_c0_offset_div2")?;
            slice.slice_beta_offset_div2 = r.se(-6, 6, "slice_beta_offset_div2")?;
        }
    }
    let end = r.position();
    // The data of a CABAC slice starts at a byte, after bits that are all
    // set: a header of another length than its encoder wrote shows here.
    if pps.cabac {
        while !r.position().is_multiple_of(8) {
            if !r.flag()? {
                return Err(damage(
                    "a slice header that does not end where its data starts",
                ));
            }
        }
    }
    slice.data_bit_offset = 8 + end as u32;
    Ok(slice)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::h264::Bits;

    /// Delta scales of each of the eight lists, `None` where it is absent.
    pub type Given = Vec<Option<Vec<i32>>>;
    /// Luma weight and offset, and chroma weights and offsets (Cb, then
    /// Cr), of a reference where given.
    pub type Weight = (Option<[i32; 2]>, Option<[i32; 4]>);

    /// `se(v)` for the writer of `h264`.
    fn se(bits: &mut Bits, value: i32) {
        let code = if value > 0 {
            2 * value.unsigned_abs() - 1
        } else {
            2 * value.unsigned_abs()
        };
        bits.ue(code);
    }

    /// A sequence to write. The defaults: High, 64x32 pixels (4 by 2
    /// macroblocks), order counts of type 0, four reference frames.
    #[derive(Clone)]
    pub struct Seq {
        pub profile: u32,
        pub id: u32,
        pub chroma: u32,
        pub depth: u32,
        pub lossless: bool,
        /// Delta scales of each of the eight lists given, `None` where absent.
        pub scaling: Option<Given>,
        pub log2_frame_num: u32,
        pub poc_type: u32,
        pub log2_poc_lsb: u32,
        pub always_zero: bool,
        pub non_ref_offset: i32,
        pub top_to_bottom: i32,
        pub cycle: Vec<i32>,
        pub refs: u32,
        pub gaps: bool,
        pub width_mbs: u32,
        pub height_mbs: u32,
        pub frame_mbs_only: bool,
        pub crop: [u32; 4],
        /// Full range and `matrix_coefficients`.
        pub vui: Option<(bool, u32)>,
    }

    impl Default for Seq {
        fn default() -> Seq {
            Seq {
                profile: 100,
                id: 0,
                chroma: 1,
                depth: 0,
                lossless: false,
                scaling: None,
                log2_frame_num: 4,
                poc_type: 0,
                log2_poc_lsb: 6,
                always_zero: false,
                non_ref_offset: 0,
                top_to_bottom: 0,
                cycle: Vec::new(),
                refs: 4,
                gaps: false,
                width_mbs: 4,
                height_mbs: 2,
                frame_mbs_only: true,
                crop: [0; 4],
                vui: None,
            }
        }
    }

    fn write_lists(bits: &mut Bits, lists: &[Option<Vec<i32>>]) {
        for list in lists {
            bits.flag(list.is_some());
            for &delta in list.iter().flatten() {
                se(bits, delta);
            }
        }
    }

    impl Seq {
        /// The unit, without a start code.
        pub fn sps(&self) -> Vec<u8> {
            let mut bits = Bits::default();
            bits.put(8, self.profile);
            bits.put(8, 0);
            bits.put(8, 40);
            bits.ue(self.id);
            if self.profile == 100 {
                bits.ue(self.chroma);
                if self.chroma == 3 {
                    bits.flag(false); // separate_colour_plane_flag
                }
                bits.ue(self.depth);
                bits.ue(self.depth);
                bits.flag(self.lossless);
                bits.flag(self.scaling.is_some());
                write_lists(&mut bits, self.scaling.as_deref().unwrap_or_default());
            }
            bits.ue(self.log2_frame_num - 4);
            bits.ue(self.poc_type);
            match self.poc_type {
                0 => bits.ue(self.log2_poc_lsb - 4),
                1 => {
                    bits.flag(self.always_zero);
                    se(&mut bits, self.non_ref_offset);
                    se(&mut bits, self.top_to_bottom);
                    bits.ue(self.cycle.len() as u32);
                    for &offset in &self.cycle {
                        se(&mut bits, offset);
                    }
                }
                _ => {}
            }
            bits.ue(self.refs);
            bits.flag(self.gaps);
            bits.ue(self.width_mbs - 1);
            bits.ue(self.height_mbs - 1);
            bits.flag(self.frame_mbs_only);
            if !self.frame_mbs_only {
                bits.flag(false); // mb_adaptive_frame_field_flag
            }
            bits.flag(true); // direct_8x8_inference_flag
            bits.flag(self.crop != [0; 4]);
            if self.crop != [0; 4] {
                self.crop.iter().for_each(|&offset| bits.ue(offset));
            }
            bits.flag(self.vui.is_some());
            if let Some((full_range, matrix)) = self.vui {
                bits.put(2, 0); // no aspect ratio, no overscan
                bits.flag(true);
                bits.put(3, 5);
                bits.flag(full_range);
                bits.flag(true);
                bits.put(16, 0x0101);
                bits.put(8, matrix);
                bits.put(5, 0); // the rest absent
            }
            bits.unit(0x67)[4..].to_vec()
        }
    }

    /// A picture parameter set to write. The defaults: CAVLC, one reference.
    #[derive(Clone, Default)]
    pub struct Pic {
        pub id: u32,
        pub sps_id: u32,
        pub cabac: bool,
        pub bottom_present: bool,
        pub slice_groups: u32,
        pub num_ref_default: u32,
        pub weighted: bool,
        pub bipred_idc: u32,
        pub deblocking: bool,
        pub redundant: bool,
        /// `transform_8x8_mode_flag` and the lists given; `None` writes no
        /// extension.
        pub extension: Option<(bool, Option<Given>)>,
    }

    impl Pic {
        pub fn pps(&self) -> Vec<u8> {
            let mut bits = Bits::default();
            bits.ue(self.id);
            bits.ue(self.sps_id);
            bits.flag(self.cabac);
            bits.flag(self.bottom_present);
            bits.ue(self.slice_groups);
            if self.slice_groups > 0 {
                bits.ue(0); // slice_group_map_type: interleaved
                for _ in 0..=self.slice_groups {
                    bits.ue(0);
                }
            }
            bits.ue(self.num_ref_default.max(1) - 1);
            bits.ue(0);
            bits.flag(self.weighted);
            bits.put(2, self.bipred_idc);
            se(&mut bits, 2); // pic_init_qp_minus26
            se(&mut bits, -3); // pic_init_qs_minus26
            se(&mut bits, 1); // chroma_qp_index_offset
            bits.flag(self.deblocking);
            bits.flag(false); // constrained_intra_pred_flag
            bits.flag(self.redundant);
            if let Some((transform_8x8, lists)) = &self.extension {
                bits.flag(*transform_8x8);
                bits.flag(lists.is_some());
                write_lists(&mut bits, lists.as_deref().unwrap_or_default());
                se(&mut bits, -2); // second_chroma_qp_index_offset
            }
            bits.unit(0x68)[4..].to_vec()
        }
    }

    /// A slice header to write, the defaults those of an IDR picture.
    #[derive(Clone)]
    pub struct Head {
        pub nal_ref_idc: u32,
        pub idr: bool,
        pub first_mb: u32,
        pub slice_type: u32,
        pub pps_id: u32,
        pub frame_num: u32,
        pub idr_pic_id: u32,
        pub poc_lsb: u32,
        pub delta_bottom: i32,
        pub delta: [i32; 2],
        pub redundant: u32,
        pub num_active: Option<u32>,
        pub modifications: Option<Vec<(u32, u32)>>,
        /// Luma and chroma weights of each reference, where given.
        pub weights: Vec<Weight>,
        pub marking: Marking,
        pub qp_delta: i32,
        pub deblocking: (u32, i32, i32),
    }

    impl Default for Head {
        fn default() -> Head {
            Head {
                nal_ref_idc: 3,
                idr: true,
                first_mb: 0,
                slice_type: 7,
                pps_id: 0,
                frame_num: 0,
                idr_pic_id: 0,
                poc_lsb: 0,
                delta_bottom: 0,
                delta: [0; 2],
                redundant: 0,
                num_active: None,
                modifications: None,
                weights: Vec::new(),
                marking: Marking::Idr { long_term: false },
                qp_delta: 0,
                deblocking: (0, 0, 0),
            }
        }
    }

    impl Head {
        /// A P slice of a reference picture with `frame_num`, whose order
        /// count is twice it.
        pub fn p(frame_num: u32) -> Head {
            Head {
                idr: false,
                slice_type: 5,
                frame_num,
                poc_lsb: 2 * frame_num,
                marking: Marking::Window,
                ..Head::default()
            }
        }

        /// The header, then two bytes of slice data, as a unit without a
        /// start code; and the header's length in bits after the unit's
        /// header byte.
        pub fn write(&self, seq: &Seq, pic: &Pic) -> (Vec<u8>, u32) {
            let mut bits = Bits::default();
            bits.ue(self.first_mb);
            bits.ue(self.slice_type);
            bits.ue(self.pps_id);
            bits.put(seq.log2_frame_num, self.frame_num);
            if self.idr {
                bits.ue(self.idr_pic_id);
            }
            if seq.poc_type == 0 {
                bits.put(seq.log2_poc_lsb, self.poc_lsb);
                if pic.bottom_present {
                    se(&mut bits, self.delta_bottom);
                }
            }
            if seq.poc_type == 1 && !seq.always_zero {
                se(&mut bits, self.delta[0]);
                if pic.bottom_present {
                    se(&mut bits, self.delta[1]);
                }
            }
            if pic.redundant {
                bits.ue(self.redundant);
            }
            let kind = self.slice_type % 5;
            if kind == 1 {
                bits.flag(false); // direct_spatial_mv_pred_flag
            }
            if kind != 2 {
                bits.flag(self.num_active.is_some());
                if let Some(active) = self.num_active {
                    bits.ue(active - 1);
                }
                bits.flag(self.modifications.is_some());
                for &(idc, value) in self.modifications.iter().flatten() {
                    bits.ue(idc);
                    bits.ue(value);
                }
                if self.modifications.is_some() {
                    bits.ue(3);
                }
                if pic.weighted {
                    bits.ue(5); // luma_log2_weight_denom
                    bits.ue(4); // chroma_log2_weight_denom
                    let count = self.num_active.unwrap_or(pic.num_ref_default.max(1));
                    for i in 0..count as usize {
                        let (luma, chroma) = self.weights.get(i).copied().unwrap_or_default();
                        bits.flag(luma.is_some());
                        luma.iter().flatten().for_each(|&v| se(&mut bits, v));
                        bits.flag(chroma.is_some());
                        chroma.iter().flatten().for_each(|&v| se(&mut bits, v));
                    }
                }
            }
            if self.nal_ref_idc != 0 {
                write_marking(&mut bits, &self.marking);
            }
            if pic.cabac && kind != 2 {
                bits.ue(1); // cabac_init_idc
            }
            se(&mut bits, self.qp_delta);
            if pic.deblocking {
                let (idc, alpha, beta) = self.deblocking;
                bits.ue(idc);
                if idc != 1 {
                    se(&mut bits, alpha);
                    se(&mut bits, beta);
                }
            }
            let length = bits.count;
            if pic.cabac {
                bits.put((8 - bits.count % 8) % 8, 0xff);
            }
            bits.put(16, 0xa5c3); // slice data
            let header = (self.nal_ref_idc << 5) as u8 | if self.idr { 5 } else { 1 };
            (bits.unit(header)[4..].to_vec(), length)
        }
    }

    fn write_marking(bits: &mut Bits, marking: &Marking) {
        match marking {
            Marking::None => {}
            Marking::Idr { long_term } => {
                bits.flag(false);
                bits.flag(*long_term);
            }
            Marking::Window => bits.flag(false),
            Marking::Adaptive(operations) => {
                bits.flag(true);
                for operation in operations {
                    let (code, values) = match *operation {
                        Mmco::ForgetShort(d) => (1, vec![d]),
                        Mmco::ForgetLong(n) => (2, vec![n]),
                        Mmco::ShortToLong(d, i) => (3, vec![d, i]),
                        Mmco::MaxLong(m) => (4, vec![m]),
                        Mmco::ForgetAll => (5, vec![]),
                        Mmco::CurrentToLong(i) => (6, vec![i]),
                    };
                    bits.ue(code);
                    values.into_iter().for_each(|v| bits.ue(v));
                }
                bits.ue(0);
            }
        }
    }

    /// Sets with one sequence and one picture parameter set.
    pub fn sets(seq: &Seq, pic: &Pic) -> Result<Sets> {
        let mut sets = Sets::default();
        sets.add(&seq.sps())?;
        sets.add(&pic.pps())?;
        Ok(sets)
    }

    fn refused<T: std::fmt::Debug>(result: Result<T>, what: &str) {
        let error = result.expect_err(what).to_string();
        assert!(error.contains(what), "{what}: {error}");
    }

    #[test]
    fn exp_golomb_codes_have_their_ranges() {
        let mut bits = Bits::default();
        for value in [0, 1, 2, 3, 254, 255, 65_535] {
            bits.ue(value);
        }
        for value in [0, 1, -1, 127, -128] {
            se(&mut bits, value);
        }
        bits.put(32, 0); // 32 zeros: no code
        bits.put(8, 0xff);
        let r = &mut Reader::new(&bits.bytes);
        for value in [0, 1, 2, 3, 254, 255, 65_535] {
            assert_eq!(r.ue(65_535, "ue").unwrap(), value);
        }
        for value in [0, 1, -1, 127, -128] {
            assert_eq!(r.se(-128, 127, "se").unwrap(), value);
        }
        refused(r.ue(u32::MAX, "a code of 32 zeros"), "a code of 32 zeros");
        let r = &mut Reader::new(&[0b0001_1110]);
        refused(r.ue(13, "fourteen"), "fourteen out of range");
        let r = &mut Reader::new(&[0b0001_1110]);
        refused(r.se(-6, 6, "seven"), "seven out of range");
        refused(Reader::new(&[0]).ue(9, "nothing"), "ends too early");
    }

    /// What the writer of `h264` (the Linux source) puts in front of every
    /// picture parses back to what it was made for, and its slice headers end
    /// where it says they do.
    #[test]
    fn the_headers_of_the_linux_source_parse() {
        use crate::h264::{Picture, Profile, Sequence};
        use wsf_core::video::DisplayMode;
        for (width, height, full_range, matrix) in [
            (1920, 1080, true, Matrix::Bt709),
            (1278, 722, false, Matrix::Bt601),
            (64, 48, true, Matrix::Bt709),
        ] {
            for profile in [Profile::High, Profile::Main, Profile::ConstrainedBaseline] {
                let mode = DisplayMode {
                    width,
                    height,
                    refresh_mhz: 60_000,
                    scale_milli: 1000,
                };
                let mut sequence = Sequence::new(profile, &mode, 20_000).unwrap();
                sequence.color = Color { matrix, full_range };
                let mut sets = Sets::default();
                sets.add(&sequence.sps()[4..]).unwrap();
                sets.add(&sequence.pps()[4..]).unwrap();
                let (sps, pps) = sets.get(0).unwrap();
                let what = format!("{profile:?} {width}x{height}");
                assert_eq!(
                    (sps.crop.width, sps.crop.height, sps.crop.x, sps.crop.y),
                    (width, height, 0, 0),
                    "{what}"
                );
                assert_eq!(sps.color, Color { matrix, full_range }, "{what}");
                assert_eq!((sps.max_num_ref_frames, sps.poc_type), (1, 0), "{what}");
                assert_eq!(pps.cabac, profile != Profile::ConstrainedBaseline);
                assert_eq!(pps.transform_8x8_mode, profile == Profile::High);
                for number in [0, 1, 257] {
                    let picture = Picture { number, idr_id: 1 };
                    let (mut unit, bits) = sequence.slice_header(&picture);
                    // Slice data after the header: alignment bits, a byte.
                    let header = bits as usize - 32;
                    if !header.is_multiple_of(8) {
                        *unit.last_mut().unwrap() |= 0xff >> (header % 8);
                    }
                    unit.push(0x80);
                    let slice = super::slice(&unit[4..], &sets).unwrap();
                    assert_eq!(slice.data_bit_offset as usize, header, "{what}");
                    assert_eq!(slice.frame_num, picture.frame_num(), "{what}");
                    assert_eq!(slice.poc_lsb, picture.order_lsb(), "{what}");
                    assert_eq!(slice.idr, number == 0, "{what}");
                    assert_eq!(slice.slice_type, if number == 0 { 2 } else { 0 });
                }
            }
        }
    }

    #[test]
    fn sequences_keep_what_the_decoder_needs() {
        let seq = Seq {
            width_mbs: 80,
            height_mbs: 45,
            crop: [1, 3, 2, 4],
            vui: Some((true, 6)),
            refs: 16,
            gaps: true,
            poc_type: 1,
            always_zero: true,
            non_ref_offset: -5,
            top_to_bottom: 7,
            cycle: vec![2, -3, i32::MAX],
            ..Seq::default()
        };
        let sets = sets(&seq, &Pic::default()).unwrap();
        let (sps, _) = sets.get(0).unwrap();
        let crop = Area {
            x: 2,
            y: 4,
            width: 1280 - 8,
            height: 720 - 12,
        };
        assert_eq!((sps.width_mbs, sps.height_mbs, sps.crop), (80, 45, crop));
        let color = Color {
            matrix: Matrix::Bt601,
            full_range: true,
        };
        assert_eq!(sps.color, color);
        assert_eq!((sps.max_num_ref_frames, sps.gaps_allowed), (16, true));
        assert_eq!(sps.offset_for_ref_frame, [2, -3, i32::MAX]);
        assert_eq!(
            (
                sps.delta_pic_order_always_zero,
                sps.offset_for_non_ref_pic,
                sps.offset_for_top_to_bottom_field
            ),
            (true, -5, 7)
        );
        // Without a color description: limited range BT.709.
        let sets = super::tests::sets(&Seq::default(), &Pic::default()).unwrap();
        let (sps, _) = sets.get(0).unwrap();
        let limited = Color {
            matrix: Matrix::Bt709,
            full_range: false,
        };
        assert_eq!(sps.color, limited);
    }

    /// Lists not given fall back to the default (rule A) or to the
    /// sequence's (rule B), or to the list before (table 7-2).
    #[test]
    fn scaling_lists_fall_back_as_table_7_2_says() {
        // Deltas that give 8, 9, 10, ... and then repeat the last value.
        let rising = |size: usize| Some([vec![0], vec![1; size - 1]].concat());
        let seq_lists = vec![
            rising(16),
            None,
            Some(vec![0, 2, -10]), // 8, 10, then 0: the rest repeats 10
            None,
            Some(vec![-8]), // 0 first: the default list
            None,
            None,
            rising(64),
        ];
        let seq = Seq {
            scaling: Some(seq_lists),
            ..Seq::default()
        };
        let pic = Pic {
            extension: Some((
                true,
                Some(vec![None, rising(16), None, None, None, None, None, None]),
            )),
            ..Pic::default()
        };
        let sets = sets(&seq, &pic).unwrap();
        let (sps, pps) = sets.get(0).unwrap();
        let rise: List = std::array::from_fn(|i| 8 + i as u8);
        let mut ten = [10; 64];
        ten[0] = 8;
        let sequence = sps.scaling.unwrap();
        // 1 falls back to 0, 3 to the default, 5 to 4, 6 to the default.
        let expected_seq = [
            rise, rise, ten, INTER_4X4, INTER_4X4, INTER_4X4, INTRA_8X8, rise,
        ];
        for (i, (got, want)) in sequence.iter().zip(&expected_seq).enumerate() {
            let size = if i < 6 { 16 } else { 64 };
            assert_eq!(got[..size], want[..size], "sequence list {i}");
        }
        // Rule B: 0, 3, 6 and 7 from the sequence, the others from the list
        // before.
        let picture = lists(&sps, &pps);
        let expected_pic = [
            rise, rise, rise, INTER_4X4, INTER_4X4, INTER_4X4, INTRA_8X8, rise,
        ];
        for (i, (got, want)) in picture.iter().zip(&expected_pic).enumerate() {
            let size = if i < 6 { 16 } else { 64 };
            assert_eq!(got[..size], want[..size], "picture list {i}");
        }
        // Rule A without lists in the sequence.
        let sets = super::tests::sets(&Seq::default(), &pic).unwrap();
        let (sps, pps) = sets.get(0).unwrap();
        let picture = lists(&sps, &pps);
        assert_eq!(picture[0][..16], INTRA_4X4[..16]);
        assert_eq!(picture[1][..16], rise[..16]);
        assert_eq!(picture[2][..16], rise[..16]);
        assert_eq!(picture[6], INTRA_8X8);
        // No lists anywhere: flat.
        let sets = super::tests::sets(&Seq::default(), &Pic::default()).unwrap();
        let (sps, pps) = sets.get(0).unwrap();
        assert_eq!(lists(&sps, &pps), FLAT);
    }

    /// Each refusal of the design, by its name in the error.
    #[test]
    fn what_is_not_decoded_is_refused_by_name() {
        let seq = Seq::default();
        let pic = Pic::default();
        let sps_refused = |seq: Seq, what: &str| {
            refused(sets(&seq, &pic), what);
        };
        sps_refused(
            Seq {
                chroma: 2,
                ..seq.clone()
            },
            "4:2:2",
        );
        sps_refused(
            Seq {
                chroma: 3,
                ..seq.clone()
            },
            "4:4:4",
        );
        sps_refused(
            Seq {
                chroma: 0,
                ..seq.clone()
            },
            "monochrome",
        );
        sps_refused(
            Seq {
                depth: 2,
                ..seq.clone()
            },
            "more than 8 bits",
        );
        sps_refused(
            Seq {
                lossless: true,
                ..seq.clone()
            },
            "lossless",
        );
        sps_refused(
            Seq {
                profile: 110,
                ..seq.clone()
            },
            "profile_idc 110",
        );
        sps_refused(
            Seq {
                profile: 118,
                ..seq.clone()
            },
            "profile_idc 118",
        );
        sps_refused(
            Seq {
                frame_mbs_only: false,
                ..seq.clone()
            },
            "interlaced",
        );
        sps_refused(
            Seq {
                id: 32,
                ..seq.clone()
            },
            "seq_parameter_set_id out of range",
        );
        sps_refused(
            Seq {
                refs: 17,
                ..seq.clone()
            },
            "max_num_ref_frames out of range",
        );
        sps_refused(
            Seq {
                width_mbs: 513,
                ..seq.clone()
            },
            "picture width out of range",
        );
        sps_refused(
            Seq {
                height_mbs: 513,
                ..seq.clone()
            },
            "picture height out of range",
        );
        sps_refused(
            Seq {
                crop: [16, 16, 0, 0],
                ..seq.clone()
            },
            "cropping",
        );
        sps_refused(
            Seq {
                poc_type: 1,
                cycle: vec![0; 256],
                ..seq.clone()
            },
            "cycle out of range",
        );
        // Cut short.
        let mut sets = Sets::default();
        refused(sets.add(&seq.sps()[..6]), "ends too early");

        let pps_refused = |pic: Pic, what: &str| {
            refused(super::tests::sets(&seq, &pic), what);
        };
        pps_refused(
            Pic {
                slice_groups: 1,
                ..pic.clone()
            },
            "slice groups (FMO)",
        );
        pps_refused(
            Pic {
                id: 256,
                ..pic.clone()
            },
            "pic_parameter_set_id out of range",
        );
        pps_refused(
            Pic {
                bipred_idc: 3,
                ..pic.clone()
            },
            "weighted_bipred_idc 3",
        );

        let slice_refused = |head: Head, pic: &Pic, what: &str| {
            let sets = super::tests::sets(&seq, pic).unwrap();
            refused(super::slice(&head.write(&seq, pic).0, &sets), what);
        };
        let p = Head::p(1);
        slice_refused(
            Head {
                slice_type: 6,
                ..p.clone()
            },
            &pic,
            "a B slice",
        );
        slice_refused(
            Head {
                slice_type: 1,
                ..p.clone()
            },
            &pic,
            "a B slice",
        );
        slice_refused(
            Head {
                slice_type: 3,
                ..p.clone()
            },
            &pic,
            "an SP or SI slice",
        );
        slice_refused(
            Head {
                slice_type: 9,
                ..p.clone()
            },
            &pic,
            "an SP or SI slice",
        );
        slice_refused(
            Head {
                pps_id: 1,
                ..p.clone()
            },
            &pic,
            "was not given",
        );
        slice_refused(
            Head {
                first_mb: 8,
                ..p.clone()
            },
            &pic,
            "first_mb_in_slice out of range",
        );
        slice_refused(
            Head {
                num_active: Some(17),
                ..p.clone()
            },
            &pic,
            "more than 16 references",
        );
        slice_refused(
            Head {
                modifications: Some(vec![(4, 0)]),
                ..p.clone()
            },
            &pic,
            "modification_of_pic_nums_idc out of range",
        );
        slice_refused(
            Head {
                modifications: Some(vec![(0, 0), (0, 0)]),
                ..p.clone()
            },
            &pic,
            "more list modifications than references",
        );
        let many = Marking::Adaptive(vec![Mmco::ForgetShort(0); MAX_MMCO + 1]);
        slice_refused(
            Head {
                marking: many,
                ..p.clone()
            },
            &pic,
            "memory management operations",
        );
        slice_refused(
            Head {
                frame_num: 1,
                ..Head::default()
            },
            &pic,
            "an IDR picture with a frame_num",
        );
        slice_refused(
            Head {
                slice_type: 5,
                ..Head::default()
            },
            &pic,
            "a P slice in an IDR picture",
        );
        slice_refused(
            Head {
                nal_ref_idc: 0,
                ..Head::default()
            },
            &pic,
            "not a reference",
        );
        let deblocking = Pic {
            deblocking: true,
            ..pic.clone()
        };
        slice_refused(
            Head {
                deblocking: (0, 7, 0),
                ..p.clone()
            },
            &deblocking,
            "slice_alpha_c0_offset_div2 out of range",
        );
        slice_refused(
            Head {
                qp_delta: 24,
                ..p.clone()
            },
            &pic,
            "slice_qp_delta out of range",
        );
        // A sequence that keeps no frames has I slices only.
        let none_kept = Seq {
            refs: 0,
            ..seq.clone()
        };
        let sets_none = super::tests::sets(&none_kept, &pic).unwrap();
        let (unit, _) = p.write(&none_kept, &pic);
        refused(
            super::slice(&unit, &sets_none),
            "a sequence that keeps no frames",
        );
        let (unit, _) = Head::default().write(&none_kept, &pic);
        assert!(super::slice(&unit, &sets_none).is_ok());

        // A header cut short.
        let sets = super::tests::sets(&seq, &pic).unwrap();
        let (unit, _) = Head::p(1).write(&seq, &pic);
        refused(super::slice(&unit[..3], &sets), "ends too early");

        // A CABAC slice whose data does not start after set alignment bits:
        // the header's length is not the one written.
        let cabac = Pic {
            cabac: true,
            ..pic.clone()
        };
        let sets = super::tests::sets(&seq, &cabac).unwrap();
        let head = Head {
            qp_delta: -1,
            ..Head::p(1)
        };
        let (unit, bits) = head.write(&seq, &cabac);
        let slice = super::slice(&unit, &sets).unwrap();
        assert_eq!(slice.data_bit_offset, 8 + bits);
        let at = 8 + bits as usize;
        assert!(!at.is_multiple_of(8), "a header with alignment bits");
        let mut wrong = unit.clone();
        wrong[at / 8] &= !(0x80 >> (at % 8));
        refused(
            super::slice(&wrong, &sets),
            "does not end where its data starts",
        );
    }

    /// The longest header the parser accepts stays within what it reads of a
    /// unit and what VA-API can count.
    #[test]
    fn the_longest_header_fits() {
        let seq = Seq {
            log2_frame_num: 16,
            refs: 16,
            ..Seq::default()
        };
        let pic = Pic {
            weighted: true,
            deblocking: true,
            bottom_present: true,
            redundant: true,
            cabac: true,
            ..Pic::default()
        };
        let all = Some([-128, -128]);
        let head = Head {
            num_active: Some(16),
            modifications: Some(vec![(1, 65_535); 16]),
            weights: vec![(all, Some([-128; 4])); 16],
            marking: Marking::Adaptive(vec![Mmco::ShortToLong(65_535, 15); MAX_MMCO]),
            delta_bottom: -MAX_I32,
            redundant: 127,
            frame_num: 65_535,
            ..Head::p(1)
        };
        let sets = sets(&seq, &pic).unwrap();
        let (unit, bits) = head.write(&seq, &pic);
        let slice = super::slice(&unit, &sets).unwrap();
        assert_eq!(slice.data_bit_offset, 8 + bits);
        assert!((bits as usize).div_ceil(8) < MAX_HEADER / 2, "{bits}");
    }

    /// The fields of a P slice with everything in it.
    #[test]
    fn p_slices_keep_their_fields() {
        let seq = Seq::default();
        let pic = Pic {
            weighted: true,
            deblocking: true,
            bottom_present: true,
            redundant: true,
            cabac: true,
            ..Pic::default()
        };
        let head = Head {
            num_active: Some(3),
            modifications: Some(vec![(0, 1), (1, 0), (2, 5)]),
            weights: vec![
                (Some([-3, 7]), None),
                (None, Some([1, -2, 3, -4])),
                (None, None),
            ],
            marking: Marking::Adaptive(vec![
                Mmco::ForgetShort(2),
                Mmco::MaxLong(3),
                Mmco::ShortToLong(0, 2),
                Mmco::ForgetLong(1),
                Mmco::CurrentToLong(0),
                Mmco::ForgetAll,
            ]),
            delta_bottom: -9,
            redundant: 2,
            qp_delta: -4,
            deblocking: (2, -6, 6),
            ..Head::p(3)
        };
        let sets = sets(&seq, &pic).unwrap();
        let (unit, bits) = head.write(&seq, &pic);
        let slice = super::slice(&unit, &sets).unwrap();
        assert_eq!(slice.data_bit_offset, 8 + bits);
        assert_eq!(
            (slice.frame_num, slice.poc_lsb, slice.delta_poc_bottom),
            (3, 6, -9)
        );
        assert_eq!(
            (slice.redundant_pic_cnt, slice.num_ref_idx_l0_active),
            (2, 3)
        );
        assert_eq!(slice.modifications, [(0, 1), (1, 0), (2, 5)]);
        assert_eq!(slice.marking, head.marking);
        assert_eq!((slice.cabac_init_idc, slice.slice_qp_delta), (1, -4));
        assert_eq!(
            (
                slice.disable_deblocking_filter_idc,
                slice.slice_alpha_c0_offset_div2,
                slice.slice_beta_offset_div2
            ),
            (2, -6, 6)
        );
        let weights = slice.weights.unwrap();
        assert_eq!((weights.luma_log2_denom, weights.chroma_log2_denom), (5, 4));
        assert!(weights.luma_given && weights.chroma_given);
        // Inferred where not given: 2^denominator, offset 0.
        assert_eq!(weights.luma[..3], [[-3, 7], [32, 0], [32, 0]]);
        assert_eq!(
            weights.chroma[..3],
            [[[16, 0]; 2], [[1, -2], [3, -4]], [[16, 0]; 2]]
        );
    }

    /// Escapes inside a header are not counted in its length.
    #[test]
    fn emulation_prevention_is_not_counted() {
        let seq = Seq {
            log2_frame_num: 16,
            ..Seq::default()
        };
        let pic = Pic::default();
        let sets = sets(&seq, &pic).unwrap();
        // frame_num 0 after a P slice type: zero bytes that need escapes.
        let head = Head {
            frame_num: 0,
            poc_lsb: 0,
            ..Head::p(0)
        };
        let (unit, bits) = head.write(&seq, &pic);
        assert!(unit.windows(3).any(|w| w == [0, 0, 3]), "{unit:x?}");
        let slice = super::slice(&unit, &sets).unwrap();
        assert_eq!(slice.data_bit_offset, 8 + bits);
    }
}
