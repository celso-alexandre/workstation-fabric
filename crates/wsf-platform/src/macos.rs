//! macOS adapters (Quartz Event Services). Units are points in the global
//! display space: origin at the top-left of the main display, y down, the
//! orientation the core assumes. `scale_milli` is always 1000.
//!
//! Verification: screens and injection ran on one Mac, controlled from a
//! Windows PC; capture and cursor warping have not run. From Windows this can
//! only be type-checked. See docs/PROGRESS.md for results and open problems.
//! State logic lives in `macos_state` and is tested on every OS.
//!
//! The capture ends control when the screen locks or the session is switched
//! away, as the Windows capture does when input moves to the security screen.
//! That has only been type-checked.
//!
//! This file has screens, permissions and input. Streaming a display is in
//! [`host`] and the modules it joins, showing displays of peers in [`viewer`],
//! giving the camera to a peer in [`camera`] and using one of a peer in
//! [`virtual_camera`].

mod audio;
mod camera;
mod capture;
mod clipboard;
mod decode;
mod desktop;
mod encode;
mod host;
mod keys;
mod present;
#[cfg(test)]
mod video_tests;
mod viewer;
mod virtual_camera;
mod virtual_display;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{
    CFBoolean, CFDictionary, CFMachPort, CFRetained, CFRunLoop, CFString, CFType, CGPoint,
    kCFRunLoopCommonModes, kCFRunLoopDefaultMode,
};
use objc2_core_graphics::{
    CGAssociateMouseAndMouseCursorPosition, CGDirectDisplayID, CGDisplayBounds, CGDisplayIsAsleep,
    CGError, CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID,
    CGEventTapCallBack, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType, CGGetActiveDisplayList, CGMainDisplayID, CGMouseButton,
    CGPreflightListenEventAccess, CGPreflightPostEventAccess, CGPreflightScreenCaptureAccess,
    CGRequestListenEventAccess, CGRequestPostEventAccess, CGScrollEventUnit,
    CGSessionCopyCurrentDictionary, CGWarpMouseCursorPosition,
};
use tokio::sync::mpsc;
use wsf_core::keymap;
use wsf_core::kvm::{
    CaptureFilter, Captured, Crossings, InjectEvent, InputInjector, Lease, Verdict,
};
use wsf_core::protocol::{Button, ScreenInfo};
use wsf_core::{Error, Result};

use crate::macos_state::{
    Clicks, FlagsChange, MacFunction, Modifiers, Scroll, button_from_number, button_number,
    flags_changed, key_flags, mac_fallback, mac_function, notch_units, session_away, system_data1,
    system_media_key,
};
use crate::{CAPTURE_QUEUE, Permission};

pub use audio::audio_host;
pub use camera::camera_host;
pub use clipboard::clipboard;
pub use desktop::desktop;
pub use host::display_host;
pub use keys::key_store;
pub use present::{show_test_pictures, with_app};
pub use viewer::display_viewer;
pub use virtual_camera::virtual_camera;

/// `kCGEventSourceUserData` of every event this process posts, so its own
/// capture tap passes them through untouched ("WSF-INJ").
const INJECTED_TAG: i64 = 0x5753_462d_494e_4a00;

/// Displays beyond this are ignored.
const MAX_DISPLAYS: usize = 32;

fn os_error(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Io(std::io::Error::other(format!("{what}: {e}")))
}

/// This Mac's active displays, in points.
pub fn screens() -> Result<Vec<ScreenInfo>> {
    let ids = display_ids(CGGetActiveDisplayList)?;
    Ok(ids.into_iter().map(screen_info).collect())
}

/// `CGGetActiveDisplayList` or `CGGetOnlineDisplayList`.
type DisplayList = unsafe extern "C-unwind" fn(u32, *mut CGDirectDisplayID, *mut u32) -> CGError;

fn display_ids(list: DisplayList) -> Result<Vec<CGDirectDisplayID>> {
    let mut ids = vec![0; MAX_DISPLAYS];
    let mut count = 0u32;
    // SAFETY: `ids` has room for MAX_DISPLAYS entries and `count` is a
    // writable u32; both outlive the call.
    let err = unsafe { list(MAX_DISPLAYS as u32, ids.as_mut_ptr(), &mut count) };
    if err != CGError::Success {
        return Err(os_error("listing the displays", err.0));
    }
    ids.truncate(count as usize);
    Ok(ids)
}

/// For blocks that run on another thread; `block2` does not ask for `Send`.
fn sendable<F: Send + 'static>(f: F) -> F {
    f
}

