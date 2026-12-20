//! Decodes H.264 and HEVC with Media Foundation's decoder transforms: on the
//! GPU where it can, else on the CPU. See `docs/DECISIONS.md` D33.

use windows::Win32::Foundation::E_FAIL;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, ID3D11Texture2D,
};
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIBuffer, IMFMediaType, IMFSample, IMFTransform, MF_E_INVALIDMEDIATYPE,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_LOW_LATENCY,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX,
    MF_SA_D3D11_AWARE, MF_SA_D3D11_BINDFLAGS, MFMediaType_Video, MFNominalRange_0_255,
    MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_SET_D3D_MANAGER,
    MFT_REGISTER_TYPE_INFO, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFVideoTransferMatrix_BT601,
};
use windows::core::{Error, GUID, Interface, Result};
use wsf_core::video::{Codec, Decoder, DisplayMode, EncodedFrame};

use super::gpu::Gpu;
use super::mf::MediaFoundation;

/// Largest side of a coded picture. Bounds what a hostile stream can make
/// the decoder allocate.
pub const MAX_SIDE: u32 = 8192;
/// A frame that keeps the decoder busy for more steps than this is hostile;
/// an honest one takes three (new type, picture, end).
const MAX_STEPS: usize = 32;
/// Frames from the first keyframe on that may pass before a new decoder gives
/// its first picture. Under CPU load Microsoft's H.264 decoder gave the
/// first frame after its start only with the next frame's input
/// (PROGRESS.md, open problem 8); later frames always came at once.
pub const MAX_LATE: usize = 4;
/// An access unit delimiter. The software HEVC decoder returns a picture only
/// once it sees the start of the next one.
const HEVC_DELIMITER: [u8; 7] = [0, 0, 0, 1, 0x46, 0x01, 0x50];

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

/// A decoded NV12 picture. Its content stays until the next one is decoded.
pub struct Picture {
    /// The frame it shows: the one just given, or one given before it.
    #[cfg_attr(not(test), expect(dead_code, reason = "only the tests compare it"))]
    pub frame: u32,
    pub texture: ID3D11Texture2D,
    /// Index in the texture array.
    pub slice: u32,
    /// The part to show: 1080 lines are coded as 1088.
    pub crop: Area,
    pub color: Color,
    /// Keeps the decoder from reusing its texture.
    pub _sample: Option<IMFSample>,
}

// SAFETY: the texture belongs to a multithread protected device. The sample
// is only held and released, which its atomic reference count allows on any
// thread; its type lacks `Send` because the bindings do not mark Media
// Foundation's free-threaded objects.
unsafe impl Send for Picture {}

/// What the transform says about its pictures.
#[derive(Debug, Clone, Copy)]
struct Format {
    width: u32,
    height: u32,
    stride: u32,
    crop: Area,
    color: Color,
}

pub struct MfDecoder {
    mf: &'static MediaFoundation,
    gpu: Gpu,
    transform: IMFTransform,
    format: Format,
    /// What follows every frame.
    suffix: &'static [u8],
    /// Holds the picture where shaders cannot read the decoder's own texture.
    texture: Option<ID3D11Texture2D>,
    /// Whether a picture came out since the start or the last flush.
    started: bool,
    /// Until then the frames given, from a keyframe on.
    starting: Vec<u32>,
}

// SAFETY: transforms may be used from any thread of the multithreaded
// apartment, in which `MediaFoundation::get` puts all threads that choose no
// other; `&mut self` keeps the calls in sequence. The device, which the
// decoder's own threads also use, is multithread protected.
unsafe impl Send for MfDecoder {}

impl MfDecoder {
    /// On the GPU if it can decode this, else on the CPU.
    pub fn new(gpu: Gpu, codec: Codec, mode: &DisplayMode) -> wsf_core::Result<MfDecoder> {
        if gpu.video
            && let Ok(decoder) = Self::open(gpu.clone(), codec, mode, true)
        {
            return Ok(decoder);
        }
        Self::open(gpu, codec, mode, false)
    }

    pub fn open(
        gpu: Gpu,
        codec: Codec,
        mode: &DisplayMode,
        hardware: bool,
    ) -> wsf_core::Result<MfDecoder> {
        let missing = || {
            // HEVC comes with an extension from the Store that a PC may lack.
            wsf_core::Error::Unsupported(format!("no {codec:?} decoder installed"))
        };
        let (subtype, suffix): (_, &[u8]) = match codec {
            Codec::H264 => (MFVideoFormat_H264, &[]),
            Codec::Hevc => (MFVideoFormat_HEVC, &HEVC_DELIMITER),
            Codec::Av1 | Codec::Synthetic => return Err(missing()),
        };
        let mf = MediaFoundation::get()?;
        let error = |e| super::os_error("video decoder", e);
        let transform = find(mf, subtype).map_err(error)?.ok_or_else(missing)?;
        let device = hardware.then_some(&gpu);
        let format = configure(mf, &transform, subtype, mode, device).map_err(error)?;
        Ok(MfDecoder {
            mf,
            gpu,
            transform,
            format,
            suffix,
            texture: None,
            started: false,
            starting: Vec::new(),
        })
    }

