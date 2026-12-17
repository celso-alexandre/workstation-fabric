//! What decoding needs of Media Foundation's platform library. It is loaded
//! at run time: Windows N and Windows Server without the media feature have no
//! mfplat.dll, and with an import the program would not start there at all.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Foundation::{E_OUTOFMEMORY, HMODULE};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_VERSION, MFMediaType_Video, MFSTARTUP_LITE, MFT_ENUM_FLAG,
    MFT_REGISTER_TYPE_INFO,
};
use windows::Win32::System::Com::{CoIncrementMTAUsage, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{Error, GUID, HRESULT, Interface, PCSTR, Result, s, w};

type Out = *mut *mut c_void;

pub struct MediaFoundation {
    create_sample: unsafe extern "system" fn(Out) -> HRESULT,
    create_memory_buffer: unsafe extern "system" fn(u32, Out) -> HRESULT,
    create_media_type: unsafe extern "system" fn(Out) -> HRESULT,
    create_device_manager: unsafe extern "system" fn(*mut u32, Out) -> HRESULT,
    enumerate: unsafe extern "system" fn(
        GUID,
        MFT_ENUM_FLAG,
        *const MFT_REGISTER_TYPE_INFO,
        *const MFT_REGISTER_TYPE_INFO,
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
                create_media_type: symbol(dll, s!("MFCreateMediaType"))?,
                create_device_manager: symbol(dll, s!("MFCreateDXGIDeviceManager"))?,
                enumerate: symbol(dll, s!("MFTEnumEx"))?,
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

    /// The installed transforms of a category, best first.
    pub fn transforms(
        &self,
        category: GUID,
        flags: MFT_ENUM_FLAG,
        input: Option<MFT_REGISTER_TYPE_INFO>,
        output: Option<MFT_REGISTER_TYPE_INFO>,
    ) -> Result<Vec<IMFActivate>> {
        let pointer = |t: &Option<MFT_REGISTER_TYPE_INFO>| {
            t.as_ref().map_or(std::ptr::null(), std::ptr::from_ref)
        };
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        // SAFETY: on success `list` is an array of `count` references that we
        // own, in memory that we free.
        unsafe {
            (self.enumerate)(
                category,
                flags,
                pointer(&input),
                pointer(&output),
                &mut list,
                &mut count,
            )
            .ok()?;
            let found = (0..count as usize).filter_map(|i| list.add(i).read());
            let found = found.collect();
            CoTaskMemFree(Some(list as *const c_void));
            Ok(found)
        }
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
