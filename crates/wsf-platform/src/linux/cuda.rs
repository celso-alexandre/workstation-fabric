//! The CUDA functions that NVENC and NVDEC need, from dynlink_cuda.h of
//! nv-codec-headers n12.0.16.1, and a context that is current on no thread.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::ptr;

use wsf_core::{Error, Result};

use super::library::{Blank, library};

library! {
    Cuda = c"libcuda.so.1" {
        fn cuInit(c_uint) -> CuResult;
        fn cuDeviceGet(*mut c_int, c_int) -> CuResult;
        fn cuDeviceGetName(*mut c_char, c_int, c_int) -> CuResult;
        fn cuCtxCreate_v2(*mut CuContext, c_uint, c_int) -> CuResult;
        fn cuCtxPushCurrent_v2(CuContext) -> CuResult;
        fn cuCtxPopCurrent_v2(*mut CuContext) -> CuResult;
        fn cuCtxDestroy_v2(CuContext) -> CuResult;
        fn cuMemcpy2D_v2(*const Memcpy2D) -> CuResult;
    }
}

pub type CuResult = c_int;
pub type CuContext = *mut c_void;
/// `CUdeviceptr` on 64-bit systems.
pub type DevicePtr = u64;

/// `CU_MEMORYTYPE_HOST`
pub const MEMORY_HOST: c_uint = 1;
/// `CU_MEMORYTYPE_DEVICE`
pub const MEMORY_DEVICE: c_uint = 2;

/// `CUDA_MEMCPY2D`
#[repr(C)]
pub struct Memcpy2D {
    pub src_x_in_bytes: usize,
    pub src_y: usize,
    pub src_memory_type: c_uint,
    pub src_host: *const c_void,
    pub src_device: DevicePtr,
    pub src_array: *mut c_void,
    pub src_pitch: usize,
    pub dst_x_in_bytes: usize,
    pub dst_y: usize,
    pub dst_memory_type: c_uint,
    pub dst_host: *mut c_void,
    pub dst_device: DevicePtr,
    pub dst_array: *mut c_void,
    pub dst_pitch: usize,
    pub width_in_bytes: usize,
    pub height: usize,
}

// SAFETY: integers and nullable pointers.
unsafe impl Blank for Memcpy2D {}

/// A CUDA context that is current on no thread, so that NVENC and NVDEC may
/// use it from any.
pub struct Context {
    cuda: &'static Cuda,
    pub handle: CuContext,
}

impl Drop for Context {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: our context, used for the last time.
            unsafe { (self.cuda.cuCtxDestroy_v2)(self.handle) };
        }
    }
}

impl Context {
    /// On the first GPU, with its name.
    pub fn new() -> Result<(Context, String)> {
        let cuda = Cuda::get()?;
        let failed = |what, result| Error::Unsupported(format!("CUDA: {what} failed ({result})"));
        let (mut device, mut name) = (0, [0 as c_char; 128]);
        // SAFETY: each writes to a local of its type; the name is
        // terminated within its length.
        unsafe {
            match (cuda.cuInit)(0) {
                0 => {}
                // `CUDA_ERROR_NO_DEVICE`
                100 => return Err(Error::Unsupported("no NVIDIA GPU".into())),
                result => return Err(failed("starting", result)),
            }
            let result = (cuda.cuDeviceGet)(&mut device, 0);
            if result != 0 {
                return Err(failed("opening the GPU", result));
            }
            (cuda.cuDeviceGetName)(name.as_mut_ptr(), name.len() as c_int - 1, device);
        }
        let mut context = Context {
            cuda,
            handle: ptr::null_mut(),
        };
        // SAFETY: the new context is written to the field and becomes current
        // on this thread; the second call takes it off again.
        unsafe {
            let result = (cuda.cuCtxCreate_v2)(&mut context.handle, 0, device);
            if result != 0 {
                return Err(failed("creating a context", result));
            }
            let result = (cuda.cuCtxPopCurrent_v2)(&mut ptr::null_mut());
            if result != 0 {
                return Err(failed("releasing the context", result));
            }
        }
        // SAFETY: terminated, see above.
        let name = unsafe { CStr::from_ptr(name.as_ptr()) };
        Ok((context, name.to_string_lossy().into_owned()))
    }

    /// Makes the context current on this thread until the guard is dropped.
    pub fn push(&self) -> Result<Current<'_>> {
        // SAFETY: our live context; popped again by the guard.
        match unsafe { (self.cuda.cuCtxPushCurrent_v2)(self.handle) } {
            0 => Ok(Current(self)),
            result => Err(Error::Video(format!("CUDA: no current context ({result})"))),
        }
    }
}

/// The context is current on this thread while this lives.
pub struct Current<'a>(&'a Context);

/// Copies a rectangle of bytes between the GPU and host memory.
///
/// # Safety
/// A context is current on this thread, and the copy's pointers, pitches and
/// sizes describe memory that is valid for it during the call.
pub unsafe fn copy(copy: &Memcpy2D) -> std::result::Result<(), String> {
    let cuda = Cuda::get().map_err(|e| e.to_string())?;
    // SAFETY: the caller vouches for the context and the memory.
    match unsafe { (cuda.cuMemcpy2D_v2)(copy) } {
        0 => Ok(()),
        result => Err(format!("CUDA: a copy failed ({result})")),
    }
}

impl Drop for Current<'_> {
    fn drop(&mut self) {
        // SAFETY: takes off the context that `push` made current here.
        unsafe { (self.0.cuda.cuCtxPopCurrent_v2)(&mut ptr::null_mut()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    /// Sizes and offsets that gcc 15 printed on x86_64 for dynlink_cuda.h of
    /// nv-codec-headers n12.0.16.1 (commit 451da996).
    #[test]
    fn the_copy_is_laid_out_as_in_c() {
        assert_eq!(size_of::<Memcpy2D>(), 128);
        assert_eq!(offset_of!(Memcpy2D, src_y), 8);
        assert_eq!(offset_of!(Memcpy2D, src_memory_type), 16);
        assert_eq!(offset_of!(Memcpy2D, src_host), 24);
        assert_eq!(offset_of!(Memcpy2D, src_device), 32);
        assert_eq!(offset_of!(Memcpy2D, src_array), 40);
        assert_eq!(offset_of!(Memcpy2D, src_pitch), 48);
        assert_eq!(offset_of!(Memcpy2D, dst_x_in_bytes), 56);
        assert_eq!(offset_of!(Memcpy2D, dst_memory_type), 72);
        assert_eq!(offset_of!(Memcpy2D, dst_host), 80);
        assert_eq!(offset_of!(Memcpy2D, dst_device), 88);
        assert_eq!(offset_of!(Memcpy2D, dst_pitch), 104);
        assert_eq!(offset_of!(Memcpy2D, width_in_bytes), 112);
        assert_eq!(offset_of!(Memcpy2D, height), 120);
    }
}