    /// Feeds one frame and takes everything that comes out; the newest picture
    /// wins. Once the decoder has given a picture, a frame without one is
    /// damaged. Before that its first keyframe may come with a later frame.
    fn run(&mut self, frame: &EncodedFrame) -> Result<Option<Picture>> {
        if !self.started && self.starting.is_empty() && frame.reference.is_some() {
            return Err(Error::new(E_FAIL, "no keyframe since the decoder started"));
        }
        let sample = self.mf.sample_from(&[&frame.data, self.suffix])?;
        // SAFETY: plain calls on objects that we own. The sample time only
        // tells which frame a late picture shows.
        unsafe {
            sample.SetSampleTime(frame.frame.into())?;
            self.transform.ProcessInput(0, &sample, 0)?;
        }
        let mut newest = None;
        for _ in 0..MAX_STEPS {
            match self.mf.output(&self.transform) {
                Ok(sample) => newest = sample.or(newest),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    if self.started {
                        let sample = newest.ok_or_else(|| Error::new(E_FAIL, "no picture"))?;
                        return self.picture(frame.frame, sample).map(Some);
                    }
                    self.starting.push(frame.frame);
                    let Some(sample) = newest else {
                        if self.starting.len() > MAX_LATE {
                            return Err(Error::new(E_FAIL, "no picture after the keyframe"));
                        }
                        return Ok(None);
                    };
                    // SAFETY: plain call on a sample that we own.
                    let time = unsafe { sample.GetSampleTime() }?;
                    let shown = self.starting.iter().find(|&&n| i64::from(n) == time);
                    let shown = *shown.ok_or_else(|| Error::new(E_FAIL, "no such frame"))?;
                    self.started = true;
                    self.starting.clear();
                    return self.picture(shown, sample).map(Some);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    self.format = set_output_type(&self.transform)?;
                    self.texture = None;
                }
                Err(e) => return Err(e),
            }
        }
        Err(MF_E_TRANSFORM_STREAM_CHANGE.into())
    }

    fn picture(&mut self, frame: u32, sample: IMFSample) -> Result<Picture> {
        // SAFETY: returns a new reference.
        let buffer = unsafe { sample.GetBufferByIndex(0) }?;
        let (texture, slice, kept) = match buffer.cast::<IMFDXGIBuffer>() {
            Ok(surface) => self.surface(&surface)?,
            Err(_) => {
                let (mut data, mut len) = (std::ptr::null_mut(), 0);
                // SAFETY: `data` is valid for `len` bytes until Unlock.
                let texture = unsafe {
                    buffer.Lock(&mut data, None, Some(&mut len))?;
                    let texture = self.upload(std::slice::from_raw_parts(data, len as usize));
                    buffer.Unlock()?;
                    texture
                };
                (texture?, 0, false)
            }
        };
        Ok(Picture {
            frame,
            texture,
            slice,
            crop: self.format.crop,
            color: self.format.color,
            _sample: kept.then_some(sample),
        })
    }

    /// A texture that shaders can read, its slice, and whether it is the
    /// decoder's own.
    fn surface(&mut self, surface: &IMFDXGIBuffer) -> Result<(ID3D11Texture2D, u32, bool)> {
        let mut decoded: Option<ID3D11Texture2D> = None;
        // SAFETY: GetResource writes one new reference to an object of the
        // type whose ID it gets.
        let slice = unsafe {
            surface.GetResource(&ID3D11Texture2D::IID, (&raw mut decoded).cast())?;
            surface.GetSubresourceIndex()?
        };
        let decoded = decoded.ok_or_else(Error::empty)?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: fills a local.
        unsafe { decoded.GetDesc(&mut desc) };
        if desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0 {
            return Ok((decoded, slice, true));
        }
        let copy = self.own_texture(desc.Width, desc.Height)?;
        // SAFETY: both textures are NV12, of one size, on this device.
        unsafe {
            let context = &self.gpu.context;
            context.CopySubresourceRegion(&copy, 0, 0, 0, 0, &decoded, slice, None);
        }
        Ok((copy, 0, false))
    }

    fn upload(&mut self, data: &[u8]) -> Result<ID3D11Texture2D> {
        let Format {
            width,
            height,
            stride,
            ..
        } = self.format;
        let needed = u64::from(stride) * u64::from(height) * 3 / 2;
        if stride < width || (data.len() as u64) < needed {
            return Err(MF_E_INVALIDMEDIATYPE.into());
        }
        let texture = self.own_texture(width, height)?;
        // SAFETY: `data` holds both planes of the texture at this stride.
        unsafe {
            let (context, data) = (&self.gpu.context, data.as_ptr().cast());
            context.UpdateSubresource(&texture, 0, None, data, stride, 0);
        }
        Ok(texture)
    }

    fn own_texture(&mut self, width: u32, height: u32) -> Result<ID3D11Texture2D> {
        if let Some(texture) = &self.texture {
            return Ok(texture.clone());
        }
        let texture = self.gpu.nv12(width, height)?;
        self.texture = Some(texture.clone());
        Ok(texture)
    }
}

