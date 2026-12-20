//! Decodes H.264 with VA-API on AMD and Intel GPUs (D47). VA-API decodes but
//! does not parse: `h264::dpb` reads the headers of each frame and keeps the
//! references, `h264::va` fills the buffers, and this hands them to the driver
//! and copies each picture to host memory as NV12, as `nvdec` does. It has
//! never run on a GPU: the viewer uses it only without NVDEC and with
//! `WSF_VAAPI_DECODE=1`.

use std::ffi::{c_int, c_uint};
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;
use std::slice;
use std::sync::{Arc, OnceLock};

use wsf_core::video::{Chroma, Codec, CodecCaps, Decoder, EncodedFrame};
use wsf_core::{Error, Result};

use super::{
    Attribute, Buffer, Display, GenericValue, Id, Image, ImageFormat, MAX_HEIGHT, MAX_WIDTH, NV12,
    PROGRESSIVE, RT_FORMAT, SurfaceAttribute, USUAL_SIDE, YUV420, find,
};
use crate::h264::dpb::{Plan, Stream};
use crate::h264::va::{self as buffers, INVALID};
use crate::linux::present::{Picture, free_buffer};
use crate::picture::{Area, Color, MAX_SIDE};

/// `VAProfileH264High`: Constrained Baseline and Main streams decode as High.
const HIGH: c_int = 7;
/// `VAEntrypointVLD`
const VLD: c_int = 1;
// `VABufferType`
const PICTURE_PARAMETERS: c_int = 0;
const IQ_MATRIX: c_int = 1;
const SLICE_PARAMETERS: c_int = 4;
const SLICE_DATA: c_int = 5;

/// Where VA-API decodes H.264, and up to which coded size.
#[derive(Debug, Clone)]
struct Decoding {
    node: PathBuf,
    max: (u32, u32),
}

/// The decoder of this device, looked for once.
fn decoding() -> Result<&'static Decoding> {
    static FOUND: OnceLock<std::result::Result<Decoding, String>> = OnceLock::new();
    let look = || find(search).inspect_err(|why| tracing::warn!("no VA-API H.264 decoder: {why}"));
    let found = FOUND.get_or_init(look).as_ref();
    found.map_err(|why| Error::Unsupported(format!("no VA-API H.264 decoder: {why}")))
}

fn search(node: &Path) -> Result<Decoding> {
    let display = Display::open(node)?;
    let none = || {
        let (node, vendor) = (node.display(), display.vendor());
        Error::Unsupported(format!("{node}: {vendor} decodes no H.264"))
    };
    let asked = [RT_FORMAT, MAX_WIDTH, MAX_HEIGHT];
    let [format, width, height] = display.attributes(HIGH, VLD, asked).map_err(|_| none())?;
    if format.unwrap_or(0) & YUV420 == 0 {
        return Err(none());
    }
    let side = |value: Option<u32>| value.unwrap_or(USUAL_SIDE).min(MAX_SIDE);
    let found = Decoding {
        node: node.to_owned(),
        max: (side(width), side(height)),
    };
    let vendor = display.vendor();
    tracing::info!("decoding with {vendor}: {found:?}");
    Ok(found)
}

/// What VA-API decodes on this device; or why nothing.
pub fn decoders() -> std::result::Result<Vec<CodecCaps>, String> {
    let found = decoding().map_err(|e| match e {
        Error::Unsupported(why) | Error::Video(why) => why,
        e => e.to_string(),
    })?;
    Ok(vec![CodecCaps {
        codec: Codec::H264,
        chroma: Chroma::Yuv420,
        max_width: found.max.0,
        max_height: found.max.1,
        hardware: true,
    }])
}

/// A buffer for `context` that holds `value`.
fn holding<T>(display: &Rc<Display>, context: Id, kind: c_int, value: &T) -> Result<Buffer> {
    let size = size_of::<T>() as u32;
    Buffer::new(display, context, kind, size, Some(slice::from_ref(value)))
}