fn screen_info(id: CGDirectDisplayID) -> ScreenInfo {
    let r = CGDisplayBounds(id);
    ScreenInfo {
        x: r.origin.x.round() as i32,
        y: r.origin.y.round() as i32,
        width: r.size.width.round().max(0.0) as u32,
        height: r.size.height.round().max(0.0) as u32,
        // Pointer units are points, which are logical pixels.
        scale_milli: 1000,
        primary: id == CGMainDisplayID(),
    }
}

/// Moves the local cursor (points).
pub fn warp_cursor(x: i32, y: i32) -> Result<()> {
    let err = CGWarpMouseCursorPosition(CGPoint::new(f64::from(x), f64::from(y)));
    if err != CGError::Success {
        return Err(os_error("CGWarpMouseCursorPosition", err.0));
    }
    // A warp freezes the pointer for a moment unless mouse and cursor are
    // re-associated.
    let _ = CGAssociateMouseAndMouseCursorPosition(true);
    Ok(())
}

// Three IOKit functions; not worth a crate.
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: &CFString,
        level: u32,
        name: &CFString,
        id: &mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
    fn IOPMAssertionDeclareUserActivity(name: &CFString, user_type: u32, id: &mut u32) -> i32;
}

/// `kIOPMAssertionLevelOn`.
const ASSERTION_ON: u32 = 255;
/// `kIOPMUserActiveRemote`: the user is active, but not at this Mac.
const USER_ACTIVE_REMOTE: u32 = 1;
/// How often the injector says that a user is active.
const ACTIVITY: Duration = Duration::from_secs(2);

/// A power assertion that keeps the display on, and so the Mac awake, until
/// it is dropped. `pmset -g assertions` lists it with its reason.
pub struct KeepAwake(u32);

/// Keeps the display on and the Mac awake while the result lives.
pub fn keep_awake(reason: &str) -> Result<KeepAwake> {
    let kind = CFString::from_static_str("PreventUserIdleDisplaySleep");
    let name = CFString::from_str(reason);
    let mut id = 0;
    // SAFETY: both strings are valid for the call and `id` is a writable u32.
    let status = unsafe { IOPMAssertionCreateWithName(&kind, ASSERTION_ON, &name, &mut id) };
    if status != 0 {
        return Err(os_error(
            "IOPMAssertionCreateWithName",
            format!("{status:#x}"),
        ));
    }
    Ok(KeepAwake(id))
}

impl KeepAwake {
    /// Says again that a user is active, which the assertion does not. Not to
    /// a dark display: that would turn it on, which only a user may ask for.
    /// Returns whether it did: macOS may count it as input.
    pub fn renew(&self) -> bool {
        if CGDisplayIsAsleep(CGMainDisplayID()) {
            return false;
        }
        declare_activity()
            .inspect_err(|e| tracing::debug!("{e}"))
            .is_ok()
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        // SAFETY: an assertion created by `keep_awake`, released only here.
        let _ = unsafe { IOPMAssertionRelease(self.0) };
    }
}

/// Tells macOS that a user is active. It turns the display on, and the lock
/// screen takes a password typed by a peer only while a user is active.
fn declare_activity() -> Result<()> {
    /// One assertion for the whole process, used again by every call. 0: none.
    static ASSERTION: Mutex<u32> = Mutex::new(0);
    let name =
        CFString::from_static_str("A user of Workstation Fabric is active on another device");
    let mut id = ASSERTION.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: the string is valid for the call and `id` is a writable u32
    // with 0 or what an earlier call wrote there.
    let status = unsafe { IOPMAssertionDeclareUserActivity(&name, USER_ACTIVE_REMOTE, &mut id) };
    if status != 0 {
        *id = 0;
        return Err(os_error(
            "IOPMAssertionDeclareUserActivity",
            format!("{status:#x}"),
        ));
    }
    Ok(())
}

/// Turns the display on.
pub fn wake_display() -> Result<()> {
    declare_activity()
}

/// Whether somebody is at this Mac.
pub struct Presence(());

impl Presence {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Presence {
        Presence(())
    }

    /// Whether the screen is locked, or shows another user's session.
    pub fn locked(&self) -> bool {
        session_is_away()
    }

    /// Since the last input of any kind, injected at the HID tap or not.
    pub fn idle(&self) -> Option<Duration> {
        // `kCGAnyInputEventType`, which the bindings leave out.
        let any = CGEventType(!0);
        let state = CGEventSourceStateID::HIDSystemState;
        let secs = CGEventSource::seconds_since_last_event_type(state, any);
        Duration::try_from_secs_f64(secs).ok()
    }
}

