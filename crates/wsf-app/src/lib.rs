//! The Workstation Fabric app: a client of `wsf service` with a tray icon or
//! menu bar item and a main window. The binary in `main.rs` wires these
//! together; `examples/render_pages.rs` draws the pages offscreen.

pub mod appearance;
pub mod bridge;
pub mod field;
pub mod icon;
pub mod model;
pub mod ui;

pub use wsf_text::{self as i18n, msg, tr, trn};
