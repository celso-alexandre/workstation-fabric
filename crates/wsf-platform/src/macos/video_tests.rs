//! VideoToolbox decoding on a Mac, gated: `WSF_LIVE_GPU_TESTS=1` and
//! `--ignored`. They decode and compare in memory; nothing shows. The panel
//! has a test binary of its own (`tests/macos_window.rs`), since AppKit needs
//! the main thread.

use std::ptr::NonNull;
use std::time::{Duration, Instant};

use objc2_core_foundation::{CFDictionary, CFRetained, CFString, CFType};
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress,
    CVPixelBufferGetBaseAddressOfPlane, CVPixelBufferGetBytesPerRow,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferIOSurfacePropertiesKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use wsf_core::video::{
    Chroma, Codec, Decoder, DisplayMode, EncodeRequest, EncodedFrame, Encoder, Refresh,
    StreamConfig,
};

use super::capture::{Picture as Captured, tag};
use super::decode::{Picture, VtDecoder};
use super::encode::VideoToolbox;
use crate::convert::test_picture;
use crate::h264::tests::uncompressed;
use crate::h264::{Profile, Sequence};
use crate::picture::{Color, Matrix};

pub(super) fn live_camera() -> bool {
    let live = std::env::var("WSF_LIVE_CAMERA_TESTS").as_deref() == Ok("1");
    if !live {
        eprintln!("skipped: set WSF_LIVE_CAMERA_TESTS=1 to use the camera and the virtual camera");
    }
    live
}

fn live() -> bool {
    let live = std::env::var("WSF_LIVE_GPU_TESTS").as_deref() == Ok("1");
    if !live {
        eprintln!("skipped: set WSF_LIVE_GPU_TESTS=1 to use VideoToolbox");
    }
    live
}

pub(super) fn mode(width: u32, height: u32) -> DisplayMode {
    DisplayMode {
        width,
        height,
        refresh_mhz: 60_000,
        scale_milli: 1000,
    }
}

/// An NV12 picture in an IOSurface, full range BT.709, as the capture gives
/// them to the encoder.
fn nv12_buffer(nv12: &[u8], width: u32, height: u32) -> CFRetained<CVPixelBuffer> {
    // SAFETY: immutable static of the framework.
    let surface = unsafe { kCVPixelBufferIOSurfacePropertiesKey };
    let defaults = CFDictionary::<CFString, CFType>::from_slices(&[], &[]);
    let values: [&CFType; 1] = [&defaults];
    let attributes = CFDictionary::from_slices(&[surface], &values);
    let mut buffer = std::ptr::null_mut();
    let (width, height) = (width as usize, height as usize);
    // SAFETY: the dictionary has the types that Core Video documents;
    // `buffer` is writable.
    let status = unsafe {
        CVPixelBufferCreate(
            None,
            width,
            height,
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
            Some((*attributes).as_ref()),
            NonNull::from(&mut buffer),
        )
    };
    assert_eq!(status, 0);
    // SAFETY: a new object that we own.
    let buffer = unsafe { CFRetained::from_raw(NonNull::new(buffer).unwrap()) };
    let flags = CVPixelBufferLockFlags(0);
    // SAFETY: locked for writing, then unlocked.
    assert_eq!(unsafe { CVPixelBufferLockBaseAddress(&buffer, flags) }, 0);
    let (luma, chroma) = nv12.split_at(width * height);
    for (plane, source, rows) in [(0, luma, height), (1, chroma, height / 2)] {
        let base = CVPixelBufferGetBaseAddressOfPlane(&buffer, plane).cast::<u8>();
        let stride = CVPixelBufferGetBytesPerRowOfPlane(&buffer, plane);
        assert!(!base.is_null() && stride >= width);
        for (y, row) in source.chunks_exact(width).take(rows).enumerate() {
            // SAFETY: the locked plane has `rows` rows `stride` bytes apart.
            let out = unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), width) };
            out.copy_from_slice(row);
        }
    }
    // SAFETY: unlocks what was locked above.
    unsafe { CVPixelBufferUnlockBaseAddress(&buffer, flags) };
    tag(&buffer);
    buffer
}