/// Accessibility, Input Monitoring, Post Event, screen recording and reading
/// the pasteboard, as this process has them.
pub fn permissions() -> Vec<Permission> {
    vec![
        Permission {
            name: "Accessibility",
            granted: accessibility_trusted(),
            needed_for: "posting and swallowing input on macOS 26 and earlier, where it holds the Post Event right",
        },
        Permission {
            name: "Input Monitoring",
            granted: CGPreflightListenEventAccess(),
            needed_for: "capturing this Mac's keyboard and mouse to control peers (wsf run --kvm)",
        },
        Permission {
            name: "Post Event",
            granted: CGPreflightPostEventAccess(),
            needed_for: "being controlled by a peer, and swallowing local input while controlling one",
        },
        Permission {
            name: "Screen & System Audio Recording",
            granted: CGPreflightScreenCaptureAccess(),
            needed_for: "showing this Mac's displays, virtual ones included, on a peer",
        },
        Permission {
            name: "Paste from Other Apps",
            granted: clipboard::paste_allowed(),
            needed_for: "sharing the clipboard with peers without a question at every copy (macOS 15.4 and later)",
        },
    ]
}

fn accessibility_trusted() -> bool {
    // SAFETY: takes no arguments and only reads this process's TCC state.
    unsafe { AXIsProcessTrusted() }
}

/// Asks for the right to post events if it is missing. On macOS 27.3 no
/// prompt may appear; `wsf run` then prints where to grant it by hand.
fn request_post() {
    if !CGPreflightPostEventAccess() {
        let _ = CGRequestPostEventAccess();
    }
}

/// Asks for everything capture needs that is missing. Never bypasses a
/// prompt: the user grants or refuses each one.
fn request_capture() {
    if !CGPreflightListenEventAccess() {
        let _ = CGRequestListenEventAccess();
    }
    request_post();
    if !accessibility_trusted() {
        // SAFETY: an immutable static provided by the framework.
        let key = unsafe { kAXTrustedCheckOptionPrompt };
        let options = CFDictionary::from_slices(&[key], &[CFBoolean::new(true)]);
        // SAFETY: the dictionary maps a CFString key to a CFBoolean, the
        // types this option takes.
        let _ = unsafe { AXIsProcessTrustedWithOptions(Some(options.as_ref())) };
    }
}

/// Injects with `CGEventPost` at the HID tap. `home` is unused (Linux keeps
/// state there).
pub fn injector(_home: &Path) -> Result<Box<dyn InputInjector>> {
    request_post();
    // HID system state: posted at the HID tap, the events enter where
    // hardware events do and look like them to applications. Our tag tells
    // them apart for our own capture.
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .ok_or_else(|| os_error("CGEventSourceCreate", "returned NULL"))?;
    // Without this the Mac's own keyboard and mouse may be ignored for a
    // moment after each posted event.
    CGEventSource::set_local_events_suppression_interval(Some(&source), 0.0);
    let caps = CGEventSource::flags_state(CGEventSourceStateID::HIDSystemState)
        .contains(CGEventFlags::MaskAlphaShift);
    Ok(Box::new(MacInjector {
        source: EventSource(source),
        modifiers: Modifiers::new(caps),
        clicks: Clicks::default(),
        scroll: Scroll::default(),
        buttons: BTreeSet::new(),
        moved: None,
        epoch: Instant::now(),
        allowed: false,
        declared: None,
    }))
}

#[derive(Debug)]
struct EventSource(CFRetained<CGEventSource>);

// SAFETY: the source is owned by the injector and never shared; the core
// moves the injector between threads but calls it through `&mut self`, so
// one thread uses the source at a time. Quartz event sources are CF objects
// without thread affinity.
unsafe impl Send for EventSource {}

#[derive(Debug)]
struct MacInjector {
    source: EventSource,
    modifiers: Modifiers,
    clicks: Clicks,
    scroll: Scroll,
    buttons: BTreeSet<Button>,
    /// Where the pointer was moved, for the button that follows: the system may not have moved
    /// it yet, and another peer may have had it elsewhere.
    moved: Option<CGPoint>,
    epoch: Instant,
    /// Post Event was granted when last checked.
    allowed: bool,
    /// When it last said that a user is active.
    declared: Option<Instant>,
}

fn created(event: Option<CFRetained<CGEvent>>, what: &str) -> Result<CFRetained<CGEvent>> {
    event.ok_or_else(|| Error::Injection(format!("{what} returned NULL")))
}