impl Decoder for MfDecoder {
    type Frame = Picture;

    /// The newest picture that came out, usually this frame's. `None`: this
    /// frame's picture may come with the next one.
    fn decode(&mut self, frame: &EncodedFrame) -> wsf_core::Result<Option<Picture>> {
        let error = match self.run(frame) {
            Ok(picture) => return Ok(picture),
            Err(e) => e,
        };
        // The next keyframe must find the decoder empty.
        // SAFETY: plain call; this message has no parameter.
        let _ = unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
        self.started = false;
        self.starting.clear();
        Err(wsf_core::Error::Video(error.to_string()))
    }
}

fn find(mf: &MediaFoundation, subtype: GUID) -> Result<Option<IMFTransform>> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let flags = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER;
    let found = mf.transforms(MFT_CATEGORY_VIDEO_DECODER, flags, Some(input), None, None)?;
    // SAFETY: returns a new reference.
    Ok(found
        .iter()
        .find_map(|found| unsafe { found.ActivateObject() }.ok()))
}

fn configure(
    mf: &MediaFoundation,
    transform: &IMFTransform,
    subtype: GUID,
    mode: &DisplayMode,
    device: Option<&Gpu>,
) -> Result<Format> {
    let input = mf.video_type(&subtype)?;
    // SAFETY: plain calls on objects that we own; the transform takes its own
    // reference to the device manager.
    unsafe {
        input.SetUINT64(&MF_MT_FRAME_SIZE, pair(mode.width, mode.height))?;
        input.SetUINT64(&MF_MT_FRAME_RATE, pair(mode.refresh_mhz, 1000))?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        let attributes = transform.GetAttributes()?;
        attributes.SetUINT32(&MF_LOW_LATENCY, 1)?;
        if let Some(gpu) = device {
            if attributes.GetUINT32(&MF_SA_D3D11_AWARE)? == 0 {
                return Err(MF_E_INVALIDMEDIATYPE.into());
            }
            let manager = mf.device_manager(&gpu.device)?;
            transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            transform
                .GetOutputStreamAttributes(0)?
                .SetUINT32(&MF_SA_D3D11_BINDFLAGS, D3D11_BIND_SHADER_RESOURCE.0 as u32)?;
        }
        transform.SetInputType(0, &input, 0)?;
        let format = set_output_type(transform)?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        Ok(format)
    }
}

/// Two numbers in one attribute, the way Media Foundation stores sizes and
/// ratios.
pub fn pair(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

/// Accepts the NV12 type that the transform offers for the stream.
fn set_output_type(transform: &IMFTransform) -> Result<Format> {
    let mut index = 0;
    loop {
        // SAFETY: plain calls on objects that we own. The first fails after
        // the last offered type.
        unsafe {
            let offered = transform.GetOutputAvailableType(0, index)?;
            if offered.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                let format = read_format(&offered)?;
                transform.SetOutputType(0, &offered, 0)?;
                return Ok(format);
            }
        }
        index += 1;
    }
}

fn read_format(offered: &IMFMediaType) -> Result<Format> {
    // An MFVideoArea: two offsets, each as a fraction and whole pixels, then
    // width and height.
    let mut aperture = [0; 16];
    // SAFETY: plain calls that copy values out.
    let (size, stride, has_aperture, matrix, range) = unsafe {
        (
            offered.GetUINT64(&MF_MT_FRAME_SIZE)?,
            offered.GetUINT32(&MF_MT_DEFAULT_STRIDE),
            offered.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut aperture, None),
            offered.GetUINT32(&MF_MT_YUV_MATRIX),
            offered.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE),
        )
    };
    let (width, height) = ((size >> 32) as u32, size as u32);
    let mut crop = Area {
        x: 0,
        y: 0,
        width,
        height,
    };
    if has_aperture.is_ok() {
        let half = |at: usize| u16::from_le_bytes([aperture[at], aperture[at + 1]]).into();
        crop = Area {
            x: half(2),
            y: half(6),
            width: half(8) | half(10) << 16,
            height: half(12) | half(14) << 16,
        };
    }
    let fits = |start: u32, len: u32, side: u32| {
        len > 0 && start.checked_add(len).is_some_and(|end| end <= side) && side <= MAX_SIDE
    };
    if !fits(crop.x, crop.width, width) || !fits(crop.y, crop.height, height) {
        return Err(MF_E_INVALIDMEDIATYPE.into());
    }
    Ok(Format {
        width,
        height,
        stride: stride.unwrap_or(width),
        crop,
        color: Color {
            matrix: match matrix {
                Ok(m) if m == MFVideoTransferMatrix_BT601.0 as u32 => Matrix::Bt601,
                _ => Matrix::Bt709,
            },
            // Nothing said means limited, as the standards have it.
            full_range: range == Ok(MFNominalRange_0_255.0 as u32),
        },
    })
}
