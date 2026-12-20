//! Tests of the source: conversion, encoders, and whole streams of generated
//! pictures. The normal run uses only the CPU. The `gpu_` tests need
//! `--ignored` and `WSF_LIVE_GPU_TESTS=1`. Nothing here captures the screen.

use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D11::{ID3D11ShaderResourceView, ID3D11Texture2D};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{
    Capture, Captured, Chroma, Codec, CodecCaps, DisplayHost, DisplayMode, DisplayTarget,
    DisplayViewer, EncodeRequest, Encoded, EncodedFrame, Encoder, Pipeline, Player, Presented,
    Presenter, Refresh, StreamConfig, VideoSink, VideoSource, Window, default_bitrate_kbps,
};
use wsf_core::{
    Capability, DisplayStats, Identity, Node, NodeConfig, PairedPeer, Result, TrustStore,
};

use super::convert::{Converter, Shape};
use super::decode::{Area, Color, Matrix, MfDecoder, Picture};
use super::encode::{MfEncoder, caps, encoders};
use super::gpu::Gpu;
use super::present::FineTimers;
use super::video_tests::*;

const LIMITED_709: Color = Color {
    matrix: Matrix::Bt709,
    full_range: false,
};

/// A picture as the desktop duplication gives it.
fn desktop(
    gpu: &Gpu,
    (width, height): (u32, u32),
    rgb: impl Fn(u32, u32) -> [u8; 3],
) -> ID3D11ShaderResourceView {
    let mut data: Vec<u8> = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        data.extend((0..width).flat_map(|x| {
            let [r, g, b] = rgb(x, y);
            [b, g, r, 0]
        }));
    }
    let size = (width, height);
    let texture = gpu.picture(DXGI_FORMAT_B8G8R8A8_UNORM, size, Default::default());
    let texture = texture.unwrap();
    let (context, data) = (&gpu.context, data.as_ptr().cast());
    // SAFETY: the bytes fill the texture without gaps.
    unsafe { context.UpdateSubresource(&texture, 0, None, data, width * 4, 0) };
    gpu.view(&texture).unwrap()
}

/// The bytes of an NV12 texture: luma, then chroma.
fn nv12(gpu: &Gpu, texture: &ID3D11Texture2D, width: u32, height: u32) -> Vec<u8> {
    read(gpu, texture, 0, &whole(width, height), true)
}

/// Red, green and blue, and Y, Cb and Cr, computed by hand from the luma
/// coefficients of BT.709 (0.2126, 0.7152, 0.0722).
const PATCHES: [([u8; 3], [u8; 3]); 6] = [
    ([255, 0, 0], [63, 102, 240]),
    ([0, 255, 0], [173, 42, 26]),
    ([0, 0, 255], [32, 240, 118]),
    ([255, 255, 255], [235, 128, 128]),
    ([0, 0, 0], [16, 128, 128]),
    ([128, 128, 128], [126, 128, 128]),
];

fn close(a: [u8; 3], b: [u8; 3], by: u8) -> bool {
    a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= by)
}

#[test]
fn colors_become_bt709_and_come_back() {
    let gpu = Gpu::warp();
    let source = desktop(&gpu, (96, 16), |x, _| PATCHES[x as usize / 16].0);
    let mut converter = Converter::new(gpu.clone(), 96, 16).unwrap();
    let texture = converter.convert(&source, None);
    let data = nv12(&gpu, &texture, 96, 16);
    let canvas = Canvas::new(&gpu, 96, 16);
    let drawn = canvas.draw(&Picture {
        frame: 0,
        texture,
        slice: 0,
        crop: whole(96, 16),
        color: LIMITED_709,
        _sample: None,
    });
    for (i, (rgb, [y, cb, cr])) in PATCHES.into_iter().enumerate() {
        // The middle of the patch, in luma and in chroma.
        let (luma, chroma) = (8 * 96 + i * 16 + 8, (16 + 4) * 96 + i * 16 + 8);
        let found = [data[luma], data[chroma], data[chroma + 1]];
        assert!(close(found, [y, cb, cr], 1), "{rgb:?}: {found:?}");
        let back = drawn(i as u32 * 16 + 8, 8);
        assert!(close(back, rgb, 3), "{rgb:?} came back as {back:?}");
    }
}

