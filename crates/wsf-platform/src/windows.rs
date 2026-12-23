//! Windows adapters. Units are physical virtual-screen pixels: the process
//! is made per-monitor DPI aware (v2) before any of them run.
//!
//! Verification: input capture and the display viewer (`viewer` and the modules
//! it uses) ran on one PC with a Mac on the other end. `convert` and `encode`
//! are tested on the CPU and, gated, on a GPU. Injection, capturing a monitor
//! (`duplicate`) and the client of the display driver (`virtual_display`) never
//! ran. See docs/PROGRESS.md for results and the manual test steps.

use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::mpsc;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, POWER_REQUEST_TYPE, PowerClearRequest,
    PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired, PowerSetRequest,
    SetThreadExecutionState,
};
use windows::Win32::System::RemoteDesktop::{
    WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory,
    WTSINFOEXW, WTSQuerySessionInformationW, WTSSessionInfoEx,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS,
    EnumDesktopWindows, GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenDesktopW,
    OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{
    GetCurrentThreadId, POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE,
    LASTINPUTINFO, MAPVK_VSC_TO_VK_EX, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY, VK_DECIMAL, VK_LBUTTON, VK_MBUTTON, VK_NUMPAD0, VK_NUMPAD1, VK_RBUTTON, VK_RSHIFT,
    VK_XBUTTON1, VK_XBUTTON2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, GetSystemMetrics, HC_ACTION, IsWindowVisible, KBDLLHOOKSTRUCT,
    KillTimer, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_UP, LLMHF_INJECTED, MONITORINFOF_PRIMARY, MSG,
    MSLLHOOKSTRUCT, PM_NOREMOVE, PeekMessageW, PostMessageW, PostThreadMessageW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SPI_GETSCREENSAVERRUNNING, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCursorPos, SetTimer,
    SetWindowsHookExW, SystemParametersInfoW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL,
    WM_CLOSE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WM_USER,
    WM_XBUTTONDOWN, WM_XBUTTONUP, XBUTTON1, XBUTTON2,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};
use wsf_core::keymap;
use wsf_core::kvm::{
    CaptureFilter, Captured, Crossings, InjectEvent, InputInjector, Lease, Verdict,
};
use wsf_core::protocol::{Button, ScreenInfo};
use wsf_core::{Error, Result};

use crate::CAPTURE_QUEUE;

mod audio;
mod camera;
mod clipboard;
mod convert;
mod decode;
mod desktop;
mod duplicate;
mod encode;
mod gpu;
mod host;
mod keys;
pub(crate) mod lock_screen;
mod mf;
mod present;
#[cfg(test)]
mod source_tests;
#[cfg(test)]
mod video_tests;
mod viewer;
mod virtual_camera;
mod virtual_display;

pub use audio::audio_host;
pub use camera::camera_host;
pub use clipboard::clipboard;
pub use desktop::desktop;
pub use host::display_host;
pub use keys::key_store;
pub use viewer::display_viewer;
pub use virtual_camera::virtual_camera;

/// Makes the process per-monitor DPI aware (v2) once, so screens, hooks,
/// `SendInput` and `SetCursorPos` all use physical pixels.
fn dpi_aware() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: takes a constant context and no pointers. It fails
        // harmlessly when the awareness was already set (for example by a
        // manifest); that is ignored.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    });
}

fn os_error(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Io(std::io::Error::other(format!("{what}: {e}")))
}

/// A monitor as Windows describes it.
fn rect(monitor: &ScreenInfo) -> RECT {
    RECT {
        left: monitor.x,
        top: monitor.y,
        right: monitor.x.saturating_add_unsigned(monitor.width),
        bottom: monitor.y.saturating_add_unsigned(monitor.height),
    }
}

/// This device's monitors: physical pixels, DPI scale.
pub fn screens() -> Result<Vec<ScreenInfo>> {
    let monitors = monitors()?.into_iter();
    Ok(monitors.map(|(_, screen)| screen).collect())
}

/// The monitors with the names under which GDI, DXGI and the display
/// configuration know them, such as `\\.\DISPLAY1`.
fn monitors() -> Result<Vec<(String, ScreenInfo)>> {
    dpi_aware();
    let mut list: Vec<(String, ScreenInfo)> = Vec::new();
    // SAFETY: `monitor` only runs during this call and receives a pointer to
    // `list`, which outlives the call.
    let ok =
        unsafe { EnumDisplayMonitors(None, None, Some(monitor), LPARAM(&raw mut list as isize)) };
    if !ok.as_bool() {
        return Err(os_error(
            "EnumDisplayMonitors",
            windows::core::Error::from_thread(),
        ));
    }
    Ok(list)
}