fn button_types(button: Button) -> (CGEventType, CGEventType, CGMouseButton) {
    match button {
        Button::Left => (
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
            CGMouseButton::Left,
        ),
        Button::Right => (
            CGEventType::RightMouseDown,
            CGEventType::RightMouseUp,
            CGMouseButton::Right,
        ),
        other => (
            CGEventType::OtherMouseDown,
            CGEventType::OtherMouseUp,
            CGMouseButton(button_number(other)),
        ),
    }
}

impl MacInjector {
    fn source(&self) -> Option<&CGEventSource> {
        Some(&self.source.0)
    }

    /// The current cursor position (a new event carries it).
    fn cursor(&self) -> CGPoint {
        CGEvent::new(None).map_or(CGPoint::new(0.0, 0.0), |e| CGEvent::location(Some(&e)))
    }

    /// Tags the event, sets the modifier flags plus `extra` and posts it.
    fn post(&self, event: &CGEvent, extra: u64) {
        let event = Some(event);
        CGEvent::set_integer_value_field(event, CGEventField::EventSourceUserData, INJECTED_TAG);
        CGEvent::set_flags(event, CGEventFlags(self.modifiers.flags() | extra));
        CGEvent::post(CGEventTapLocation::HIDEventTap, event);
    }

    /// Posts a Mac function (see [`mac_function`]), with the held modifiers.
    fn function(&self, function: MacFunction, down: bool) -> Result<()> {
        match function {
            MacFunction::Key(code) => {
                let event = created(
                    CGEvent::new_keyboard_event(self.source(), code, down),
                    "CGEventCreateKeyboardEvent",
                )?;
                // With Fn, like the real key.
                self.post(&event, key_flags(code));
            }
            MacFunction::System(key_type) => {
                let data1 = system_data1(key_type, down);
                // NSEvent returns autoreleased objects; this thread has no pool.
                autoreleasepool(|_| {
                    let event = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                        NSEventType::SystemDefined,
                        CGPoint::new(0.0, 0.0),
                        NSEventModifierFlags::empty(),
                        0.0,
                        0,
                        None,
                        8,
                        data1,
                        -1,
                    );
                    let event = event.and_then(|e| e.CGEvent()).ok_or_else(|| {
                        Error::Injection("NSEvent otherEventWithType returned NULL".into())
                    })?;
                    // Media key tools also put the key state in the flags.
                    self.post(&event, (data1 & 0xff00) as u64);
                    Ok::<_, Error>(())
                })?;
            }
        }
        Ok(())
    }

    fn key(&mut self, usage: u16, down: bool) -> Result<()> {
        if let Some(function) = mac_function(usage) {
            return self.function(function, down);
        }
        let Some(code) = keymap::hid_to_mac(usage).or_else(|| mac_fallback(usage)) else {
            tracing::debug!("no macOS key code for HID usage {usage:#x}");
            return Ok(());
        };
        let modifier = self.modifiers.key(usage, down);
        let event = created(
            CGEvent::new_keyboard_event(self.source(), code, down),
            "CGEventCreateKeyboardEvent",
        )?;
        let extra = if modifier {
            // Hardware modifier keys arrive as flags-changed events.
            CGEvent::set_type(Some(&event), CGEventType::FlagsChanged);
            0
        } else {
            key_flags(code)
        };
        self.post(&event, extra);
        Ok(())
    }

    fn button(&mut self, button: Button, down: bool) -> Result<()> {
        let at = self.moved.take().unwrap_or_else(|| self.cursor());
        let (press, release, cg_button) = button_types(button);
        let kind = if down { press } else { release };
        let event = created(
            CGEvent::new_mouse_event(self.source(), kind, at, cg_button),
            "CGEventCreateMouseEvent",
        )?;
        let clicks = if down {
            self.buttons.insert(button);
            let now = self.epoch.elapsed().as_millis() as u64;
            self.clicks
                .press(button, at.x.round() as i32, at.y.round() as i32, now)
        } else {
            self.buttons.remove(&button);
            self.clicks.release(button)
        };
        let e = Some(&*event);
        CGEvent::set_integer_value_field(
            e,
            CGEventField::MouseEventButtonNumber,
            i64::from(button_number(button)),
        );
        CGEvent::set_integer_value_field(e, CGEventField::MouseEventClickState, clicks);
        self.post(&event, 0);
        Ok(())
    }

    fn scroll(&mut self, dx: i32, dy: i32) -> Result<()> {
        let (x, y) = self.scroll.lines(dx, dy);
        if x == 0 && y == 0 {
            return Ok(());
        }
        // Wheel 1 is vertical, positive up. Wheel 2 is horizontal, positive
        // left (unverified), the opposite of the wire's dx.
        let event = created(
            CGEvent::new_scroll_wheel_event2(
                self.source(),
                CGScrollEventUnit::Line,
                2,
                y,
                x.saturating_neg(),
                0,
            ),
            "CGEventCreateScrollWheelEvent2",
        )?;
        self.post(&event, 0);
        Ok(())
    }

    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        // While a button is held, motion is a drag of that button.
        let held = |b| self.buttons.contains(&b);
        let (kind, button) = if held(Button::Left) {
            (CGEventType::LeftMouseDragged, Button::Left)
        } else if held(Button::Right) {
            (CGEventType::RightMouseDragged, Button::Right)
        } else if let Some(&other) = self.buttons.iter().next() {
            (CGEventType::OtherMouseDragged, other)
        } else {
            (CGEventType::MouseMoved, Button::Left)
        };
        let at = CGPoint::new(f64::from(x), f64::from(y));
        let event = created(
            CGEvent::new_mouse_event(self.source(), kind, at, button_types(button).2),
            "CGEventCreateMouseEvent",
        )?;
        if kind == CGEventType::OtherMouseDragged {
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::MouseEventButtonNumber,
                i64::from(button_number(button)),
            );
        }
        self.post(&event, 0);
        self.moved = Some(at);
        Ok(())
    }
}