/// Red lines one pixel wide, whose red difference is 112 above gray.
#[test]
fn chroma_samples_sit_on_the_left_column() {
    let gpu = Gpu::warp();
    let is_red = |x, y| x == 4 || x == 11 || y == 5;
    let source = desktop(&gpu, (16, 8), |x, y| [255 * u8::from(is_red(x, y)), 0, 0]);
    let texture = Converter::new(gpu.clone(), 16, 8)
        .unwrap()
        .convert(&source, None);
    let data = nv12(&gpu, &texture, 16, 8);
    let cr = |x: usize, y: usize| i32::from(data[(8 + y) * 16 + x * 2 + 1]) - 128;
    // Column 4 belongs to sample 2 alone, column 11 to both its neighbours.
    let expected = [0, 0, 56, 0, 0, 28, 28, 0];
    for (x, expected) in expected.into_iter().enumerate() {
        let found = cr(x, 0);
        assert!(
            (found - expected).abs() <= 1,
            "{x}: {found}, not {expected}"
        );
    }
    // Row 5 is half of sample row 2.
    assert!((cr(0, 2) - 56).abs() <= 1, "{}", cr(0, 2));
    assert_eq!([cr(0, 1), cr(0, 3)], [0, 0]);
}

#[test]
fn the_pointer_covers_and_flips_the_desktop() {
    let gpu = Gpu::warp();
    // Gray values: 219 * v / 255 + 16 is the luma.
    let source = desktop(&gpu, (16, 8), |_, _| [0xc0; 3]);
    let mut converter = Converter::new(gpu.clone(), 16, 8).unwrap();
    let pixel = |v: u8, a: u8| [v, v, v, a];
    let colors = [pixel(255, 255), pixel(0, 128), pixel(0, 0), pixel(0, 0)];
    let flips = [pixel(0, 0), pixel(0, 0), pixel(255, 0), pixel(0, 0)];
    let shape = Shape {
        width: 4,
        height: 1,
        pixels: [colors, flips].concat().concat(),
    };
    let pointer = converter.pointer(&shape).unwrap();
    let luma = |v: u32| (16 + (219 * v + 127) / 255) as u8;
    let (plain, half, flipped) = (luma(0xc0), luma(0x60), luma(0x3f));
    let mut row = |at: [i32; 2], y: usize| {
        let texture = converter.convert(&source, Some((&pointer, at)));
        nv12(&gpu, &texture, 16, 8)[y * 16..][..16].to_vec()
    };
    let mut expected = [plain; 16];
    assert_eq!(row([3, 2], 1), expected);
    expected[3..6].copy_from_slice(&[235, half, flipped]);
    assert_eq!(row([3, 2], 2), expected);
    // Partly outside, on both sides.
    expected = [plain; 16];
    expected[..2].copy_from_slice(&[half, flipped]);
    assert_eq!(row([-1, 7], 7), expected);
    expected = [plain; 16];
    expected[14..].copy_from_slice(&[235, half]);
    assert_eq!(row([14, 0], 0), expected);
}

/// Generated pictures of a desktop: colors, text-like edges that scroll by 4
/// pixels a picture, and a box that moves by 8. A quarter is noise if `busy`,
/// new in every picture, so that frames get as large as the bitrate allows.
struct Scene {
    size: (u32, u32),
    noise: Vec<u8>,
}

impl Scene {
    fn new(mode: &DisplayMode, busy: bool) -> Scene {
        let mut random = Random(7);
        let len = if busy { 1 << 20 } else { 0 };
        Scene {
            size: (mode.width, mode.height),
            noise: (0..len).map(|_| random.below(48) as u8).collect(),
        }
    }

    fn rgb(&self, n: u32) -> impl Fn(u32, u32) -> [u8; 3] {
        let (width, height) = self.size;
        let (left, top) = (n * 8 % (width - 64), n * 2 % (height - 64));
        move |x, y| {
            if (left..left + 64).contains(&x) && (top..top + 64).contains(&y) {
                return [250, 120, 30];
            }
            if y < height / 4 && !self.noise.is_empty() {
                let at = n as usize * 104_729 + (y * width + x) as usize;
                return [96 + self.noise[at % self.noise.len()]; 3];
            }
            match y < height / 2 {
                true => [(x * 255 / width) as u8, (y * 255 / height) as u8, 90],
                false if (x / 4 + n + y / 8).is_multiple_of(3) => [20; 3],
                false => [240; 3],
            }
        }
    }

