//! Notifications of the desktop on Windows and macOS. Linux has its own in `linux::desktop`.
//! These cannot be changed once shown, so they are for what does not change any more.

use wsf_core::Error;
#[cfg(any(windows, target_os = "macos"))]
use wsf_core::Result;

fn failed(why: impl std::fmt::Display) -> Error {
    Error::Desktop(format!("cannot show a notification: {why}"))
}

/// Through `osascript`: the text is handed over as arguments, never as a script.
#[cfg(target_os = "macos")]
pub fn notify(_: u32, title: &str, body: &str, _: i32) -> Result<u32> {
    use std::process::{Command, Stdio};
    let shown = Command::new("/usr/bin/osascript")
        .args(["-e", "on run argv"])
        .args([
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
        ])
        .args(["-e", "end run", title, body])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(failed)?;
    match shown.success() {
        true => Ok(0),
        false => Err(failed(shown)),
    }
}

/// A notification icon that is there only as long as its message, `time` milliseconds.
#[cfg(windows)]
pub fn notify(_: u32, title: &str, body: &str, time: i32) -> Result<u32> {
    use std::sync::mpsc;
    use std::time::Duration;

    let (title, body) = (title.to_string(), body.to_string());
    let time = Duration::from_millis(time.try_into().unwrap_or(0));
    let (tell, told) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("wsf-notice".into())
        .spawn(move || match Icon::show(&title, &body) {
            Ok(icon) => {
                let _ = tell.send(Ok(0));
                std::thread::sleep(time);
                drop(icon);
            }
            Err(e) => {
                let _ = tell.send(Err(failed(e)));
            }
        })
        .map_err(failed)?;
    told.recv().map_err(failed)?
}

#[cfg(windows)]
struct Icon(windows::Win32::UI::Shell::NOTIFYICONDATAW);

#[cfg(windows)]
impl Icon {
    fn show(title: &str, body: &str) -> windows::core::Result<Icon> {
        use windows::Win32::UI::Shell::{
            NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIM_ADD, NIM_MODIFY,
            NOTIFYICONDATAW, Shell_NotifyIconW,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, HWND_MESSAGE, IDI_INFORMATION, LoadIconW, WINDOW_EX_STYLE,
            WINDOW_STYLE,
        };
        use windows::core::{PCWSTR, w};

        // Only for messages: its thread sleeps while the icon is there, and a window that gets
        // broadcasts would make every program that sends one wait for it.
        // SAFETY: a window of a class of the system, without parameters; `Icon` destroys it
        // on this same thread.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }?;
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: window,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP,
            ..Default::default()
        };
        fill(&mut data.szTip, "Workstation Fabric");
        let mut icon = Icon(data);
        // SAFETY: an icon of the system, which is shared and never freed.
        icon.0.hIcon = unsafe { LoadIconW(None, IDI_INFORMATION) }?;
        // SAFETY: the structure is whole, says its size and lives through the call.
        unsafe { Shell_NotifyIconW(NIM_ADD, &icon.0) }.ok()?;
        icon.0.uFlags = NIF_INFO;
        icon.0.dwInfoFlags = NIIF_INFO | NIIF_RESPECT_QUIET_TIME;
        fill(&mut icon.0.szInfoTitle, title);
        fill(&mut icon.0.szInfo, body);
        // SAFETY: as above.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &icon.0) }.ok()?;
        Ok(icon)
    }
}

#[cfg(windows)]
impl Drop for Icon {
    fn drop(&mut self) {
        use windows::Win32::UI::Shell::{NIM_DELETE, Shell_NotifyIconW};
        use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
        // SAFETY: the icon and the window are this one's own, made on this thread.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.0);
            let _ = DestroyWindow(self.0.hWnd);
        }
    }
}

/// Copies as much of `text` as fits, whole characters only, and ends it with a zero.
#[cfg(any(test, windows))]
fn fill(field: &mut [u16], text: &str) {
    field.fill(0);
    let mut at = 0;
    for c in text.chars() {
        let end = at + c.len_utf16();
        if end >= field.len() {
            break;
        }
        c.encode_utf16(&mut field[at..end]);
        at = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_cut_between_characters_and_ends_with_a_zero() {
        let filled = |text| {
            let mut field = [7_u16; 5];
            fill(&mut field, text);
            field
        };
        assert_eq!(filled("ab"), [97, 98, 0, 0, 0]);
        assert_eq!(filled("abcdef"), [97, 98, 99, 100, 0]);
        assert_eq!(filled("abc😀"), [97, 98, 99, 0, 0]);
        assert_eq!(failed("x").to_string().matches("notification").count(), 1);
    }
}
