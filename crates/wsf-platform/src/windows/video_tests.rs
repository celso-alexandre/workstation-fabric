//! Tests of decoding and drawing. The normal run uses only the CPU: software
//! transforms and the WARP rasterizer, no window. The `gpu_` tests need
//! `--ignored` and `WSF_LIVE_GPU_TESTS=1`.

use std::mem::ManuallyDrop;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncH264CABACEnable, ICodecAPI, IMFMediaEventGenerator, IMFMediaType, IMFTransform,
    METransformHaveOutput, METransformNeedInput, MF_LOW_LATENCY, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX,
    MF_TRANSFORM_ASYNC_UNLOCK, MFMediaType_Video, MFNominalRange_0_255, MFNominalRange_16_235,
    MFSampleExtension_CleanPoint, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFVideoTransferMatrix_BT709,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetForegroundWindow, GetWindowRect, IsWindowVisible, SendMessageW, WM_CLOSE,
    WM_DISPLAYCHANGE,
};
use windows::core::{HSTRING, Interface, w};
use wsf_core::Result;
use wsf_core::video::{
    Chroma, Codec, Decoder, DisplayMode, EncodedFrame, PlayStats, Player, Presented, Presenter,
    ReadyFrame, Recovery, StreamConfig, VideoSink, Window, play,
};

use super::decode::{Area, Color, MAX_LATE, MAX_SIDE, Matrix, MfDecoder, Picture, pair};
use super::gpu::{Gpu, create};
use super::mf::MediaFoundation;
use super::present::Renderer;
use crate::convert::test_picture;
use crate::h264::dpb::Stream;
use crate::h264::{Profile, Sequence, tests::uncompressed};

/// Only a machine without Media Foundation may skip these tests.
pub fn media_foundation() -> Option<&'static MediaFoundation> {
    match MediaFoundation::get() {
        Ok(mf) => Some(mf),
        Err(e) => {
            let system = std::env::var("SystemRoot").unwrap();
            let library = std::path::Path::new(&system).join(r"System32\mfplat.dll");
            assert!(!library.exists(), "{e}");
            eprintln!("skipped: this Windows has no Media Foundation");
            None
        }
    }
}

pub fn live_camera() -> bool {
    let live = std::env::var("WSF_LIVE_CAMERA_TESTS").as_deref() == Ok("1");
    if !live {
        eprintln!("skipped: set WSF_LIVE_CAMERA_TESTS=1 to use the camera and the virtual camera");
    }
    live
}

pub fn live_gpu() -> bool {
    let live = std::env::var("WSF_LIVE_GPU_TESTS").as_deref() == Ok("1");
    if !live {
        eprintln!("skipped: set WSF_LIVE_GPU_TESTS=1 to use the GPU and open a window");
    }
    live
}

pub fn mode(width: u32, height: u32, fps: u32) -> DisplayMode {
    DisplayMode {
        width,
        height,
        refresh_mhz: fps * 1000,
        scale_milli: 1000,
    }
}

/// An encoder transform that returns every frame at once.
struct TestEncoder {
    mf: &'static MediaFoundation,
    transform: IMFTransform,
    /// Of an asynchronous transform: its events, and how often it asked for
    /// input and offered output without an answer yet.
    events: Option<(IMFMediaEventGenerator, [u32; 2])>,
    frame: u32,
}

impl TestEncoder {
    /// Microsoft's software H.264 encoder.
    fn software(mode: &DisplayMode, full_range: bool) -> TestEncoder {
        Self::new(Codec::H264, false, mode, full_range, false)
    }

    /// Microsoft's software H.264 encoder with CABAC, which it leaves out
    /// unless asked.
    fn software_cabac(mode: &DisplayMode) -> TestEncoder {
        Self::new(Codec::H264, false, mode, true, true)
    }

    /// The GPU vendor's encoder.
    fn hardware(codec: Codec, mode: &DisplayMode) -> TestEncoder {
        Self::new(codec, true, mode, true, false)
    }

