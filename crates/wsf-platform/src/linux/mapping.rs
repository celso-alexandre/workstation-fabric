//! Memory shared with the desktop, which draws pictures into it.

use std::os::fd::AsFd;
use std::ptr::NonNull;

use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};

pub struct Mapping {
    data: NonNull<u8>,
    len: usize,
}

// SAFETY: the mapping belongs to this value alone, and any thread may use it.
unsafe impl Send for Mapping {}

impl Mapping {
    /// The first `len` bytes of a file.
    pub fn new(file: impl AsFd, len: usize) -> std::io::Result<Mapping> {
        let (prot, flags) = (ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED);
        // SAFETY: a new mapping, at an address the system picks.
        let data = unsafe { mmap(std::ptr::null_mut(), len, prot, flags, file, 0) }?;
        let data = NonNull::new(data.cast()).ok_or(std::io::ErrorKind::OutOfMemory)?;
        Ok(Mapping { data, len })
    }

    /// To use only while the other side has no request to draw.
    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the mapping has this length and lives as long as this value.
        unsafe { std::slice::from_raw_parts_mut(self.data.as_ptr(), self.len) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: mapped by `new` with this length, and no slice is left.
        let _ = unsafe { munmap(self.data.as_ptr().cast(), self.len) };
    }
}
