//! Start when I sign in: a per-user entry that starts the app at sign-in,
//! never one that needs administrator rights.
//!
//! - Windows: the value [`RUN_VALUE`] under [`RUN_KEY`] in `HKEY_CURRENT_USER`,
//!   holding the quoted path of `wsf-app.exe` and [`TRAY`] ([`run_command`]).
//! - macOS: the LaunchAgent `~/Library/LaunchAgents/<LABEL>.plist`
//!   ([`launch_agent`]).
//! - Linux: `$XDG_CONFIG_HOME/autostart/wsf-app.desktop`, by default
//!   `~/.config/autostart` ([`desktop_entry`]).
//!
//! Every entry passes [`TRAY`]; [`Entry::update`] adds it to the entries of
//! 0.2.0 and older. The switch is on when the entry exists. [`Entry`] takes its
//! location, so tests use a scratch one; [`app_entry`] is the real one for the
//! running app.
//! The texts are built by pure functions, compiled and tested on every OS.

use std::io;
use std::path::{Path, PathBuf};

/// The subkey of `HKEY_CURRENT_USER` whose values Windows starts at sign-in.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The name of the app's value under [`RUN_KEY`]; the setup's uninstaller
/// removes it.
pub const RUN_VALUE: &str = "Workstation Fabric";
/// The macOS app's bundle identifier, the LaunchAgent's label and file name.
pub const LABEL: &str = "workstation-fabric.app";
/// The Linux autostart file, named after the desktop entry of the packages.
pub const DESKTOP_FILE: &str = "wsf-app.desktop";
/// The option an entry passes to the app: start in the tray, without the window.
pub const TRAY: &str = "--tray";

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.to_string())
}

/// The path as text; the entries hold only Unicode.
fn text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| invalid("the app's path is not valid Unicode"))
}

/// The data of the Windows Run value: the program's path in double quotes,
/// so that a path with spaces is one program, and [`TRAY`].
pub fn run_command(exe: &Path) -> io::Result<String> {
    let exe = text(exe)?;
    if exe.contains('"') {
        return Err(invalid("the app's path contains a double quote"));
    }
    Ok(format!("\"{exe}\" {TRAY}"))
}

/// `text` with the five characters XML reserves escaped.
fn xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// A LaunchAgent that starts `program` in the tray once at sign-in and never
/// restarts it.
pub fn launch_agent(label: &str, program: &Path) -> io::Result<String> {
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{}</string>
		<string>{TRAY}</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
"#,
        xml(label),
        xml(text(program)?)
    ))
}

/// One argument of an `Exec` line, quoted as the Desktop Entry
/// specification says: in double quotes, with `"`, `` ` ``, `$` and `\`
/// escaped by a backslash; then the string escapes of the file format, which
/// a reader undoes first (`\` doubled again, line breaks and tabs as `\n`,
/// `\r`, `\t`); and `%` doubled, which would start a field code.
pub fn exec_arg(arg: &str) -> String {
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    let mut out = String::with_capacity(quoted.len());
    for c in quoted.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out
}

/// The autostart desktop entry that runs `command` in the tray at sign-in.
pub fn desktop_entry(command: &Path) -> io::Result<String> {
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=Workstation Fabric\nComment=Runs in the tray.\nExec={} {TRAY}\nIcon=wsf-app\nTerminal=false\n",
        exec_arg(text(command)?)
    ))
}

/// An entry's `text` as 0.2.0 and older wrote it, without [`TRAY`].
fn without_tray(text: &str) -> String {
    text.replace(&format!("\t\t<string>{TRAY}</string>\n"), "")
        .replace(&format!(" {TRAY}"), "")
}

/// What a Linux sign-in should start: the AppImage file when the app runs
/// from one, else the program itself. `APPIMAGE` alone is not enough: programs
/// that another AppImage starts inherit it, so the program must also lie under
/// that image's mount, `APPDIR`.
pub fn linux_command<'a>(
    exe: &'a Path,
    appimage: Option<&'a Path>,
    appdir: Option<&Path>,
) -> &'a Path {
    match (appimage, appdir) {
        (Some(image), Some(dir)) if image.has_root() && dir.has_root() && exe.starts_with(dir) => {
            image
        }
        _ => exe,
    }
}

/// The Linux autostart folder: `$XDG_CONFIG_HOME/autostart`, or
/// `$HOME/.config/autostart` when that is unset, empty or relative, as the
/// XDG Base Directory specification says. (`has_root`: absolute on Linux, and the
/// same test on every OS.)
pub fn autostart_dir(config_home: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    match config_home.filter(|dir| dir.has_root()) {
        Some(dir) => Some(dir.join("autostart")),
        None => home
            .filter(|dir| dir.has_root())
            .map(|dir| dir.join(".config").join("autostart")),
    }
}

