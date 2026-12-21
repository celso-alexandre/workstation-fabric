//! The desktop adapter on Windows (D62, D63): starting programs, placing
//! their windows, and switching monitor inputs through the Monitor
//! Configuration API (`dxva2`). Notifications cannot be held (D60: no public
//! API). Compiled only: none of it has run.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use windows::Win32::Devices::Display::{
    CapabilitiesRequestAndCapabilitiesReply, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_PATH_INFO,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME, DestroyPhysicalMonitors,
    DisplayConfigGetDeviceInfo, GetCapabilitiesStringLength, GetDisplayConfigBufferSizes,
    GetNumberOfPhysicalMonitorsFromHMONITOR, GetPhysicalMonitorsFromHMONITOR,
    GetVCPFeatureAndVCPFeatureReply, PHYSICAL_MONITOR, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    SetVCPFeature,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, HWND, LPARAM, RECT,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, IsZoomed, SW_MAXIMIZE, SW_RESTORE, SWP_ASYNCWINDOWPOS,
    SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindowAsync, WS_CAPTION, WS_EX_TOOLWINDOW,
    WS_POPUP,
};
use windows::core::{BOOL, PWSTR};
use wsf_core::ddc::{self, SET_DELAY, VCP_INPUT};
use wsf_core::desktop::{Area, Desktop, DesktopAbilities, Launched, Monitor, Placed};
use wsf_core::protocol::ScreenInfo;
use wsf_core::{Error, Result};

use super::{device_name, dpi_aware};

const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// How long a window gets to take a move posted to its thread.
const SETTLE: Duration = Duration::from_millis(300);

pub fn desktop(_home: &Path) -> Box<dyn Desktop> {
    Box::new(WindowsDesktop)
}

struct WindowsDesktop;

impl Desktop for WindowsDesktop {
    fn abilities(&self) -> DesktopAbilities {
        DesktopAbilities {
            launch: None,
            place: None,
            monitors: None,
            quiet: Some(
                "Windows has no public interface for Do Not Disturb (focus sessions need a token from Microsoft)"
                    .into(),
            ),
        }
    }

    fn launch(&mut self, program: &Path, args: &[String]) -> Result<Launched> {
        let running = pids_of(program)?;
        if running.as_ref().is_some_and(|pids| !pids.is_empty()) {
            return Ok(Launched::AlreadyRunning);
        }
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = program.parent() {
            command.current_dir(dir);
        }
        std::os::windows::process::CommandExt::creation_flags(
            &mut command,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
        );
        command
            .spawn()
            .map(|_| match running {
                Some(_) => Launched::Started,
                // An app execution alias, for example: no image to compare.
                None => Launched::StartedUnchecked,
            })
            .map_err(|e| Error::Desktop(format!("cannot start it: {e}")))
    }

