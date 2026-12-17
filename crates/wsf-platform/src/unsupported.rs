//! What has no adapter yet: input capture and cursor warping on Linux (the
//! controller side, next after Phase 2c), and everything on other OSes.

// On Linux only `Capture` and `warp_cursor` are used from here.
#![cfg_attr(target_os = "linux", allow(dead_code))]

use std::path::Path;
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

pub fn injector(_home: &Path) -> Result<Box<dyn InputInjector>> {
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