/// A sign-in entry at a given location.
#[derive(Debug, Clone)]
pub struct Entry {
    place: Place,
}

#[derive(Debug, Clone)]
enum Place {
    /// A value of a subkey of `HKEY_CURRENT_USER`.
    Registry {
        subkey: String,
        name: String,
        data: String,
    },
    /// A file and its text.
    File { path: PathBuf, text: String },
}

impl Entry {
    /// The value `name` under `subkey` of `HKEY_CURRENT_USER` that starts
    /// `exe` (Windows).
    pub fn registry(subkey: &str, name: &str, exe: &Path) -> io::Result<Entry> {
        Ok(Entry {
            place: Place::Registry {
                subkey: subkey.to_string(),
                name: name.to_string(),
                data: run_command(exe)?,
            },
        })
    }

    /// The LaunchAgent `<folder>/<label>.plist` that starts `program` (macOS).
    pub fn launch_agent(folder: &Path, label: &str, program: &Path) -> io::Result<Entry> {
        Ok(Entry {
            place: Place::File {
                path: folder.join(format!("{label}.plist")),
                text: launch_agent(label, program)?,
            },
        })
    }

    /// The desktop entry `<folder>/wsf-app.desktop` that runs `command`
    /// (Linux).
    pub fn desktop(folder: &Path, command: &Path) -> io::Result<Entry> {
        Ok(Entry {
            place: Place::File {
                path: folder.join(DESKTOP_FILE),
                text: desktop_entry(command)?,
            },
        })
    }

    /// Where the entry lives, for messages.
    pub fn location(&self) -> String {
        match &self.place {
            Place::Registry { subkey, name, .. } => format!(r"HKEY_CURRENT_USER\{subkey}\{name}"),
            Place::File { path, .. } => path.display().to_string(),
        }
    }

    /// Whether the entry exists.
    pub fn is_set(&self) -> io::Result<bool> {
        match &self.place {
            Place::Registry { subkey, name, .. } => registry::exists(subkey, name),
            Place::File { path, .. } => match std::fs::symlink_metadata(path) {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e),
            },
        }
    }

    /// Adds [`TRAY`] to an entry that 0.2.0 or older wrote for this program;
    /// without it a sign-in would open the window. Any other entry stays as it
    /// is: it belongs to another copy, or the user changed it.
    pub fn update(&self) -> io::Result<()> {
        let old = match &self.place {
            Place::Registry { subkey, name, data } => {
                registry::holds(subkey, name, &without_tray(data))?
            }
            Place::File { path, text } => match std::fs::read(path) {
                Ok(found) => found == without_tray(text).as_bytes(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            },
        };
        if old { self.set(true) } else { Ok(()) }
    }

    /// Writes the entry for this copy (`on`) or removes it; removing a
    /// missing entry succeeds.
    pub fn set(&self, on: bool) -> io::Result<()> {
        match (&self.place, on) {
            (Place::Registry { subkey, name, data }, true) => registry::write(subkey, name, data),
            (Place::Registry { subkey, name, .. }, false) => registry::remove(subkey, name),
            (Place::File { path, text }, true) => {
                if let Some(folder) = path.parent() {
                    std::fs::create_dir_all(folder)?;
                }
                std::fs::write(path, text)
            }
            (Place::File { path, .. }, false) => match std::fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        }
    }
}

/// The real entry for the running app: its own path, in the OS's per-user
/// sign-in location.
pub fn app_entry() -> io::Result<Entry> {
    entry_of(&std::env::current_exe()?)
}

/// As [`app_entry`], for the app beside the running program. Fails if there is none.
pub fn entry_of_app_beside() -> io::Result<Entry> {
    let name = format!("wsf-app{}", std::env::consts::EXE_SUFFIX);
    let app = std::env::current_exe()?.with_file_name(name);
    if !app.is_file() {
        let missing = format!("there is no app to start: {} is missing", app.display());
        return Err(io::Error::new(io::ErrorKind::NotFound, missing));
    }
    entry_of(&app)
}

