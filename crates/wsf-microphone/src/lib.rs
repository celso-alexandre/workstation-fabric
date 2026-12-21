//! The macOS virtual microphone (D56): an AudioServerPlugIn that `coreaudiod`
//! loads from `/Library/Audio/Plug-Ins/HAL`. It publishes one loopback
//! device, "Workstation Fabric Microphone", with one output stream and one
//! input stream, mono 32-bit float at 48 kHz. `wsf` plays into the output
//! like into any output device; every application that records the input
//! hears it. Core Audio moves the samples between the processes: no shared
//! memory, no Mach service, no helper.
//!
//! [`model`] holds everything that needs no OS and is tested on every OS; the
//! C interface (`driver`, macOS only) only translates. Verification: the
//! macOS part is type-checked only, from Windows.

// On other OS only the tests use them.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod model;
// Shared with `wsf-platform` and `xtask`, which use the rest.
#[allow(dead_code)]
mod names;

#[cfg(target_os = "macos")]
mod driver;