/// What the surfaces are made for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shape {
    coded: (u32, u32),
    surfaces: usize,
}

/// A decoder context and its surfaces.
struct Session {
    display: Rc<Display>,
    shape: Shape,
    // Each is `INVALID` until it exists.
    config: Id,
    context: Id,
    surfaces: Vec<Id>,
}

impl Session {
    fn new(display: &Rc<Display>, shape: Shape) -> Result<Session> {
        let mut session = Session {
            display: display.clone(),
            shape,
            config: INVALID,
            context: INVALID,
            surfaces: vec![INVALID; shape.surfaces],
        };
        let (api, handle) = (display.api, display.handle);
        let (width, height) = shape.coded;
        let mut attributes = [Attribute {
            kind: RT_FORMAT,
            value: YUV420,
        }];
        // `VASurfaceAttribPixelFormat`, settable, an integer.
        let mut format = SurfaceAttribute {
            kind: 1,
            flags: 2,
            value_kind: 1,
            value: GenericValue {
                integer: NV12.cast_signed(),
            },
        };
        // At most 17 surfaces and `MAX_SIDE` pixels a side.
        let count = shape.surfaces as c_uint;
        // SAFETY: an initialized display. Every pointer is to a local or a
        // field that lives through the call, and every length is that of its
        // array. What is created is destroyed in `drop`.
        unsafe {
            let status = (api.vaCreateConfig)(
                handle,
                HIGH,
                VLD,
                attributes.as_mut_ptr(),
                1,
                &mut session.config,
            );
            display.check("creating a decoder configuration", status)?;
            let surfaces = session.surfaces.as_mut_ptr();
            let status = (api.vaCreateSurfaces)(
                handle,
                YUV420,
                width,
                height,
                surfaces,
                count,
                &mut format,
                1,
            );
            display.check("creating surfaces", status)?;
            let status = (api.vaCreateContext)(
                handle,
                session.config,
                width as c_int,
                height as c_int,
                PROGRESSIVE,
                surfaces,
                count as c_int,
                &mut session.context,
            );
            display.check("creating a decoder", status)?;
        }
        Ok(session)
    }

    /// Decodes the frame of `plan` into its surface and waits for it.
    fn decode(&self, plan: &Plan) -> Result<Id> {
        let display = &self.display;
        let (api, handle, context) = (display.api, display.handle, self.context);
        let surfaces = &self.surfaces;
        let target = surfaces.get(plan.current.surface).copied();
        let target = target.ok_or_else(|| Error::Video("VA-API: no surface".into()))?;
        let parameters = [
            holding(
                display,
                context,
                PICTURE_PARAMETERS,
                &buffers::picture(plan, surfaces),
            )?,
            holding(display, context, IQ_MATRIX, &buffers::matrix(plan))?,
        ];
        let mut slices = Vec::with_capacity(2 * plan.slices.len());
        for planned in &plan.slices {
            let values = buffers::slice(planned, surfaces)?;
            slices.push(holding(display, context, SLICE_PARAMETERS, &values)?);
            let data = plan.units.get(planned.nal.clone());
            let data =
                data.ok_or_else(|| Error::Video("VA-API: a slice outside its frame".into()))?;
            // At most 16 MiB a frame.
            let size = data.len() as u32;
            slices.push(Buffer::new(display, context, SLICE_DATA, size, Some(data))?);
        }
        let mut parameter_ids = parameters.each_ref().map(|buffer| buffer.id);
        let mut slice_ids: Vec<Id> = slices.iter().map(|buffer| buffer.id).collect();
        // SAFETY: our context and surface, and buffers that live until the
        // picture is decoded. A picture that was begun is always ended.
        let (rendered, ended, synced) = unsafe {
            let begun = (api.vaBeginPicture)(handle, context, target);
            display.check("beginning a picture", begun)?;
            let mut rendered = (api.vaRenderPicture)(
                handle,
                context,
                parameter_ids.as_mut_ptr(),
                parameter_ids.len() as c_int,
            );
            if rendered == 0 {
                let (list, count) = (slice_ids.as_mut_ptr(), slice_ids.len() as c_int);
                rendered = (api.vaRenderPicture)(handle, context, list, count);
            }
            let ended = (api.vaEndPicture)(handle, context);
            let synced = match ended {
                0 => (api.vaSyncSurface)(handle, target),
                _ => 0,
            };
            (rendered, ended, synced)
        };
        display.check("describing a picture", rendered)?;
        display.check("decoding a picture", ended)?;
        // Whether the driver found the picture damaged. Some drivers conceal
        // errors and report nothing.
        let mut status = 0;
        let queried = match synced {
            // SAFETY: our surface, decoded; the status is written to a local.
            0 => unsafe { (api.vaQuerySurfaceStatus)(handle, target, &mut status) },
            error => error,
        };
        if queried == DECODING_ERROR {
            return Err(self.damage(target));
        }
        display.check("waiting for a picture", synced)?;
        // A driver without the status query decodes all the same.
        if queried != UNIMPLEMENTED {
            display.check("asking for a picture's status", queried)?;
        }
        Ok(target)
    }