    fn picture(&self, gpu: &Gpu, n: u32) -> ID3D11ShaderResourceView {
        desktop(gpu, self.size, self.rgb(n))
    }
}

fn request(frame: u32, bitrate_kbps: u32, refresh: Refresh) -> EncodeRequest {
    EncodeRequest {
        frame,
        bitrate_kbps,
        refresh,
        acked: None,
    }
}

fn frame(number: u32, encoded: Encoded) -> EncodedFrame {
    EncodedFrame {
        frame: number,
        capture: Duration::from_millis(10) * number,
        reference: encoded.reference,
        data: encoded.data,
    }
}

/// Encodes `pictures` pictures, changes the bitrate after a third of them and
/// asks for a keyframe after two. Checks that every picture comes out at once
/// and right, and that the bitrate is kept.
fn encode_and_compare(
    gpu: &Gpu,
    (codec, hardware): (Codec, bool),
    mode: &DisplayMode,
    (before, after): (u32, u32),
    pictures: u32,
) {
    let scene = Scene::new(mode, true);
    let mut converter = Converter::new(gpu.clone(), mode.width, mode.height).unwrap();
    let mut encoder = MfEncoder::open(gpu, codec, mode, before, hardware).unwrap();
    let mut decoder = MfDecoder::new(gpu.clone(), codec, mode).unwrap();
    let desktops: Vec<_> = (0..LOOP).map(|n| scene.picture(gpu, n)).collect();
    let (change, again) = (pictures / 3, pictures * 2 / 3);
    let mut times = Window::default();
    let mut sizes = Vec::new();
    let (mut worst, mut other, mut originals) = (f64::MAX, 0.0_f64, Vec::new());
    for n in 0..pictures {
        let kbps = if n < change { before } else { after };
        let refresh = match n {
            0 => Refresh::Keyframe,
            n if n == again => Refresh::From(n - 1),
            _ => Refresh::None,
        };
        let nv12 = converter.convert(&desktops[n as usize % desktops.len()], None);
        originals.push(read(gpu, &nv12, 0, &whole(mode.width, mode.height), true));
        let start = Instant::now();
        let encoded = encoder.encode(&nv12, &request(n, kbps, refresh));
        let encoded = encoded.unwrap().unwrap();
        times.push(start.elapsed());
        assert_eq!(
            encoded.reference,
            n.checked_sub(1).filter(|_| refresh == Refresh::None),
            "picture {n}"
        );
        sizes.push(encoded.data.len());
        let Some(picture) = decoded(&mut decoder, &frame(n, encoded)) else {
            continue;
        };
        let shown = picture.frame as usize;
        let decoded = read_picture(gpu, &picture);
        worst = worst.min(psnr(&decoded, &originals[shown]));
        if let Some(before) = shown.checked_sub(1) {
            other = other.max(psnr(&decoded, &originals[before]));
        }
    }
    let mbits = |sizes: &[usize]| {
        let bits = sizes.iter().sum::<usize>() as f64 * 8.0;
        bits / sizes.len() as f64 * f64::from(mode.refresh_mhz) / 1e9
    };
    // Without the keyframe at the start of each part.
    let (first, second) = (
        mbits(&sizes[1..change as usize]),
        mbits(&sizes[change as usize..again as usize]),
    );
    eprintln!(
        "{codec:?}, hardware {hardware}, {mode:?}, worst picture {worst:.1} dB, the one before it {other:.1} dB"
    );
    eprintln!(
        "  {first:.1} of {:.1} Mbit/s, then {second:.1} of {:.1}, keyframes {} and {} KiB",
        f64::from(before) / 1e3,
        f64::from(after) / 1e3,
        sizes[0] / 1024,
        sizes[again as usize] / 1024,
    );
    print("  encode", &times);
    assert!(worst > 32.0 && other < 20.0, "{worst} dB, {other} dB");
    for (found, wanted) in [(first, before), (second, after)] {
        let part = found * 1000.0 / f64::from(wanted);
        assert!((0.8..1.2).contains(&part), "{found} of {wanted} kbit/s");
    }
}