fn entry_of(exe: &Path) -> io::Result<Entry> {
    if cfg!(windows) {
        Entry::registry(RUN_KEY, RUN_VALUE, exe)
    } else if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        let folder = Path::new(&home).join("Library").join("LaunchAgents");
        Entry::launch_agent(&folder, LABEL, exe)
    } else if cfg!(target_os = "linux") {
        let var = |key| std::env::var_os(key).map(PathBuf::from);
        let (config, home) = (var("XDG_CONFIG_HOME"), var("HOME"));
        let folder = autostart_dir(config.as_deref(), home.as_deref()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "neither XDG_CONFIG_HOME nor HOME is set",
            )
        })?;
        let (image, dir) = (var("APPIMAGE"), var("APPDIR"));
        let command = linux_command(exe, image.as_deref(), dir.as_deref());
        Entry::desktop(&folder, command)
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("starting at sign-in on {}", std::env::consts::OS),
        ))
    }
}

#[cfg(windows)]
mod registry {
    use std::io;

    use windows::Win32::Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, ERROR_UNSUPPORTED_TYPE, WIN32_ERROR,
    };
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_ANY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
        RegSetKeyValueW,
    };
    use windows::core::HSTRING;

    fn check(error: WIN32_ERROR) -> io::Result<()> {
        if error == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(error.0 as i32))
        }
    }

    pub fn exists(subkey: &str, name: &str) -> io::Result<bool> {
        // SAFETY: both strings are NUL-terminated HSTRINGs that live through
        // the call; no type, data or size is asked for, so the null pointers
        // are allowed.
        let error = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(subkey),
                &HSTRING::from(name),
                RRF_RT_ANY,
                None,
                None,
                None,
            )
        };
        match error {
            ERROR_FILE_NOT_FOUND => Ok(false),
            error => check(error).map(|()| true),
        }
    }

    /// Whether the value is exactly the text `data`.
    pub fn holds(subkey: &str, name: &str, data: &str) -> io::Result<bool> {
        let want: Vec<u16> = data.encode_utf16().chain([0]).collect();
        // A longer value does not fit, a shorter one leaves zeros.
        let mut found = vec![0u16; want.len()];
        let mut bytes = u32::try_from(found.len() * 2).map_err(io::Error::other)?;
        // SAFETY: both strings are NUL-terminated HSTRINGs and `found` is a
        // buffer of `bytes` bytes; all live through the call.
        let error = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(subkey),
                &HSTRING::from(name),
                RRF_RT_REG_SZ,
                None,
                Some(found.as_mut_ptr().cast()),
                Some(&mut bytes),
            )
        };
        match error {
            ERROR_FILE_NOT_FOUND | ERROR_MORE_DATA | ERROR_UNSUPPORTED_TYPE => Ok(false),
            error => check(error).map(|()| found == want),
        }
    }

    pub fn write(subkey: &str, name: &str, data: &str) -> io::Result<()> {
        let wide: Vec<u16> = data.encode_utf16().chain([0]).collect();
        let bytes = u32::try_from(wide.len() * 2).map_err(io::Error::other)?;
        // SAFETY: `wide` is a NUL-terminated UTF-16 string of `bytes` bytes,
        // as REG_SZ wants, alive through the call; the key and value names
        // are NUL-terminated HSTRINGs. The subkey is created if missing.
        check(unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(subkey),
                &HSTRING::from(name),
                REG_SZ.0,
                Some(wide.as_ptr().cast()),
                bytes,
            )
        })
    }

    pub fn remove(subkey: &str, name: &str) -> io::Result<()> {
        // SAFETY: both strings are NUL-terminated HSTRINGs that live through
        // the call.
        match unsafe {
            RegDeleteKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(subkey),
                &HSTRING::from(name),
            )
        } {
            ERROR_FILE_NOT_FOUND => Ok(()),
            error => check(error),
        }
    }

    /// Deletes a scratch subkey of a test with everything under it.
    #[cfg(test)]
    pub fn delete_tree(subkey: &str) {
        use windows::Win32::System::Registry::RegDeleteTreeW;
        // SAFETY: the subkey name is a NUL-terminated HSTRING that lives
        // through the call.
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(subkey)) };
        // SAFETY: as above. RegDeleteTreeW leaves the emptied key itself.
        let _ = unsafe {
            windows::Win32::System::Registry::RegDeleteKeyW(
                HKEY_CURRENT_USER,
                &HSTRING::from(subkey),
            )
        };
    }
}

#[cfg(not(windows))]
mod registry {
    use std::io;

    fn none() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "the registry exists only on Windows",
        )
    }

    pub fn exists(_: &str, _: &str) -> io::Result<bool> {
        Err(none())
    }

    pub fn holds(_: &str, _: &str, _: &str) -> io::Result<bool> {
        Err(none())
    }

    pub fn write(_: &str, _: &str, _: &str) -> io::Result<()> {
        Err(none())
    }

    pub fn remove(_: &str, _: &str) -> io::Result<()> {
        Err(none())
    }
}

#[cfg(test)]
mod tests;
