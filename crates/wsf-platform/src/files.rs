//! What file transfer needs of the OS (D66): the free space of a volume, the
//! "downloaded" mark of a received file and the user's Downloads folder.
//!
//! The mark is Windows' Mark of the Web, the `Zone.Identifier` stream with
//! zone 3 (Internet), written directly rather than through
//! `IAttachmentExecute`, which may run the antivirus and change the file; and
//! macOS' `com.apple.quarantine` attribute, set per file. Linux has no mark
//! the OS enforces. Nothing here opens a received file.

use std::io;
use std::path::{Path, PathBuf};

/// The platform's [`wsf_core::files::Disk`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Disk;

impl wsf_core::files::Disk for Disk {
    fn free_space(&self, folder: &Path) -> io::Result<u64> {
        imp::free_space(folder)
    }

    fn mark(&self, file: &Path) -> io::Result<()> {
        imp::mark(file)
    }
}

/// The user's Downloads folder: the known folder on Windows, `~/Downloads`
/// on macOS, `XDG_DOWNLOAD_DIR` of `user-dirs.dirs` or else `~/Downloads`
/// elsewhere. `None` if it cannot be found; whether it exists is checked
/// when a file arrives.
pub fn downloads_dir() -> Option<PathBuf> {
    imp::downloads_dir()
}

/// The text of the Windows `Zone.Identifier` stream: from the Internet.
pub const ZONE_IDENTIFIER: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

#[cfg(windows)]
mod imp {
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::path::{Path, PathBuf};

    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    use windows::core::HSTRING;

    pub fn free_space(folder: &Path) -> io::Result<u64> {
        let mut free = 0u64;
        let name = HSTRING::from(folder.as_os_str());
        // SAFETY: `name` is a NUL-terminated wide string that outlives the
        // call, and `free` is a valid u64 the call writes.
        unsafe { GetDiskFreeSpaceExW(&name, Some(&mut free), None, None) }
            .map_err(io::Error::other)?;
        Ok(free)
    }

    /// The `Zone.Identifier` stream; an error on volumes without streams
    /// (FAT).
    pub fn mark(file: &Path) -> io::Result<()> {
        let mut stream = file.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        std::fs::write(stream, super::ZONE_IDENTIFIER)
    }

    pub fn downloads_dir() -> Option<PathBuf> {
        // SAFETY: a known folder ID and no token; on success the string is
        // ours to free with CoTaskMemFree. On failure the `windows` wrapper
        // keeps the pointer to itself, so it cannot be freed here (once per
        // start at most).
        let path =
            unsafe { SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None) }.ok()?;
        // SAFETY: `path` is a NUL-terminated wide string from the call.
        let wide = unsafe { path.as_wide() }.to_vec();
        // SAFETY: allocated by SHGetKnownFolderPath with CoTaskMemAlloc and
        // not used after this.
        unsafe { CoTaskMemFree(Some(path.0 as *const _)) };
        Some(PathBuf::from(OsString::from_wide(&wide)))
    }
}

