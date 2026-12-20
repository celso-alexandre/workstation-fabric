//! What has no adapter yet: input capture and cursor warping on Linux (the
//! controller side), keeping the display awake and the clipboard on Linux, and
//! everything on other OSes.

// Each OS uses only what it lacks.
#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;

use tokio::sync::mpsc;
use wsf_core::audio::AudioHost;
use wsf_core::kvm::{Captured, InputInjector, Lease};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{DisplayHost, DisplayViewer};
use wsf_core::{Clipboard, Error, Result};

fn unsupported(what: &str) -> Error {
    Error::Unsupported(format!("{what} on {}", std::env::consts::OS))
}

pub fn screens() -> Result<Vec<ScreenInfo>> {
    Err(unsupported("screen enumeration"))
}

pub fn injector(_home: &Path) -> Result<Box<dyn InputInjector>> {
    Err(unsupported("input injection"))
}

/// Streams this device's displays.
pub fn display_host(_home: &Path) -> Result<Box<dyn DisplayHost>> {
    Err(unsupported("streaming a display"))
}

/// Shows displays of peers.
pub fn display_viewer() -> Result<Box<dyn DisplayViewer>> {
    Err(unsupported("showing a remote display"))
}

/// Captures and plays sound.
pub fn audio_host() -> Result<Box<dyn AudioHost>> {
    Err(unsupported("audio"))
}

/// Linux needs the Clipboard interface of the portal inside a remote desktop
/// session, or the data-control protocol, on Wayland, and selection
/// ownership on X11. Not started.
pub fn clipboard() -> Result<Box<dyn Clipboard>> {
    Err(unsupported("sharing the clipboard"))
}

pub fn warp_cursor(_x: i32, _y: i32) -> Result<()> {
    Err(unsupported("cursor warping"))
}

pub struct Capture {
    _private: (),
}

impl Capture {
    pub fn start(_lease: Arc<Lease>) -> Result<(Capture, mpsc::Receiver<Captured>)> {
        Err(unsupported("input capture"))
    }

    pub fn stop(self) -> u64 {
        0
    }
}

pub struct KeepAwake {
    _private: (),
}

/// Keeping the display on is not done here; the screen saver may start
/// during a stream or control.
pub fn keep_awake(_reason: &str) -> Result<KeepAwake> {
    Err(unsupported("keeping the display awake"))
}
