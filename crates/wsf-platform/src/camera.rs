//! What the camera adapters share: the choice of the format, and the limits of
//! the pictures. Compiled on every OS so its tests run everywhere.

use std::cmp::Reverse;
use std::time::Duration;

use wsf_core::video::CodecCaps;

/// The largest picture of a camera, and the size of the virtual camera.
pub const MAX_SIZE: (u32, u32) = (1920, 1080);
/// The virtual camera of OBS Studio, as Windows names it.
pub const OBS_CAMERA: &str = "OBS Virtual Camera";
/// The same one on macOS.
pub const OBS_UID: &str = "7626645E-4425-469E-9D8B-97E0FA59AC75";
/// How long to wait for the next picture of a camera at least. One that comes
/// late, or half as often in dim light, would else have the one before it sent
/// again, at the cost of the bits of the new one.
pub const NEXT: Duration = Duration::from_millis(100);
/// How long a camera may take for its first picture.
pub const FIRST: Duration = Duration::from_secs(10);
/// A camera that gives none for this long is broken.
pub const STALLED: Duration = Duration::from_secs(5);
/// How soon a virtual camera gets a still picture again. On Windows it shows a
/// placeholder once a program read the same one ten times.
pub const REPEAT: Duration = Duration::from_millis(100);

/// What a device decodes, up to what a camera needs: a peer cannot make the
/// decoder allocate larger pictures. 1080 lines are coded as 1088.
pub fn limited(mut decoders: Vec<CodecCaps>) -> Vec<CodecCaps> {
    for caps in &mut decoders {
        caps.max_width = caps.max_width.min(1920);
        caps.max_height = caps.max_height.min(1088);
    }
    decoders
}

/// Slower pictures look like a series of stills.
const SMOOTH_MHZ: u32 = 24_000;
const WANTED_MHZ: u32 = 30_000;

/// A picture size and rate that a camera offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    /// In millihertz.
    pub rate_mhz: u32,
}

/// The index of the format to use: of the smooth ones the largest, then the one
/// nearest 30 pictures a second. Without a smooth one the fastest, then the
/// largest. Of equal ones the first. Only even sizes up to [`MAX_SIZE`] count.
pub fn choose(formats: &[Format]) -> Option<usize> {
    let usable = formats.iter().enumerate().filter(|(_, f)| {
        let even = |side: u32, max| side > 0 && side <= max && side.is_multiple_of(2);
        even(f.width, MAX_SIZE.0)
            && even(f.height, MAX_SIZE.1)
            && (1_000..=500_000).contains(&f.rate_mhz)
    });
    let best = usable.min_by_key(|(_, f)| {
        let missing = SMOOTH_MHZ.saturating_sub(f.rate_mhz);
        let pixels = Reverse(f.width * f.height);
        (missing, pixels, f.rate_mhz.abs_diff(WANTED_MHZ))
    });
    best.map(|(index, _)| index)
}

/// Which stream of OBS's camera on macOS takes pictures, from the direction
/// that each names (0: out of this program): the only one of that direction,
/// else the second, as OBS adds them.
pub fn sink(directions: &[Option<u32>]) -> Option<usize> {
    let mut out = (0..directions.len()).filter(|&i| directions[i] == Some(0));
    match (out.next(), out.next()) {
        (Some(only), None) => Some(only),
        _ => (directions.len() > 1).then_some(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sink_is_the_stream_out_of_this_program_else_the_second() {
        for (directions, expected) in [
            (&[Some(1), Some(0)][..], Some(1)),
            (&[Some(0), Some(1)], Some(0)),
            // Nothing said, or the same of both.
            (&[None, None], Some(1)),
            (&[Some(0), Some(0)], Some(1)),
            (&[Some(1), Some(1)], Some(1)),
            // Only the stream that apps read.
            (&[Some(1)], None),
            (&[], None),
        ] {
            assert_eq!(sink(directions), expected, "{directions:?}");
        }
    }

    #[test]
    fn a_camera_gives_the_largest_smooth_pictures() {
        // Formats as width, height and pictures a second, then the best one.
        type Case = (&'static [(u32, u32, f64)], Option<usize>);
        let cases: [Case; 9] = [
            // Uncompressed 1080p is slow over USB 2.
            (&[(1920, 1080, 5.0), (1280, 720, 30.0)], Some(1)),
            (&[(1920, 1080, 5.0), (1920, 1080, 30.0)], Some(1)),
            (&[(1280, 720, 60.0), (1920, 1080, 24.0)], Some(1)),
            // The rate nearest 30, of equal ones the first.
            (
                &[(640, 480, 60.0), (640, 480, 29.97), (640, 480, 25.0)],
                Some(1),
            ),
            (&[(640, 480, 30.0), (640, 480, 30.0)], Some(0)),
            // None is smooth: the fastest, then the largest.
            (
                &[(1920, 1080, 5.0), (640, 480, 15.0), (800, 600, 15.0)],
                Some(2),
            ),
            // Too large, odd or without a rate.
            (
                &[(3840, 2160, 30.0), (1920, 1440, 30.0), (640, 360, 30.0)],
                Some(2),
            ),
            (&[(641, 480, 30.0), (640, 480, 0.0), (0, 480, 30.0)], None),
            (&[], None),
        ];
        for (formats, best) in cases {
            let list: Vec<Format> = (formats.iter())
                .map(|&(width, height, rate)| Format {
                    width,
                    height,
                    rate_mhz: (rate * 1000.0) as u32,
                })
                .collect();
            assert_eq!(choose(&list), best, "{formats:?}");
        }
    }
}