impl InputInjector for MacInjector {
    fn inject(&mut self, event: &InjectEvent) -> Result<()> {
        // ponytail: checked until first granted; a revoked grant mid-session
        // then drops events silently (macOS gives no error from CGEventPost).
        if !self.allowed {
            self.allowed = CGPreflightPostEventAccess();
            if !self.allowed {
                return Err(Error::Injection(
                    "macOS has not granted this process the Post Event right (Accessibility or System & App Protection Override; see the lines `wsf run` printed at start)".into(),
                ));
            }
        }
        if self.declared.is_none_or(|at| at.elapsed() >= ACTIVITY) {
            self.declared = Some(Instant::now());
            if let Err(e) = declare_activity() {
                tracing::debug!("{e}");
            }
        }
        match *event {
            InjectEvent::Key { usage, down } => self.key(usage, down),
            InjectEvent::Button { button, down } => self.button(button, down),
            InjectEvent::Scroll { dx, dy } => self.scroll(dx, dy),
            InjectEvent::MoveTo { x, y } => self.move_to(x, y),
        }
    }
}

/// State of the tap thread, reached from the tap callback.
struct TapState {
    filter: CaptureFilter,
    lease: Arc<Lease>,
    tx: mpsc::Sender<Captured>,
    dropped: Arc<AtomicU64>,
    reenabled: Arc<AtomicU64>,
    /// The screen is locked or the session switched away: every event passes
    /// through unreported.
    away: bool,
}

impl TapState {
    /// Queues the report (dropping it when the queue is full) and returns
    /// whether to swallow the event.
    fn apply(&self, verdict: Verdict) -> bool {
        if let Some(event) = verdict.report
            && self.tx.try_send(event).is_err()
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        verdict.suppress
    }
}

thread_local! {
    static TAP: RefCell<Option<TapState>> = const { RefCell::new(None) };
    /// The tap itself, to re-enable it from its callback.
    static PORT: RefCell<Option<CFRetained<CFMachPort>>> = const { RefCell::new(None) };
}

/// Runs `f` on the tap state; passes the event through if there is none or
/// it is busy (never panics inside the callback).
fn with_tap(f: impl FnOnce(&mut TapState) -> bool) -> bool {
    TAP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut state) => state.as_mut().is_some_and(f),
        Err(_) => false,
    })
}

fn keycode(event: Option<&CGEvent>) -> Option<u16> {
    let code = CGEvent::integer_value_field(event, CGEventField::KeyboardEventKeycode);
    u16::try_from(code).ok().and_then(keymap::mac_to_hid)
}