    fn place(&mut self, program: &Path, screen: &ScreenInfo, area: Area) -> Result<Placed> {
        dpi_aware();
        // SAFETY: takes a constant context and returns the thread's previous
        // one, which the guard puts back on this pool thread.
        let _dpi = ThreadDpi(unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
        });
        let pids = pids_of(program)?.unwrap_or_default();
        let windows: Vec<HWND> = top_level_windows()?
            .into_iter()
            .filter(|w| pids.contains(&window_pid(*w)))
            .collect();
        if windows.is_empty() {
            return Ok(Placed::NoWindow);
        }
        let work = work_area(screen)?;
        let target = match area {
            Area::Full => work,
            Area::Left => RECT {
                right: work.left + (work.right - work.left) / 2,
                ..work
            },
            Area::Right => RECT {
                left: work.left + (work.right - work.left) / 2,
                ..work
            },
        };
        let before: Vec<Option<RECT>> = windows.iter().map(|w| window_rect(*w)).collect();
        for &window in &windows {
            // SAFETY: plain calls on a window handle; a window that closed in
            // between makes them fail, which is harmless. The async forms
            // post to the window's thread, so a hung window cannot block
            // this one.
            unsafe {
                if IsIconic(window).as_bool() || IsZoomed(window).as_bool() {
                    let _ = ShowWindowAsync(window, SW_RESTORE);
                }
                let (width, height) = (target.right - target.left, target.bottom - target.top);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
                let _ = SetWindowPos(window, None, target.left, target.top, width, height, flags);
                if area == Area::Full {
                    // Windows has no maximize that leaves activation alone.
                    let _ = ShowWindowAsync(window, SW_MAXIMIZE);
                }
            }
        }
        std::thread::sleep(SETTLE);
        let inside = |r: &RECT| {
            let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            (work.left..work.right).contains(&x) && (work.top..work.bottom).contains(&y)
        };
        let moved = windows.iter().zip(&before).filter(|(w, before)| {
            let after = window_rect(**w);
            let at_target = after.is_some_and(|r| match area {
                Area::Full => inside(&r),
                _ => same_rect(&r, &target),
            });
            at_target || (after.is_some() && !same_opt(&after, before))
        });
        let moved = moved.count();
        match windows.len() - moved {
            0 => Ok(Placed::Moved {
                windows: moved,
                not_sized: 0,
            }),
            stuck => Err(Error::Desktop(format!(
                "{stuck} of its {} windows did not move; it may run as administrator, and a window of a program that does cannot be moved from here",
                windows.len()
            ))),
        }
    }

    fn monitors(&mut self) -> Result<Vec<Monitor>> {
        let found = physical_monitors()?;
        let monitors = found.list.iter().filter_map(|m| {
            let inputs = capabilities(m.handle).map_or_else(Vec::new, |caps| ddc::inputs(&caps));
            let current = current_input(m.handle);
            (current.is_some() || !inputs.is_empty()).then(|| Monitor {
                key: m.key.clone(),
                name: m.name.clone(),
                inputs,
                current,
            })
        });
        Ok(monitors.collect())
    }

    fn set_input(&mut self, key: &str, value: u16) -> Result<Option<u16>> {
        let found = physical_monitors()?;
        let Some(m) = found.list.iter().find(|m| m.key == key) else {
            return Err(Error::Desktop(
                "that monitor is not connected to this device now".into(),
            ));
        };
        // SAFETY: a physical monitor handle that `found` destroys only later.
        if unsafe { SetVCPFeature(m.handle, VCP_INPUT, u32::from(value)) } == 0 {
            return Err(Error::Desktop(
                "the monitor did not take the request over DDC/CI".into(),
            ));
        }
        std::thread::sleep(SET_DELAY * 2);
        Ok(current_input(m.handle))
    }

    fn set_quiet(&mut self, _on: bool) -> Result<()> {
        Err(Error::Desktop(self.abilities().quiet.unwrap_or_default()))
    }
}

/// Puts a thread's DPI awareness back when dropped.
struct ThreadDpi(DPI_AWARENESS_CONTEXT);

impl Drop for ThreadDpi {
    fn drop(&mut self) {
        // SAFETY: restores the context this thread had; a null one (the set
        // failed) makes the call fail harmlessly.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

/// `\\?\C:\X` and `C:\x` as the same lowercase text.
fn comparable(path: &Path) -> String {
    let text = path.to_string_lossy().to_lowercase();
    match text.strip_prefix(r"\\?\unc\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    }
}

/// The processes whose image is `program`. `None` for a path that cannot be
/// resolved: missing, or an app execution alias, whose processes run another
/// image.
pub(crate) fn pids_of(program: &Path) -> Result<Option<Vec<u32>>> {
    let Ok(program) = std::fs::canonicalize(program) else {
        return Ok(None);
    };
    let wanted = comparable(&program);
    let pids = processes()?
        .into_iter()
        .filter(|pid| image_path(*pid).is_some_and(|image| comparable(&image) == wanted));
    Ok(Some(pids.collect()))
}

fn processes() -> Result<Vec<u32>> {
    // SAFETY: a snapshot of the process list, closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
        .map_err(|e| super::os_error("listing processes", e))?;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut pids = Vec::new();
    // SAFETY: `entry` is a writable PROCESSENTRY32W whose size field says so;
    // the snapshot handle is live until closed.
    let mut next = unsafe { Process32FirstW(snapshot, &mut entry) };
    while next.is_ok() {
        pids.push(entry.th32ProcessID);
        // SAFETY: as above.
        next = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    // SAFETY: the snapshot is closed once.
    let _ = unsafe { CloseHandle(snapshot) };
    Ok(pids)
}

/// The full path of a process's image, if this user may read it.
fn image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: opens a handle that is closed below; it fails for processes of
    // other users or system ones, which then count as not matching.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: `buffer` holds `len` characters; `len` is a live u32.
    let named = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
    };
    // SAFETY: the handle is closed once.
    let _ = unsafe { CloseHandle(process) };
    named.ok()?;
    let len = (len as usize).min(buffer.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..len])))
}

