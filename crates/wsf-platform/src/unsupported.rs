//! What has no adapter: everything on other OSes.

// Each OS uses only what it lacks.
#![allow(dead_code)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use wsf_core::audio::AudioHost;
use wsf_core::kvm::{Captured, Crossings, InputInjector, Lease};
use wsf_core::protocol::ScreenInfo;
use wsf_core::video::{CameraHost, DisplayHost, DisplayViewer, VirtualCamera};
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

/// Gives this device's camera to peers.
pub fn camera_host() -> Result<Box<dyn CameraHost>> {
    Err(unsupported("sharing the camera"))
}

/// Takes the camera of a peer.
pub fn virtual_camera() -> Result<Box<dyn VirtualCamera>> {
    Err(unsupported("a virtual camera"))
}

/// Captures and plays sound.
pub fn audio_host() -> Result<Box<dyn AudioHost>> {
    Err(unsupported("audio"))
}

/// The local clipboard.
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
    pub fn start(
        _home: &Path,
        _lease: Arc<Lease>,
        _crossings: impl Fn() -> Option<Crossings> + Send + Sync + 'static,
    ) -> Result<(Capture, mpsc::Receiver<Captured>)> {
        Err(unsupported("input capture"))
    }

    pub fn starts_at_edges(&self) -> bool {
        false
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

impl KeepAwake {
    pub fn renew(&self) -> bool {
        false
    }
}

/// Shows a notification.
pub fn notify(_: u32, _: &str, _: &str, _: i32) -> Result<u32> {
    Err(unsupported("notifications"))
}

/// Turns the display on.
pub fn wake_display() -> Result<()> {
    Err(unsupported("waking the display"))
}

/// Whether somebody is at this device: nothing says so here.
pub struct Presence {
    _private: (),
}

impl Presence {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Presence {
        Presence { _private: () }
    }

    pub fn locked(&self) -> bool {
        false
    }

    pub fn idle(&self) -> Option<Duration> {
        None
    }
}

/// Local actions of contexts: nothing on this OS.
pub fn desktop(_home: &Path) -> Box<dyn wsf_core::desktop::Desktop> {
    Box::new(NoDesktop)
}

struct NoDesktop;

impl wsf_core::desktop::Desktop for NoDesktop {
    fn abilities(&self) -> wsf_core::desktop::DesktopAbilities {
        Default::default()
    }

    fn launch(&mut self, _: &Path, _: &[String]) -> Result<wsf_core::desktop::Launched> {
        Err(unsupported("opening programs"))
    }

    fn place(
        &mut self,
        _: &Path,
        _: &ScreenInfo,
        _: wsf_core::desktop::Area,
    ) -> Result<wsf_core::desktop::Placed> {
        Err(unsupported("placing windows"))
    }

    fn monitors(&mut self) -> Result<Vec<wsf_core::desktop::Monitor>> {
        Err(unsupported("switching monitor inputs"))
    }

    fn set_input(&mut self, _: &str, _: u16) -> Result<Option<u16>> {
        Err(unsupported("switching monitor inputs"))
    }

    fn set_quiet(&mut self, _: bool) -> Result<()> {
        Err(unsupported("holding notifications"))
    }
}

/// No OS credential store on this OS: the identity key stays in its file.
pub fn key_store(_home: &Path) -> Option<Box<dyn wsf_core::identity::KeyStore>> {
    None
}