/// Whether to swallow an event.
fn on_event(kind: CGEventType, event: &CGEvent) -> bool {
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        // macOS disables a tap whose callback is too slow; turn it back on.
        PORT.with(|port| {
            if let Ok(port) = port.try_borrow()
                && let Some(tap) = port.as_ref()
            {
                CGEvent::tap_enable(tap, true);
            }
        });
        with_tap(|state| {
            state.reenabled.fetch_add(1, Ordering::Relaxed);
            false
        });
        return false;
    }
    let event = Some(event);
    // Our own injected events pass untouched.
    if CGEvent::integer_value_field(event, CGEventField::EventSourceUserData) == INJECTED_TAG {
        return false;
    }
    // On the lock screen nothing may start control.
    if with_tap(|state| state.away) {
        return false;
    }
    match kind {
        CGEventType::KeyDown | CGEventType::KeyUp => {
            // Keys outside the table stay local.
            let Some(usage) = keycode(event) else {
                return false;
            };
            let down = kind == CGEventType::KeyDown;
            with_tap(|state| {
                let verdict = state.filter.key(usage, down, &state.lease);
                state.apply(verdict)
            })
        }
        CGEventType::FlagsChanged => {
            let Some(usage) = keycode(event) else {
                return false;
            };
            let flags = CGEvent::flags(event).0;
            match flags_changed(usage, flags) {
                Some(FlagsChange::Key { down }) => with_tap(|state| {
                    let verdict = state.filter.key(usage, down, &state.lease);
                    state.apply(verdict)
                }),
                Some(FlagsChange::Toggle) => with_tap(|state| {
                    let press = state.filter.key(usage, true, &state.lease);
                    let swallow = state.apply(press);
                    let release = state.filter.key(usage, false, &state.lease);
                    state.apply(release);
                    swallow
                }),
                None => false,
            }
        }
        CGEventType::MouseMoved
        | CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => {
            // The proposed position, as on Windows; the core re-parks the
            // cursor while suppressing. Unverified: whether macOS clamps it
            // at screen edges. If it does, kCGMouseEventDeltaX/Y would be the
            // better source of motion while suppressed.
            let at = CGEvent::location(event);
            with_tap(|state| {
                let verdict =
                    state
                        .filter
                        .motion(at.x.round() as i32, at.y.round() as i32, &state.lease);
                state.apply(verdict)
            })
        }
        CGEventType::LeftMouseDown
        | CGEventType::LeftMouseUp
        | CGEventType::RightMouseDown
        | CGEventType::RightMouseUp
        | CGEventType::OtherMouseDown
        | CGEventType::OtherMouseUp => {
            let number = CGEvent::integer_value_field(event, CGEventField::MouseEventButtonNumber);
            let Some(button) = button_from_number(number) else {
                return false;
            };
            let down = matches!(
                kind,
                CGEventType::LeftMouseDown
                    | CGEventType::RightMouseDown
                    | CGEventType::OtherMouseDown
            );
            with_tap(|state| {
                let verdict = state.filter.button(button, down, &state.lease);
                state.apply(verdict)
            })
        }
        CGEventType::ScrollWheel => {
            let axis = |field| notch_units(CGEvent::double_value_field(event, field));
            let dy = axis(CGEventField::ScrollWheelEventFixedPtDeltaAxis1);
            // Axis 2 is positive to the left (unverified); the wire's dx is
            // positive to the right.
            let dx = axis(CGEventField::ScrollWheelEventFixedPtDeltaAxis2).saturating_neg();
            if dx == 0 && dy == 0 {
                return false;
            }
            with_tap(|state| {
                let verdict = state.filter.scroll(dx, dy, &state.lease);
                state.apply(verdict)
            })
        }
        SYSTEM_DEFINED => {
            // Media keys; NSEvent decodes the subtype and data1.
            let decoded = event.and_then(|e| {
                autoreleasepool(|_| {
                    let e = NSEvent::eventWithCGEvent(e)?;
                    system_media_key(e.subtype().0, e.data1())
                })
            });
            let Some((usage, down)) = decoded else {
                return false;
            };
            with_tap(|state| {
                let verdict = state.filter.key(usage, down, &state.lease);
                state.apply(verdict)
            })
        }
        _ => false,
    }
}

unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    _info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: Quartz passes a valid event that lives for this call.
    let event_ref = unsafe { event.as_ref() };
    if on_event(kind, event_ref) {
        // NULL deletes the event.
        ptr::null_mut()
    } else {
        event.as_ptr()
    }
}

const TAP_CALLBACK: CGEventTapCallBack = Some(tap_callback);

/// `NX_SYSDEFINED`, which `CGEventType` does not name: media, volume and
/// brightness keys.
const SYSTEM_DEFINED: CGEventType = CGEventType(14);

/// Event types the tap receives.
const TAP_EVENTS: [CGEventType; 15] = [
    CGEventType::KeyDown,
    CGEventType::KeyUp,
    CGEventType::FlagsChanged,
    CGEventType::MouseMoved,
    CGEventType::LeftMouseDragged,
    CGEventType::RightMouseDragged,
    CGEventType::OtherMouseDragged,
    CGEventType::LeftMouseDown,
    CGEventType::LeftMouseUp,
    CGEventType::RightMouseDown,
    CGEventType::RightMouseUp,
    CGEventType::OtherMouseDown,
    CGEventType::OtherMouseUp,
    CGEventType::ScrollWheel,
    SYSTEM_DEFINED,
];