    fn new(
        codec: Codec,
        hardware: bool,
        mode: &DisplayMode,
        full_range: bool,
        cabac: bool,
    ) -> TestEncoder {
        let mf = MediaFoundation::get().unwrap();
        let subtype = match codec {
            Codec::Hevc => MFVideoFormat_HEVC,
            _ => MFVideoFormat_H264,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: subtype,
        };
        let kind = match hardware {
            true => MFT_ENUM_FLAG_HARDWARE,
            false => MFT_ENUM_FLAG_SYNCMFT,
        };
        let flags = kind | MFT_ENUM_FLAG_SORTANDFILTER;
        let found = mf.transforms(MFT_CATEGORY_VIDEO_ENCODER, flags, None, Some(output), None);
        let found = found.unwrap();
        let range = match full_range {
            true => MFNominalRange_0_255,
            false => MFNominalRange_16_235,
        };
        // 0.6 bit per pixel: twice what streams get by default.
        let pixels = u64::from(mode.width) * u64::from(mode.height);
        let bitrate = pixels * u64::from(mode.refresh_mhz) * 6 / 10_000;
        // SAFETY: plain calls on objects that we own.
        unsafe {
            let transform: IMFTransform = found[0].ActivateObject().unwrap();
            let attributes = transform.GetAttributes().unwrap();
            let events = hardware.then(|| {
                let unlock = &MF_TRANSFORM_ASYNC_UNLOCK;
                attributes.SetUINT32(unlock, 1).unwrap();
                (transform.cast().unwrap(), [0, 0])
            });
            attributes.SetUINT32(&MF_LOW_LATENCY, 1).unwrap();
            let typed = |subtype| -> IMFMediaType {
                let new = mf.video_type(subtype).unwrap();
                for (key, value) in [
                    (&MF_MT_FRAME_SIZE, pair(mode.width, mode.height)),
                    (&MF_MT_FRAME_RATE, pair(mode.refresh_mhz, 1000)),
                    (&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1)),
                ] {
                    new.SetUINT64(key, value).unwrap();
                }
                for (key, value) in [
                    (&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0),
                    (&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0),
                    (&MF_MT_VIDEO_NOMINAL_RANGE, range.0),
                ] {
                    new.SetUINT32(key, value as u32).unwrap();
                }
                new
            };
            let encoded = typed(&subtype);
            let bitrate = bitrate.min(150_000_000) as u32;
            encoded.SetUINT32(&MF_MT_AVG_BITRATE, bitrate).unwrap();
            if codec == Codec::H264 {
                encoded.SetUINT32(&MF_MT_MPEG2_PROFILE, 100).unwrap();
            }
            if cabac {
                let properties: ICodecAPI = transform.cast().unwrap();
                let key = &CODECAPI_AVEncH264CABACEnable;
                properties.SetValue(key, &VARIANT::from(true)).unwrap();
            }
            transform.SetOutputType(0, &encoded, 0).unwrap();
            let raw = typed(&MFVideoFormat_NV12);
            transform.SetInputType(0, &raw, 0).unwrap();
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                transform.ProcessMessage(message, 0).unwrap();
            }
            TestEncoder {
                mf,
                transform,
                events,
                frame: 0,
            }
        }
    }

    fn encode(&mut self, nv12: &[u8]) -> EncodedFrame {
        let frame = self.frame;
        self.frame += 1;
        // SAFETY: plain calls on objects that we own; `data` is valid until
        // Unlock, and the sample that comes back is ours.
        unsafe {
            let input = self.mf.sample_from(&[nv12]).unwrap();
            input.SetSampleTime(i64::from(frame) * 100_000).unwrap();
            input.SetSampleDuration(100_000).unwrap();
            self.wait_for(0);
            self.transform.ProcessInput(0, &input, 0).unwrap();
            self.wait_for(1);
            let info = self.transform.GetOutputStreamInfo(0).unwrap();
            let provides = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32;
            let size = info.cbSize.max(1 << 20) as usize;
            let sample = (info.dwFlags & provides == 0).then(|| self.mf.sample(size).unwrap().0);
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(sample),
                ..Default::default()
            }];
            let result = self.transform.ProcessOutput(0, &mut buffers, &mut 0);
            result.expect("one frame out for one in");
            let [buffer] = buffers;
            let output = ManuallyDrop::into_inner(buffer.pSample).unwrap();
            let keyframe = output.GetUINT32(&MFSampleExtension_CleanPoint) == Ok(1);
            let bytes = output.ConvertToContiguousBuffer().unwrap();
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            bytes.Lock(&mut data, None, Some(&mut len)).unwrap();
            let copy = std::slice::from_raw_parts(data, len as usize).to_vec();
            bytes.Unlock().unwrap();
            EncodedFrame {
                frame,
                capture: Duration::from_millis(10) * frame,
                reference: (!keyframe).then(|| frame - 1),
                data: copy,
            }
        }
    }

    /// Waits until the transform wants input (0) or has output (1).
    fn wait_for(&mut self, what: usize) {
        let Some((events, pending)) = &mut self.events else {
            return;
        };
        while pending[what] == 0 {
            // SAFETY: plain calls; GetEvent waits for the next event.
            let event = unsafe { events.GetEvent(Default::default()).unwrap().GetType() };
            match event.unwrap() as i32 {
                e if e == METransformNeedInput.0 => pending[0] += 1,
                e if e == METransformHaveOutput.0 => pending[1] += 1,
                _ => {}
            }
        }
        pending[what] -= 1;
    }
}

/// An NV12 picture: a luma gradient above, a checkerboard with hard edges
/// below, color gradients, and a bright box that moves 16 pixels a frame.
pub struct Source {
    width: usize,
    height: usize,
    still: Vec<u8>,
    /// Fills a quarter of the luma, in another order in every picture.
    noise: Vec<u8>,
}

impl Source {
    pub fn new(mode: &DisplayMode) -> Source {
        let (width, height) = (mode.width as usize, mode.height as usize);
        let mut still = Vec::with_capacity(width * height * 3 / 2);
        for y in 0..height {
            still.extend((0..width).map(|x| match y < height / 2 {
                true => (x * 255 / width) as u8,
                false if (x / 8 + y / 8) % 2 == 0 => 40,
                false => 200,
            }));
        }
        for y in 0..height / 2 {
            for x in 0..width / 2 {
                still.push((64 + x * 256 / width) as u8);
                still.push((64 + y * 256 / height) as u8);
            }
        }
        Source {
            width,
            height,
            still,
            noise: Vec::new(),
        }
    }

    /// With noise, so that frames get as large as the bitrate allows.
    fn busy(mode: &DisplayMode) -> Source {
        let mut random = Random(7);
        let noise = (0..1 << 20).map(|_| 116 + random.below(24) as u8);
        Source {
            noise: noise.collect(),
            ..Source::new(mode)
        }
    }

    fn picture(&self, n: u32) -> Vec<u8> {
        let mut picture = self.still.clone();
        let x = n as usize * 16 % (self.width - 64);
        let y = n as usize * 4 % (self.height - 64);
        for row in y..y + 64 {
            picture[row * self.width + x..][..64].fill(235);
        }
        if !self.noise.is_empty() {
            for row in self.height / 4..self.height / 2 {
                let from =
                    (n as usize * 104_729 + row * row * 37) % (self.noise.len() - self.width);
                let noise = &self.noise[from..][..self.width];
                picture[row * self.width..][..self.width].copy_from_slice(noise);
            }
        }
        picture
    }

    /// Signal to noise of a decoded picture against picture `n`: luma, chroma.
    fn compare(&self, decoded: &[u8], n: u32) -> (f64, f64) {
        let original = self.picture(n);
        let (luma, chroma) = original.split_at(self.width * self.height);
        (
            psnr(&decoded[..luma.len()], luma),
            psnr(&decoded[luma.len()..], chroma),
        )
    }
}

/// `count` frames of H.264. A new encoder, and with it a keyframe, starts
/// every 10 frames.
pub fn encoded(
    source: &Source,
    mode: &DisplayMode,
    full_range: bool,
    count: u32,
) -> Vec<EncodedFrame> {
    let mut encoder = TestEncoder::software(mode, full_range);
    (0..count)
        .map(|n| {
            if n % 10 == 0 {
                encoder = TestEncoder::software(mode, full_range);
            }
            let frame = encoder.encode(&source.picture(n));
            assert_eq!(frame.reference.is_none(), n % 10 == 0);
            EncodedFrame {
                frame: n,
                capture: Duration::from_millis(10) * n,
                reference: frame.reference.map(|_| n - 1),
                data: frame.data,
            }
        })
        .collect()
}

