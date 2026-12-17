//! RGB pictures to NV12 in full range BT.709, on the CPU.

// Weights of red, green and blue in 1/32768, each row adding up to 1 or 0. They
// fit 16 bits, for which every processor has fast instructions.
const Y: [i32; 3] = [6_966, 23_436, 2_366];
const CB: [i32; 3] = [-3_754, -12_630, 16_384];
const CR: [i32; 3] = [16_384, -14_882, -1_502];

/// Bytes of an NV12 picture without padding, of an even size.
pub fn nv12_len(width: u32, height: u32) -> usize {
    width as usize * height as usize * 3 / 2
}

/// Converts a picture of four bytes per pixel, red or blue first, that starts
/// a row every `stride` bytes. Chroma is sited left: in line with the even
/// columns, between the rows.
///
/// # Panics
/// If a side is zero or odd, a slice is too short or `stride` is.
pub fn to_nv12(
    pixels: &[u8],
    stride: usize,
    (width, height): (u32, u32),
    blue_first: bool,
    nv12: &mut [u8],
) {
    let (width, height) = (width as usize, height as usize);
    assert!(width > 0 && width.is_multiple_of(2) && height.is_multiple_of(2));
    assert!(stride >= width * 4);
    let (luma, chroma) = nv12.split_at_mut(width * height);
    let rows = luma
        .chunks_exact_mut(width * 2)
        .zip(chroma.chunks_exact_mut(width));
    for (y, (luma, chroma)) in rows.enumerate() {
        let row = |y: usize| &pixels[y * stride..][..width * 4];
        let (upper, lower) = (row(2 * y), row(2 * y + 1));
        // The compiler makes a loop for each of the two.
        if blue_first {
            two_rows::<true>(upper, lower, luma, chroma);
        } else {
            two_rows::<false>(upper, lower, luma, chroma);
        }
    }
}

fn two_rows<const BLUE_FIRST: bool>(
    upper: &[u8],
    lower: &[u8],
    luma: &mut [u8],
    chroma: &mut [u8],
) {
    let (above, below) = luma.split_at_mut(chroma.len());
    let ((upper, _), (lower, _)) = (upper.as_chunks::<4>(), lower.as_chunks::<4>());
    for (pixels, luma) in [(upper, above), (lower, below)] {
        for (pixel, luma) in pixels.iter().zip(luma) {
            *luma = ((weigh(Y, rgb::<BLUE_FIRST>(*pixel)) + (1 << 14)) >> 15) as u8;
        }
    }
    let (chroma, _) = chroma.as_chunks_mut::<2>();
    let sum = |upper: [u8; 4], lower: [u8; 4]| {
        let (upper, lower) = (rgb::<BLUE_FIRST>(upper), rgb::<BLUE_FIRST>(lower));
        std::array::from_fn(|i| upper[i] + lower[i])
    };
    // The column on the left counts once, the own one twice and the one on the
    // right once. The first has none on its left.
    let weighted = |left: [i32; 3], own: [i32; 3], right: [i32; 3]| {
        cb_cr(std::array::from_fn(|i| left[i] + 2 * own[i] + right[i]))
    };
    let (first, second) = (sum(upper[0], lower[0]), sum(upper[1], lower[1]));
    chroma[0] = weighted(first, first, second);
    let pairs = upper
        .as_chunks::<2>()
        .0
        .iter()
        .zip(lower.as_chunks::<2>().0);
    let left = upper[1..].as_chunks::<2>().0.iter();
    let left = left.zip(lower[1..].as_chunks::<2>().0);
    for ((chroma, left), own) in chroma[1..].iter_mut().zip(left).zip(pairs.skip(1)) {
        *chroma = weighted(
            sum(left.0[0], left.1[0]),
            sum(own.0[0], own.1[0]),
            sum(own.0[1], own.1[1]),
        );
    }
}

fn rgb<const BLUE_FIRST: bool>([first, green, third, _]: [u8; 4]) -> [i32; 3] {
    let (red, blue) = if BLUE_FIRST {
        (third, first)
    } else {
        (first, third)
    };
    [red.into(), green.into(), blue.into()]
}

fn weigh(weights: [i32; 3], [red, green, blue]: [i32; 3]) -> i32 {
    weights[0] * red + weights[1] * green + weights[2] * blue
}

/// From the sum of eight pixels.
fn cb_cr(sum: [i32; 3]) -> [u8; 2] {
    // 128.5: zero is in the middle, and half of one rounds.
    let part = |weights| ((weigh(weights, sum) + (257 << 17)) >> 18).min(255) as u8;
    [part(CB), part(CR)]
}

