//! OS adapters: screen enumeration, input capture and input injection.
//!
//! The only crate allowed to use `unsafe` (see `docs/ARCHITECTURE.md`);
//! every unsafe block carries a `// SAFETY:` comment. Decision logic lives in
//! `wsf-core` (`kvm`, `topology`, `keymap`) so it is tested on every OS;
//! adapters only translate between the OS and those types.
//!
//! Windows has adapters (compiled; never run on real hardware yet). macOS
//! and Linux return [`wsf_core::Error::Unsupported`] until Phase 2b.
//!
//! - [`screens`]: this device's screens in pointer units.
//! - [`injector`]: an [`InputInjector`](wsf_core::kvm::InputInjector).
//! - [`Capture`]: low-level keyboard and mouse hooks feeding
//!   [`Captured`](wsf_core::kvm::Captured) events, honouring the
//!   suppression lease.
//! - [`warp_cursor`]: moves the local cursor.

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Capture, injector, screens, warp_cursor};

#[cfg(not(windows))]
mod unsupported;
#[cfg(not(windows))]
pub use unsupported::{Capture, injector, screens, warp_cursor};

/// Bounded queue between the hook thread and the core; events beyond it
/// are dropped and counted.
pub const CAPTURE_QUEUE: usize = 1024;
