//! Platforms without adapters yet (macOS and Linux arrive in Phase 2b).

use std::sync::Arc;

use tokio::sync::mpsc;
use wsf_core::kvm::{Captured, InputInjector, Lease};
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};

fn unsupported(what: &str) -> Error {
    Error::Unsupported(format!("{what} on {}", std::env::consts::OS))
}

pub fn screens() -> Result<Vec<ScreenInfo>> {
    Err(unsupported("screen enumeration"))
}

pub fn injector() -> Result<Box<dyn InputInjector>> {
    Err(unsupported("input injection"))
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