unsafe extern "system" fn monitor(hmon: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the list passed by `monitors`, valid and not otherwise
    // borrowed while the enumeration runs.
    let list = unsafe { &mut *(data.0 as *mut Vec<(String, ScreenInfo)>) };
    let mut named = MONITORINFOEXW::default();
    named.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `named` is a writable MONITORINFOEXW, and `cbSize` says so.
    if unsafe { GetMonitorInfoW(hmon, (&raw mut named).cast()) }.as_bool() {
        let info = &named.monitorInfo;
        let (mut dpi_x, mut dpi_y) = (96, 96);
        // SAFETY: both out pointers are valid u32s. On failure the 96 DPI
        // (100 %) defaults stay.
        let _ = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        let r = info.rcMonitor;
        let screen = ScreenInfo {
            x: r.left,
            y: r.top,
            width: r.right.saturating_sub(r.left).max(0) as u32,
            height: r.bottom.saturating_sub(r.top).max(0) as u32,
            scale_milli: dpi_x.saturating_mul(1000) / 96,
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        };
        list.push((device_name(&named.szDevice), screen));
    }
    true.into()
}

fn device_name(name: &[u16; 32]) -> String {
    let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    String::from_utf16_lossy(&name[..len])
}

/// Moves the local cursor (physical pixels).
pub fn warp_cursor(x: i32, y: i32) -> Result<()> {
    dpi_aware();
    // SAFETY: plain call with two integers.
    unsafe { SetCursorPos(x, y) }.map_err(|e| os_error("SetCursorPos", e))
}

/// What a [`KeepAwake`] asks for.
const KEEP_AWAKE: [POWER_REQUEST_TYPE; 2] =
    [PowerRequestDisplayRequired, PowerRequestSystemRequired];

/// A power request that keeps the display on and the system awake until it
/// is dropped. `powercfg /requests` lists it with its reason.
pub struct KeepAwake {
    request: HANDLE,
    /// The reason the request points to.
    _reason: Vec<u16>,
}

// SAFETY: a power request is a kernel handle, usable from any thread; it is
// only set, cleared and closed through this owner.
unsafe impl Send for KeepAwake {}

/// Keeps the display on and the system awake while the result lives.
pub fn keep_awake(reason: &str) -> Result<KeepAwake> {
    let mut wide: Vec<u16> = reason.encode_utf16().chain([0]).collect();
    let context = REASON_CONTEXT {
        // POWER_REQUEST_CONTEXT_VERSION
        Version: 0,
        Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
        Reason: REASON_CONTEXT_0 {
            SimpleReasonString: PWSTR(wide.as_mut_ptr()),
        },
    };
    // SAFETY: `context` and the NUL-terminated string it points to outlive
    // the call.
    let request =
        unsafe { PowerCreateRequest(&context) }.map_err(|e| os_error("PowerCreateRequest", e))?;
    let awake = KeepAwake {
        request,
        _reason: wide,
    };
    for kind in KEEP_AWAKE {
        // SAFETY: a request created above and still open.
        unsafe { PowerSetRequest(awake.request, kind) }
            .map_err(|e| os_error("PowerSetRequest", e))?;
    }
    Ok(awake)
}

impl KeepAwake {
    /// Nothing to repeat here: the request holds by itself.
    pub fn renew(&self) -> bool {
        false
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        for kind in KEEP_AWAKE {
            // SAFETY: the request is open. Clearing one that was never set
            // fails harmlessly.
            let _ = unsafe { PowerClearRequest(self.request, kind) };
        }
        // SAFETY: the handle is owned here and not used after.
        let _ = unsafe { CloseHandle(self.request) };
    }
}

/// Turns the display on, at the lock screen too, and ends a screen saver.
pub fn wake_display() -> Result<()> {
    // SAFETY: plain call with constant flags; without ES_CONTINUOUS nothing
    // lasts beyond it.
    let before = unsafe { SetThreadExecutionState(ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED) };
    if before.0 == 0 {
        return Err(os_error(
            "SetThreadExecutionState",
            windows::core::Error::from_thread(),
        ));
    }
    end_screen_saver()
}