/// Visible top-level windows that are not tool windows or captionless popups:
/// the windows PowerToys Workspaces places.
fn top_level_windows() -> Result<Vec<HWND>> {
    unsafe extern "system" fn add(window: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the list passed below, alive and not otherwise
        // borrowed while the enumeration runs.
        let list = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
        list.push(window);
        BOOL(1)
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: `add` runs only during this call and gets a pointer to `all`,
    // which outlives it.
    unsafe { EnumWindows(Some(add), LPARAM(&raw mut all as isize)) }
        .map_err(|e| super::os_error("listing windows", e))?;
    let placeable = |window: &HWND| {
        // SAFETY: plain reads of a window's state.
        let (visible, style, extended) = unsafe {
            (
                IsWindowVisible(*window).as_bool(),
                GetWindowLongW(*window, GWL_STYLE) as u32,
                GetWindowLongW(*window, GWL_EXSTYLE) as u32,
            )
        };
        let popup = style & WS_POPUP.0 != 0 && style & WS_CAPTION.0 != WS_CAPTION.0;
        visible && extended & WS_EX_TOOLWINDOW.0 == 0 && !popup
    };
    all.retain(placeable);
    Ok(all)
}

fn window_pid(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` is a live u32.
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

fn window_rect(window: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a writable RECT.
    unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    Some(rect)
}

fn same_rect(a: &RECT, b: &RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
}

fn same_opt(a: &Option<RECT>, b: &Option<RECT>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => same_rect(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// The display monitors with their GDI names (`\\.\DISPLAY1`).
fn display_monitors() -> Result<Vec<(HMONITOR, String, RECT, RECT)>> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the list passed below, alive and not otherwise
        // borrowed while the enumeration runs.
        let list = unsafe { &mut *(data.0 as *mut Vec<(HMONITOR, String, RECT, RECT)>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: `info` is a writable MONITORINFOEXW, and `cbSize` says so.
        if unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast()) }.as_bool() {
            let i = &info.monitorInfo;
            list.push((monitor, device_name(&info.szDevice), i.rcMonitor, i.rcWork));
        }
        BOOL(1)
    }
    dpi_aware();
    let mut list = Vec::new();
    // SAFETY: `add` runs only during this call and gets a pointer to `list`,
    // which outlives it.
    let ok = unsafe { EnumDisplayMonitors(None, None, Some(add), LPARAM(&raw mut list as isize)) };
    if !ok.as_bool() {
        return Err(super::os_error(
            "EnumDisplayMonitors",
            windows::core::Error::from_thread(),
        ));
    }
    Ok(list)
}

/// The work area of the monitor whose rectangle is `screen`'s.
fn work_area(screen: &ScreenInfo) -> Result<RECT> {
    let wanted = super::rect(screen);
    let monitors = display_monitors()?;
    let found = monitors
        .into_iter()
        .find(|(_, _, r, _)| same_rect(r, &wanted));
    let found = found.map(|(_, _, _, work)| work);
    found.ok_or_else(|| Error::Desktop("that screen is not connected now".into()))
}

/// A physical monitor behind one display monitor.
struct Physical {
    key: String,
    name: String,
    handle: HANDLE,
    all: PHYSICAL_MONITOR,
}

/// The physical monitors of the active display paths, destroyed when it is
/// dropped.
struct Found {
    list: Vec<Physical>,
}

impl Drop for Found {
    fn drop(&mut self) {
        for m in &self.list {
            // SAFETY: each handle came from GetPhysicalMonitorsFromHMONITOR
            // and is destroyed once.
            let _ = unsafe { DestroyPhysicalMonitors(std::slice::from_ref(&m.all)) };
        }
    }
}

/// Each active display path: its target's device path (the key) and
/// friendly name, its source's display monitor, and that monitor's one
/// physical monitor. A display monitor with several (clone mode) is skipped:
/// nothing tells which physical monitor is which target.
fn physical_monitors() -> Result<Found> {
    let monitors = display_monitors()?;
    let mut found = Found { list: Vec::new() };
    for path in active_paths()? {
        let Some((key, name, gdi)) = path_names(&path) else {
            continue;
        };
        let Some((monitor, ..)) = monitors.iter().find(|(_, n, ..)| *n == gdi) else {
            continue;
        };
        let mut count = 0;
        // SAFETY: `count` is a live u32.
        if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(*monitor, &mut count) }.is_err()
            || count != 1
        {
            continue;
        }
        let mut physical = [PHYSICAL_MONITOR::default()];
        // SAFETY: the array has room for the one monitor counted.
        if unsafe { GetPhysicalMonitorsFromHMONITOR(*monitor, &mut physical) }.is_err() {
            continue;
        }
        let name = match name.is_empty() {
            true => format!("monitor on {gdi}"),
            false => name,
        };
        found.list.push(Physical {
            key,
            name,
            handle: physical[0].hPhysicalMonitor,
            all: physical[0],
        });
    }
    Ok(found)
}

fn active_paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>> {
    let flags = QDC_ONLY_ACTIVE_PATHS;
    loop {
        let (mut paths, mut modes) = (0, 0);
        // SAFETY: writes to live locals.
        unsafe { GetDisplayConfigBufferSizes(flags, &mut paths, &mut modes) }
            .ok()
            .map_err(|e| super::os_error("display configuration", e))?;
        let mut list = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut details = vec![Default::default(); modes as usize];
        // SAFETY: both arrays have the lengths that are passed.
        let queried = unsafe {
            let (list, details) = (list.as_mut_ptr(), details.as_mut_ptr());
            QueryDisplayConfig(flags, &mut paths, list, &mut modes, details, None)
        };
        // The configuration changed in between.
        if queried == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        queried
            .ok()
            .map_err(|e| super::os_error("display configuration", e))?;
        list.truncate(paths as usize);
        return Ok(list);
    }
}

/// The target's device path and friendly name, and the source's GDI name.
fn path_names(path: &DISPLAYCONFIG_PATH_INFO) -> Option<(String, String, String)> {
    let mut target = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    target.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    target.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
    target.header.adapterId = path.targetInfo.adapterId;
    target.header.id = path.targetInfo.id;
    let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    source.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    source.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
    source.header.adapterId = path.sourceInfo.adapterId;
    source.header.id = path.sourceInfo.id;
    // SAFETY: each header starts a live structure of the kind and size that
    // it names.
    let ok = unsafe {
        DisplayConfigGetDeviceInfo((&raw mut target).cast()) == 0
            && DisplayConfigGetDeviceInfo((&raw mut source).cast()) == 0
    };
    let text = |chars: &[u16]| {
        let len = chars.iter().position(|c| *c == 0).unwrap_or(chars.len());
        String::from_utf16_lossy(&chars[..len])
    };
    let key = text(&target.monitorDevicePath);
    (ok && !key.is_empty()).then(|| {
        let name = text(&target.monitorFriendlyDeviceName);
        (key, name, device_name(&source.viewGdiDeviceName))
    })
}

/// The capabilities string, which can take seconds.
fn capabilities(handle: HANDLE) -> Option<String> {
    let mut len = 0;
    // SAFETY: `len` is a live u32; the handle is a physical monitor's.
    if unsafe { GetCapabilitiesStringLength(handle, &mut len) } == 0 {
        return None;
    }
    let mut buffer = vec![0u8; (len as usize).clamp(1, ddc::MAX_CAPABILITIES)];
    // SAFETY: the buffer's length is passed with it.
    if unsafe { CapabilitiesRequestAndCapabilitiesReply(handle, &mut buffer) } == 0 {
        return None;
    }
    let end = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
    Some(String::from_utf8_lossy(&buffer[..end]).into_owned())
}

fn current_input(handle: HANDLE) -> Option<u16> {
    let (mut current, mut maximum) = (0u32, 0u32);
    // SAFETY: both out pointers are live u32s; the type is not asked for.
    let ok = unsafe {
        GetVCPFeatureAndVCPFeatureReply(handle, VCP_INPUT, None, &mut current, Some(&mut maximum))
    };
    (ok != 0).then_some(current as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only reads the list of processes.
    #[test]
    fn the_test_itself_counts_as_running() {
        let me = std::env::current_exe().unwrap();
        let running = pids_of(&me).unwrap().unwrap();
        assert!(running.contains(&std::process::id()));
        let missing = me.with_file_name("no-such-program-here.exe");
        assert_eq!(pids_of(&missing).unwrap(), None);
    }
}