/// Peak signal to noise ratio in dB, of up to 400,000 evenly spaced bytes.
pub fn psnr(a: &[u8], b: &[u8]) -> f64 {
    assert_eq!(a.len(), b.len());
    // An odd step visits all columns and both chroma components.
    let step = (a.len() / 200_000) | 1;
    let squares = a.iter().zip(b).step_by(step);
    let (sum, count) = squares.fold((0.0, 0.0), |(sum, count), (&a, &b)| {
        (sum + (f64::from(a) - f64::from(b)).powi(2), count + 1.0)
    });
    10.0 * (255.0 * 255.0 * count / f64::max(sum, 1e-9)).log10()
}

/// What encoding alone leaves is 43 dB and more here. The previous picture,
/// or the right one shifted by a pixel, stays below 34 dB.
const SAME_PICTURE: f64 = 38.0;

/// Copies the part of a texture that `crop` names, plane after plane.
pub fn read(gpu: &Gpu, texture: &ID3D11Texture2D, slice: u32, crop: &Area, nv12: bool) -> Vec<u8> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: the copy has the size and format of the source; the mapped
    // bytes are valid until Unmap.
    unsafe {
        texture.GetDesc(&mut desc);
        desc.ArraySize = 1;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let copy = gpu.texture(&desc).unwrap();
        let context = &gpu.context;
        context.CopySubresourceRegion(&copy, 0, 0, 0, 0, texture, slice, None);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let map = context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped));
        map.unwrap();
        let pitch = mapped.RowPitch as usize;
        let height = desc.Height as usize;
        let (rows, pixel) = match nv12 {
            true => (height * 3 / 2, 1),
            false => (height, 4),
        };
        let all = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * rows);
        let [x, y, w, h] = [crop.x, crop.y, crop.width, crop.height].map(|v| v as usize);
        let mut lines: Vec<usize> = (y..y + h).collect();
        if nv12 {
            lines.extend(height + y / 2..height + (y + h) / 2);
        }
        let line = |line| &all[line * pitch + x * pixel..][..w * pixel];
        let out = lines.into_iter().map(line).collect::<Vec<_>>().concat();
        context.Unmap(&copy, 0);
        out
    }
}

pub fn read_picture(gpu: &Gpu, picture: &Picture) -> Vec<u8> {
    read(gpu, &picture.texture, picture.slice, &picture.crop, true)
}

/// What the decoder gives for `frame`: the picture of this frame or of one
/// given before it, at most `MAX_LATE` behind, or none yet. Under CPU load a
/// picture came out only with the next frame (PROGRESS.md, open problem 8).
pub fn decoded(decoder: &mut MfDecoder, frame: &EncodedFrame) -> Option<Picture> {
    let picture = decoder.decode(frame).unwrap()?;
    let behind = frame.frame.checked_sub(picture.frame);
    assert!(
        behind.is_some_and(|behind| behind as usize <= MAX_LATE),
        "frame {} gave the picture of frame {}",
        frame.frame,
        picture.frame
    );
    Some(picture)
}

/// The frames of `frames` numbered on from `first`.
fn numbered_from(first: u32, frames: Vec<EncodedFrame>) -> Vec<EncodedFrame> {
    let renumber = |n: u32| n + first;
    let frames = frames.into_iter().map(|frame| EncodedFrame {
        frame: renumber(frame.frame),
        reference: frame.reference.map(renumber),
        ..frame
    });
    frames.collect()
}

#[test]
fn every_picture_shows_its_frame() {
    if media_foundation().is_none() {
        return;
    }
    let gpu = Gpu::warp();
    // 360 and 362 lines are coded as 368, 638 columns as 640.
    for (width, height, full_range) in [(640, 360, true), (638, 362, false), (320, 240, true)] {
        let mode = mode(width, height, 60);
        let source = Source::new(&mode);
        let mut decoder = MfDecoder::new(gpu.clone(), Codec::H264, &mode).unwrap();
        let (mut shown, mut last) = (0, None);
        for frame in encoded(&source, &mode, full_range, 24) {
            let Some(picture) = decoded(&mut decoder, &frame) else {
                continue;
            };
            let n = picture.frame;
            assert!(last < Some(n), "picture {n} after {last:?}");
            last = Some(n);
            shown += 1;
            assert_eq!((picture.crop.width, picture.crop.height), (width, height));
            assert_eq!(picture.color.full_range, full_range);
            let (luma, chroma) = source.compare(&read_picture(&gpu, &picture), n);
            assert!(
                luma > SAME_PICTURE && chroma > SAME_PICTURE,
                "{width}x{height}, picture {n}: luma {luma} dB, chroma {chroma} dB"
            );
        }
        // Only a new decoder may hold its first pictures back.
        assert!(
            shown > 24 - MAX_LATE,
            "{width}x{height}: {shown} of 24 frames shown"
        );
    }
}

#[test]
fn a_keyframe_of_another_size_changes_the_picture() {
    if media_foundation().is_none() {
        return;
    }
    let gpu = Gpu::warp();
    let mut decoder = MfDecoder::new(gpu.clone(), Codec::H264, &mode(640, 360, 60)).unwrap();
    for (first, (width, height)) in (0..).step_by(3).zip([(640, 360), (320, 240), (360, 640)]) {
        let mode = mode(width, height, 60);
        let source = Source::new(&mode);
        for frame in numbered_from(first, encoded(&source, &mode, true, 3)) {
            let Some(picture) = decoded(&mut decoder, &frame) else {
                continue;
            };
            // A late picture of the size before.
            let Some(n) = picture.frame.checked_sub(first) else {
                continue;
            };
            assert_eq!((picture.crop.width, picture.crop.height), (width, height));
            let (luma, _) = source.compare(&read_picture(&gpu, &picture), n);
            assert!(luma > SAME_PICTURE, "{width}x{height} {n}: {luma} dB");
        }
    }
}

