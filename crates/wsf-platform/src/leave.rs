//! How the programs end (D71).

use std::io::Write;

/// Ends the process with `code`, after writing out what stdout still holds.
/// The last step of `main` once other threads may still run.
///
/// Returning from `main` on Windows kills those threads wherever they are and
/// then runs the cleanup of every loaded library, which uses the heap that
/// they may have been changing. A `wsf console shutdown` once spun forever
/// there and kept its `wsf.exe` locked. Ending the process directly skips
/// that phase; the kernel closes handles, pipes, locks and hooks either way.
pub fn leave(code: u8) -> ! {
    let _ = std::io::stdout().flush();
    #[cfg(windows)]
    {
        use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: a pseudo handle of this process, which ends here.
        let _ = unsafe { TerminateProcess(GetCurrentProcess(), code.into()) };
    }
    std::process::exit(code.into())
}

#[cfg(all(test, windows))]
mod tests {
    use std::ffi::c_void;
    use std::io::Write;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};

    static ARMED: AtomicBool = AtomicBool::new(false);

    /// Windows calls it in the cleanup phase of a normal exit, like a
    /// library's own cleanup: after it ended the other threads.
    #[used]
    #[unsafe(link_section = ".CRT$XLB")]
    static AT_CLEANUP: extern "system" fn(*mut c_void, u32, *mut c_void) = at_cleanup;

    extern "system" fn at_cleanup(_: *mut c_void, reason: u32, _: *mut c_void) {
        const PROCESS_DETACH: u32 = 0;
        if reason == PROCESS_DETACH && ARMED.load(Ordering::Relaxed) {
            let _ = std::io::stderr().write_all(b"cleanup ran");
        }
    }

    #[test]
    #[ignore = "the process that `leaving_keeps_the_output_and_skips_cleanup` starts"]
    fn child() {
        // `--ignored` runs it too, where it must not end the test run.
        if std::env::var_os("WSF_LEAVE_CHILD").is_none() {
            return;
        }
        ARMED.store(true, Ordering::Relaxed);
        print!("no line end");
        super::leave(7);
    }

    /// The code and the output arrive, and no cleanup of the process runs.
    #[test]
    fn leaving_keeps_the_output_and_skips_cleanup() {
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "leave::tests::child", "--ignored", "--nocapture"])
            .env("WSF_LEAVE_CHILD", "1")
            .output()
            .unwrap();
        let (text, err) = (
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
        );
        assert_eq!(out.status.code(), Some(7), "{text}{err}");
        assert!(text.ends_with("no line end"), "{text}");
        assert!(!err.contains("cleanup ran"), "{err}");
    }
}
