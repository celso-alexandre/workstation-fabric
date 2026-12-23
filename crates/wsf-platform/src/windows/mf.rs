//! What the codecs and the camera need of Media Foundation's libraries. They
//! are loaded at run time: Windows N and Windows Server without the media
//! feature have no mfplat.dll, and with an import the program would not start
//! there at all.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use windows::Win32::Foundation::{E_OUTOFMEMORY, HMODULE, LUID};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaSource, IMFMediaType,
    IMFSample, IMFSourceReader, IMFTransform, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_VERSION,
    MFMediaType_Video, MFSTARTUP_LITE, MFT_ENUM_ADAPTER_LUID, MFT_ENUM_FLAG,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO,
};
use windows::Win32::System::Com::{CoIncrementMTAUsage, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{BOOL, Error, GUID, HRESULT, Interface, PCSTR, Result, s, w};

type Out = *mut *mut c_void;

pub struct MediaFoundation {
    create_sample: unsafe extern "system" fn(Out) -> HRESULT,
    create_memory_buffer: unsafe extern "system" fn(u32, Out) -> HRESULT,
    create_surface_buffer:
        unsafe extern "system" fn(*const GUID, *mut c_void, u32, BOOL, Out) -> HRESULT,
    create_media_type: unsafe extern "system" fn(Out) -> HRESULT,
    create_attributes: unsafe extern "system" fn(Out, u32) -> HRESULT,
    create_device_manager: unsafe extern "system" fn(*mut u32, Out) -> HRESULT,
    enumerate: unsafe extern "system" fn(
        GUID,
        MFT_ENUM_FLAG,
        *const MFT_REGISTER_TYPE_INFO,
        *const MFT_REGISTER_TYPE_INFO,
        *mut c_void,
        *mut *mut Option<IMFActivate>,
        *mut u32,
    ) -> HRESULT,
}

impl MediaFoundation {
    /// Starts Media Foundation once and keeps it, and COM's multithreaded
    /// apartment, until the process ends. Every thread that does not choose
    /// another apartment is then in it and may use the same objects.
    pub fn get() -> wsf_core::Result<&'static MediaFoundation> {
        static INSTANCE: OnceLock<Result<MediaFoundation>> = OnceLock::new();
        INSTANCE.get_or_init(Self::load).as_ref().map_err(|e| {
            wsf_core::Error::Unsupported(format!("video without Media Foundation: {e}"))
        })
    }

    fn load() -> Result<MediaFoundation> {
        // SAFETY: the library is only searched in System32 and never unloaded.
        // The function types are the declarations in mfapi.h.
        unsafe {
            let dll = LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let startup: unsafe extern "system" fn(u32, u32) -> HRESULT =
                symbol(dll, s!("MFStartup"))?;
            let loaded = MediaFoundation {
                create_sample: symbol(dll, s!("MFCreateSample"))?,
                create_memory_buffer: symbol(dll, s!("MFCreateMemoryBuffer"))?,
                create_surface_buffer: symbol(dll, s!("MFCreateDXGISurfaceBuffer"))?,
                create_media_type: symbol(dll, s!("MFCreateMediaType"))?,
                create_attributes: symbol(dll, s!("MFCreateAttributes"))?,
                create_device_manager: symbol(dll, s!("MFCreateDXGIDeviceManager"))?,
                enumerate: symbol(dll, s!("MFTEnum2"))?,
            };
            CoIncrementMTAUsage()?;
            startup(MF_VERSION, MFSTARTUP_LITE).ok()?;
            Ok(loaded)
        }
    }

    /// An empty sample with room for `size` bytes.
    pub fn sample(&self, size: usize) -> Result<(IMFSample, IMFMediaBuffer)> {
        // SAFETY: both functions write one new reference; AddBuffer takes its
        // own.
        unsafe {
            let sample: IMFSample = create(|out| (self.create_sample)(out))?;
            let size = u32::try_from(size).map_err(|_| Error::from(E_OUTOFMEMORY))?;
            let buffer: IMFMediaBuffer = create(|out| (self.create_memory_buffer)(size, out))?;
            sample.AddBuffer(&buffer)?;
            Ok((sample, buffer))
        }
    }

    /// A sample with a copy of these parts in a row.
    pub fn sample_from(&self, parts: &[&[u8]]) -> Result<IMFSample> {
        let size = parts.iter().map(|part| part.len()).sum();
        let (sample, buffer) = self.sample(size)?;
        let mut target = std::ptr::null_mut();
        // SAFETY: the buffer has room for all parts and nobody else has it.
        unsafe {
            buffer.Lock(&mut target, None, None)?;
            for part in parts {
                target.copy_from_nonoverlapping(part.as_ptr(), part.len());
                target = target.add(part.len());
            }
            buffer.Unlock()?;
            buffer.SetCurrentLength(size as u32)?;
        }
        Ok(sample)
    }

    /// A sample that is this texture. Transforms without a GPU can read it too:
    /// the buffer copies it to memory when they ask for its bytes.
    pub fn sample_of(&self, texture: &ID3D11Texture2D) -> Result<IMFSample> {
        // SAFETY: both functions write one new reference and take their own of
        // the texture, which has the interface that is named.
        unsafe {
            let iid = &ID3D11Texture2D::IID;
            let buffer: IMFMediaBuffer = create(|out| {
                (self.create_surface_buffer)(iid, texture.as_raw(), 0, false.into(), out)
            })?;
            // An empty buffer until told otherwise.
            buffer.SetCurrentLength(buffer.GetMaxLength()?)?;
            let sample: IMFSample = create(|out| (self.create_sample)(out))?;
            sample.AddBuffer(&buffer)?;
            Ok(sample)
        }
    }

    /// Takes one output of a transform.
    pub fn output(&self, transform: &IMFTransform) -> Result<Option<IMFSample>> {
        let provides =
            MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
        // SAFETY: the transform reads and writes one live buffer description.
        // Both of its references are ours again afterwards.
        unsafe {
            let info = transform.GetOutputStreamInfo(0)?;
            let sample = if info.dwFlags & provides as u32 != 0 {
                None
            } else {
                Some(self.sample(info.cbSize as usize)?.0)
            };
            let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(sample),
                ..Default::default()
            }];
            let result = transform.ProcessOutput(0, &mut buffers, &mut 0);
            let [buffer] = buffers;
            drop(ManuallyDrop::into_inner(buffer.pEvents));
            let sample = ManuallyDrop::into_inner(buffer.pSample);
            result.map(|()| sample)
        }
    }

    pub fn video_type(&self, subtype: &GUID) -> Result<IMFMediaType> {
        // SAFETY: writes one new reference; the setters copy their arguments.
        unsafe {
            let media_type: IMFMediaType = create(|out| (self.create_media_type)(out))?;
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            Ok(media_type)
        }
    }

    pub fn device_manager(&self, device: &ID3D11Device) -> Result<IMFDXGIDeviceManager> {
        let mut token = 0;
        // SAFETY: writes the token and one new reference.
        unsafe {
            let manager: IMFDXGIDeviceManager =
                create(|out| (self.create_device_manager)(&mut token, out))?;
            manager.ResetDevice(device, token)?;
            Ok(manager)
        }
    }

    /// The installed transforms of a category, best first. Of hardware ones
    /// those of `adapter`.
    pub fn transforms(
        &self,
        category: GUID,
        flags: MFT_ENUM_FLAG,
        input: Option<MFT_REGISTER_TYPE_INFO>,
        output: Option<MFT_REGISTER_TYPE_INFO>,
        adapter: Option<LUID>,
    ) -> Result<Vec<IMFActivate>> {
        let pointer = |t: &Option<MFT_REGISTER_TYPE_INFO>| {
            t.as_ref().map_or(std::ptr::null(), std::ptr::from_ref)
        };
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        // SAFETY: the attributes copy the number. On success `list` is an array
        // of `count` references that we own, in memory that we free.
        unsafe {
            let attributes = self.attributes()?;
            if let Some(LUID { LowPart, HighPart }) = adapter {
                let number = u64::from(LowPart) | (HighPart as u64) << 32;
                attributes.SetBlob(&MFT_ENUM_ADAPTER_LUID, &number.to_le_bytes())?;
            }
            (self.enumerate)(
                category,
                flags,
                pointer(&input),
                pointer(&output),
                attributes.as_raw(),
                &mut list,
                &mut count,
            )
            .ok()?;
            Ok(take(list, count))
        }
    }

    pub fn attributes(&self) -> Result<IMFAttributes> {
        // SAFETY: writes one new reference.
        unsafe { create(|out| (self.create_attributes)(out, 1)) }
    }
}