/// An NV12 picture for tests of encoders, the same on every OS: a gradient,
/// stripes that move by a column of 4 pixels, a box that moves by 8 and faint
/// noise in the top quarter that is new in every picture, so that frames get
/// as large as the bitrate allows.
#[cfg(test)]
pub fn test_picture(width: u32, height: u32, n: u32) -> Vec<u8> {
    let (left, top) = (n * 8 % (width - 64), n * 2 % (height - 64));
    let rgb = |x: u32, y: u32| {
        if (left..left + 64).contains(&x) && (top..top + 64).contains(&y) {
            return [250, 120, 30];
        }
        if y < height / 4 {
            // The finalizer of MurmurHash3.
            let mut z = (n * height + y) * width + x;
            z = (z ^ z >> 16).wrapping_mul(0x85eb_ca6b);
            z = (z ^ z >> 13).wrapping_mul(0xc2b2_ae35);
            return [104 + (z ^ z >> 16) as u8 % 16; 3];
        }
        match y < height / 2 {
            true => [(x * 255 / width) as u8, (y * 255 / height) as u8, 90],
            false if (x / 4 + n + y / 8).is_multiple_of(3) => [20; 3],
            false => [240; 3],
        }
    };
    let pixels: Vec<u8> = (0..height)
        .flat_map(|y| (0..width).map(move |x| rgb(x, y)))
        .flat_map(|[r, g, b]| [r, g, b, 0])
        .collect();
    let mut nv12 = vec![0; nv12_len(width, height)];
    to_nv12(
        &pixels,
        width as usize * 4,
        (width, height),
        false,
        &mut nv12,
    );
    nv12
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Rows `stride` bytes apart, with junk behind their pixels.
    fn picture(stride: usize, height: usize, pixel: impl Fn(usize, usize) -> [u8; 4]) -> Vec<u8> {
        let mut bytes = vec![0xa5; stride * height];
        for (y, row) in bytes.chunks_exact_mut(stride).enumerate() {
            for (x, out) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                *out = pixel(x, y);
            }
        }
        bytes
    }

    #[test]
    fn colors_are_full_range_bt709() {
        // By hand: Y = 0.2126 R + 0.7152 G + 0.0722 B, Cb = 128 + (B - Y) /
        // 1.8556, Cr = 128 + (R - Y) / 1.5748.
        for (rgb, yuv) in [
            ([0, 0, 0], [0, 128, 128]),
            ([255, 255, 255], [255, 128, 128]),
            ([128, 128, 128], [128, 128, 128]),
            ([255, 0, 0], [54, 99, 255]),
            ([0, 255, 0], [182, 30, 12]),
            ([0, 0, 255], [18, 255, 116]),
            ([200, 100, 50], [118, 92, 180]),
        ] {
            let [red, green, blue] = rgb;
            let [y, cb, cr] = yuv;
            let expected = [[y; 16].as_slice(), &[cb, cr].repeat(4)].concat();
            let mut nv12 = vec![0; nv12_len(8, 2)];
            let bgrx = [blue, green, red, 7].repeat(16);
            to_nv12(&bgrx, 32, (8, 2), true, &mut nv12);
            assert_eq!(nv12, expected, "{rgb:?}");
            let rgbx = [red, green, blue, 7].repeat(16);
            to_nv12(&rgbx, 32, (8, 2), false, &mut nv12);
            assert_eq!(nv12, expected, "{rgb:?}, red first");
        }
    }

    #[test]
    fn chroma_sits_on_the_even_columns_between_the_rows() {
        // Blue only in column 1 and in row 2. A stride that is no multiple of
        // a pixel, and the last row without padding.
        let stride = 4 * 4 + 3;
        let blue = |x, y| [if x == 1 || y == 2 { 255 } else { 0 }, 0, 0, 0];
        let pixels = picture(stride, 4, blue);
        let pixels = &pixels[..stride * 3 + 16];
        let mut nv12 = vec![0; nv12_len(4, 4)];
        to_nv12(pixels, stride, (4, 4), true, &mut nv12);
        let (luma, chroma) = nv12.split_at(16);
        assert_eq!(
            luma,
            [0, 18, 0, 0, 0, 18, 0, 0, 18, 18, 18, 18, 0, 18, 0, 0]
        );
        // A quarter comes from the column beside it: 128 + 127.5 / 4. In the
        // rows below one is all blue: 128 + 127.5 * 5 / 8.
        let cb: Vec<u8> = chroma.iter().copied().step_by(2).collect();
        assert_eq!(cb, [160, 160, 208, 208]);
    }

    #[test]
    #[ignore = "a measurement, for a release build"]
    fn conversion_time() {
        let (width, height) = (2560, 1440);
        let pixels = picture(width * 4, height, |x, y| {
            [x as u8, y as u8, (x ^ y) as u8, 0]
        });
        let size = (width as u32, height as u32);
        let mut nv12 = vec![0; nv12_len(size.0, size.1)];
        let mut times = [(); 100].map(|()| {
            let start = Instant::now();
            let pixels = std::hint::black_box(&pixels);
            to_nv12(pixels, width * 4, size, true, &mut nv12);
            std::hint::black_box(&nv12);
            start.elapsed()
        });
        times.sort();
        println!("2560x1440: median {:?}, slowest {:?}", times[50], times[99]);
    }
}