    /// A picture the driver found damaged, with the macroblocks it names.
    fn damage(&self, surface: Id) -> Error {
        let (api, handle) = (self.display.api, self.display.handle);
        let mut list = ptr::null_mut();
        // SAFETY: our surface; libva writes the address of its own list to a
        // local.
        let status =
            unsafe { (api.vaQuerySurfaceError)(handle, surface, DECODING_ERROR, &mut list) };
        let records = list.cast::<MbErrors>();
        if status != 0 || records.is_null() {
            return Error::Video("VA-API: a damaged picture".into());
        }
        // SAFETY: libva's list ends with a record of status -1 and lives until
        // the next call for this surface; `damaged_macroblocks` reads no
        // record after that one.
        let read = |i| unsafe { records.add(i).read() };
        let count = damaged_macroblocks((0..MAX_ERRORS).map(read));
        Error::Video(format!("VA-API: a damaged picture ({count} macroblocks)"))
    }
}

/// `VA_STATUS_ERROR_DECODING_ERROR`
const DECODING_ERROR: c_int = 0x17;
/// `VA_STATUS_ERROR_UNIMPLEMENTED`
const UNIMPLEMENTED: c_int = 0x14;
/// The most records of `vaQuerySurfaceError` read, for a list without its
/// end.
const MAX_ERRORS: usize = 1024;

/// `VASurfaceDecodeMBErrors`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct MbErrors {
    /// 1 with details; -1 ends the list.
    status: i32,
    start_mb: u32,
    end_mb: u32,
    /// `VADecodeErrorType`: a missing slice, damaged macroblocks, a reset.
    error_type: c_int,
    num_mb: u32,
    reserved: [u32; 3],
}

/// The macroblocks that records name as damaged. Reads none after the
/// record that ends the list.
fn damaged_macroblocks(records: impl Iterator<Item = MbErrors>) -> u64 {
    (records.take_while(|record| record.status != -1))
        .filter(|record| record.status == 1)
        .map(|record| u64::from(record.num_mb))
        .sum()
}

impl Drop for Session {
    fn drop(&mut self) {
        let (api, handle) = (self.display.api, self.display.handle);
        // SAFETY: each is ours or was never made, and is used for the last
        // time, in reverse order.
        unsafe {
            if self.context != INVALID {
                (api.vaDestroyContext)(handle, self.context);
            }
            if self.surfaces.first().is_some_and(|&s| s != INVALID) {
                let count = self.surfaces.len() as c_int;
                (api.vaDestroySurfaces)(handle, self.surfaces.as_mut_ptr(), count);
            }
            if self.config != INVALID {
                (api.vaDestroyConfig)(handle, self.config);
            }
        }
    }
}