/// The headers that the Linux source writes for encoders that have none.
#[test]
fn pictures_behind_our_own_headers_decode() {
    if media_foundation().is_none() {
        return;
    }
    let gpu = Gpu::warp();
    for (width, height) in [(320, 240), (318, 242)] {
        for profile in [Profile::High, Profile::Main, Profile::ConstrainedBaseline] {
            let mode = mode(width, height, 60);
            let source = Source::new(&mode);
            let mut sequence = Sequence::new(profile, &mode, 20_000).unwrap();
            // Macroblocks with CABAC would take an encoder.
            sequence.cabac = false;
            let mut decoder = MfDecoder::new(gpu.clone(), Codec::H264, &mode).unwrap();
            let originals = [0, 1].map(|idr| {
                let mut original = source.picture(idr);
                // Black and white in full range.
                original[..64].fill(0);
                original[64..128].fill(255);
                original
            });
            let mut frame = 0;
            for (idr, original) in (0..).zip(&originals) {
                // Four frames per picture.
                for data in uncompressed(&sequence, original, idr) {
                    let picture = decoded(
                        &mut decoder,
                        &EncodedFrame {
                            frame,
                            capture: Duration::from_millis(16) * frame,
                            reference: (frame % 4 != 0).then(|| frame - 1),
                            data,
                        },
                    );
                    frame += 1;
                    let Some(picture) = picture else { continue };
                    let n = picture.frame;
                    let what = format!("{width}x{height}, {profile:?}, picture {n}");
                    let crop = picture.crop;
                    assert_eq!((crop.width, crop.height), (width, height), "{what}");
                    let color = picture.color;
                    assert_eq!((color.matrix, color.full_range), (Matrix::Bt709, true));
                    let original = &originals[n as usize / 4];
                    assert!(read_picture(&gpu, &picture) == *original, "{what}");
                }
            }
        }
    }
}

/// SplitMix64.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let n = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((n ^ (n >> 31)) % limit as u64) as usize
    }
}

#[test]
fn after_damaged_frames_the_next_keyframe_decodes() {
    if media_foundation().is_none() {
        return;
    }
    let gpu = Gpu::warp();
    let mode = mode(320, 240, 60);
    let source = Source::new(&mode);
    let frames = encoded(&source, &mode, true, 20);

    let mut decoder = MfDecoder::new(gpu.clone(), Codec::H264, &mode).unwrap();
    let mut random = Random(1);
    let mut refused = 0;
    // Frames are numbered in the order given, as a viewer gets them.
    let mut given = 0;
    let mut next = |frame: &EncodedFrame| {
        given += 1;
        EncodedFrame {
            frame: given,
            reference: frame.reference.map(|_| given - 1),
            ..frame.clone()
        }
    };
    for round in 0..300 {
        for _ in 0..1 + random.below(3) {
            // Any frame, so this also feeds them out of order.
            let mut frame = next(&frames[random.below(frames.len())]);
            let len = frame.data.len();
            match round % 5 {
                0 => {
                    let len = 1 + random.below(4000);
                    frame.data = (0..len).map(|_| random.below(256) as u8).collect();
                }
                1 => frame.data.truncate(1 + random.below(len)),
                2 => (0..20).for_each(|_| frame.data[random.below(len)] ^= 1 << random.below(8)),
                // The headers: sizes, reference counts.
                3 => (0..3).for_each(|_| {
                    frame.data[random.below(len.min(40))] = random.below(256) as u8;
                }),
                _ => {}
            }
            match decoder.decode(&frame) {
                Ok(Some(picture)) => {
                    let crop = picture.crop;
                    assert!(
                        crop.width <= MAX_SIDE && crop.height <= MAX_SIDE,
                        "{crop:?}"
                    );
                    read_picture(&gpu, &picture);
                }
                Ok(None) => {}
                Err(_) => refused += 1,
            }
        }
        // The keyframe's picture, or with a frame after it the newer one's. A
        // picture of a damaged frame may still come out first.
        let n = round % 2 * 10;
        let mut keyframe = None;
        let (picture, keyframe) = (n..n + 3)
            .find_map(|k| {
                let frame = next(&frames[k]);
                let keyframe = *keyframe.get_or_insert(frame.frame);
                let picture = decoded(&mut decoder, &frame)?;
                (picture.frame >= keyframe).then_some((picture, keyframe))
            })
            .expect("a picture");
        let shown = n as u32 + picture.frame - keyframe;
        let (luma, _) = source.compare(&read_picture(&gpu, &picture), shown);
        assert!(luma > SAME_PICTURE, "round {round}: {luma} dB");
    }
    eprintln!("{refused} damaged frames were refused");
}

#[test]
fn frames_without_their_keyframe_are_errors() {
    if media_foundation().is_none() {
        return;
    }
    let mode = mode(320, 240, 60);
    let source = Source::new(&mode);
    let frames = encoded(&source, &mode, true, 12);

    let mut decoder = MfDecoder::new(Gpu::warp(), Codec::H264, &mode).unwrap();
    for frame in &frames[1..10] {
        assert!(decoder.decode(frame).is_err());
    }
    // A new decoder may give its first picture with the frame after it.
    let picture = decoded(&mut decoder, &frames[10]).or_else(|| decoded(&mut decoder, &frames[11]));
    assert!(picture.is_some_and(|picture| picture.frame >= 10));
}