/// The two functions for cameras, each from a library of its own.
pub struct Cameras {
    enumerate:
        unsafe extern "system" fn(*mut c_void, *mut *mut Option<IMFActivate>, *mut u32) -> HRESULT,
    create_reader: unsafe extern "system" fn(*mut c_void, *mut c_void, Out) -> HRESULT,
}

impl Cameras {
    pub fn get() -> wsf_core::Result<&'static Cameras> {
        static INSTANCE: OnceLock<Result<Cameras>> = OnceLock::new();
        MediaFoundation::get()?;
        INSTANCE.get_or_init(Self::load).as_ref().map_err(|e| {
            wsf_core::Error::Unsupported(format!("cameras without Media Foundation: {e}"))
        })
    }

    fn load() -> Result<Cameras> {
        // SAFETY: the libraries are only searched in System32 and never
        // unloaded. The function types are the declarations in mfidl.h and
        // mfreadwrite.h.
        unsafe {
            let sources = LoadLibraryExW(w!("mf.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            let readers =
                LoadLibraryExW(w!("mfreadwrite.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
            Ok(Cameras {
                enumerate: symbol(sources, s!("MFEnumDeviceSources"))?,
                create_reader: symbol(readers, s!("MFCreateSourceReaderFromMediaSource"))?,
            })
        }
    }

    /// The cameras that Windows lists. Opens none.
    pub fn list(&self, mf: &MediaFoundation) -> Result<Vec<IMFActivate>> {
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        // SAFETY: as for `MediaFoundation::transforms`.
        unsafe {
            let attributes = mf.attributes()?;
            attributes.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
            (self.enumerate)(attributes.as_raw(), &mut list, &mut count).ok()?;
            Ok(take(list, count))
        }
    }

    pub fn reader(
        &self,
        source: &IMFMediaSource,
        attributes: &IMFAttributes,
    ) -> Result<IMFSourceReader> {
        // SAFETY: writes one new reference; the reader takes its own of both
        // arguments.
        unsafe { create(|out| (self.create_reader)(source.as_raw(), attributes.as_raw(), out)) }
    }
}

/// Takes over the array that an enumeration returned.
///
/// # Safety
/// `list` must be an array of `count` owned references in memory of
/// `CoTaskMemAlloc`, or null with a count of 0.
unsafe fn take(list: *mut Option<IMFActivate>, count: u32) -> Vec<IMFActivate> {
    // SAFETY: the caller vouches for the array, which is freed once.
    unsafe {
        let found = (0..count as usize).filter_map(|i| list.add(i).read());
        let found = found.collect();
        CoTaskMemFree(Some(list as *const c_void));
        found
    }
}

/// # Safety
/// `F` must be a function pointer type with the signature of the function.
unsafe fn symbol<F: Copy>(dll: HMODULE, name: PCSTR) -> Result<F> {
    // SAFETY: plain lookup.
    let Some(function) = (unsafe { GetProcAddress(dll, name) }) else {
        return Err(Error::from_thread());
    };
    // SAFETY: both are function pointers; the caller vouches for the type.
    Ok(unsafe { std::mem::transmute_copy(&function) })
}

/// Calls a function that returns a new object through its last parameter.
///
/// # Safety
/// `f` must write an owned reference to a `T` when it succeeds.
unsafe fn create<T: Interface>(f: impl FnOnce(Out) -> HRESULT) -> Result<T> {
    let mut object = None;
    f((&raw mut object).cast::<*mut c_void>()).ok()?;
    object.ok_or_else(Error::empty)
}

/// A copy of what a sample holds.
pub fn bytes(sample: &IMFSample) -> Result<Vec<u8>> {
    let (mut data, mut len) = (std::ptr::null_mut(), 0);
    // SAFETY: `data` is valid for `len` bytes until Unlock.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        buffer.Lock(&mut data, None, Some(&mut len))?;
        let copy = std::slice::from_raw_parts(data, len as usize).to_vec();
        buffer.Unlock()?;
        Ok(copy)
    }
}
