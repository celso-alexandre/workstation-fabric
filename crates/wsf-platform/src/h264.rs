//! H.264 parameter sets and slice headers (ITU-T H.264, sections 7.3 and
//! 7.4), for encoders that leave them to the application: progressive 8 bit
//! 4:2:0, every picture one slice, predicted from the picture before it.
//!
//! For decoders that leave parsing to the application (VA-API, D47): the
//! headers of peers' streams (`syntax`), the decoding process that keeps
//! references (`dpb`) and the buffers of VA-API (`va`).

pub mod dpb;
pub mod syntax;
pub mod va;

use wsf_core::video::DisplayMode;

use crate::picture::{Color, Matrix};

/// Bits of `frame_num` and of `pic_order_cnt_lsb`. A slice header never has
/// enough zero bits in a row to need emulation prevention with them.
pub const COUNTER_BITS: u32 = 8;
const START_CODE: [u8; 4] = [0, 0, 0, 1];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    High,
    Main,
    ConstrainedBaseline,
}

/// `level_idc`, macroblocks per second, macroblocks per picture and kbit/s
/// (Baseline and Main), from table A-1.
const LEVELS: [(u8, u64, u32, u32); 11] = [
    (31, 108_000, 3_600, 14_000),
    (32, 216_000, 5_120, 20_000),
    (40, 245_760, 8_192, 20_000),
    (41, 245_760, 8_192, 50_000),
    (42, 522_240, 8_704, 50_000),
    (50, 589_824, 22_080, 135_000),
    (51, 983_040, 36_864, 240_000),
    (52, 2_073_600, 36_864, 240_000),
    (60, 4_177_920, 139_264, 240_000),
    (61, 8_355_840, 139_264, 480_000),
    (62, 16_711_680, 139_264, 800_000),
];

/// What all pictures of a stream have in common.
#[derive(Debug, Clone, Copy)]
pub struct Sequence {
    pub profile: Profile,
    pub level: u8,
    /// CABAC instead of CAVLC.
    pub cabac: bool,
    /// Said in the video usability information. Full range BT.709 unless a
    /// test asks for another.
    pub color: Color,
    width: u32,
    height: u32,
    refresh_mhz: u32,
}

/// The place of a picture in the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    /// Pictures since the last IDR picture, which is 0.
    pub number: u32,
    /// Different from that of the IDR picture before. Only for number 0.
    pub idr_id: u16,
}

impl Picture {
    /// `frame_num`
    pub fn frame_num(&self) -> u32 {
        self.number % (1 << COUNTER_BITS)
    }

    /// `pic_order_cnt_lsb`. The order count goes up by 2 per picture.
    pub fn order_lsb(&self) -> u32 {
        self.number.wrapping_mul(2) % (1 << COUNTER_BITS)
    }
}

impl Sequence {
    /// For pictures of an even size. `None`: no level allows this mode.
    pub fn new(profile: Profile, mode: &DisplayMode, kbps: u32) -> Option<Sequence> {
        let (across, down) = (mode.width.div_ceil(16), mode.height.div_ceil(16));
        let picture = across.checked_mul(down)?;
        let rate = (u64::from(picture) * u64::from(mode.refresh_mhz)).div_ceil(1000);
        let fits = |&&(_, per_second, per_picture, most): &&(u8, u64, u32, u32)| {
            let side = across.max(down);
            rate <= per_second
                && picture <= per_picture
                && side * side <= 8 * per_picture
                && kbps <= most
        };
        Some(Sequence {
            profile,
            level: LEVELS.iter().find(fits)?.0,
            cabac: profile != Profile::ConstrainedBaseline,
            color: Color {
                matrix: Matrix::Bt709,
                full_range: true,
            },
            width: mode.width,
            height: mode.height,
            refresh_mhz: mode.refresh_mhz,
        })
    }

    /// Width and height in macroblocks.
    pub fn macroblocks(&self) -> (u32, u32) {
        (self.width.div_ceil(16), self.height.div_ceil(16))
    }

    /// What is cut off on the right and at the bottom, in units of 2 pixels.
    pub fn crop(&self) -> (u32, u32) {
        let (across, down) = self.macroblocks();
        (
            (across * 16 - self.width) / 2,
            (down * 16 - self.height) / 2,
        )
    }

    /// `num_units_in_tick` and `time_scale`. A picture lasts two ticks.
    pub fn timing(&self) -> (u32, u32) {
        (1000, 2 * self.refresh_mhz)
    }