/// The BGRA bytes of a decoded picture, row after row without padding.
pub(super) fn read(picture: &Picture) -> (u32, u32, Vec<u8>) {
    let buffer = &picture.0;
    let (width, height) = (
        CVPixelBufferGetWidth(buffer),
        CVPixelBufferGetHeight(buffer),
    );
    let flags = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: locked for reading, then unlocked.
    assert_eq!(unsafe { CVPixelBufferLockBaseAddress(buffer, flags) }, 0);
    let base = CVPixelBufferGetBaseAddress(buffer).cast::<u8>();
    let stride = CVPixelBufferGetBytesPerRow(buffer);
    assert!(!base.is_null() && stride >= width * 4);
    let mut bgra = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        // SAFETY: the locked buffer has `height` rows `stride` bytes apart.
        let row = unsafe { std::slice::from_raw_parts(base.add(y * stride), width * 4) };
        bgra.extend_from_slice(row);
    }
    // SAFETY: unlocks what was locked above.
    unsafe { CVPixelBufferUnlockBaseAddress(buffer, flags) };
    (width as u32, height as u32, bgra)
}

/// Luma of BGRA in full range by BT.709, as the source's NV12 has it.
fn luma(bgra: &[u8]) -> Vec<u8> {
    let weigh = |p: &[u8; 4]| {
        0.0722 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.2126 * f64::from(p[2])
    };
    bgra.as_chunks::<4>()
        .0
        .iter()
        .map(|p| weigh(p).round() as u8)
        .collect()
}

/// Peak signal to noise ratio in dB.
fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    let sum: f64 = a
        .iter()
        .zip(b)
        .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
        .sum();
    10.0 * (255.0 * 255.0 * a.len() as f64 / f64::max(sum, 1e-9)).log10()
}

const FRAMES: u32 = 40;
/// A refresh in the middle, as the source sends one after a loss.
const REFRESH: u32 = 20;

/// Generated pictures, encoded by VideoToolbox as a source of this Mac does.
fn videotoolbox_stream(codec: Codec, width: u32, height: u32) -> Vec<EncodedFrame> {
    let kbps = 30_000;
    let config = StreamConfig {
        codec,
        chroma: Chroma::Yuv420,
        mode: mode(width, height),
        max_bitrate_kbps: kbps,
    };
    let mut encoder = VideoToolbox::new(&config).unwrap();
    (0..FRAMES)
        .map(|n| {
            let request = EncodeRequest {
                frame: n,
                bitrate_kbps: kbps,
                refresh: match n {
                    0 | REFRESH => Refresh::Keyframe,
                    _ => Refresh::None,
                },
                acked: None,
            };
            let picture = Captured {
                buffer: nv12_buffer(&test_picture(width, height, n), width, height),
                presented: Instant::now(),
                arrived: Instant::now(),
            };
            let encoded = encoder.encode(&picture, &request).unwrap().unwrap();
            assert_eq!(encoded.reference.is_none(), n == 0 || n == REFRESH);
            EncodedFrame {
                frame: n,
                capture: Duration::from_millis(16) * n,
                reference: encoded.reference,
                data: encoded.data,
            }
        })
        .collect()
}

/// VideoToolbox encodes generated pictures and decodes them: every frame gives
/// its own picture at once, each is compared with the one it came from. At
/// 1920x1080 the coded height (1088) differs from the one shown.
#[test]
#[ignore = "uses VideoToolbox; set WSF_LIVE_GPU_TESTS=1"]
fn gpu_videotoolbox_round_trip() {
    if !live() {
        return;
    }
    println!("{:?}", super::viewer::decoders());
    for codec in [Codec::H264, Codec::Hevc] {
        for (width, height) in [(1920, 1080), (1278, 722)] {
            let frames = videotoolbox_stream(codec, width, height);
            let mut decoder = VtDecoder::new(codec).unwrap();
            // Refused before it reaches VideoToolbox; the keyframe after it
            // decodes.
            let refused = decoder.decode(&frames[1]).err().unwrap().to_string();
            assert!(refused.contains("no keyframe"), "{refused}");
            let (mut worst, mut before) = (f64::MAX, 0.0_f64);
            let mut previous: Option<Vec<u8>> = None;
            for frame in &frames {
                let name = format!("{codec:?} {width}x{height}, frame {}", frame.frame);
                let picture = decoder.decode(frame).unwrap().expect(&name);
                let (w, h, bgra) = read(&picture);
                assert_eq!((w, h), (width, height), "{name}");
                let decoded = luma(&bgra);
                let original = test_picture(width, height, frame.frame);
                let original = &original[..(width * height) as usize];
                worst = worst.min(psnr(&decoded, original));
                if let Some(previous) = previous.replace(original.to_vec()) {
                    before = before.max(psnr(&decoded, &previous));
                }
                // Inside the orange box of `test_picture`: its color.
                let n = frame.frame;
                let (left, top) = (n * 8 % (width - 64), n * 2 % (height - 64));
                let at = (((top + 32) * width + left + 32) * 4) as usize;
                let boxed = &bgra[at..at + 3];
                let near = boxed
                    .iter()
                    .zip([30, 120, 250])
                    .all(|(a, b)| a.abs_diff(b) <= 12);
                assert!(near, "{name}: box {boxed:?} in BGR");
            }
            println!(
                "{codec:?} {width}x{height}: {FRAMES} pictures, one per frame; worst luma {worst:.1} dB; the picture before at most {before:.1} dB"
            );
            assert!(worst > 32.0, "{codec:?} {width}x{height}");
            assert!(before < 20.0, "{codec:?} {width}x{height}");
        }
    }
}