/// Microsoft's H.264 encoder through the parser and decoding process of
/// VA-API decoding (D47), which are compiled on every OS: every unit parses,
/// frame_num and order counts go up from each IDR picture, the frame before
/// is kept and first in list 0, and CABAC slice headers end where their data
/// starts (the parser checks the alignment bits).
#[test]
fn media_foundation_streams_plan_for_va_api() {
    if media_foundation().is_none() {
        return;
    }
    // 638x362 is coded as 640x368.
    let mode = mode(638, 362, 60);
    let source = Source::new(&mode);
    // The encoder writes CAVLC unless asked for CABAC.
    let mut encoder = TestEncoder::software_cabac(&mode);
    let with_cabac = (0..30)
        .map(|n| encoder.encode(&source.picture(n)))
        .collect();
    let streams = [
        (true, false, encoded(&source, &mode, true, 30)),
        (false, false, encoded(&source, &mode, false, 30)),
        (true, true, with_cabac),
    ];
    for (full_range, asked_for_cabac, frames) in streams {
        let mut stream = Stream::default();
        let (mut last, mut cabac, mut slices) = (None, false, 0);
        for frame in frames {
            let n = frame.frame;
            let plan = (stream.frame(&frame.data)).unwrap_or_else(|e| panic!("frame {n}: {e}"));
            let crop = plan.sps.crop;
            assert_eq!((crop.width, crop.height), (638, 362), "frame {n}");
            assert_eq!(plan.sps.color.full_range, full_range, "frame {n}");
            let idr = frame.reference.is_none();
            assert!(plan.slices.iter().all(|s| s.header.idr == idr), "frame {n}");
            let max = 1 << plan.sps.log2_max_frame_num;
            let current = plan.current;
            match (idr, last) {
                (true, _) => {
                    assert_eq!((current.frame_num, current.poc[0]), (0, 0), "frame {n}");
                    assert!(plan.refs.is_empty(), "frame {n}");
                }
                (false, Some((frame_num, poc, surface))) => {
                    assert_eq!(current.frame_num, (frame_num + 1) % max, "frame {n}");
                    assert!(current.poc[0] > poc, "frame {n}");
                    for planned in plan.slices.iter().filter(|s| s.header.slice_type == 0) {
                        assert_eq!(planned.list0[0].surface, surface, "frame {n}");
                    }
                }
                (false, None) => panic!("frame {n} before a keyframe"),
            }
            assert!(current.reference, "frame {n}");
            cabac |= plan.pps.cabac;
            slices += plan.slices.len();
            last = Some((current.frame_num, current.poc[0], current.surface));
        }
        println!("full range {full_range}, CABAC {cabac}: {slices} slices in 30 frames");
        assert_eq!(cabac, asked_for_cabac);
    }
}

/// An NV12 picture on the CPU rasterizer. `luma` and `chroma` get positions
/// in their plane.
pub fn warp_picture(
    gpu: &Gpu,
    (width, height): (u32, u32),
    crop: Area,
    color: Color,
    luma: impl Fn(u32, u32) -> u8,
    chroma: impl Fn(u32, u32) -> [u8; 2],
) -> Picture {
    let mut data: Vec<u8> = Vec::new();
    for y in 0..height {
        data.extend((0..width).map(|x| luma(x, y)));
    }
    for y in 0..height / 2 {
        data.extend((0..width / 2).flat_map(|x| chroma(x, y)));
    }
    let texture = gpu.nv12(width, height).unwrap();
    let (context, data) = (&gpu.context, data.as_ptr().cast());
    // SAFETY: the bytes are both planes of the texture without gaps.
    unsafe { context.UpdateSubresource(&texture, 0, None, data, width, 0) };
    Picture {
        frame: 0,
        texture,
        slice: 0,
        crop,
        color,
        _sample: None,
    }
}

/// A render target in memory.
pub struct Canvas {
    pub gpu: Gpu,
    pub renderer: Renderer,
    texture: ID3D11Texture2D,
    pub target: ID3D11RenderTargetView,
    pub area: Area,
}

impl Canvas {
    pub fn new(gpu: &Gpu, width: u32, height: u32) -> Canvas {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let texture = gpu.texture(&desc).unwrap();
        let device = &gpu.device;
        // SAFETY: a view of a live texture.
        let target =
            create(|view| unsafe { device.CreateRenderTargetView(&texture, None, Some(view)) });
        Canvas {
            gpu: gpu.clone(),
            renderer: Renderer::new(gpu.clone()).unwrap(),
            texture,
            target: target.unwrap(),
            area: whole(width, height),
        }
    }

    /// Draws the picture and returns the pixels as (R, G, B).
    pub fn draw(&self, picture: &Picture) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
        let Area { width, height, .. } = self.area;
        let drawn = self.renderer.draw(picture, &self.target, width, height);
        drawn.unwrap();
        let pixels = read(&self.gpu, &self.texture, 0, &self.area, false);
        move |x, y| {
            let at = (y * width + x) as usize * 4;
            [pixels[at + 2], pixels[at + 1], pixels[at]]
        }
    }
}

pub fn whole(width: u32, height: u32) -> Area {
    Area {
        x: 0,
        y: 0,
        width,
        height,
    }
}

const FULL_709: Color = Color {
    matrix: Matrix::Bt709,
    full_range: true,
};

/// Y, Cb and Cr are computed by hand from the luma coefficients of BT.601
/// (0.299, 0.587, 0.114) and BT.709 (0.2126, 0.7152, 0.0722) and rounded.
#[test]
fn colors_match_the_standards() {
    const RGB: [[u8; 3]; 6] = [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 255],
        [0, 0, 0],
        [128, 128, 128],
    ];
    let limited_601 = [
        [81, 90, 240],
        [145, 54, 34],
        [41, 240, 110],
        [235, 128, 128],
        [16, 128, 128],
        [126, 128, 128],
    ];
    let limited_709 = [
        [63, 102, 240],
        [173, 42, 26],
        [32, 240, 118],
        [235, 128, 128],
        [16, 128, 128],
        [126, 128, 128],
    ];
    let full_601 = [
        [76, 85, 255],
        [150, 44, 21],
        [29, 255, 107],
        [255, 128, 128],
        [0, 128, 128],
        [128, 128, 128],
    ];
    let full_709 = [
        [54, 99, 255],
        [182, 30, 12],
        [18, 255, 116],
        [255, 128, 128],
        [0, 128, 128],
        [128, 128, 128],
    ];
    let gpu = Gpu::warp();
    // Six columns of 16 pixels.
    let canvas = Canvas::new(&gpu, 96, 16);
    for (matrix, full_range, patches) in [
        (Matrix::Bt601, false, limited_601),
        (Matrix::Bt709, false, limited_709),
        (Matrix::Bt601, true, full_601),
        (Matrix::Bt709, true, full_709),
    ] {
        let color = Color { matrix, full_range };
        let luma = |x: u32, _| patches[x as usize / 16][0];
        let chroma = |x: u32, _| {
            let [_, cb, cr] = patches[x as usize / 8];
            [cb, cr]
        };
        let picture = warp_picture(&gpu, (96, 16), whole(96, 16), color, luma, chroma);
        let pixel = canvas.draw(&picture);
        for (i, rgb) in RGB.into_iter().enumerate() {
            let drawn = pixel(i as u32 * 16 + 8, 8);
            let close = drawn.iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 2);
            assert!(close, "{color:?} {:?}: {drawn:?}, not {rgb:?}", patches[i]);
        }
    }
}