/// Through encoder, decoder and the viewer's drawing. A stream that says
/// nothing about its range, or the wrong thing, turns black gray or gray
/// darker.
fn compare_colors(gpu: &Gpu, codec: Codec, hardware: bool) {
    let mode = mode(384, 192, 60);
    let source = desktop(gpu, (384, 192), |x, _| PATCHES[x as usize / 64].0);
    let mut converter = Converter::new(gpu.clone(), 384, 192).unwrap();
    let mut encoder = MfEncoder::open(gpu, codec, &mode, 20_000, hardware).unwrap();
    let mut decoder = MfDecoder::new(gpu.clone(), codec, &mode).unwrap();
    let canvas = Canvas::new(gpu, 384, 192);
    for n in 0..3 {
        let nv12 = converter.convert(&source, None);
        let encoded = encoder.encode(&nv12, &request(n, 20_000, Refresh::None));
        let encoded = frame(n, encoded.unwrap().unwrap());
        let Some(picture) = decoded(&mut decoder, &encoded) else {
            continue;
        };
        assert_eq!(picture.color, LIMITED_709);
        let drawn = canvas.draw(&picture);
        for (i, (rgb, _)) in (0..).zip(PATCHES) {
            let found = drawn(i * 64 + 32, 96);
            assert!(close(found, rgb, 3), "{codec:?}: {rgb:?} became {found:?}");
        }
    }
}

#[test]
fn the_software_encoder_gives_every_picture_at_once() {
    if media_foundation().is_none() {
        return;
    }
    let mode = mode(640, 360, 60);
    let gpu = Gpu::warp();
    compare_colors(&gpu, Codec::H264, false);
    encode_and_compare(&gpu, (Codec::H264, false), &mode, (12_000, 5_000), 180);
}

#[test]
#[ignore = "uses the GPU; set WSF_LIVE_GPU_TESTS=1"]
fn gpu_encoders_give_every_picture_at_once() {
    if !live_gpu() {
        return;
    }
    let gpu = Gpu::hardware(None).unwrap();
    for codec in [Codec::Hevc, Codec::H264] {
        for hardware in [true, false] {
            let start = Instant::now();
            let caps = caps(&gpu, codec, hardware);
            eprintln!("{caps:?} in {:.0?}", start.elapsed());
        }
    }
    let start = Instant::now();
    let all = encoders();
    eprintln!("all: {all:?} in {:.0?}", start.elapsed());
    compare_colors(&gpu, Codec::H264, true);
    compare_colors(&gpu, Codec::Hevc, true);
    for (codec, fps) in [(Codec::H264, 60), (Codec::Hevc, 60), (Codec::Hevc, 165)] {
        let mode = mode(2560, 1440, fps);
        let full = default_bitrate_kbps(&mode, Chroma::Yuv420);
        encode_and_compare(&gpu, (codec, true), &mode, (full, full / 3), 300);
    }
    for (width, height) in [(1920, 1080), (2560, 1440)] {
        let mode = mode(width, height, 60);
        let full = default_bitrate_kbps(&mode, Chroma::Yuv420);
        encode_and_compare(&gpu, (Codec::H264, false), &mode, (full, full / 3), 300);
    }
}

/// Plays a scene at the rate of the mode, then stays on its last picture.
struct Stage {
    converter: Converter,
    pictures: Vec<ID3D11ShaderResourceView>,
    interval: Duration,
    due: Instant,
    shown: usize,
    until: usize,
}

impl Capture for Stage {
    type Frame = ID3D11Texture2D;

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Captured<ID3D11Texture2D>>> {
        let wait = self.due.saturating_duration_since(Instant::now());
        std::thread::sleep(wait.min(timeout));
        if self.shown == self.until || wait > timeout {
            return Ok(None);
        }
        let at = Instant::now();
        let picture = &self.pictures[self.shown % self.pictures.len()];
        self.shown += 1;
        self.due = at.max(self.due + self.interval);
        let frame = self.converter.convert(picture, None);
        Ok(Some(Captured { frame, at }))
    }
}

/// How a generated display is streamed.
struct Setup {
    gpu: Gpu,
    caps: CodecCaps,
    mode: DisplayMode,
    pictures: usize,
}

