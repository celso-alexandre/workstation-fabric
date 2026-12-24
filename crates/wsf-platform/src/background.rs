//! Starting `wsf` from another program: the app, and `wsf restart`.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// `<exe> --home <home>`, without input and on Windows without a console window.
pub fn wsf_command(exe: &Path, home: &Path) -> Command {
    let mut command = Command::new(exe);
    command.arg("--home").arg(home).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Starts `<exe> service <args>`, detached; its stderr goes to `<home>/service.log`.
pub fn start_service(exe: &Path, home: &Path, args: &[OsString]) -> io::Result<Child> {
    let mut command = wsf_command(exe, home);
    fs::create_dir_all(home)?;
    let log = File::create(home.join("service.log"))?;
    command.arg("service").args(args);
    command.stdout(Stdio::null()).stderr(log);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    keep_own_streams();
    command
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", exe.display())))
}

/// Windows gives a child every handle that may be inherited, not only its three streams. One that
/// outlives this process would hold a pipe open that whoever started this one reads to its end.
#[cfg(windows)]
fn keep_own_streams() {
    use windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
    use windows::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for stream in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain calls; a missing or invalid handle is an error, which changes nothing.
        unsafe {
            if let Ok(handle) = GetStdHandle(stream) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
}
