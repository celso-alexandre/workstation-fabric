//! The desktop adapter: what a context's local actions and its notification
//! policy ask of the OS (DECISIONS.md D60 point 2, D62 and D63). The
//! implementations are in `wsf-platform`; the node calls them on tokio's
//! blocking pool, one call at a time, and never at start or for a snapshot.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::Result;
use crate::protocol::ScreenInfo;

/// Where on a screen a program's windows go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    /// The whole screen: maximized there (Windows), or its usable area.
    #[default]
    Full,
    Left,
    Right,
}

impl fmt::Display for Area {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Area::Full => "whole screen",
            Area::Left => "left half",
            Area::Right => "right half",
        })
    }
}

impl std::str::FromStr for Area {
    type Err = crate::Error;

    fn from_str(s: &str) -> Result<Area> {
        match s {
            "full" => Ok(Area::Full),
            "left" => Ok(Area::Left),
            "right" => Ok(Area::Right),
            _ => Err(crate::Error::Config(format!(
                "unknown area {s:?}; use full, left or right"
            ))),
        }
    }
}

/// What this device's adapter can do. `None`: it can; otherwise why not, in
/// plain words. The same for the life of the process: nothing is probed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAbilities {
    pub launch: Option<String>,
    pub place: Option<String>,
    pub monitors: Option<String>,
    pub quiet: Option<String>,
}

/// Nothing: what a node without an adapter, or a service that predates them,
/// can do.
impl Default for DesktopAbilities {
    fn default() -> DesktopAbilities {
        DesktopAbilities {
            launch: Some("this device cannot open programs".into()),
            place: Some("this device cannot place windows".into()),
            monitors: Some("this device cannot switch monitor inputs".into()),
            quiet: Some("this device cannot hold its notifications".into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launched {
    Started,
    /// Started without knowing whether it ran already: its path gives no
    /// process image to compare (a Windows app execution alias, a Linux link
    /// to a file of another name).
    StartedUnchecked,
    /// A process of the program runs already; nothing was started.
    AlreadyRunning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed {
    /// This many windows were moved, of which `not_sized` kept their size.
    Moved { windows: usize, not_sized: usize },
    /// The program has no window that can be placed (yet).
    NoWindow,
}

/// A monitor that answers DDC/CI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Monitor {
    /// What finds it again: from its EDID (Linux, macOS) or the device path
    /// of its display target (Windows).
    pub key: String,
    pub name: String,
    /// The input values its capabilities offer (VCP 0x60).
    pub inputs: Vec<u16>,
    /// The input it reports now, if it answered.
    pub current: Option<u16>,
}

/// The OS side of a context's local actions and its notification policy.
/// Every call blocks; the node makes them on blocking threads, one at a time.
pub trait Desktop: Send {
    /// What this OS can do; static.
    fn abilities(&self) -> DesktopAbilities;
    /// Starts `program` with `args`, without a shell, unless a process of it
    /// runs already.
    fn launch(&mut self, program: &Path, args: &[String]) -> Result<Launched>;
    /// Moves the windows of `program`'s processes to `area` of the local
    /// screen whose rectangle is `screen`'s.
    fn place(&mut self, program: &Path, screen: &ScreenInfo, area: Area) -> Result<Placed>;
    /// The monitors that answer DDC/CI, with their inputs. May take seconds.
    fn monitors(&mut self) -> Result<Vec<Monitor>>;
    /// Switches the monitor `key` to input `value`; then the input it
    /// reports, if it answered (it may still report the old one).
    fn set_input(&mut self, key: &str, value: u16) -> Result<Option<u16>>;
    /// Holds this device's notifications (`true`) or lets them show again.
    fn set_quiet(&mut self, on: bool) -> Result<()>;
}