struct TestHost(Setup);

impl DisplayHost for TestHost {
    fn encoders(&self) -> Vec<CodecCaps> {
        vec![self.0.caps]
    }

    fn can_extend(&self) -> bool {
        false
    }

    fn mode(&self, _: &ScreenInfo) -> Result<DisplayMode> {
        Ok(self.0.mode)
    }

    fn open(
        &mut self,
        target: &DisplayTarget,
        config: &StreamConfig,
        _: u64,
    ) -> Result<(ScreenInfo, Box<dyn VideoSource>)> {
        let DisplayTarget::Screen(screen) = target else {
            panic!("{target:?}");
        };
        let Setup {
            gpu,
            mode,
            pictures,
            caps,
        } = &self.0;
        let kbps = config.max_bitrate_kbps;
        let encoder = MfEncoder::open(gpu, config.codec, mode, kbps, caps.hardware)?;
        let scene = Scene::new(mode, true);
        let stage = Stage {
            converter: Converter::new(gpu.clone(), mode.width, mode.height).unwrap(),
            pictures: (0..LOOP).map(|n| scene.picture(gpu, n)).collect(),
            interval: mode.frame_interval(),
            due: Instant::now(),
            shown: 0,
            until: *pictures,
        };
        Ok((*screen, Box::new(Pipeline::new(stage, encoder, mode))))
    }
}

/// Pictures before a scene starts again.
const LOOP: u32 = 12;

/// Draws in memory and returns the pixels when somebody asked for them.
struct Offscreen {
    canvas: Canvas,
    asked: Asked,
}

// SAFETY: as for `WindowPresenter`, whose Direct3D objects are the same.
unsafe impl Send for Offscreen {}

impl Presenter for Offscreen {
    type Frame = Picture;

    fn present(&mut self, picture: &Picture) -> Result<Presented> {
        let canvas = &self.canvas;
        let Area { width, height, .. } = canvas.area;
        match self.asked.try_recv() {
            Ok(answer) => {
                let pixel = canvas.draw(picture);
                let pixels = (0..width * height).map(|i| pixel(i % width, i / width));
                let _ = answer.send(pixels.collect());
            }
            Err(_) => {
                let drawn = canvas.renderer.draw(picture, &canvas.target, width, height);
                drawn.unwrap();
            }
        }
        Ok(Presented::Shown)
    }
}

/// Where `Offscreen` gets its question from, once.
type Asked = mpsc::Receiver<mpsc::Sender<Vec<[u8; 3]>>>;

struct TestViewer {
    gpu: Mutex<Gpu>,
    codec: Codec,
    asked: Mutex<Option<Asked>>,
}

impl DisplayViewer for TestViewer {
    fn decoders(&self) -> Vec<CodecCaps> {
        vec![CodecCaps {
            codec: self.codec,
            chroma: Chroma::Yuv420,
            max_width: 4096,
            max_height: 4096,
            hardware: true,
        }]
    }

    fn open(&self, config: &StreamConfig, _: &ScreenInfo, _: &str) -> Result<Box<dyn VideoSink>> {
        let gpu = self.gpu.lock().unwrap().clone();
        let decoder = MfDecoder::new(gpu.clone(), config.codec, &config.mode)?;
        let presenter = Offscreen {
            canvas: Canvas::new(&gpu, config.mode.width, config.mode.height),
            asked: self
                .asked
                .lock()
                .unwrap()
                .take()
                .expect("the stream does not start again"),
        };
        Ok(Box::new(Player::new(decoder, presenter)))
    }
}

