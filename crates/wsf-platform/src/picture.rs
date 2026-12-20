//! What the renderers of decoded pictures share: color, areas and the math
//! that places a picture in a window. Compiled on every OS so its tests run
//! everywhere; Windows and Linux draw with it.

/// Largest side of a coded picture. Bounds what a hostile stream can make
/// the decoder allocate.
pub const MAX_SIDE: u32 = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Matrix {
    Bt601,
    Bt709,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub matrix: Matrix,
    pub full_range: bool,
}

/// A rectangle in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Rows that turn (Y, Cb, Cr, 1), each from 0 to 1, into R, G and B.
pub fn to_rgb(color: Color) -> [[f32; 4]; 3] {
    let (kr, kb) = match color.matrix {
        Matrix::Bt601 => (0.299, 0.114),
        Matrix::Bt709 => (0.2126, 0.0722),
    };
    let kg = 1.0 - kr - kb;
    let (y, black, c) = if color.full_range {
        (1.0, 0.0, 1.0)
    } else {
        (255.0 / 219.0, 16.0 / 219.0, 255.0 / 224.0)
    };
    let row = |cb: f32, cr: f32| {
        let (cb, cr) = (cb * c, cr * c);
        [y, cb, cr, -black - (cb + cr) * 128.0 / 255.0]
    };
    [
        row(0.0, 2.0 * (1.0 - kr)),
        row(-2.0 * (1.0 - kb) * kb / kg, -2.0 * (1.0 - kr) * kr / kg),
        row(2.0 * (1.0 - kb), 0.0),
    ]
}

/// The largest area with the picture's aspect ratio, centred in the target.
pub fn fit(picture: &Area, width: u32, height: u32) -> Area {
    let [w, h, tw, th] = [picture.width, picture.height, width, height].map(u64::from);
    let (w, h) = if w * th >= h * tw {
        (width, ((h * tw + w / 2) / w).max(1) as u32)
    } else {
        (((w * th + h / 2) / h).max(1) as u32, height)
    };
    Area {
        x: (width - w) / 2,
        y: (height - h) / 2,
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Y, Cb and Cr as 8-bit codes, computed by hand from the luma
    /// coefficients of BT.601 (0.299, 0.114) and BT.709 (0.2126, 0.0722):
    /// black, white and full red.
    #[test]
    fn colors_follow_the_standards() {
        let cases: [(_, _, [[u8; 3]; 3]); 4] = [
            (
                Matrix::Bt601,
                false,
                [[16, 128, 128], [235, 128, 128], [81, 90, 240]],
            ),
            (
                Matrix::Bt709,
                false,
                [[16, 128, 128], [235, 128, 128], [63, 102, 240]],
            ),
            (
                Matrix::Bt601,
                true,
                [[0, 128, 128], [255, 128, 128], [76, 85, 255]],
            ),
            (
                Matrix::Bt709,
                true,
                [[0, 128, 128], [255, 128, 128], [54, 99, 255]],
            ),
        ];
        let expected = [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [1.0, 0.0, 0.0]];
        for (matrix, full_range, codes) in cases {
            let color = Color { matrix, full_range };
            let rows = to_rgb(color);
            for (code, rgb) in codes.into_iter().zip(expected) {
                let yuv = code.map(|v| f32::from(v) / 255.0);
                let yuv = [yuv[0], yuv[1], yuv[2], 1.0];
                for (row, want) in rows.iter().zip(rgb) {
                    let got: f32 = row.iter().zip(yuv).map(|(a, b)| a * b).sum();
                    // The codes are rounded to whole steps.
                    assert!(
                        (got - want).abs() <= 2.0 / 255.0,
                        "{color:?} {code:?}: {got}, not {want}"
                    );
                }
            }
        }
    }

    fn area(x: u32, y: u32, width: u32, height: u32) -> Area {
        Area {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn pictures_fit_centred_with_their_aspect_ratio() {
        let cases = [
            // Equal sizes fill the target.
            ((1920, 1080), (1920, 1080), area(0, 0, 1920, 1080)),
            // Wider: black above and below.
            ((200, 100), (100, 100), area(0, 25, 100, 50)),
            // Taller: black left and right.
            ((100, 200), (100, 100), area(25, 0, 50, 100)),
            // 16:9 in odd sizes: 1279 * 9 / 16 = 719.4 rows, one black row
            // above.
            ((1920, 1080), (1279, 721), area(0, 1, 1279, 719)),
            // 10 / 3 = 3.3 rows, three black rows above.
            ((3, 1), (10, 10), area(0, 3, 10, 3)),
            // Never less than a pixel.
            ((1, 1000), (1000, 1), area(499, 0, 1, 1)),
        ];
        for ((w, h), (tw, th), expected) in cases {
            assert_eq!(
                fit(&area(0, 0, w, h), tw, th),
                expected,
                "{w}x{h} in {tw}x{th}"
            );
        }
    }
}