    /// The sequence parameter set, behind a start code.
    pub fn sps(&self) -> Vec<u8> {
        let mut bits = Bits::default();
        let (profile, constraints) = match self.profile {
            Profile::High => (100, 0),
            Profile::Main => (77, 0),
            // It obeys the constraints of Baseline and of Main.
            Profile::ConstrainedBaseline => (66, 0b1100_0000),
        };
        bits.put(8, profile);
        bits.put(8, constraints);
        bits.put(8, self.level.into());
        bits.ue(0); // seq_parameter_set_id
        if self.profile == Profile::High {
            bits.ue(1); // chroma_format_idc: 4:2:0
            bits.ue(0); // bit_depth_luma_minus8
            bits.ue(0); // bit_depth_chroma_minus8
            bits.flag(false); // qpprime_y_zero_transform_bypass_flag
            bits.flag(false); // seq_scaling_matrix_present_flag
        }
        bits.ue(COUNTER_BITS - 4); // log2_max_frame_num_minus4
        bits.ue(0); // pic_order_cnt_type
        bits.ue(COUNTER_BITS - 4); // log2_max_pic_order_cnt_lsb_minus4
        bits.ue(1); // max_num_ref_frames
        bits.flag(false); // gaps_in_frame_num_value_allowed_flag
        let (across, down) = self.macroblocks();
        bits.ue(across - 1);
        bits.ue(down - 1);
        bits.flag(true); // frame_mbs_only_flag
        bits.flag(true); // direct_8x8_inference_flag
        let (right, bottom) = self.crop();
        bits.flag((right, bottom) != (0, 0));
        if (right, bottom) != (0, 0) {
            for offset in [0, right, 0, bottom] {
                bits.ue(offset);
            }
        }
        bits.flag(true); // vui_parameters_present_flag
        self.vui(&mut bits);
        bits.unit(0x67)
    }

    /// The video usability information (annex E).
    fn vui(&self, bits: &mut Bits) {
        bits.flag(false); // aspect_ratio_info_present_flag
        bits.flag(false); // overscan_info_present_flag
        bits.flag(true); // video_signal_type_present_flag
        bits.put(3, 5); // video_format: unspecified
        bits.flag(self.color.full_range); // video_full_range_flag
        bits.flag(true); // colour_description_present_flag
        // BT.709 primaries and transfer; the matrix of BT.709, or of BT.601
        // as SMPTE 170M has it.
        let matrix = match self.color.matrix {
            Matrix::Bt709 => 1,
            Matrix::Bt601 => 6,
        };
        for code in [1, 1, matrix] {
            bits.put(8, code); // primaries, transfer and matrix
        }
        bits.flag(false); // chroma_loc_info_present_flag: sited left
        bits.flag(true); // timing_info_present_flag
        let (tick, scale) = self.timing();
        bits.put(32, tick);
        bits.put(32, scale);
        bits.flag(false); // fixed_frame_rate_flag
        bits.flag(false); // nal_hrd_parameters_present_flag
        bits.flag(false); // vcl_hrd_parameters_present_flag
        bits.flag(false); // pic_struct_present_flag
        // Without this a decoder may hold pictures back to reorder them.
        bits.flag(true); // bitstream_restriction_flag
        bits.flag(true); // motion_vectors_over_pic_boundaries_flag
        bits.ue(0); // max_bytes_per_pic_denom
        bits.ue(0); // max_bits_per_mb_denom
        bits.ue(15); // log2_max_mv_length_horizontal
        bits.ue(15); // log2_max_mv_length_vertical
        bits.ue(0); // max_num_reorder_frames
        bits.ue(1); // max_dec_frame_buffering
    }

    /// The picture parameter set, behind a start code.
    pub fn pps(&self) -> Vec<u8> {
        let mut bits = Bits::default();
        bits.ue(0); // pic_parameter_set_id
        bits.ue(0); // seq_parameter_set_id
        bits.flag(self.cabac); // entropy_coding_mode_flag
        bits.flag(false); // bottom_field_pic_order_in_frame_present_flag
        bits.ue(0); // num_slice_groups_minus1
        bits.ue(0); // num_ref_idx_l0_default_active_minus1
        bits.ue(0); // num_ref_idx_l1_default_active_minus1
        bits.flag(false); // weighted_pred_flag
        bits.put(2, 0); // weighted_bipred_idc
        bits.ue(0); // pic_init_qp_minus26, signed
        bits.ue(0); // pic_init_qs_minus26, signed
        bits.ue(0); // chroma_qp_index_offset, signed
        bits.flag(true); // deblocking_filter_control_present_flag
        bits.flag(false); // constrained_intra_pred_flag
        bits.flag(false); // redundant_pic_cnt_present_flag
        if self.profile == Profile::High {
            bits.flag(true); // transform_8x8_mode_flag
            bits.flag(false); // pic_scaling_matrix_present_flag
            bits.ue(0); // second_chroma_qp_index_offset, signed
        }
        bits.unit(0x68)
    }

