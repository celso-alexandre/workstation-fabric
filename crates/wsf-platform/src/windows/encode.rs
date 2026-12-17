//! Encodes H.264 and HEVC with Media Foundation's encoder transforms: those of
//! the GPU's vendor, else Microsoft's H.264 encoder on the CPU. See
//! `docs/DECISIONS.md` D33.

use std::sync::{OnceLock, mpsc};
use std::time::Duration;

use windows::Win32::Foundation::{E_FAIL, LUID};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFMediaEventGenerator,
    IMFMediaType, IMFSample, IMFShutdown, IMFTransform, METransformHaveOutput,
    METransformNeedInput, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_EVENT_FLAG_NONE, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE,
    MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_TRANSFORM_ASYNC_UNLOCK, MFMediaType_Video,
    MFNominalRange_16_235, MFSampleExtension_CleanPoint, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT,
    MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_REGISTER_TYPE_INFO,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    MFVideoPrimaries_BT709, MFVideoTransFunc_709, MFVideoTransferMatrix_BT709,
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_High, eAVEncH265VProfile_Main_420_8,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{Error as OsError, GUID, Interface, Result};
use wsf_core::Error;
use wsf_core::video::{
    Chroma, Codec, CodecCaps, DisplayMode, EncodeRequest, Encoded, Encoder, Refresh,
};

use super::decode::pair;
use super::gpu::{Gpu, outputs};
use super::mf::{MediaFoundation, bytes};
use super::viewer::SIZES;
use crate::bitstream::has_parameter_sets;
use crate::macos_state::bitrate_changed;

/// An encoder that takes longer for one picture waits for more of them.
const PATIENCE: Duration = Duration::from_secs(1);
/// Without an end the rate control of Microsoft's encoder overflows: it needs
/// the bits of a group of pictures to stay below 2^34. 300 Mbit/s do.
const SOFTWARE_GROUP: u32 = 30;

pub struct MfEncoder {
    mf: &'static MediaFoundation,
    transform: IMFTransform,
    properties: ICodecAPI,
    /// Of a transform that works asynchronously, as all on GPUs do.
    events: Option<Events>,
    codec: Codec,
    refresh_mhz: u32,
    bitrate_kbps: u32,
    pictures: u64,
    last: Option<u32>,
}

// SAFETY: transforms may be used from any thread of the multithreaded
// apartment, in which `MediaFoundation::get` puts all threads that choose no
// other; `&mut self` keeps the calls in sequence. The device, which the
// encoder's own threads also use, is multithread protected.
unsafe impl Send for MfEncoder {}

impl MfEncoder {
    /// On the GPU that holds the pictures if it can encode this, else on the
    /// CPU.
    pub fn new(
        gpu: &Gpu,
        codec: Codec,
        mode: &DisplayMode,
        bitrate_kbps: u32,
    ) -> wsf_core::Result<MfEncoder> {
        let open = |hardware| Self::open(gpu, codec, mode, bitrate_kbps, hardware);
        let tested = encoders()
            .iter()
            .any(|caps| caps.codec == codec && caps.hardware);
        if !tested {
            return open(false);
        }
        open(true).or_else(|e| {
            tracing::debug!("trying to encode on the CPU: {e}");
            open(false).map_err(|_| e)
        })
    }

    pub fn open(
        gpu: &Gpu,
        codec: Codec,
        mode: &DisplayMode,
        bitrate_kbps: u32,
        hardware: bool,
    ) -> wsf_core::Result<MfEncoder> {
        let mf = MediaFoundation::get()?;
        let mut failure = Error::Unsupported(format!("no {codec:?} encoder installed"));
        let found = find(mf, gpu, codec, hardware);
        for (name, transform) in found.map_err(|e| super::os_error("video encoders", e))? {
            let device = hardware.then_some(gpu);
            match Self::configure(mf, device, codec, mode, bitrate_kbps, transform) {
                Ok(encoder) => {
                    tracing::debug!("{name} encodes {mode:?}");
                    return Ok(encoder);
                }
                Err(e) => {
                    tracing::debug!("{name} refuses {mode:?}: {e}");
                    failure = super::os_error("video encoder", e);
                }
            }
        }
        Err(failure)
    }