/// The run loop of the tap thread, stopped from the thread dropping the
/// capture.
struct RunLoop(CFRetained<CFRunLoop>);

// SAFETY: only `CFRunLoopStop` is called through it from other threads,
// which Apple documents as callable from any thread.
unsafe impl Send for RunLoop {}

/// An active event tap (Quartz's low-level hook) at the HID level on a
/// dedicated thread with its own run loop. Dropping it disables and
/// invalidates the tap and joins the thread. If the process dies or the
/// callback is too slow, macOS removes or disables the tap, so local input
/// always returns.
pub struct Capture {
    run_loop: RunLoop,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    dropped: Arc<AtomicU64>,
    reenabled: Arc<AtomicU64>,
}

impl Capture {
    /// Installs the tap. Events arrive on the returned queue; the tap
    /// swallows input only while `lease` is active.
    pub fn start(
        _home: &Path,
        lease: Arc<Lease>,
        _crossings: impl Fn() -> Option<Crossings> + Send + Sync + 'static,
    ) -> Result<(Capture, mpsc::Receiver<Captured>)> {
        request_capture();
        let (tx, rx) = mpsc::channel(CAPTURE_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let reenabled = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let state = TapState {
            filter: CaptureFilter::default(),
            lease,
            tx,
            dropped: dropped.clone(),
            reenabled: reenabled.clone(),
            away: false,
        };
        let thread_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("wsf-capture".into())
            .spawn(move || tap_thread(state, thread_stop, ready_tx))?;
        match ready_rx.recv() {
            Ok(Ok(run_loop)) => Ok((
                Capture {
                    run_loop,
                    stop,
                    thread: Some(thread),
                    dropped,
                    reenabled,
                },
                rx,
            )),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(os_error("capture thread", "ended during start"))
            }
        }
    }

    /// Whether control can start only at an edge: not here, the hooks see
    /// everything.
    pub fn starts_at_edges(&self) -> bool {
        false
    }

    /// Removes the tap and stops the thread. Returns how many events were
    /// dropped because the queue was full. Dropping the capture also
    /// removes the tap.
    pub fn stop(self) -> u64 {
        let dropped = self.dropped.load(Ordering::Relaxed);
        drop(self);
        dropped
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.run_loop.0.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let reenabled = self.reenabled.load(Ordering::Relaxed);
        if reenabled > 0 {
            tracing::warn!("macOS disabled the event tap {reenabled} times; re-enabled each time");
        }
    }
}

/// How often, in seconds, the tap thread checks whether the screen is locked
/// or the session switched away.
const SESSION_CHECK_SECS: f64 = 0.25;

/// Whether the screen is locked or this login session is switched away.
fn session_is_away() -> bool {
    let Some(session) = CGSessionCopyCurrentDictionary() else {
        return session_away(None, None);
    };
    // SAFETY: the keys of the session dictionary are strings.
    let session = unsafe { session.cast_unchecked::<CFString, CFType>() };
    let flag = |key| {
        session
            .get(&CFString::from_static_str(key))
            .and_then(|value| value.downcast::<CFBoolean>().ok())
            .map(|value| value.as_bool())
    };
    // `CGSSessionScreenIsLocked` is undocumented but widely used: it is there
    // and true while the screen is locked. `kCGSSessionOnConsoleKey` is the
    // value of the documented `kCGSessionOnConsoleKey` macro.
    session_away(
        flag("CGSSessionScreenIsLocked"),
        flag("kCGSSessionOnConsoleKey"),
    )
}

/// Ends control once when the session goes away: its key-ups go to the lock
/// screen or the other user, and the controller would keep renewing the
/// lease.
fn check_session() {
    let away = session_is_away();
    with_tap(|state| {
        if away && !state.away {
            let verdict = state.filter.interrupt(&state.lease);
            state.apply(verdict);
            tracing::info!(
                "the screen locked or the session switched away; control, if any, ends and input stays on this Mac"
            );
        } else if !away && state.away {
            tracing::info!("the screen unlocked or the session came back; input is captured again");
        }
        state.away = away;
        false
    });
}