    /// The header of the slice that is all of `picture`, behind a start code,
    /// and its length in bits. The macroblocks follow at the next bit.
    pub fn slice_header(&self, picture: &Picture) -> (Vec<u8>, u32) {
        let (nal, bits) = self.slice(picture);
        let length = 8 * 5 + bits.count;
        (unit(nal, &bits.bytes), length)
    }

    fn slice(&self, picture: &Picture) -> (u8, Bits) {
        let idr = picture.number == 0;
        let mut bits = Bits::default();
        bits.ue(0); // first_mb_in_slice
        bits.ue(if idr { 7 } else { 5 }); // slice_type: all I or all P
        bits.ue(0); // pic_parameter_set_id
        bits.put(COUNTER_BITS, picture.frame_num());
        if idr {
            bits.ue(picture.idr_id.into());
        }
        bits.put(COUNTER_BITS, picture.order_lsb());
        if idr {
            bits.flag(false); // no_output_of_prior_pics_flag
            bits.flag(false); // long_term_reference_flag
        } else {
            bits.flag(false); // num_ref_idx_active_override_flag
            bits.flag(false); // ref_pic_list_modification_flag_l0
            bits.flag(false); // adaptive_ref_pic_marking_mode_flag
            if self.cabac {
                bits.ue(0); // cabac_init_idc
            }
        }
        bits.ue(0); // slice_qp_delta, signed
        bits.ue(0); // disable_deblocking_filter_idc
        bits.ue(0); // slice_alpha_c0_offset_div2, signed
        bits.ue(0); // slice_beta_offset_div2, signed
        (if idr { 0x65 } else { 0x41 }, bits)
    }
}

/// A NAL unit with start code and emulation prevention (7.4.1).
fn unit(header: u8, payload: &[u8]) -> Vec<u8> {
    let mut unit = Vec::with_capacity(payload.len() + 8);
    unit.extend(START_CODE);
    unit.push(header);
    let mut zeros = 0;
    for &byte in payload {
        if zeros == 2 && byte <= 3 {
            unit.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        unit.push(byte);
    }
    unit
}

/// Writes bits, the first one highest.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    count: u32,
}

impl Bits {
    /// The lowest `count` bits of `value`.
    fn put(&mut self, count: u32, value: u32) {
        for bit in (0..count).rev() {
            let free = 7 - self.count % 8;
            if free == 7 {
                self.bytes.push(0);
            }
            if let Some(last) = self.bytes.last_mut() {
                *last |= ((value >> bit & 1) as u8) << free;
            }
            self.count += 1;
        }
    }

    fn flag(&mut self, value: bool) {
        self.put(1, value.into());
    }

    /// Exp-Golomb code, `ue(v)`; that of 0 is the same in `se(v)`.
    fn ue(&mut self, value: u32) {
        let length = (value + 1).ilog2();
        self.put(length, 0);
        self.put(length + 1, value + 1);
    }