    /// `device`: for a transform of the GPU.
    fn configure(
        mf: &'static MediaFoundation,
        device: Option<&Gpu>,
        codec: Codec,
        mode: &DisplayMode,
        bitrate_kbps: u32,
        transform: IMFTransform,
    ) -> Result<MfEncoder> {
        let (subtype, profile) = match codec {
            Codec::Hevc => (MFVideoFormat_HEVC, eAVEncH265VProfile_Main_420_8.0),
            _ => (MFVideoFormat_H264, eAVEncH264VProfile_High.0),
        };
        if let Some(gpu) = device {
            let manager = mf.device_manager(&gpu.device)?;
            // SAFETY: plain calls on objects that we own; the transform takes
            // its own reference to the device manager.
            unsafe {
                let attributes = transform.GetAttributes()?;
                attributes.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            }
        }
        let mut encoder = MfEncoder {
            mf,
            properties: transform.cast()?,
            transform,
            events: None,
            codec,
            refresh_mhz: mode.refresh_mhz,
            bitrate_kbps: 0,
            pictures: 0,
            last: None,
        };
        // Before the types, because some count only then.
        let group = match device {
            Some(_) => u32::MAX,
            None => SOFTWARE_GROUP * mode.refresh_mhz.div_ceil(1000),
        };
        let constant = VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32);
        let none = VARIANT::from(0u32);
        for (name, key, value) in [
            (
                "rate control",
                CODECAPI_AVEncCommonRateControlMode,
                constant,
            ),
            ("low latency", CODECAPI_AVLowLatencyMode, true.into()),
            ("no B frames", CODECAPI_AVEncMPVDefaultBPictureCount, none),
            ("group length", CODECAPI_AVEncMPVGOPSize, group.into()),
            ("speed", CODECAPI_AVEncCommonQualityVsSpeed, 0u32.into()),
        ] {
            encoder.set(name, &key, value);
        }
        encoder.set_bitrate(bitrate_kbps);

        let encoded = color_type(mf, &subtype, mode)?;
        let raw = color_type(mf, &MFVideoFormat_NV12, mode)?;
        let transform = &encoder.transform;
        // SAFETY: plain calls on objects that we own.
        unsafe {
            encoded.SetUINT32(&MF_MT_AVG_BITRATE, bits(bitrate_kbps))?;
            encoded.SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32)?;
            transform.SetOutputType(0, &encoded, 0)?;
            transform.SetInputType(0, &raw, 0)?;
            if device.is_some() {
                encoder.events = Some(Events::of(transform)?);
            }
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(encoder)
    }

    /// A property that the transform refuses is not worth an error.
    fn set(&self, name: &str, key: &GUID, value: VARIANT) {
        // SAFETY: both pointers are to live values.
        if let Err(e) = unsafe { self.properties.SetValue(key, &value) } {
            tracing::debug!("the encoder refuses to set {name}: {e}");
        }
    }

    fn set_bitrate(&mut self, kbps: u32) {
        self.bitrate_kbps = kbps;
        let rate = bits(kbps);
        self.set("bitrate", &CODECAPI_AVEncCommonMeanBitRate, rate.into());
        // One frame, in bits, as NVIDIA counts it. Microsoft documents bytes
        // for H.264, which makes it eight frames there. The other way round
        // NVIDIA's encoder would get an eighth of a frame and fall far short
        // of the rate.
        let frame = u64::from(rate) * 1000 / u64::from(self.refresh_mhz.max(1));
        let key = &CODECAPI_AVEncCommonBufferSize;
        self.set("buffer", key, (frame as u32).into());
    }

    /// Gives one picture in and takes it out again, as a keyframe if `refresh`.
    /// Returns its bytes and whether it is one.
    fn run(&mut self, picture: &ID3D11Texture2D, refresh: bool) -> Result<(Vec<u8>, bool)> {
        // Every picture gets the same share of the bitrate, however much later
        // than the one before it comes.
        let interval = 10_000_000_000 / u64::from(self.refresh_mhz.max(1));
        let sample = self.mf.sample_of(picture)?;
        // SAFETY: plain calls on objects that we own and live values.
        unsafe {
            sample.SetSampleTime((self.pictures * interval) as i64)?;
            sample.SetSampleDuration(interval as i64)?;
            self.pictures += 1;
            if refresh {
                let key = &CODECAPI_AVEncVideoForceKeyFrame;
                self.properties.SetValue(key, &VARIANT::from(1u32))?;
            }
            if let Some(events) = &mut self.events {
                events.wait(Event::NeedInput)?;
            }
            self.transform.ProcessInput(0, &sample, 0)?;
        }
        let output = match self.output() {
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // SAFETY: plain calls on objects that we own.
                unsafe {
                    let new = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &new, 0)?;
                }
                self.output()?
            }
            output => output?,
        };
        // SAFETY: plain call.
        let keyframe = unsafe { output.GetUINT32(&MFSampleExtension_CleanPoint) } == Ok(1);
        if refresh && !keyframe {
            // The viewer would ask for one forever.
            let what = "the encoder ignores the request for a keyframe";
            return Err(OsError::new(E_FAIL, what));
        }
        let mut data = bytes(&output)?;
        if keyframe && !has_parameter_sets(&data, self.codec) {
            data.splice(0..0, self.parameter_sets()?);
        }
        Ok((data, keyframe))
    }

    fn output(&mut self) -> Result<IMFSample> {
        if let Some(events) = &mut self.events {
            events.wait(Event::HaveOutput)?;
        }
        let output = self.mf.output(&self.transform)?;
        output.ok_or_else(|| MF_E_TRANSFORM_NEED_MORE_INPUT.into())
    }

    /// What some transforms put only into their type, not into keyframes.
    fn parameter_sets(&self) -> Result<Vec<u8>> {
        // SAFETY: plain calls; the blob is as long as the type says.
        unsafe {
            let current = self.transform.GetOutputCurrentType(0)?;
            let len = current.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)?;
            let mut sets = vec![0; len as usize];
            current.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut sets, None)?;
            Ok(sets)
        }
    }
}