fn tap_thread(
    mut state: TapState,
    stop: Arc<AtomicBool>,
    ready: std::sync::mpsc::Sender<Result<RunLoop>>,
) {
    // Only a move away seen while running ends control.
    state.away = session_is_away();
    TAP.with(|cell| *cell.borrow_mut() = Some(state));
    let fail = |what: &str| {
        TAP.with(|cell| cell.borrow_mut().take());
        let _ = ready.send(Err(os_error(what, "failed")));
    };
    let mask = TAP_EVENTS.iter().fold(0u64, |mask, t| mask | 1 << t.0);
    // HID level, head of the chain, active (not listen-only) so the callback
    // can delete events: input is swallowed before the window server moves
    // the cursor or routes keys.
    // SAFETY: the callback has the required signature, never unwinds, and
    // reaches its state through this thread's thread-local; the run loop
    // that invokes it runs on this thread. No user data pointer is passed.
    let tap = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::HIDEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            TAP_CALLBACK,
            ptr::null_mut(),
        )
    };
    let Some(tap) = tap else {
        return fail(
            "CGEventTapCreate (grant Input Monitoring and Post Event to the app macOS names, usually the terminal, then restart wsf)",
        );
    };
    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&tap), 0) else {
        return fail("CFMachPortCreateRunLoopSource");
    };
    let Some(run_loop) = CFRunLoop::current() else {
        return fail("CFRunLoopGetCurrent");
    };
    // SAFETY: immutable statics provided by the framework.
    let (common, default) = unsafe { (kCFRunLoopCommonModes, kCFRunLoopDefaultMode) };
    run_loop.add_source(Some(&source), common);
    PORT.with(|port| *port.borrow_mut() = Some(tap.clone()));
    let _ = ready.send(Ok(RunLoop(run_loop.clone())));
    // The callback runs inside the run loop. `CFRunLoopStop` from `Drop`
    // ends it at once; a stop that lands before the loop starts is seen at
    // the next timeout.
    while !stop.load(Ordering::SeqCst) {
        CFRunLoop::run_in_mode(default, SESSION_CHECK_SECS, false);
        check_session();
    }
    CGEvent::tap_enable(&tap, false);
    tap.invalidate();
    source.invalidate();
    PORT.with(|port| port.borrow_mut().take());
    TAP.with(|cell| cell.borrow_mut().take());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos_state::{
        ALPHA_SHIFT, ALTERNATE, COMMAND, CONTROL, NUMERIC_PAD, SECONDARY_FN, SHIFT,
    };

    #[test]
    fn flag_values_match_quartz() {
        assert_eq!(CGEventFlags::MaskAlphaShift.0, ALPHA_SHIFT);
        assert_eq!(CGEventFlags::MaskShift.0, SHIFT);
        assert_eq!(CGEventFlags::MaskControl.0, CONTROL);
        assert_eq!(CGEventFlags::MaskAlternate.0, ALTERNATE);
        assert_eq!(CGEventFlags::MaskCommand.0, COMMAND);
        assert_eq!(CGEventFlags::MaskNumericPad.0, NUMERIC_PAD);
        assert_eq!(CGEventFlags::MaskSecondaryFn.0, SECONDARY_FN);
    }

    /// Live check of the real adapters. It enumerates displays, installs
    /// the tap, moves the real cursor and injects a Shift press, so it only
    /// runs on a spare Mac with the permissions granted: `--ignored` and
    /// `WSF_LIVE_INPUT_TESTS=1`.
    #[test]
    #[ignore = "moves the real cursor and taps real input; manual only"]
    fn live_adapters() {
        if std::env::var("WSF_LIVE_INPUT_TESTS").as_deref() != Ok("1") {
            eprintln!("skipped: set WSF_LIVE_INPUT_TESTS=1 on a spare machine");
            return;
        }
        let screens = screens().unwrap();
        assert!(screens.iter().any(|s| s.primary), "{screens:?}");
        let lease = Arc::new(Lease::default());
        let (capture, mut rx) = Capture::start(Path::new(""), lease, || None).unwrap();
        let primary = screens.iter().find(|s| s.primary).unwrap();
        let (cx, cy) = (
            primary.x + primary.width as i32 / 2,
            primary.y + primary.height as i32 / 2,
        );
        let mut injector = injector(Path::new(".")).unwrap();
        injector
            .inject(&InjectEvent::MoveTo { x: cx, y: cy })
            .unwrap();
        for down in [true, false] {
            injector
                .inject(&InjectEvent::Key {
                    usage: keymap::LEFT_SHIFT,
                    down,
                })
                .unwrap();
        }
        warp_cursor(cx + 10, cy).unwrap();
        drop(capture);
        // Injected events pass through the tap unreported.
        while let Ok(event) = rx.try_recv() {
            assert!(
                !matches!(event, Captured::Key { .. }),
                "injected key reported: {event:?}"
            );
        }
    }
}