/// Uncompressed H.264 pictures behind the headers that `wsf` writes, in each
/// range and matrix: black, white and red bands, as Y, Cb and Cr codes the
/// standards give for those colors. VideoToolbox must turn them into exact
/// BGRA, which a range or matrix error would miss by far more than a step.
/// One decoder for all, so that each new color description is a new format.
#[test]
#[ignore = "uses VideoToolbox; set WSF_LIVE_GPU_TESTS=1"]
fn gpu_colors_follow_the_stream() {
    if !live() {
        return;
    }
    // Black, white and full red, computed by hand from the luma
    // coefficients of BT.601 (0.299, 0.114) and BT.709 (0.2126, 0.0722).
    let cases: [(Matrix, bool, [[u8; 3]; 3]); 4] = [
        (
            Matrix::Bt709,
            true,
            [[0, 128, 128], [255, 128, 128], [54, 99, 255]],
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
            Matrix::Bt601,
            false,
            [[16, 128, 128], [235, 128, 128], [81, 90, 240]],
        ),
    ];
    let expected: [[u8; 3]; 3] = [[0, 0, 0], [255, 255, 255], [0, 0, 255]];
    for (width, height) in [(320, 240), (318, 242)] {
        let mut decoder = VtDecoder::new(Codec::H264).unwrap();
        let mut frame = 0;
        for (idr, (matrix, full_range, codes)) in (0..).zip(cases) {
            let mut sequence = Sequence::new(Profile::High, &mode(width, height), 20_000).unwrap();
            // Macroblocks with CABAC would take an encoder.
            sequence.cabac = false;
            sequence.color = Color { matrix, full_range };
            let band = |x: u32| (x * 3 / width) as usize;
            let mut nv12: Vec<u8> = (0..height)
                .flat_map(|_| (0..width).map(|x| codes[band(x)][0]))
                .collect();
            for _ in 0..height / 2 {
                for x in (0..width).step_by(2) {
                    nv12.extend(&codes[band(x)][1..]);
                }
            }
            // Four frames per picture: the picture, then three that repeat it.
            for data in uncompressed(&sequence, &nv12, idr) {
                let what =
                    format!("{width}x{height} {matrix:?} full range {full_range}, frame {frame}");
                let reference = (frame % 4 != 0).then(|| frame - 1);
                let encoded = EncodedFrame {
                    frame,
                    capture: Duration::from_millis(16) * frame,
                    reference,
                    data,
                };
                frame += 1;
                let picture = decoder.decode(&encoded).unwrap().expect(&what);
                let (w, h, bgra) = read(&picture);
                assert_eq!((w, h), (width, height), "{what}");
                for (n, want) in expected.iter().enumerate() {
                    // The middle of a band, away from where chroma blends.
                    let x = width * (2 * n as u32 + 1) / 6;
                    let at = (((height / 2) * width + x) * 4) as usize;
                    let got = &bgra[at..at + 3];
                    let near = got.iter().zip(want).all(|(a, b)| a.abs_diff(*b) <= 3);
                    assert!(near, "{what}: {got:?}, not {want:?} (BGR)");
                }
            }
        }
    }
}