/// One that asks for the password runs on a desktop of its own, which input of
/// this process does not reach: its windows are closed, and the lock screen
/// comes. Any other ends when the pointer moves.
fn end_screen_saver() -> Result<()> {
    let mut runs = BOOL::default();
    // SAFETY: this question writes one BOOL.
    unsafe {
        SystemParametersInfoW(
            SPI_GETSCREENSAVERRUNNING,
            0,
            Some((&raw mut runs).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .map_err(|e| os_error("SystemParametersInfoW", e))?;
    if !runs.as_bool() {
        return Ok(());
    }
    let access = DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0;
    // SAFETY: a constant name; the handle is closed below.
    let own = unsafe { OpenDesktopW(w!("Screen-saver"), DESKTOP_CONTROL_FLAGS(0), false, access) };
    let Ok(desktop) = own else {
        for by in [16, -16] {
            send(&[mouse(by, by, 0, MOUSEEVENTF_MOVE)])?;
        }
        return Ok(());
    };
    // SAFETY: an open desktop and a plain function; closed right after.
    unsafe {
        let _ = EnumDesktopWindows(Some(desktop), Some(close_window), LPARAM(0));
        let _ = CloseDesktop(desktop);
    }
    Ok(())
}

unsafe extern "system" fn close_window(window: HWND, _: LPARAM) -> BOOL {
    // SAFETY: a window handle from the enumeration; one that is gone by now
    // makes both calls fail harmlessly.
    unsafe {
        if IsWindowVisible(window).as_bool() {
            let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    true.into()
}

/// Whether the screen of `session` is locked, `None` if Windows does not say.
fn session_locked(session: u32) -> Option<bool> {
    let mut buffer = PWSTR::null();
    let mut len = 0;
    // SAFETY: both out pointers are valid; the buffer is freed below.
    unsafe {
        WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session,
            WTSSessionInfoEx,
            &mut buffer,
            &mut len,
        )
    }
    .ok()?;
    let flags = (len as usize >= size_of::<WTSINFOEXW>()).then(|| {
        // SAFETY: Windows filled the buffer with a WTSINFOEXW, whose size was
        // checked. It is copied out, whatever its alignment.
        let info = unsafe { buffer.0.cast::<WTSINFOEXW>().read_unaligned() };
        // SAFETY: every bit pattern of level 1, the only level there is, is
        // valid for its plain integers.
        (info.Level == 1).then_some(unsafe { info.Data.WTSInfoExLevel1.SessionFlags })
    });
    // SAFETY: allocated by the call above and not used after.
    unsafe { WTSFreeMemory(buffer.0.cast()) };
    // 0 is locked and 1 is not (Windows 8 and later); -1 is unknown.
    match flags.flatten()? {
        -1 => None,
        flags => Some(flags == WTS_SESSIONSTATE_LOCK as i32),
    }
}

/// Whether somebody is at this PC.
pub struct Presence(());

impl Presence {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Presence {
        Presence(())
    }

    pub fn locked(&self) -> bool {
        session_locked(WTS_CURRENT_SESSION) == Some(true)
    }

    /// Since the last input of this session, injected or not.
    pub fn idle(&self) -> Option<Duration> {
        let mut last = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `last` is writable and `cbSize` says its size.
        if !unsafe { GetLastInputInfo(&mut last) }.as_bool() {
            return None;
        }
        // SAFETY: plain call.
        let now = unsafe { GetTickCount() };
        // Both are milliseconds that start again at 0 after 49.7 days.
        Some(Duration::from_millis(now.wrapping_sub(last.dwTime).into()))
    }
}

/// Injects with `SendInput`. `home` is unused (Linux keeps state there).
pub fn injector(_home: &Path) -> Result<Box<dyn InputInjector>> {
    dpi_aware();
    Ok(Box::new(WindowsInjector::default()))
}

/// The desktop of the user's programs, this one included.
const DESKTOP: &str = "Default";

#[derive(Debug, Default)]
struct WindowsInjector {
    lock: lock_screen::Client,
}

impl InputInjector for WindowsInjector {
    fn inject(&mut self, event: &InjectEvent) -> Result<()> {
        // While another desktop has the input, `SendInput` says that it worked
        // and does nothing.
        if !same_desktop(input_desktop().as_deref(), DESKTOP) {
            return self.lock.send(event);
        }
        for release in self.lock.back() {
            // The release of a key that is not down would tell every program
            // that listens what was typed at the lock screen.
            if is_down(&release) {
                let _ = inject(&release);
            }
        }
        inject(event)
    }
}

/// Makes one event on the desktop that has the input, if this process may.
fn inject(event: &InjectEvent) -> Result<()> {
    let inputs: Vec<INPUT> = match *event {
        // Media keys by their virtual key, as keyboards send them.
        InjectEvent::Key { usage, down } if let Some(vk) = media_vk(usage) => {
            let mut flags = KEYEVENTF_EXTENDEDKEY;
            if !down {
                flags |= KEYEVENTF_KEYUP;
            }
            vec![keyboard(vk, 0, flags)]
        }
        InjectEvent::Key { usage, .. } if keymap::is_function(usage) => {
            tracing::debug!("Mac function {usage:#x} skipped: Windows has none");
            return Ok(());
        }
        InjectEvent::Key { usage, down } => {
            let native = keymap::hid_to_windows(usage).ok_or_else(|| {
                Error::Injection(format!("no Windows scan code for HID usage {usage:#x}"))
            })?;
            let (scan, extended) = scan_parts(native);
            let mut flags = KEYEVENTF_SCANCODE;
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if !down {
                flags |= KEYEVENTF_KEYUP;
            }
            vec![keyboard(0, scan, flags)]
        }
        InjectEvent::Button { button, down } => {
            let (flags, data) = button_flags(button, down);
            vec![mouse(0, 0, data, flags)]
        }
        InjectEvent::Scroll { dx, dy } => {
            let mut list = Vec::new();
            if dy != 0 {
                list.push(mouse(0, 0, dy as u32, MOUSEEVENTF_WHEEL));
            }
            if dx != 0 {
                list.push(mouse(0, 0, dx as u32, MOUSEEVENTF_HWHEEL));
            }
            list
        }
        InjectEvent::MoveTo { x, y } => {
            // SAFETY: plain calls with constant indices.
            let (left, top, width, height) = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            };
            vec![mouse(
                normalize(x, left, width),
                normalize(y, top, height),
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            )]
        }
    };
    send(&inputs)
}

fn send(inputs: &[INPUT]) -> Result<()> {
    if inputs.is_empty() {
        return Ok(());
    }
    // SAFETY: `inputs` is a slice of fully initialized INPUT structs and
    // `cbsize` is the size of one.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize != inputs.len() {
        // UIPI blocks silently (elevated window).
        return Err(Error::Injection(format!(
            "SendInput accepted {sent} of {} events (blocked by an elevated window?)",
            inputs.len()
        )));
    }
    Ok(())
}

/// Whether Windows takes the key or button of `event` for pressed.
fn is_down(event: &InjectEvent) -> bool {
    let keys = match *event {
        InjectEvent::Key { usage, .. } => {
            let scan = keymap::hid_to_windows(usage).unwrap_or(0);
            // SAFETY: plain call; 0 for a code without a key.
            let vk = unsafe { MapVirtualKeyW(scan.into(), MAPVK_VSC_TO_VK_EX) } as u16;
            // The keypad's digits have keys of their own with Num Lock.
            let digit = match usage {
                0x59..=0x61 => VK_NUMPAD1.0 + (usage - 0x59),
                0x62 => VK_NUMPAD0.0,
                0x63 => VK_DECIMAL.0,
                _ => 0,
            };
            [media_vk(usage).unwrap_or(vk), digit]
        }
        InjectEvent::Button { button, .. } => {
            let vk = match button {
                Button::Left => VK_LBUTTON,
                Button::Right => VK_RBUTTON,
                Button::Middle => VK_MBUTTON,
                Button::Back => VK_XBUTTON1,
                Button::Forward => VK_XBUTTON2,
            };
            [vk.0, 0]
        }
        _ => return false,
    };
    // SAFETY: plain call; the sign bit says pressed.
    let down = |vk: u16| vk != 0 && unsafe { GetAsyncKeyState(vk.into()) } < 0;
    keys.into_iter().any(down)
}

fn keyboard(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn mouse(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Media keys: virtual key code (`VK_MEDIA_*`, `VK_VOLUME_*`) and the usage
/// they travel as (D69).
const MEDIA_KEYS: [(u16, u16); 7] = [
    (0xb3, keymap::PLAY_PAUSE),
    (0xb0, keymap::NEXT_TRACK),
    (0xb1, keymap::PREVIOUS_TRACK),
    (0xb2, keymap::STOP),
    (0xad, keymap::MUTE),
    (0xae, keymap::VOLUME_DOWN),
    (0xaf, keymap::VOLUME_UP),
];

fn media_usage(vk: u32) -> Option<u16> {
    MEDIA_KEYS
        .iter()
        .find(|m| u32::from(m.0) == vk)
        .map(|m| m.1)
}

fn media_vk(usage: u16) -> Option<u16> {
    MEDIA_KEYS.iter().find(|m| m.1 == usage).map(|m| m.0)
}

/// A table scan code (`0xe0xx` for E0-prefixed keys) as `wScan` plus the
/// extended flag.
fn scan_parts(native: u16) -> (u16, bool) {
    (native & 0xff, native & 0xff00 == 0xe000)
}

/// The table code of a hooked key: low byte of the scan code (which also
/// drops AltGr's 0x200 marker), `0xe0` high byte when extended.
fn native_scan(scan_code: u32, extended: bool) -> u16 {
    (scan_code & 0xff) as u16 | if extended { 0xe000 } else { 0 }
}

/// Pixel coordinate to `SendInput`'s 0..=65535 absolute range over a span of
/// `size` pixels starting at `origin`. Rounds up so that Windows' mapping
/// back (`n * size / 65536`, rounded down) lands on the same pixel.
fn normalize(v: i32, origin: i32, size: i32) -> i32 {
    if size <= 0 {
        return 0;
    }
    let offset = i64::from(v) - i64::from(origin);
    let n = (offset * 65536 + i64::from(size) - 1) / i64::from(size);
    n.clamp(0, 65535) as i32
}

fn button_flags(button: Button, down: bool) -> (MOUSE_EVENT_FLAGS, u32) {
    let pick = |d, u| if down { d } else { u };
    match button {
        Button::Left => (pick(MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP), 0),
        Button::Right => (pick(MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP), 0),
        Button::Middle => (pick(MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP), 0),
        Button::Back => (
            pick(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP),
            u32::from(XBUTTON1),
        ),
        Button::Forward => (
            pick(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP),
            u32::from(XBUTTON2),
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MouseEvent {
    Move,
    Button(Button, bool),
    Wheel { dx: i32, dy: i32 },
}

/// Decodes a low-level mouse hook message.
fn mouse_event(msg: u32, data: u32) -> Option<MouseEvent> {
    let high = (data >> 16) as u16;
    let delta = i32::from(high as i16);
    Some(match msg {
        WM_MOUSEMOVE => MouseEvent::Move,
        WM_LBUTTONDOWN => MouseEvent::Button(Button::Left, true),
        WM_LBUTTONUP => MouseEvent::Button(Button::Left, false),
        WM_RBUTTONDOWN => MouseEvent::Button(Button::Right, true),
        WM_RBUTTONUP => MouseEvent::Button(Button::Right, false),
        WM_MBUTTONDOWN => MouseEvent::Button(Button::Middle, true),
        WM_MBUTTONUP => MouseEvent::Button(Button::Middle, false),
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let button = match high {
                XBUTTON1 => Button::Back,
                XBUTTON2 => Button::Forward,
                _ => return None,
            };
            MouseEvent::Button(button, msg == WM_XBUTTONDOWN)
        }
        WM_MOUSEWHEEL => MouseEvent::Wheel { dx: 0, dy: delta },
        WM_MOUSEHWHEEL => MouseEvent::Wheel { dx: delta, dy: 0 },
        _ => return None,
    })
}

/// State of the hook thread, reached from the hook procedures.
struct HookState {
    filter: CaptureFilter,
    lease: Arc<Lease>,
    tx: mpsc::Sender<Captured>,
    dropped: Arc<AtomicU64>,
    /// AltGr's fake left Ctrl is held: `Some(swallowed)` for its press.
    fake_ctrl: Option<bool>,
    /// Input goes to another desktop than this thread's, where the hooks see
    /// nothing.
    elsewhere: bool,
}

impl HookState {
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
    static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
}

/// Runs `f` on the hook state; passes the event through if there is none
/// or it is busy (never panics inside a hook).
fn with_hook(f: impl FnOnce(&mut HookState) -> bool) -> bool {
    HOOK.with(|cell| match cell.try_borrow_mut() {
        Ok(mut state) => state.as_mut().is_some_and(f),
        Err(_) => false,
    })
}

/// Whether to swallow an event of AltGr's fake left Ctrl. Its press is
/// swallowed while suppressing; repeats and the release follow the press, so
/// the local OS never sees a release without its press or the reverse (a
/// left Ctrl stuck down when AltGr was held as control started).
fn fake_ctrl(held: &mut Option<bool>, down: bool, active: bool) -> bool {
    if down {
        *held.get_or_insert(active)
    } else {
        held.take().unwrap_or(false)
    }
}

/// Whether to swallow a keyboard event.
fn on_key(info: &KBDLLHOOKSTRUCT) -> bool {
    // Our own and other software's injected events pass untouched.
    if info.flags.contains(LLKHF_INJECTED) {
        return false;
    }
    let down = !info.flags.contains(LLKHF_UP);
    with_hook(|state| {
        // AltGr arrives as a fake left Ctrl (scan code bit 0x200) plus right
        // Alt. The fake Ctrl is never forwarded.
        if info.scanCode & 0x200 != 0 {
            return fake_ctrl(&mut state.fake_ctrl, down, state.lease.active());
        }
        // Windows' keyboard layouts mark right Shift as extended, although its
        // scan code has no E0 prefix.
        let extended = info.flags.contains(LLKHF_EXTENDED) && info.vkCode != u32::from(VK_RSHIFT.0);
        let native = native_scan(info.scanCode, extended);
        // Media keys by their virtual key; other keys outside the table
        // stay local.
        let usage = keymap::windows_to_hid(native).or_else(|| media_usage(info.vkCode));
        let Some(usage) = usage else {
            return false;
        };
        let verdict = state.filter.key(usage, down, &state.lease);
        state.apply(verdict)
    })
}

/// Whether to swallow a mouse event.
fn on_mouse(msg: u32, info: &MSLLHOOKSTRUCT) -> bool {
    if info.flags & LLMHF_INJECTED != 0 {
        return false;
    }
    let Some(event) = mouse_event(msg, info.mouseData) else {
        return false;
    };
    with_hook(|state| {
        let verdict = match event {
            MouseEvent::Move => state.filter.motion(info.pt.x, info.pt.y, &state.lease),
            MouseEvent::Button(button, down) => state.filter.button(button, down, &state.lease),
            MouseEvent::Wheel { dx, dy } => state.filter.scroll(dx, dy, &state.lease),
        };
        state.apply(verdict)
    })
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, `lparam` points to a KBDLLHOOKSTRUCT that is
        // valid for the duration of this call.
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if on_key(info) {
            return LRESULT(1);
        }
    }
    // SAFETY: passes the unchanged arguments on; the hook handle is ignored.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, `lparam` points to an MSLLHOOKSTRUCT that is
        // valid for the duration of this call.
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if on_mouse(wparam.0 as u32, info) {
            return LRESULT(1);
        }
    }
    // SAFETY: passes the unchanged arguments on; the hook handle is ignored.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Low-level keyboard and mouse hooks on a dedicated thread with a message
/// loop. Dropping it unhooks and joins the thread. If the process dies,
/// Windows removes the hooks, so local input always returns.
pub struct Capture {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    dropped: Arc<AtomicU64>,
}

impl Capture {
    /// Installs the hooks. Events arrive on the returned queue; the hooks
    /// swallow input only while `lease` is active.
    pub fn start(
        _home: &Path,
        lease: Arc<Lease>,
        _crossings: impl Fn() -> Option<Crossings> + Send + Sync + 'static,
    ) -> Result<(Capture, mpsc::Receiver<Captured>)> {
        dpi_aware();
        let (tx, rx) = mpsc::channel(CAPTURE_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let state = HookState {
            filter: CaptureFilter::default(),
            lease,
            tx,
            dropped: dropped.clone(),
            fake_ctrl: None,
            elsewhere: false,
        };
        let thread = std::thread::Builder::new()
            .name("wsf-capture".into())
            .spawn(move || hook_thread(state, ready_tx))?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok((
                Capture {
                    thread_id,
                    thread: Some(thread),
                    dropped,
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

    /// Unhooks and stops the thread. Returns how many events were dropped
    /// because the queue was full. Dropping the capture also unhooks.
    pub fn stop(self) -> u64 {
        let dropped = self.dropped.load(Ordering::Relaxed);
        drop(self);
        dropped
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: plain call; the thread has a message queue (created before
        // it reported its ID).
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// How often the hook thread checks which desktop gets input.
const DESKTOP_CHECK_MS: u32 = 250;

/// The name of a desktop, such as `Default` or `Winlogon`.
fn desktop_name(desktop: HDESK) -> Option<String> {
    let mut name = [0u16; 256];
    // SAFETY: `name` is writable and its size in bytes is passed; the
    // desktop handle is valid for the call.
    unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size_of_val(&name) as u32,
            None,
        )
    }
    .ok()?;
    let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    Some(String::from_utf16_lossy(&name[..len]))
}

/// The name of the desktop that gets input now. `None` when this process may
/// not open it, as with the Winlogon desktop (Ctrl+Alt+Del, the lock screen)
/// and the secure desktop of elevation prompts.
fn input_desktop() -> Option<String> {
    // SAFETY: plain call; the handle is closed below.
    let desktop =
        unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }.ok()?;
    let name = desktop_name(desktop);
    // SAFETY: opened above and not used after.
    let _ = unsafe { CloseDesktop(desktop) };
    name
}

/// Whether input still goes to the desktop named `own`.
fn same_desktop(input: Option<&str>, own: &str) -> bool {
    input.is_some_and(|name| name.eq_ignore_ascii_case(own))
}

/// Ends suppression once when input leaves this thread's desktop: the hooks
/// would miss every key-up there, and the controller would keep renewing the
/// lease.
fn check_desktop(own: &str) {
    let here = same_desktop(input_desktop().as_deref(), own);
    with_hook(|state| {
        if !here && !state.elsewhere {
            state.fake_ctrl = None;
            let verdict = state.filter.interrupt(&state.lease);
            state.apply(verdict);
        }
        state.elsewhere = !here;
        false
    });
}

fn hook_thread(mut state: HookState, ready: std::sync::mpsc::Sender<Result<u32>>) {
    // SAFETY: plain call. The handle belongs to the thread and is not closed.
    let own = unsafe { GetThreadDesktop(GetCurrentThreadId()) }
        .ok()
        .and_then(desktop_name);
    // Only a move away from this desktop seen here ends control.
    state.elsewhere = own
        .as_deref()
        .is_some_and(|own| !same_desktop(input_desktop().as_deref(), own));
    HOOK.with(|cell| *cell.borrow_mut() = Some(state));
    // SAFETY: a null name returns this executable's module handle.
    let module = unsafe { GetModuleHandleW(PCWSTR::null()) }
        .ok()
        .map(HINSTANCE::from);
    // SAFETY: the procedures are plain functions that live for the whole
    // program; the hooks are removed on this thread before it exits.
    let keyboard = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0) };
    // SAFETY: as above.
    let mouse = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0) };
    let (keyboard, mouse) = match (keyboard, mouse) {
        (Ok(k), Ok(m)) => (k, m),
        (k, m) => {
            for hook in [k.ok(), m.ok()].into_iter().flatten() {
                // SAFETY: a hook installed above on this thread.
                let _ = unsafe { UnhookWindowsHookEx(hook) };
            }
            let _ = ready.send(Err(os_error(
                "SetWindowsHookExW",
                windows::core::Error::from_thread(),
            )));
            HOOK.with(|cell| cell.borrow_mut().take());
            return;
        }
    };
    let mut msg = MSG::default();
    // SAFETY: `msg` is a writable MSG. PM_NOREMOVE only makes sure this
    // thread has a message queue, so PostThreadMessageW reaches it.
    let _ = unsafe { PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE) };
    // SAFETY: plain call.
    let _ = ready.send(Ok(unsafe { GetCurrentThreadId() }));
    // A thread timer without a window: its WM_TIMER arrives in this queue.
    let timer = if own.is_some() {
        // SAFETY: plain call without a window or callback.
        unsafe { SetTimer(None, 0, DESKTOP_CHECK_MS, None) }
    } else {
        0
    };
    if timer == 0 {
        tracing::warn!(
            "cannot watch which desktop gets input; Ctrl+Alt+Del and the lock screen will not end control"
        );
    }
    // The hook procedures run inside GetMessageW. 0 is WM_QUIT, -1 an error.
    // SAFETY: `msg` is a writable MSG.
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        if msg.message == WM_TIMER
            && let Some(own) = &own
        {
            check_desktop(own);
        }
    }
    if timer != 0 {
        // SAFETY: the timer set above on this thread.
        let _ = unsafe { KillTimer(None, timer) };
    }
    // SAFETY: hooks installed above on this thread.
    unsafe {
        let _ = UnhookWindowsHookEx(keyboard);
        let _ = UnhookWindowsHookEx(mouse);
    }
    HOOK.with(|cell| cell.borrow_mut().take());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_codes_split_and_join() {
        assert_eq!(scan_parts(0x001e), (0x1e, false));
        assert_eq!(scan_parts(0xe038), (0x38, true));
        assert_eq!(native_scan(0x38, true), 0xe038);
        // AltGr's fake Ctrl marker is dropped from the code.
        assert_eq!(native_scan(0x21d, false), 0x001d);
        for usage in [0x04u16, 0x28, 0x46, 0x48, 0x53, 0x65, 0xe4, 0xe6, 0xe7] {
            let native = keymap::hid_to_windows(usage).unwrap();
            let (scan, extended) = scan_parts(native);
            assert_eq!(
                keymap::windows_to_hid(native_scan(u32::from(scan), extended)),
                Some(usage),
                "{usage:#x}"
            );
        }
    }

    /// Windows marks right Shift as extended although the key has no E0
    /// prefix.
    #[test]
    fn right_shift_is_forwarded() {
        let lease = Arc::new(Lease::default());
        assert!(lease.renew(std::time::Duration::from_secs(3600)));
        let (tx, mut rx) = mpsc::channel(4);
        let state = HookState {
            filter: CaptureFilter::default(),
            lease,
            tx,
            dropped: Arc::default(),
            fake_ctrl: None,
            elsewhere: false,
        };
        HOOK.with(|cell| *cell.borrow_mut() = Some(state));
        for (flags, down) in [(LLKHF_EXTENDED, true), (LLKHF_EXTENDED | LLKHF_UP, false)] {
            let info = KBDLLHOOKSTRUCT {
                vkCode: 0xa1,
                scanCode: 0x36,
                flags,
                ..Default::default()
            };
            assert!(on_key(&info), "stayed on this computer, down: {down}");
            let usage = keymap::RIGHT_SHIFT;
            assert_eq!(rx.try_recv().ok(), Some(Captured::Key { usage, down }));
        }
    }

    #[test]
    fn media_keys_travel_by_virtual_key() {
        // VK_MEDIA_PLAY_PAUSE, VK_MEDIA_STOP and VK_VOLUME_MUTE.
        assert_eq!(media_usage(0xb3), Some(keymap::PLAY_PAUSE));
        assert_eq!(media_usage(0xb2), Some(keymap::STOP));
        assert_eq!(media_usage(0xad), Some(keymap::MUTE));
        assert_eq!(media_usage(0x41), None, "VK A");
        for (vk, usage) in MEDIA_KEYS {
            assert!(keymap::is_media(usage), "{usage:#x}");
            assert_eq!(media_vk(usage), Some(vk));
        }
        // The other Mac functions stay skipped.
        assert_eq!(media_vk(keymap::MISSION_CONTROL), None);
        assert_eq!(media_vk(keymap::BRIGHTNESS_UP), None);
    }

    #[test]
    fn input_desktop_is_compared_by_name() {
        assert!(same_desktop(Some("Default"), "Default"));
        assert!(same_desktop(Some("default"), "Default"));
        assert!(!same_desktop(Some("Winlogon"), "Default"));
        // The desktop could not be opened: Winlogon or the secure desktop.
        assert!(!same_desktop(None, "Default"));
    }

    /// Holds a power request for a moment; changes no setting.
    #[test]
    fn keep_awake_request_is_created_and_dropped() {
        let awake = keep_awake("wsf-platform unit test").unwrap();
        drop(awake);
    }

    /// Only reads. Whoever runs this may have locked the screen, so only that
    /// Windows answers is checked, and that no other session does.
    #[test]
    fn windows_says_whether_the_session_is_locked() {
        assert!(session_locked(WTS_CURRENT_SESSION).is_some());
        assert_eq!(session_locked(0x7fff_fff0), None, "no such session");
        assert!(Presence::new().idle().is_some());
    }

    #[test]
    fn altgr_fake_ctrl_release_follows_its_press() {
        let mut held = None;
        // AltGr held when control starts: press passed, so are repeat and
        // release, even though suppression is now on.
        assert!(!fake_ctrl(&mut held, true, false));
        assert!(!fake_ctrl(&mut held, true, true));
        assert!(!fake_ctrl(&mut held, false, true));
        // Pressed during control: swallowed, and so is the release, also
        // after the lease lapsed (the OS never saw the press).
        assert!(fake_ctrl(&mut held, true, true));
        assert!(fake_ctrl(&mut held, true, false));
        assert!(fake_ctrl(&mut held, false, false));
        // A release with no press seen passes.
        assert!(!fake_ctrl(&mut held, false, true));
    }

    #[test]
    fn absolute_coordinates_land_on_the_same_pixel() {
        for (origin, size) in [(0, 1920), (-1920, 4480), (0, 3840), (-2560, 7), (100, 1)] {
            for v in origin..origin + size {
                let n = normalize(v, origin, size);
                assert!((0..=65535).contains(&n));
                // Windows maps back with n * size / 65536, rounded down.
                let back = origin + ((i64::from(n) * i64::from(size)) >> 16) as i32;
                assert_eq!(back, v, "origin {origin} size {size}");
            }
        }
        assert_eq!(normalize(0, 0, 1920), 0);
        assert_eq!(normalize(-5, 0, 1920), 0, "clamped");
        assert_eq!(normalize(5000, 0, 1920), 65535, "clamped");
        assert_eq!(normalize(5, 0, 0), 0);
    }

    #[test]
    fn buttons_map_to_flags() {
        assert_eq!(button_flags(Button::Left, true), (MOUSEEVENTF_LEFTDOWN, 0));
        assert_eq!(
            button_flags(Button::Middle, false),
            (MOUSEEVENTF_MIDDLEUP, 0)
        );
        assert_eq!(button_flags(Button::Back, true), (MOUSEEVENTF_XDOWN, 1));
        assert_eq!(button_flags(Button::Forward, false), (MOUSEEVENTF_XUP, 2));
    }

    #[test]
    fn mouse_messages_decode() {
        assert_eq!(mouse_event(WM_MOUSEMOVE, 0), Some(MouseEvent::Move));
        assert_eq!(
            mouse_event(WM_RBUTTONUP, 0),
            Some(MouseEvent::Button(Button::Right, false))
        );
        assert_eq!(
            mouse_event(WM_XBUTTONDOWN, 2 << 16),
            Some(MouseEvent::Button(Button::Forward, true))
        );
        assert_eq!(mouse_event(WM_XBUTTONUP, 3 << 16), None);
        // Wheel delta is the signed high word: -120 is one notch down.
        assert_eq!(
            mouse_event(WM_MOUSEWHEEL, (-120i16 as u16 as u32) << 16),
            Some(MouseEvent::Wheel { dx: 0, dy: -120 })
        );
        assert_eq!(
            mouse_event(WM_MOUSEHWHEEL, 240 << 16),
            Some(MouseEvent::Wheel { dx: 240, dy: 0 })
        );
        assert_eq!(mouse_event(0x0201 + 100, 0), None);
    }

    /// Live check of the real adapters. It enumerates screens, installs the
    /// hooks, moves the real cursor and injects a Shift press, so it only
    /// runs on a spare machine: `--ignored` and `WSF_LIVE_INPUT_TESTS=1`.
    #[test]
    #[ignore = "moves the real cursor and hooks real input; manual only"]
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
        injector
            .inject(&InjectEvent::Key {
                usage: keymap::LEFT_SHIFT,
                down: true,
            })
            .unwrap();
        injector
            .inject(&InjectEvent::Key {
                usage: keymap::LEFT_SHIFT,
                down: false,
            })
            .unwrap();
        warp_cursor(cx + 10, cy).unwrap();
        drop(capture);
        // Injected events pass through the hooks unreported.
        while let Ok(event) = rx.try_recv() {
            assert!(
                !matches!(event, Captured::Key { .. }),
                "injected key reported: {event:?}"
            );
        }
    }
}