pub struct VaDecoder {
    display: Rc<Display>,
    max: (u32, u32),
    stream: Stream,
    /// Made for the sequence in use; `None` until the first picture and
    /// after an error.
    session: Option<Session>,
    buffers: Vec<Arc<Vec<u8>>>,
    /// Whether a keyframe gave a picture since the decoder was made or last
    /// failed.
    started: bool,
}

// SAFETY: libva takes calls from any thread, and `&mut self` keeps ours in
// sequence. The pointers are handles of the driver, not of a thread. All
// references to the display are in here and move together.
unsafe impl Send for VaDecoder {}

impl VaDecoder {
    pub fn new(codec: Codec, chroma: Chroma) -> Result<VaDecoder> {
        if (codec, chroma) != (Codec::H264, Chroma::Yuv420) {
            return Err(Error::Unsupported(format!(
                "decoding {codec:?} {chroma:?} with VA-API"
            )));
        }
        let found = decoding()?;
        Ok(VaDecoder {
            display: Rc::new(Display::open(&found.node)?),
            max: found.max,
            stream: Stream::default(),
            session: None,
            buffers: Vec::new(),
            started: false,
        })
    }

    fn run(&mut self, data: &[u8]) -> Result<Picture> {
        let plan = self.stream.frame(data)?;
        let sps = &plan.sps;
        let (width, height) = (sps.width_mbs * 16, sps.height_mbs * 16);
        if width > self.max.0 || height > self.max.1 {
            return Err(Error::Video(format!(
                "VA-API: a coded size of {width}x{height}"
            )));
        }
        // NV12 needs an even width and height here (D43).
        let crop = sps.crop;
        if crop.width % 2 != 0 || crop.height % 2 != 0 {
            return Err(Error::Video("VA-API: a picture of an odd size".into()));
        }
        let shape = Shape {
            coded: (width, height),
            surfaces: plan.surfaces,
        };
        let session = match self.session.take() {
            Some(session) if session.shape == shape => session,
            before => {
                // Its surfaces go first.
                drop(before);
                Session::new(&self.display, shape)?
            }
        };
        let surface = session.decode(&plan)?;
        let picture = self.copy(surface, shape.coded, crop, sps.color)?;
        self.session = Some(session);
        Ok(picture)
    }

    /// Copies the part of a decoded surface that is shown.
    fn copy(
        &mut self,
        surface: Id,
        coded: (u32, u32),
        crop: Area,
        color: Color,
    ) -> Result<Picture> {
        let display = self.display.clone();
        let (api, handle) = (display.api, display.handle);
        let mut image = Image {
            id: INVALID,
            ..Image::default()
        };
        // SAFETY: our surface, decoded; the image is written to a local.
        let derived = unsafe { (api.vaDeriveImage)(handle, surface, &mut image) };
        if derived == 0 && image.format.fourcc != NV12 {
            // SAFETY: the image just derived, not used after this.
            unsafe { (api.vaDestroyImage)(handle, image.id) };
        }
        if derived != 0 || image.format.fourcc != NV12 {
            // Where the driver cannot lend the surface as NV12, it copies.
            image = Image {
                id: INVALID,
                ..Image::default()
            };
            let mut format = ImageFormat {
                fourcc: NV12,
                // `VA_LSB_FIRST`
                byte_order: 1,
                bits_per_pixel: 12,
                rest: [0; 9],
            };
            let (width, height) = coded;
            // SAFETY: the format and image are locals; the image is destroyed
            // below. At most `MAX_SIDE` a side.
            let status = unsafe {
                (api.vaCreateImage)(
                    handle,
                    &mut format,
                    width as c_int,
                    height as c_int,
                    &mut image,
                )
            };
            display.check("creating an image", status)?;
            // SAFETY: our surface and image, both of the coded size.
            let status =
                unsafe { (api.vaGetImage)(handle, surface, 0, 0, width, height, image.id) };
            if let Err(e) = display.check("reading a picture", status) {
                // SAFETY: the image above, not used after this.
                unsafe { (api.vaDestroyImage)(handle, image.id) };
                return Err(e);
            }
        }
        let copied = self.read(&display, &image, crop, color);
        // SAFETY: the image above, not used after this.
        unsafe { (api.vaDestroyImage)(handle, image.id) };
        copied
    }

