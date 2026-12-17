//! Codec and chroma choice (D27) and the default bitrate.

use super::{Chroma, Codec, CodecCaps, DisplayMode};

/// Best first: codec, chroma, and whether both ends must do it in hardware.
const ORDER: [(Codec, Chroma, bool); 9] = [
    (Codec::Hevc, Chroma::Yuv444, true),
    (Codec::H264, Chroma::Yuv444, true),
    (Codec::Hevc, Chroma::Yuv420, true),
    (Codec::H264, Chroma::Yuv420, true),
    (Codec::Av1, Chroma::Yuv420, true),
    (Codec::Hevc, Chroma::Yuv420, false),
    (Codec::H264, Chroma::Yuv420, false),
    (Codec::Av1, Chroma::Yuv420, false),
    (Codec::Synthetic, Chroma::Yuv420, false),
];

/// The best codec and chroma that the source encodes and the viewer decodes
/// at `mode`.
pub fn negotiate(
    encoders: &[CodecCaps],
    decoders: &[CodecCaps],
    mode: &DisplayMode,
) -> Option<(Codec, Chroma)> {
    ORDER.into_iter().find_map(|(codec, chroma, hardware)| {
        let able = |caps: &[CodecCaps]| {
            caps.iter().any(|c| {
                c.codec == codec
                    && c.chroma == chroma
                    && (c.hardware || !hardware)
                    && mode.width <= c.max_width
                    && mode.height <= c.max_height
            })
        };
        (able(encoders) && able(decoders)).then_some((codec, chroma))
    })
}

/// 0.3 bit per pixel at 4:2:0, 0.45 at 4:4:4, within 5 to 300 Mbit/s. The
/// values come from the estimate in `docs/PERFORMANCE.md`, not from a
/// measurement.
pub fn default_bitrate_kbps(mode: &DisplayMode, chroma: Chroma) -> u32 {
    let per_pixel = match chroma {
        Chroma::Yuv420 => 0.3,
        Chroma::Yuv444 => 0.45,
    };
    let pixels_per_s =
        f64::from(mode.width) * f64::from(mode.height) * f64::from(mode.refresh_mhz) / 1000.0;
    (pixels_per_s * per_pixel / 1000.0).clamp(5_000.0, 300_000.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODE: DisplayMode = DisplayMode {
        width: 2560,
        height: 1440,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    };

    fn caps(codec: Codec, chroma: Chroma, hardware: bool) -> CodecCaps {
        CodecCaps {
            codec,
            chroma,
            max_width: 4096,
            max_height: 4096,
            hardware,
        }
    }

    #[test]
    fn preference_order() {
        use Chroma::{Yuv420, Yuv444};
        use Codec::{Av1, H264, Hevc, Synthetic};
        // Removing the winner each time must walk this list.
        let best_first = [
            caps(Hevc, Yuv444, true),
            caps(H264, Yuv444, true),
            caps(Hevc, Yuv420, true),
            caps(H264, Yuv420, true),
            caps(Av1, Yuv420, true),
            caps(Hevc, Yuv420, false),
            caps(H264, Yuv420, false),
            caps(Synthetic, Yuv420, false),
        ];
        for i in 0..best_first.len() {
            let mut both = best_first[i..].to_vec();
            both.reverse();
            assert_eq!(
                negotiate(&both, &both, &MODE),
                Some((best_first[i].codec, best_first[i].chroma))
            );
        }
        assert_eq!(negotiate(&best_first, &[], &MODE), None);
    }

    #[test]
    fn full_chroma_needs_hardware_on_both_ends() {
        let encoders = [
            caps(Codec::Hevc, Chroma::Yuv444, true),
            caps(Codec::H264, Chroma::Yuv420, true),
        ];
        let decoders = [
            caps(Codec::Hevc, Chroma::Yuv444, false),
            caps(Codec::H264, Chroma::Yuv420, false),
        ];
        assert_eq!(
            negotiate(&encoders, &decoders, &MODE),
            Some((Codec::H264, Chroma::Yuv420))
        );
    }

    #[test]
    fn size_limits_of_either_end_count() {
        let big = [
            caps(Codec::Hevc, Chroma::Yuv420, true),
            caps(Codec::H264, Chroma::Yuv420, true),
        ];
        let small = [
            CodecCaps {
                max_height: 1088,
                ..big[0]
            },
            big[1],
        ];
        let h264 = Some((Codec::H264, Chroma::Yuv420));
        assert_eq!(negotiate(&big, &small, &MODE), h264);
        assert_eq!(negotiate(&small, &big, &MODE), h264);
    }

    #[test]
    fn synthetic_never_pairs_with_a_real_codec() {
        let synthetic = [caps(Codec::Synthetic, Chroma::Yuv420, false)];
        let real = [caps(Codec::H264, Chroma::Yuv420, false)];
        assert_eq!(negotiate(&synthetic, &real, &MODE), None);
    }

    #[test]
    fn default_bitrates() {
        let at = |width, height, refresh_mhz| DisplayMode {
            width,
            height,
            refresh_mhz,
            scale_milli: 1000,
        };
        // 2560 x 1440 x 165 Hz x 0.3 bit = 182.5 Mbit/s.
        let wqhd = at(2560, 1440, 165_000);
        assert_eq!(default_bitrate_kbps(&wqhd, Chroma::Yuv420), 182_476);
        assert_eq!(default_bitrate_kbps(&wqhd, Chroma::Yuv444), 273_715);
        let small = at(320, 200, 30_000);
        assert_eq!(default_bitrate_kbps(&small, Chroma::Yuv420), 5_000);
        let huge = at(7680, 4320, 120_000);
        assert_eq!(default_bitrate_kbps(&huge, Chroma::Yuv420), 300_000);
    }
}
