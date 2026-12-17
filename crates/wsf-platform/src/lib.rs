//! OS adapters: screen enumeration, input capture and input injection.
//!
//! The only crate allowed to use `unsafe` (see `docs/ARCHITECTURE.md`);
//! every unsafe block carries a `// SAFETY:` comment. Decision logic lives in
//! `wsf-core` (`kvm`, `topology`, `keymap`) so it is tested on every OS;
//! adapters only translate between the OS and those types.
//!
//! Windows has adapters (compiled; never run on real hardware yet). macOS
//! has adapters that were only type-checked from Windows (never built into a
//! binary, never run). Linux returns [`wsf_core::Error::Unsupported`] until
//! Phase 2c.
//!
//! - [`screens`]: this device's screens in pointer units.
//! - [`injector`]: an [`InputInjector`](wsf_core::kvm::InputInjector).
//! - [`Capture`]: low-level keyboard and mouse hooks feeding
//!   [`Captured`](wsf_core::kvm::Captured) events, honouring the
//!   suppression lease.
//! - [`warp_cursor`]: moves the local cursor.
//! - [`permissions`]: OS permissions the adapters need and whether they are
//!   granted (macOS only; empty elsewhere).

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Capture, injector, screens, warp_cursor};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{Capture, injector, permissions, screens, warp_cursor};

#[cfg(not(any(windows, target_os = "macos")))]
mod unsupported;
#[cfg(not(any(windows, target_os = "macos")))]
pub use unsupported::{Capture, injector, screens, warp_cursor};

// Pure state of the macOS adapter, compiled everywhere so its tests run on
// every OS.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod macos_state;

/// Bounded queue between the hook thread and the core; events beyond it
/// are dropped and counted.
pub const CAPTURE_QUEUE: usize = 1024;

/// An OS permission the adapters need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permission {
    /// As System Settings names it.
    pub name: &'static str,
    pub granted: bool,
    pub needed_for: &'static str,
}

/// Windows and Linux have no permission the adapters can check.
#[cfg(not(target_os = "macos"))]
pub fn permissions() -> Vec<Permission> {
    Vec::new()
}