    /// Ends the payload (`rbsp_trailing_bits`) and makes a NAL unit of it.
    fn unit(mut self, header: u8) -> Vec<u8> {
        self.flag(true);
        unit(header, &self.bytes)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn mode(width: u32, height: u32, refresh_mhz: u32) -> DisplayMode {
        DisplayMode {
            width,
            height,
            refresh_mhz,
            scale_milli: 1000,
        }
    }

    /// `picture`, NV12 of this size, as an IDR picture of uncompressed
    /// macroblocks, then three pictures that repeat it.
    #[cfg(any(windows, target_os = "macos"))]
    pub fn uncompressed(sequence: &Sequence, picture: &[u8], idr_id: u16) -> [Vec<u8>; 4] {
        let (across, down) = sequence.macroblocks();
        let (width, height) = (sequence.width as usize, sequence.height as usize);
        let (luma, chroma) = picture.split_at(width * height);
        // What is cut off repeats the edge.
        let luma = |x: usize, y: usize| luma[y.min(height - 1) * width + x.min(width - 1)];
        let chroma = |x: usize, y: usize, part: usize| {
            chroma[y.min(height / 2 - 1) * width + x.min(width / 2 - 1) * 2 + part]
        };
        [0, 1, 2, 3].map(|number| {
            let (nal, mut bits) = sequence.slice(&Picture { number, idr_id });
            if number > 0 {
                bits.ue(across * down); // mb_skip_run
                return bits.unit(nal);
            }
            for mb in 0..across * down {
                bits.ue(25); // mb_type: I_PCM
                bits.put((8 - bits.count % 8) % 8, 0);
                let (x, y) = ((mb % across) as usize, (mb / across) as usize);
                for i in 0..256 {
                    bits.put(8, luma(x * 16 + i % 16, y * 16 + i / 16).into());
                }
                for part in [0, 1] {
                    for i in 0..64 {
                        bits.put(8, chroma(x * 8 + i % 8, y * 8 + i / 8, part).into());
                    }
                }
            }
            [sequence.sps(), sequence.pps(), bits.unit(nal)].concat()
        })
    }

    /// Bytes from the bits of a table in the specification.
    fn pack(bits: &str) -> Vec<u8> {
        let mut bits: String = bits.chars().filter(|c| !c.is_whitespace()).collect();
        bits.push('1');
        while !bits.len().is_multiple_of(8) {
            bits.push('0');
        }
        let byte = |at: usize| u8::from_str_radix(&bits[at..at + 8], 2).unwrap();
        (0..bits.len()).step_by(8).map(byte).collect()
    }

    #[test]
    fn parameter_sets_follow_the_specification() {
        // 62x46 at 60 Hz: 4 by 3 macroblocks, one unit cut off on both sides.
        let high = Sequence::new(Profile::High, &mode(62, 46, 60_000), 1_000).unwrap();
        let sps = pack(
            "01100100 00000000 00011111  1 010 1 1 0 0
             00101 1 00101 010 0  00100 011 1 1  1 1 010 1 010
             1  0 0 1 101 1 1 00000001 00000001 00000001 0
             1 00000000000000000000001111101000 00000000000000011101010011000000 0
             0 0 0  1 1 1 1 000010000 000010000 1 010",
        );
        assert_eq!(high.sps(), [&[0, 0, 0, 1, 0x67][..], &sps].concat());
        let pps = pack("1 1 1 0 1 1 1 0 00 1 1 1 1 0 0 1 0 1");
        assert_eq!(high.pps(), [&[0, 0, 0, 1, 0x68][..], &pps].concat());
        // No three bytes inside a unit may look like a start code.
        assert_eq!(
            unit(0x65, &[0, 0, 0, 0, 1, 0, 0, 4, 0, 0, 3]),
            [0, 0, 0, 1, 0x65, 0, 0, 3, 0, 0, 3, 1, 0, 0, 4, 0, 0, 3, 3]
        );
    }

    #[test]
    fn the_level_fits_the_mode() {
        let level = |width, height, refresh, kbps| {
            Sequence::new(Profile::High, &mode(width, height, refresh), kbps).map(|s| s.level)
        };
        assert_eq!(level(1920, 1080, 30_000, 20_000), Some(40));
        assert_eq!(level(1920, 1080, 30_000, 30_000), Some(41));
        assert_eq!(level(1920, 1080, 60_000, 50_000), Some(42));
        assert_eq!(level(2560, 1440, 165_000, 80_000), Some(60));
        assert_eq!(level(3840, 2160, 60_000, 100_000), Some(52));
        assert_eq!(level(7680, 4320, 120_000, 100_000), Some(62));
        assert_eq!(level(3840, 2160, 240_000, 100_000), Some(61));
        assert_eq!(level(16_384, 16_384, 60_000, 100_000), None);
    }

    #[test]
    fn slice_headers_end_where_the_macroblocks_begin() {
        let high = Sequence::new(Profile::High, &mode(64, 48, 60_000), 1_000).unwrap();
        // first_mb, slice_type 7, pps, frame_num, idr_pic_id 1, order count,
        // two flags, four zeros.
        let idr = "1 0001000 1 00000000 010 00000000 0 0 1 1 1 1";
        // slice_type 5, frame_num 257 % 256, order count 514 % 256, three
        // flags, cabac_init_idc, four zeros.
        let p = "1 00110 1 00000001 00000010 0 0 0 1 1 1 1 1";
        for (number, nal, expected) in [(0, 0x65, idr), (257, 0x41, p)] {
            let (bytes, count) = high.slice_header(&Picture { number, idr_id: 1 });
            let mut packed = pack(expected);
            let length = expected.chars().filter(|c| !c.is_whitespace()).count();
            // Without the bit that `pack` ends with.
            packed.truncate(length.div_ceil(8));
            if length % 8 > 0 {
                *packed.last_mut().unwrap() &= 0xff << (8 - length % 8);
            }
            assert_eq!(bytes, [&[0, 0, 0, 1, nal][..], &packed].concat());
            assert_eq!(count as usize, 40 + length);
        }
    }
}