#[cfg(unix)]
mod imp {
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    /// `statfs` on macOS, whose block counts are 64-bit (those of `statvfs`
    /// are 32-bit there and clamp on large volumes).
    #[cfg(target_os = "macos")]
    pub fn free_space(folder: &Path) -> io::Result<u64> {
        let name = CString::new(folder.as_os_str().as_bytes()).map_err(io::Error::other)?;
        // SAFETY: an all-zero statfs is a valid value to be overwritten.
        let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: `name` is NUL-terminated and `stat` a valid statfs the call
        // fills; both outlive it.
        if unsafe { libc::statfs(name.as_ptr(), &mut stat) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // Blocks free to unprivileged users, in block-size units.
        Ok(stat.f_bavail.saturating_mul(u64::from(stat.f_bsize)))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn free_space(folder: &Path) -> io::Result<u64> {
        let name = CString::new(folder.as_os_str().as_bytes()).map_err(io::Error::other)?;
        // SAFETY: an all-zero statvfs is a valid value to be overwritten.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `name` is NUL-terminated and `stat` a valid statvfs the call
        // fills; both outlive it.
        if unsafe { libc::statvfs(name.as_ptr(), &mut stat) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // Blocks free to unprivileged users, in fragment-size units.
        #[allow(clippy::unnecessary_cast)]
        Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
    }

    #[cfg(target_os = "macos")]
    pub fn mark(file: &Path) -> io::Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let value = super::quarantine(now);
        let name = CString::new(file.as_os_str().as_bytes()).map_err(io::Error::other)?;
        let key = c"com.apple.quarantine";
        // SAFETY: `name` and `key` are NUL-terminated, `value` is valid for
        // its length; all outlive the call.
        let set = unsafe {
            libc::setxattr(
                name.as_ptr(),
                key.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
                0,
            )
        };
        match set {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// No mark the OS enforces.
    #[cfg(not(target_os = "macos"))]
    pub fn mark(_: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn downloads_dir() -> Option<PathBuf> {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
        let home = PathBuf::from(home);
        if cfg!(target_os = "macos") {
            return Some(home.join("Downloads"));
        }
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|c| !c.is_empty())
            .map_or_else(|| home.join(".config"), PathBuf::from);
        let dirs = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
        Some(super::xdg_download_dir(&dirs, &home).unwrap_or_else(|| home.join("Downloads")))
    }
}

#[cfg(not(any(windows, unix)))]
mod imp {
    use std::io;
    use std::path::{Path, PathBuf};

    pub fn free_space(_: &Path) -> io::Result<u64> {
        Err(io::Error::other("not supported on this platform"))
    }

    pub fn mark(_: &Path) -> io::Result<()> {
        Ok(())
    }

    pub fn downloads_dir() -> Option<PathBuf> {
        None
    }
}

/// The `com.apple.quarantine` value of a file received at `unix_secs`:
/// flags, time in hex, the agent's name, no event ID.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn quarantine(unix_secs: u64) -> String {
    format!("0081;{unix_secs:08x};Workstation Fabric;")
}

/// `XDG_DOWNLOAD_DIR` of a `user-dirs.dirs` file: `"$HOME/..."` or an
/// absolute path in double quotes. `None` when it is missing, relative or
/// the home itself (which means "not set" there).
#[cfg_attr(not(unix), allow(dead_code))]
fn xdg_download_dir(dirs: &str, home: &Path) -> Option<PathBuf> {
    let line = dirs
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("XDG_DOWNLOAD_DIR="))?;
    let value = line.strip_prefix("XDG_DOWNLOAD_DIR=")?;
    let value = value.strip_prefix('"')?.strip_suffix('"')?;
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => {
            let rest = rest.strip_prefix('/');
            match rest {
                Some(rest) if !rest.is_empty() => home.join(rest),
                _ => return None,
            }
        }
        None => PathBuf::from(value),
    };
    (path.has_root() && path != home).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wsf_core::files::Disk as _;

    #[test]
    fn the_xdg_download_dir_is_read_from_user_dirs() {
        let home = Path::new("/home/user");
        let read = |text| xdg_download_dir(text, home);
        let file = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/Téléchargements\"\n";
        assert_eq!(read(file), Some(home.join("Téléchargements")));
        assert_eq!(
            read("XDG_DOWNLOAD_DIR=\"/data/dl\""),
            Some(PathBuf::from("/data/dl"))
        );
        for unset in [
            "",
            "XDG_DOWNLOAD_DIR=\"$HOME/\"",
            "XDG_DOWNLOAD_DIR=\"$HOME\"",
            "XDG_DOWNLOAD_DIR=\"relative\"",
            "XDG_DOWNLOAD_DIR=$HOME/Downloads",
        ] {
            assert_eq!(read(unset), None, "{unset}");
        }
    }

    #[test]
    fn the_quarantine_value_names_the_agent() {
        assert_eq!(quarantine(0x6578_9abc), "0081;65789abc;Workstation Fabric;");
    }

    /// The mark goes on a part file when it is created, before any data, and
    /// stays with the file under its final name, given with a hard link as the
    /// node does, or a rename where a volume has no links. A temporary folder
    /// only.
    #[test]
    fn the_mark_survives_the_link_and_the_rename() {
        let dir = std::env::temp_dir().join(format!("wsf-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("report.pdf.wsf-part");
        let saved = dir.join("report.pdf");
        // As the node does: the mark while the new file is open, then the
        // data through that handle.
        let mut file = std::fs::File::create_new(&part).unwrap();
        Disk.mark(&part).unwrap();
        std::io::Write::write_all(&mut file, b"data").unwrap();
        drop(file);
        std::fs::hard_link(&part, &saved).unwrap();
        std::fs::remove_file(&part).unwrap();
        let renamed = dir.join("renamed.pdf");
        std::fs::rename(&saved, &renamed).unwrap();
        #[cfg(windows)]
        {
            let mut stream = renamed.as_os_str().to_owned();
            stream.push(":Zone.Identifier");
            assert_eq!(std::fs::read(stream).unwrap(), ZONE_IDENTIFIER);
        }
        assert_eq!(std::fs::read(&renamed).unwrap(), b"data");
        assert!(Disk.free_space(&dir).unwrap() > 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