#[test]
fn equal_sizes_are_drawn_pixel_for_pixel() {
    let gpu = Gpu::warp();
    // The visible part starts inside the coded one; the rest is bright.
    let crop = Area {
        x: 4,
        y: 2,
        width: 120,
        height: 52,
    };
    let luma = |x: u32, y: u32| match (4..124).contains(&x) && (2..54).contains(&y) {
        true if (x + y).is_multiple_of(2) => 200,
        true => 10,
        false => 255,
    };
    let gray = |_, _| [128, 128];
    let picture = warp_picture(&gpu, (128, 64), crop, FULL_709, luma, gray);
    let pixel = Canvas::new(&gpu, 120, 52).draw(&picture);
    for y in 0..52 {
        for x in 0..120 {
            assert_eq!(pixel(x, y), [luma(x + 4, y + 2); 3], "({x}, {y})");
        }
    }
}

/// The red difference grows by 16 per chroma column. Even luma columns have
/// their own sample, odd ones lie halfway to the next.
#[test]
fn chroma_sits_on_the_left_luma_column() {
    let gpu = Gpu::warp();
    let cr = |x: u32| 48 + 16 * x as u8;
    let chroma = |x, _| [128, cr(x)];
    let picture = warp_picture(&gpu, (20, 8), whole(20, 8), FULL_709, |_, _| 128, chroma);
    let pixel = Canvas::new(&gpu, 20, 8).draw(&picture);
    for x in 0..18 {
        let cr = (f64::from(cr(x / 2)) + f64::from(cr(x.div_ceil(2)))) / 2.0;
        let red = (128.0 + 1.5748 * (cr - 128.0)).clamp(0.0, 255.0);
        let drawn = f64::from(pixel(x, 4)[0]);
        assert!((drawn - red).abs() <= 2.0, "column {x}: {drawn}, not {red}");
    }
}

#[test]
fn other_sizes_are_scaled_and_centred_on_black() {
    let gpu = Gpu::warp();
    // 2:1 in a square: 25 black rows, 50 of picture, 25 black. Then 1:2.
    let canvas = Canvas::new(&gpu, 100, 100);
    let [wide, tall] = [(64, 32), (32, 64)].map(|size| {
        // What lies beside the visible part must not bleed into it.
        let visible = whole(size.0, size.1);
        let luma = |x, y| if x < size.0 && y < size.1 { 255 } else { 0 };
        let chroma = |x, y| match x < size.0 / 2 && y < size.1 / 2 {
            true => [128, 128],
            false => [0, 0],
        };
        let coded = (size.0 + 8, size.1 + 8);
        canvas.draw(&warp_picture(&gpu, coded, visible, FULL_709, luma, chroma))
    });
    for along in [0, 50, 99] {
        for across in 0..100 {
            let expected = match (25..75).contains(&across) {
                true => [255; 3],
                false => [0; 3],
            };
            assert_eq!(wide(along, across), expected, "row {across}");
            assert_eq!(tall(across, along), expected, "column {across}");
        }
    }

    // Twice as large, each pixel lies a quarter from one column to the next.
    let (ramp, gray) = (|x, _| 20 * x as u8, |_, _| [128, 128]);
    let small = warp_picture(&gpu, (10, 10), whole(10, 10), FULL_709, ramp, gray);
    let pixel = Canvas::new(&gpu, 20, 20).draw(&small);
    for x in 0..20 {
        let expected = 20.0 * ((x as f64 + 0.5) / 2.0 - 0.5).clamp(0.0, 9.0);
        let drawn = f64::from(pixel(x, 10)[1]);
        assert!(
            (drawn - expected).abs() <= 1.0,
            "column {x}: {drawn}, not {expected}"
        );
    }
}

/// Gives `play` the next frame only when it is done with one, so that timing
/// does not decide what is shown.
struct Fed<S> {
    sink: S,
    frames: std::vec::IntoIter<EncodedFrame>,
    to: Option<mpsc::Sender<ReadyFrame>>,
}

impl<S> Fed<S> {
    /// Returns whether `play` will decode that frame after an error: it is a
    /// keyframe, or the last one.
    fn feed(&mut self) -> bool {
        let (Some(frame), Some(to)) = (self.frames.next(), &self.to) else {
            self.to = None;
            return true;
        };
        let keyframe = frame.reference.is_none();
        let ready = ReadyFrame {
            frame,
            present_at: Duration::ZERO,
            first_packet: Duration::ZERO,
            completed: Duration::ZERO,
            recovered: Recovery::None,
        };
        to.send(ready).unwrap();
        keyframe
    }
}

impl<S: VideoSink> VideoSink for Fed<S> {
    fn decode(&mut self, frame: &EncodedFrame) -> Result<bool> {
        let decoded = self.sink.decode(frame);
        match decoded {
            Ok(true) => {}
            Ok(false) => _ = self.feed(),
            Err(_) => while !self.feed() {},
        }
        decoded
    }

    fn present(&mut self) -> Result<Presented> {
        let presented = self.sink.present();
        self.feed();
        presented
    }
}

/// Draws in memory and passes on the green channel.
struct CanvasPresenter {
    canvas: Canvas,
    shown: mpsc::Sender<(u32, Vec<u8>)>,
}

impl Presenter for CanvasPresenter {
    type Frame = Picture;

    fn present(&mut self, picture: &Picture) -> Result<Presented> {
        let Area { width, height, .. } = self.canvas.area;
        let pixel = self.canvas.draw(picture);
        let green = (0..width * height).map(|i| pixel(i % width, i / width)[1]);
        self.shown.send((picture.frame, green.collect())).unwrap();
        Ok(Presented::Shown)
    }
}