    /// Reads `crop` out of an NV12 image, checking every row against the
    /// image's size.
    fn read(
        &mut self,
        display: &Display,
        image: &Image,
        crop: Area,
        color: Color,
    ) -> Result<Picture> {
        let fits = u32::from(image.width) >= crop.x + crop.width
            && u32::from(image.height) >= crop.y + crop.height
            && image.pitches[..2]
                .iter()
                .all(|&pitch| pitch >= crop.x + crop.width);
        if image.num_planes < 2 || !fits {
            return Err(Error::Video(format!(
                "VA-API: an image of {}x{} with {} planes",
                image.width, image.height, image.num_planes
            )));
        }
        let mut mapped = ptr::null_mut();
        // SAFETY: the buffer of our image; the address is written to a local.
        let status =
            unsafe { (display.api.vaMapBuffer)(display.handle, image.buffer, &mut mapped) };
        display.check("mapping a picture", status)?;
        let source: &[u8] = match mapped.is_null() {
            true => &[],
            // SAFETY: the image has this many bytes until it is unmapped.
            false => unsafe { slice::from_raw_parts(mapped.cast(), image.data_size as usize) },
        };
        let (width, height) = (crop.width as usize, crop.height as usize);
        let buffer = free_buffer(&mut self.buffers);
        let copied = Arc::get_mut(buffer).map(|data| {
            data.resize(width * height * 3 / 2, 0);
            let (luma, chroma) = data.split_at_mut(width * height);
            let top = crop.y as usize;
            let planes = [(luma, top, height), (chroma, top / 2, height / 2)];
            planes
                .into_iter()
                .enumerate()
                .all(|(plane, (target, top, rows))| {
                    let (offset, pitch) =
                        (image.offsets[plane] as usize, image.pitches[plane] as usize);
                    let rows = target.chunks_exact_mut(width).take(rows).enumerate();
                    rows.into_iter().all(|(row, to)| {
                        let from = offset + (top + row) * pitch + crop.x as usize;
                        match source.get(from..from + width) {
                            Some(from) => {
                                to.copy_from_slice(from);
                                true
                            }
                            None => false,
                        }
                    })
                })
        });
        // SAFETY: `source` is not used any more.
        let status = unsafe { (display.api.vaUnmapBuffer)(display.handle, image.buffer) };
        display.check("unmapping a picture", status)?;
        match copied {
            Some(true) => Ok(Picture {
                nv12: buffer.clone(),
                width: crop.width,
                height: crop.height,
                crop: Area {
                    x: 0,
                    y: 0,
                    width: crop.width,
                    height: crop.height,
                },
                color,
            }),
            Some(false) => Err(Error::Video(
                "VA-API: an image smaller than its picture".into(),
            )),
            None => Err(Error::Video("VA-API: no free buffer".into())),
        }
    }

    /// Forgets the stream; the next keyframe starts anew.
    fn reset(&mut self) {
        self.started = false;
        self.stream.reset();
        self.session = None;
    }
}

impl Decoder for VaDecoder {
    type Frame = Picture;