const WAIT: Duration = Duration::from_secs(30);

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < WAIT, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Streams a generated display from one node to another over 127.0.0.1 and
/// checks the last picture as the viewer draws it. Everything but the capture
/// and the window is what `wsf run` uses.
async fn stream_between_nodes(setup: Setup, viewer_gpu: Gpu) {
    let (mode, caps, pictures) = (setup.mode, setup.caps, setup.pictures as u32);
    let home = |name| {
        let name = format!("wsf-stream-{}-{name}-{}", std::process::id(), mode.width);
        let home = std::env::temp_dir().join(format!("{name}-{}", mode.refresh_mhz));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let id = Identity::load_or_create(&home).unwrap().id();
        (home, id)
    };
    let ((source_home, source_id), (viewer_home, viewer_id)) = (home("source"), home("viewer"));
    let config = |home: &std::path::Path, peer| {
        let mut store = TrustStore::load(home).unwrap();
        store.insert(PairedPeer::new(peer, "test", vec![])).unwrap();
        NodeConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            discovery: false,
            ..NodeConfig::new(home.to_path_buf())
        }
    };
    let source = NodeConfig {
        display_host: Some(Box::new(TestHost(setup))),
        ..config(&source_home, viewer_id)
    };
    let source = Node::start(source).await.unwrap();
    let (ask, asked) = mpsc::channel();
    let viewer = NodeConfig {
        manual_addrs: vec![source.local_addr()],
        display_viewer: Some(Box::new(TestViewer {
            gpu: Mutex::new(viewer_gpu),
            codec: caps.codec,
            asked: Mutex::new(Some(asked)),
        })),
        ..config(&viewer_home, source_id)
    };
    let viewer = Node::start(viewer).await.unwrap();
    let screen = ScreenInfo {
        x: 0,
        y: 0,
        width: mode.width,
        height: mode.height,
        scale_milli: 1000,
        primary: true,
    };
    source.set_local_screens(vec![screen]);
    viewer.set_local_screens(vec![screen]);
    source.set_allow(viewer_id, Capability::View, true).unwrap();
    until("the source's screens", || !viewer.screens().1.is_empty()).await;

    let _timers = FineTimers::new();
    let target = DisplayTarget::Screen(screen);
    viewer.view(source_id, screen, target).unwrap();
    let stats = || match viewer.displays().pop()?.stats? {
        DisplayStats::Viewer(stats) => Some(stats),
        DisplayStats::Source(_) => None,
    };
    let sent = || stats().map_or(0, |s| s.measured.source.frames);
    until("most pictures", || sent() > pictures * 2 / 3).await;
    let running = stats().unwrap();
    // All that were captured, and some of the still picture's refinements.
    until("the last picture", || sent() > pictures + 5).await;
    let scene = Scene::new(&mode, true);
    let wanted = scene.rgb((pictures - 1) % LOOP);
    let (width, height) = (mode.width, mode.height);
    let wanted = (0..width * height).flat_map(|i| wanted(i % width, i / width));
    let wanted: Vec<u8> = wanted.collect();
    let mut found = 0.0;
    until("a picture like the one sent", || {
        let (answer, pixels) = mpsc::channel();
        ask.send(answer).unwrap();
        // A picture that stands still is drawn again twice a second.
        let pixels = pixels.recv_timeout(WAIT).unwrap();
        found = psnr(pixels.as_flattened(), &wanted);
        found > 30.0
    })
    .await;
    eprintln!("{caps:?}, {mode:?}, last picture {found:.1} dB\n{running}");
    viewer.shutdown().await;
    source.shutdown().await;
    for home in [source_home, viewer_home] {
        let _ = std::fs::remove_dir_all(home);
    }
}

fn caps_of(codec: Codec, hardware: bool) -> CodecCaps {
    CodecCaps {
        codec,
        chroma: Chroma::Yuv420,
        max_width: 4096,
        max_height: 4096,
        hardware,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_between_two_nodes_shows_the_picture() {
    if media_foundation().is_none() {
        return;
    }
    let setup = Setup {
        gpu: Gpu::warp(),
        caps: caps_of(Codec::H264, false),
        mode: mode(640, 360, 60),
        pictures: 90,
    };
    stream_between_nodes(setup, Gpu::warp()).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the GPU; set WSF_LIVE_GPU_TESTS=1"]
async fn gpu_streams_between_two_nodes() {
    if !live_gpu() {
        return;
    }
    for (codec, fps) in [(Codec::Hevc, 60), (Codec::Hevc, 165), (Codec::H264, 165)] {
        let setup = Setup {
            gpu: Gpu::hardware(None).unwrap(),
            caps: caps_of(codec, true),
            mode: mode(2560, 1440, fps),
            pictures: fps as usize * 5,
        };
        stream_between_nodes(setup, Gpu::hardware(None).unwrap()).await;
    }
}
