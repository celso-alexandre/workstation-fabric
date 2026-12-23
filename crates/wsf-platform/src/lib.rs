//! OS adapters: screen enumeration, input capture, input injection, streaming
//! displays and showing remote ones.
//!
//! The only crate allowed to use `unsafe` (see `docs/ARCHITECTURE.md`);
//! every unsafe block carries a `// SAFETY:` comment. Decision logic lives in
//! `wsf-core` (`kvm`, `topology`, `keymap`) so it is tested on every OS;
//! adapters only translate between the OS and those types.
//!
//! What has run where is in `docs/PLATFORM_SUPPORT.md`. In short: on hardware a
//! Windows PC has captured its input to control a Mac and has shown a virtual
//! display of that Mac. Input in the other direction, capturing a Windows screen
//! and the client of the virtual display driver have not run. On Linux input in both directions and the clipboard
//! ran between virtual machines; the display host and viewer have not run on a
//! desktop with a GPU.
//!
//! - [`screens`]: this device's screens in pointer units.
//! - [`injector`]: an [`InputInjector`](wsf_core::kvm::InputInjector).
//! - [`Capture`]: low-level keyboard and mouse hooks feeding
//!   [`Captured`](wsf_core::kvm::Captured) events, honouring the
//!   suppression lease.
//! - [`warp_cursor`]: moves the local cursor.
//! - [`display_host`] and [`display_viewer`]: the two ends of display
//!   streaming. The host exists on all three OSes, the viewer on Windows,
//!   on Linux (Wayland with NVDEC or VA-API) and on macOS
//!   (VideoToolbox), where it needs AppKit's loop on the main thread
//!   (`with_app`).
//! - [`camera_host`] and [`virtual_camera`]: the two ends of sharing a camera,
//!   on Windows and macOS. The virtual camera is the one of OBS Studio.
//! - [`permissions`]: OS permissions the adapters need and whether they are
//!   granted (macOS and Linux; empty on Windows).
//! - [`keep_awake`]: keeps the display on and the system awake while a
//!   display is streamed, a device is controlled or a paired device is in use
//!   (Windows, macOS, and Linux through the Inhibit portal, or an idle
//!   inhibitor on wlroots compositors).
//! - [`wake_display`]: turns a display on that went dark.
//! - [`Presence`]: whether the screen is locked and since when there was no
//!   input.
//! - [`clipboard`]: the local clipboard as text with its formatting, images
//!   and files, for sharing it with peers. Content an app
//!   marked as private reads as nothing.
//! - [`key_store`]: the OS credential store for the identity key (DPAPI,
//!   the login keychain, the Secret Service), or none.
//! - [`autostart`]: the per-user entry that starts the app at sign-in.
//! - [`mac_microphone`]: installs, updates and removes the macOS virtual
//!   microphone's plug-in through the administrator prompt (the app does).
//! - [`files`]: free space, the "downloaded" mark of received files and
//!   the Downloads folder, for file transfer.
//! - [`ipc`]: the transport of the local control channel, open only to the
//!   same OS user.
//! - [`accessibility`]: whether the OS asks for reduced motion or high
//!   contrast, for the app's window.
//! - [`lock_screen`]: the Windows service through which a peer types on the lock
//!   screen, and installing it.
//! - [`leave`]: ends the program; the last step of both `main`s.

mod accessibility;
pub mod autostart;
mod background;
pub mod files;
pub mod ipc;
mod leave;
#[cfg_attr(not(windows), allow(dead_code))]
pub mod lock_screen;
pub mod mac_microphone;
/// The names the macOS virtual microphone's plug-in (`crates/wsf-microphone`)
/// and `wsf` share; the plug-in's own file.
#[path = "../../wsf-microphone/src/names.rs"]
pub mod microphone_names;
mod neighbour;
#[cfg(any(test, windows, target_os = "macos"))]
mod notify;

pub use accessibility::{Accessibility, accessibility};
pub use background::{start_service, wsf_command};
pub use leave::leave;
pub use neighbour::hardware_address;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{
    Capture, KeepAwake, Presence, audio_host, camera_host, clipboard, desktop, display_host,
    display_viewer, injector, keep_awake, key_store, screens, virtual_camera, wake_display,
    warp_cursor,
};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{
    Capture, KeepAwake, Presence, audio_host, camera_host, clipboard, desktop, display_host,
    display_viewer, injector, keep_awake, key_store, permissions, screens, virtual_camera,
    wake_display, warp_cursor, with_app,
};
// For `tests/macos_window.rs`, which needs the main thread.
#[cfg(target_os = "macos")]
#[doc(hidden)]
pub use macos::show_test_pictures;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{
    Capture, KeepAwake, Presence, audio_host, clipboard, desktop, display_host, display_viewer,
    injector, keep_awake, key_store, notify, permissions, screens, wake_display, warp_cursor,
};

mod unsupported;
#[cfg(any(windows, target_os = "macos"))]
pub use notify::notify;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::audio_host;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::clipboard;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::desktop;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::display_host;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::display_viewer;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::key_store;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::notify;

/// Whether a notification can be changed after it was shown, as one that counts up is.
pub const NOTICES_CHANGE: bool = cfg!(target_os = "linux");
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::{Capture, warp_cursor};
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::{KeepAwake, Presence, keep_awake, wake_display};
#[cfg(not(any(windows, target_os = "macos")))]
pub use unsupported::{camera_host, virtual_camera};
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::{injector, screens};

// Pure state of the macOS adapter, compiled everywhere so its tests run on
// every OS. Its `Scroll` also serves the X11 injector, and its rule for new
// bitrates the Windows encoder.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod macos_state;

// Pure rules of the clipboard adapters, compiled everywhere so their tests
// run on every OS. Each OS uses its own part.
#[allow(dead_code)]
mod clip_formats;
#[allow(dead_code)]
mod clipboard_marks;

// Shared by the adapters that stream displays. Each uses its own part of
// `bitstream`.
#[allow(dead_code)]
mod bitstream;
#[cfg_attr(
    not(any(windows, target_os = "macos", target_os = "linux")),
    allow(dead_code)
)]
mod displays;
// What the renderers of decoded pictures share (Windows and Linux; macOS
// uses its size limit and `fit`).
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
mod picture;

// What the camera adapters decide, compiled everywhere so its tests run on
// every OS. Each OS uses its own part.
#[allow(dead_code)]
mod camera;

// Hands audio captures off the device's thread (Windows, Linux, macOS) and
// keeps them continuous; plain `std`, tested on every OS.
#[cfg_attr(
    not(any(windows, target_os = "linux", target_os = "macos")),
    allow(dead_code)
)]
mod steady;

// Pure helpers of the Linux adapter, compiled everywhere for the same reason.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod convert;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod h264;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod linux_clip;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod linux_edge;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod linux_place;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod linux_state;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod spa;

/// Bounded queue between the hook thread and the core; events beyond it
/// are dropped and counted.
pub const CAPTURE_QUEUE: usize = 1024;

/// An OS permission or facility the adapters need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permission {
    /// As the OS names it (System Settings on macOS).
    pub name: &'static str,
    pub granted: bool,
    pub needed_for: &'static str,
}

/// Windows has no permission the adapters can check.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn permissions() -> Vec<Permission> {
    Vec::new()
}