    /// The picture of this frame. Frames other than keyframes are refused
    /// until a keyframe gave a picture.
    fn decode(&mut self, frame: &EncodedFrame) -> Result<Option<Picture>> {
        if !self.started && frame.reference.is_some() {
            return Err(Error::Video("no keyframe since the decoder started".into()));
        }
        match self.run(&frame.data) {
            Ok(picture) => {
                self.started = true;
                Ok(Some(picture))
            }
            Err(e) => {
                self.reset();
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::VaEncoder;
    use super::*;
    use crate::convert::test_picture;
    use crate::linux::pipewire;
    use std::mem::{offset_of, size_of};
    use std::time::Duration;
    use wsf_core::video::{DisplayMode, EncodeRequest, Encoder, Refresh, StreamConfig};

    /// Sizes, offsets and values that gcc 15 printed on x86_64 for
    /// `va/va.h` of libva 2.23.
    #[test]
    fn errors_are_laid_out_as_in_c() {
        assert_eq!(size_of::<MbErrors>(), 32);
        assert_eq!(offset_of!(MbErrors, start_mb), 4);
        assert_eq!(offset_of!(MbErrors, end_mb), 8);
        assert_eq!(offset_of!(MbErrors, error_type), 12);
        assert_eq!(offset_of!(MbErrors, num_mb), 16);
        assert_eq!(offset_of!(MbErrors, reserved), 20);
        assert_eq!(DECODING_ERROR, 0x17);
    }

    /// The list of `vaQuerySurfaceError` is read up to the record that ends
    /// it, and no further.
    #[test]
    fn decode_errors_are_read_up_to_their_end() {
        let record = |status, num_mb| MbErrors {
            status,
            start_mb: 0,
            end_mb: 0,
            error_type: 1,
            num_mb,
            reserved: [0; 3],
        };
        // A record without details counts nothing.
        let list = [record(1, 5), record(0, 7), record(1, 3), record(-1, 9)];
        let past = std::iter::from_fn(|| -> Option<MbErrors> { panic!("read past the end") });
        assert_eq!(damaged_macroblocks(list.into_iter().chain(past)), 8);
    }

    /// VA-API's encoder and decoder on generated pictures, for a Linux PC
    /// with an AMD or Intel GPU; elsewhere it says why it cannot run. Uses
    /// the GPU; shows and records nothing.
    #[test]
    #[ignore = "uses the GPU; set WSF_LIVE_GPU_TESTS=1"]
    fn gpu_vaapi_decodes() {
        if std::env::var("WSF_LIVE_GPU_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_GPU_TESTS=1 to use the GPU");
            return;
        }
        if let Err(why) = decoders() {
            eprintln!("skipped: {why}");
            return;
        }
        // A height that is not a multiple of 16: the crop is read.
        let (width, height) = (1278, 722);
        let config = StreamConfig {
            codec: Codec::H264,
            chroma: Chroma::Yuv420,
            mode: DisplayMode {
                width,
                height,
                refresh_mhz: 60_000,
                scale_milli: 1000,
            },
            max_bitrate_kbps: 30_000,
        };
        let mut encoder = VaEncoder::new(&config).unwrap();
        let frames: Vec<EncodedFrame> = (0..40)
            .map(|n| {
                let request = EncodeRequest {
                    frame: n,
                    bitrate_kbps: 30_000,
                    refresh: if n == 20 {
                        Refresh::Keyframe
                    } else {
                        Refresh::None
                    },
                    acked: None,
                };
                let source = Arc::new(pipewire::Picture(test_picture(width, height, n)));
                let encoded = encoder.encode(&source, &request).unwrap().unwrap();
                EncodedFrame {
                    frame: n,
                    capture: Duration::from_millis(16) * n,
                    reference: encoded.reference,
                    data: encoded.data,
                }
            })
            .collect();
        let mut decoder = VaDecoder::new(Codec::H264, Chroma::Yuv420).unwrap();
        // Refused before it reaches the driver; the keyframe after it decodes.
        let refused = decoder.decode(&frames[1]).unwrap_err().to_string();
        assert!(refused.contains("no keyframe"), "{refused}");
        let luma = (width * height) as usize;
        let mut worst = f64::MAX;
        for frame in &frames {
            let n = frame.frame;
            let picture = decoder.decode(frame).unwrap().expect("a picture");
            assert_eq!((picture.width, picture.height), (width, height));
            let original = test_picture(width, height, n);
            let squares: f64 = (picture.nv12[..luma].iter().zip(&original[..luma]))
                .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
                .sum();
            worst = worst.min(10.0 * (255.0 * 255.0 * luma as f64 / squares.max(1e-9)).log10());
        }
        println!("{width}x{height}: worst luma {worst:.1} dB");
        assert!(worst > 32.0, "{worst}");
    }
}