#[test]
fn play_shows_the_stream_and_resumes_at_a_keyframe() {
    if media_foundation().is_none() {
        return;
    }
    let gpu = Gpu::warp();
    let mode = mode(320, 240, 60);
    let mut source = Source::new(&mode);
    // Without color, green is the luma.
    let luma = source.width * source.height;
    source.still[luma..].fill(128);
    let mut frames = encoded(&source, &mode, true, 16);
    frames[4].data = vec![0; 100];

    let (shown, pictures) = mpsc::channel();
    let canvas = Canvas::new(&gpu, 320, 240);
    let decoder = MfDecoder::new(gpu, Codec::H264, &mode).unwrap();
    let (to, rx) = mpsc::channel();
    let mut sink = Fed {
        sink: Player::new(decoder, CanvasPresenter { canvas, shown }),
        frames: frames.into_iter(),
        to: Some(to),
    };
    sink.feed();
    let stats = Mutex::new(PlayStats::default());
    let mut failed = Vec::new();
    play(&mut sink, &rx, Instant::now(), &stats, |n| failed.push(n)).unwrap();
    drop(sink);

    // 5 to 9 need the damaged frame.
    assert_eq!(failed, [4]);
    // From its first picture on, the decoder gives every frame's at once.
    // That may come with a later frame, which is then shown instead.
    let pictures: Vec<_> = pictures.iter().collect();
    let shown: Vec<u32> = pictures.iter().map(|(n, _)| *n).collect();
    let run = |first: u32, last: u32| {
        let start = shown.iter().position(|&n| n >= first)?;
        let run = &shown[start..start + (last + 1).checked_sub(shown[start])? as usize];
        let contiguous = run.iter().zip(shown[start]..).all(|(&n, m)| n == m);
        (contiguous && shown[start] < first + MAX_LATE as u32).then_some(run.len())
    };
    let (before, after) = (run(0, 3), run(10, 15));
    let together = before.zip(after).map(|(a, b)| a + b);
    assert_eq!(together, Some(shown.len()), "{shown:?}");
    for (n, drawn) in &pictures {
        let luma = psnr(drawn, &source.picture(*n)[..luma]);
        assert!(luma > SAME_PICTURE, "picture {n}: {luma} dB");
    }
}

pub fn print(what: &str, samples: &Window) {
    let s = samples.summary();
    eprintln!(
        "{what}: average {:.2?}, median {:.2?}, p99 {:.2?}, max {:.2?}",
        s.avg, s.p50, s.p99, s.max
    );
}

/// Waits until the GPU has finished the picture.
fn finish(gpu: &Gpu, picture: &Picture) {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    let corner = D3D11_BOX {
        right: 2,
        bottom: 2,
        back: 1,
        ..Default::default()
    };
    // SAFETY: the box lies in both textures, which have one format. Map waits
    // for the copy, which waits for the decoder.
    unsafe {
        picture.texture.GetDesc(&mut desc);
        desc.Width = 2;
        desc.Height = 2;
        desc.ArraySize = 1;
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let copy = gpu.texture(&desc).unwrap();
        let (texture, slice) = (&picture.texture, picture.slice);
        let context = &gpu.context;
        context.CopySubresourceRegion(&copy, 0, 0, 0, 0, texture, slice, Some(&corner));
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let map = context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped));
        map.unwrap();
        context.Unmap(&copy, 0);
    }
}

#[test]
#[ignore = "uses the GPU; set WSF_LIVE_GPU_TESTS=1"]
fn gpu_and_cpu_decode_h264_and_hevc() {
    if !live_gpu() {
        return;
    }
    let gpu = Gpu::hardware(None).unwrap();
    let mode = mode(2560, 1440, 120);
    let source = Source::busy(&mode);
    for codec in [Codec::H264, Codec::Hevc] {
        let mut encoder = TestEncoder::hardware(codec, &mode);
        let frames: Vec<_> = (0..120)
            .map(|n| encoder.encode(&source.picture(n)))
            .collect();
        let bytes: usize = frames.iter().map(|f| f.data.len()).sum();
        let kib = bytes / frames.len() / 1024;
        eprintln!("{codec:?} at 2560x1440, {kib} KiB per frame");
        // The software decoder for HEVC has no other test: there is no
        // software encoder for it.
        for (hardware, count) in [(true, 120), (false, 20)] {
            let mut decoder = MfDecoder::open(gpu.clone(), codec, &mode, hardware).unwrap();
            // Without its keyframe a frame fails. The keyframe must still work.
            assert!(decoder.decode(&frames[1]).is_err());
            let (mut returned, mut finished) = (Window::default(), Window::default());
            for frame in &frames[..count] {
                let start = Instant::now();
                let Some(picture) = decoded(&mut decoder, frame) else {
                    continue;
                };
                let n = picture.frame;
                returned.push(start.elapsed());
                finish(&gpu, &picture);
                finished.push(start.elapsed());
                assert_eq!(picture._sample.is_some(), hardware, "copied");
                let (luma, _) = source.compare(&read_picture(&gpu, &picture), n);
                assert!(luma > SAME_PICTURE, "{codec:?} picture {n}: {luma} dB");
            }
            eprintln!(
                "  {count} frames on the {}",
                if hardware { "GPU" } else { "CPU" }
            );
            print("    decode returned after", &returned);
            print("    picture finished after", &finished);
        }
    }
}