impl Drop for MfEncoder {
    fn drop(&mut self) {
        // Ends the thread that waits for events.
        if let Ok(transform) = self.transform.cast::<IMFShutdown>() {
            // SAFETY: the last call to the transform.
            let _ = unsafe { transform.Shutdown() };
        }
    }
}

impl Encoder for MfEncoder {
    type Frame = ID3D11Texture2D;

    /// Every picture gives its frame at once. Every refresh is a keyframe.
    fn encode(
        &mut self,
        picture: &ID3D11Texture2D,
        request: &EncodeRequest,
    ) -> wsf_core::Result<Option<Encoded>> {
        if bitrate_changed(self.bitrate_kbps, request.bitrate_kbps) {
            self.set_bitrate(request.bitrate_kbps);
        }
        let refresh = request.refresh != Refresh::None || self.last.is_none();
        let (data, keyframe) = self
            .run(picture, refresh)
            .map_err(|e| super::os_error("cannot encode", e))?;
        let last = self.last.replace(request.frame);
        Ok(Some(Encoded {
            data,
            reference: last.filter(|_| !keyframe),
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Event {
    NeedInput,
    HaveOutput,
}

/// What an asynchronous transform said and nobody has answered yet. A thread
/// asks for its events, because that cannot be interrupted and waiting for a
/// broken encoder must end.
struct Events {
    arriving: mpsc::Receiver<Result<Event>>,
    waiting: [u32; 2],
}

struct Generator(IMFMediaEventGenerator);

// SAFETY: the same as for `MfEncoder`; an event generator is made for use
// beside its transform.
unsafe impl Send for Generator {}

impl Generator {
    /// Until the transform is shut down or nobody listens any more.
    fn forward(self, to: &mpsc::Sender<Result<Event>>) {
        loop {
            // SAFETY: plain calls; the first waits for an event.
            let event = unsafe {
                let event = self.0.GetEvent(MF_EVENT_FLAG_NONE);
                event.and_then(|event| Ok((event.GetType()?, event.GetStatus()?)))
            };
            let event = match event {
                Ok((kind, _)) if kind == METransformNeedInput.0 as u32 => Ok(Event::NeedInput),
                Ok((kind, _)) if kind == METransformHaveOutput.0 as u32 => Ok(Event::HaveOutput),
                Ok((_, status)) if status.is_ok() => continue,
                Ok((_, status)) => Err(status.into()),
                Err(e) => Err(e),
            };
            let over = event.is_err();
            if to.send(event).is_err() || over {
                return;
            }
        }
    }
}

impl Events {
    fn of(transform: &IMFTransform) -> Result<Events> {
        let generator = Generator(transform.cast()?);
        let (sender, arriving) = mpsc::channel();
        std::thread::Builder::new()
            .name("wsf-encoder".into())
            .spawn(move || generator.forward(&sender))?;
        Ok(Events {
            arriving,
            waiting: [0; 2],
        })
    }

    fn wait(&mut self, event: Event) -> Result<()> {
        while self.waiting[event as usize] == 0 {
            let arrived = self.arriving.recv_timeout(PATIENCE);
            let arrived = arrived.unwrap_or_else(|_| {
                Err(OsError::new(
                    MF_E_TRANSFORM_NEED_MORE_INPUT,
                    "the encoder keeps pictures back",
                ))
            })?;
            self.waiting[arrived as usize] += 1;
        }
        self.waiting[event as usize] -= 1;
        Ok(())
    }
}

fn bits(kbps: u32) -> u32 {
    kbps.saturating_mul(1000)
}

/// A type of this size and rate. Limited range: see `convert`.
fn color_type(mf: &MediaFoundation, subtype: &GUID, mode: &DisplayMode) -> Result<IMFMediaType> {
    let new = mf.video_type(subtype)?;
    // SAFETY: the setters copy their arguments.
    unsafe {
        new.SetUINT64(&MF_MT_FRAME_SIZE, pair(mode.width, mode.height))?;
        new.SetUINT64(&MF_MT_FRAME_RATE, pair(mode.refresh_mhz, 1000))?;
        new.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        for (key, value) in [
            (&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0),
            (&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0),
            (&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0),
            (&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0),
            (&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0),
        ] {
            new.SetUINT32(key, value as u32)?;
        }
    }
    Ok(new)
}

/// The transforms to try, best first, with their names. Of hardware ones those
/// of the adapter that has the pictures.
fn find(
    mf: &MediaFoundation,
    gpu: &Gpu,
    codec: Codec,
    hardware: bool,
) -> Result<Vec<(String, IMFTransform)>> {
    let subtype = match (codec, hardware) {
        (Codec::H264, _) => MFVideoFormat_H264,
        (Codec::Hevc, true) => MFVideoFormat_HEVC,
        _ => return Ok(Vec::new()),
    };
    let (kind, adapter) = match hardware {
        true if !gpu.video => return Ok(Vec::new()),
        true => (MFT_ENUM_FLAG_HARDWARE, Some(adapter(gpu)?)),
        false => (MFT_ENUM_FLAG_SYNCMFT, None),
    };
    let encoded = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype,
    };
    let flags = kind | MFT_ENUM_FLAG_SORTANDFILTER;
    let category = MFT_CATEGORY_VIDEO_ENCODER;
    let found = mf.transforms(category, flags, None, Some(encoded), adapter)?;
    // SAFETY: each call returns a new reference or a copy.
    let named = found.iter().filter_map(|found| unsafe {
        let (mut name, mut len) = ([0; 128], 0);
        let named = found.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut name, Some(&mut len));
        let len = named.map_or(0, |()| len as usize);
        let name = String::from_utf16_lossy(&name[..len]);
        Some((name, found.ActivateObject().ok()?))
    });
    Ok(named.collect())
}

fn adapter(gpu: &Gpu) -> Result<LUID> {
    // SAFETY: plain calls that return new references and a copy.
    unsafe {
        let device: IDXGIDevice = gpu.device.cast()?;
        Ok(device.GetAdapter()?.GetDesc()?.AdapterLuid)
    }
}

/// What every adapter that drives a monitor can encode, probed once. The
/// monitor is not known when a stream is negotiated.
pub fn encoders() -> Vec<CodecCaps> {
    static ENCODERS: OnceLock<Vec<CodecCaps>> = OnceLock::new();
    ENCODERS.get_or_init(probe).clone()
}

fn probe() -> Vec<CodecCaps> {
    let mut adapters: Vec<LUID> = Vec::new();
    let mut common: Option<Vec<CodecCaps>> = None;
    for output in outputs().unwrap_or_default() {
        // SAFETY: plain call that returns a copy.
        let Ok(luid) = unsafe { output.adapter.GetDesc() }.map(|desc| desc.AdapterLuid) else {
            continue;
        };
        if adapters.contains(&luid) {
            continue;
        }
        adapters.push(luid);
        let Ok(gpu) = Gpu::hardware(Some(&output.adapter)) else {
            continue;
        };
        let able: Vec<CodecCaps> = [Codec::Hevc, Codec::H264]
            .into_iter()
            .filter_map(|codec| caps(&gpu, codec, true).or_else(|| caps(&gpu, codec, false)))
            .collect();
        common = Some(match common {
            None => able,
            Some(before) => both(&before, &able),
        });
    }
    common.unwrap_or_default()
}

fn both(a: &[CodecCaps], b: &[CodecCaps]) -> Vec<CodecCaps> {
    a.iter()
        .filter_map(|a| {
            let b = b.iter().find(|b| b.codec == a.codec)?;
            Some(CodecCaps {
                max_width: a.max_width.min(b.max_width),
                max_height: a.max_height.min(b.max_height),
                hardware: a.hardware && b.hardware,
                ..*a
            })
        })
        .collect()
}

/// The largest size at which a picture comes out at once.
pub fn caps(gpu: &Gpu, codec: Codec, hardware: bool) -> Option<CodecCaps> {
    let works = |&(width, height): &(u32, u32)| {
        let mode = DisplayMode {
            width,
            height,
            refresh_mhz: 60_000,
            scale_milli: 1000,
        };
        // The CPU is too slow for more.
        (hardware || width <= 4096)
            && MfEncoder::open(gpu, codec, &mode, 50_000, hardware).is_ok_and(|mut encoder| {
                let black = gpu.nv12(width, height);
                black.is_ok_and(|black| encoder.run(&black, true).is_ok())
            })
    };
    let (max_width, max_height) = SIZES.into_iter().find(works)?;
    Some(CodecCaps {
        codec,
        chroma: Chroma::Yuv420,
        max_width,
        max_height,
        hardware,
    })
}