/// Decodes on the CPU the streams that `gpu_nvenc_encodes` wrote on Linux with
/// NVENC, and compares every picture with the generated one it came from.
#[test]
#[ignore = "reads streams of the gated NVENC test on Linux; set WSF_NVENC_STREAMS to their folder"]
fn nvenc_streams_decode() {
    let Some(folder) = std::env::var_os("WSF_NVENC_STREAMS") else {
        eprintln!("skipped: set WSF_NVENC_STREAMS to the folder of WSF_NVENC_OUT");
        return;
    };
    let gpu = Gpu::warp();
    let (mut streams, mut failed) = (0, Vec::new());
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some((codec, size)) = name.strip_suffix(".frames").and_then(|n| n.split_once('-'))
        else {
            continue;
        };
        let codec = match codec {
            "h264" => Codec::H264,
            "hevc" => Codec::Hevc,
            _ => continue,
        };
        let (width, height) = size.split_once('x').unwrap();
        let (width, height) = (width.parse().unwrap(), height.parse().unwrap());
        let decoder = MfDecoder::open(gpu.clone(), codec, &mode(width, height, 60), false);
        let mut decoder = decoder.unwrap();
        let data = std::fs::read(&path).unwrap();
        let (mut rest, mut n, mut last) = (data.as_slice(), 0, None);
        // The worst picture and its number, and the best match with the one
        // before.
        let (mut luma, mut chroma, mut other) = ((f64::MAX, 0), (f64::MAX, 0), 0.0_f64);
        let luma_len = (width * height) as usize;
        while let Some((len, after)) = rest.split_first_chunk::<4>() {
            let (data, after) = after.split_at(u32::from_le_bytes(*len) as usize);
            rest = after;
            let frame = EncodedFrame {
                frame: n,
                capture: Duration::from_millis(16) * n,
                reference: n.checked_sub(1),
                data: data.to_vec(),
            };
            n += 1;
            let Some(picture) = decoded(&mut decoder, &frame) else {
                continue;
            };
            let shown = picture.frame;
            assert_eq!(picture.color, FULL_709, "{name}, picture {shown}");
            assert_eq!((picture.crop.width, picture.crop.height), (width, height));
            let decoded = read_picture(&gpu, &picture);
            let original = test_picture(width, height, shown);
            let (decoded_luma, decoded_chroma) = decoded.split_at(luma_len);
            let (original_luma, original_chroma) = original.split_at(luma_len);
            for (worst, found) in [
                (&mut luma, psnr(decoded_luma, original_luma)),
                (&mut chroma, psnr(decoded_chroma, original_chroma)),
            ] {
                if found < worst.0 {
                    *worst = (found, shown);
                }
            }
            if let Some(before) = last.replace(original) {
                other = other.max(psnr(&decoded, &before));
            }
        }
        eprintln!(
            "{name}: {n} pictures, {FULL_709:?}, worst luma {:.1} dB (picture {}), chroma {:.1} dB (picture {}), the picture before {other:.1} dB",
            luma.0, luma.1, chroma.0, chroma.1,
        );
        if n != 60 || luma.0 <= 32.0 || chroma.0 <= 32.0 || other >= 20.0 {
            failed.push(name);
        }
        streams += 1;
    }
    assert!(streams > 0, "no streams in {folder:?}");
    assert!(failed.is_empty(), "{failed:?}");
}

fn find_window(title: &str) -> Option<HWND> {
    // SAFETY: plain call with two live strings.
    unsafe { FindWindowW(w!("wsf-viewer"), &HSTRING::from(title)) }.ok()
}

#[test]
#[ignore = "covers a monitor for 3 s; set WSF_LIVE_GPU_TESTS=1"]
fn gpu_window_shows_a_stream_without_taking_the_focus() {
    if !live_gpu() {
        return;
    }
    const FPS: u32 = 120;
    let monitors = super::screens().unwrap();
    let monitor = monitors.iter().find(|monitor| !monitor.primary);
    let monitor = *monitor.expect("a second monitor");
    let start = Instant::now();
    let viewer = super::display_viewer().unwrap();
    eprintln!("{:?} in {:.0?}", viewer.decoders(), start.elapsed());

    let config = StreamConfig {
        codec: Codec::Hevc,
        chroma: Chroma::Yuv420,
        mode: mode(monitor.width, monitor.height, FPS),
        max_bitrate_kbps: 150_000,
    };
    let source = Source::busy(&config.mode);
    let mut encoder = TestEncoder::hardware(config.codec, &config.mode);
    let frames: Vec<_> = (0..3 * FPS)
        .map(|n| encoder.encode(&source.picture(n)))
        .collect();

    let title = format!("wsf test {}", std::process::id());
    // SAFETY: plain call.
    let foreground = || unsafe { GetForegroundWindow() };
    let before = foreground();
    if before.is_invalid() {
        eprintln!("screen saver or lock screen: nothing is visible, the focus is not tested");
    }
    let start = Instant::now();
    let sink = viewer.open(&config, &monitor, &title);
    let mut sink = sink.unwrap();
    eprintln!("opened on {monitor:?} in {:.0?}", start.elapsed());
    let window = find_window(&title).unwrap();
    let mut bounds = RECT::default();
    // SAFETY: plain calls; `bounds` is live.
    unsafe {
        GetWindowRect(window, &mut bounds).unwrap();
        assert!(IsWindowVisible(window).as_bool());
    }
    assert_eq!(bounds, super::rect(&monitor));

    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let sender = std::thread::spawn(move || {
        for (n, frame) in (1..).zip(frames) {
            let at = Duration::from_secs(1) * n / FPS;
            std::thread::sleep(at.saturating_sub(start.elapsed()));
            let completed = start.elapsed();
            let ready = ReadyFrame {
                frame,
                // Late enough that decoding does not show in the intervals.
                present_at: at + Duration::from_millis(4),
                first_packet: completed,
                completed,
                recovered: Recovery::None,
            };
            tx.send(ready).unwrap();
        }
    });
    let stats = Mutex::new(PlayStats::default());
    let mut failed = Vec::new();
    play(&mut *sink, &rx, start, &stats, |frame| failed.push(frame)).unwrap();
    sender.join().unwrap();
    assert_eq!(foreground(), before, "the focus moved");
    assert!(failed.is_empty(), "{failed:?}");
    let stats = stats.into_inner().unwrap();
    eprintln!("{} shown, {} skipped", stats.shown, stats.skipped);
    print("  arrival to decoded", &stats.decode);
    print("  decoded to presented, waiting included", &stats.present);
    print("  between presents", &stats.interval);
    assert!(stats.shown >= 3 * FPS * 9 / 10);

    // The monitor is still there, so this message closes nothing.
    // SAFETY: a message without pointers to a window of this process.
    unsafe { SendMessageW(window, WM_DISPLAYCHANGE, None, None) };
    assert_eq!(sink.present().unwrap(), Presented::Shown);
    // SAFETY: as above.
    unsafe { SendMessageW(window, WM_CLOSE, None, None) };
    assert_eq!(sink.present().unwrap(), Presented::Closed);
    std::thread::spawn(move || drop(sink)).join().unwrap();
    assert_eq!(find_window(&title), None);
    assert_eq!(foreground(), before, "the focus moved");
}
