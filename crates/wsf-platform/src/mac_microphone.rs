//! Installing, updating and removing the macOS virtual microphone (D56): the
//! AudioServerPlugIn bundle that `crates/wsf-microphone` builds and the app
//! carries in its `Contents/Resources`. Only the app does it, when the user
//! clicks, through one administrator prompt of macOS (`osascript`'s
//! `do shell script ... with administrator privileges`); never `wsf` or the
//! service. The script copies the bundle with `ditto` to
//! `/Library/Audio/Plug-Ins/HAL`, makes it root's and writable by nobody else
//! (`ditto` as root keeps the source's owner), or removes it, and restarts
//! `coreaudiod`, which launchd starts again.
//!
//! Where the bundles are, their versions, what the app offers, the script
//! and its quoting are pure functions, compiled and tested on every OS;
//! [`run`] works on macOS only. Nothing from the network or a peer reaches
//! the script: its only variable part is the app's own path.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

pub use crate::microphone_names::{BUNDLE, INSTALL_DIR};

/// What the app offers to do with the plug-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Install,
    /// Replace the installed bundle by the app's, whose version differs.
    Update,
    Remove,
}

impl Change {
    pub fn label(self) -> &'static str {
        match self {
            Change::Install => "Install",
            Change::Update => "Update",
            Change::Remove => "Remove",
        }
    }
}

/// Where `coreaudiod` finds the installed bundle.
pub fn installed() -> PathBuf {
    PathBuf::from(format!("{INSTALL_DIR}/{BUNDLE}"))
}

/// The bundle the app carries, for the program `exe` in its bundle's
/// `Contents/MacOS`.
pub fn bundled(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    Some(contents.join("Resources").join(BUNDLE))
}

/// `CFBundleVersion` from the text of an `Info.plist` in XML, as `xtask`
/// writes it.
pub fn bundle_version(plist: &str) -> Option<String> {
    let rest = plist.split_once("<key>CFBundleVersion</key>")?.1;
    let value = rest.trim_start().strip_prefix("<string>")?;
    let (value, _) = value.split_once("</string>")?;
    Some(value.trim().to_string()).filter(|v| !v.is_empty())
}

/// The version of the bundle at `bundle`: `None` when there is no bundle,
/// an empty string when its version cannot be read.
pub fn version(bundle: &Path) -> Option<String> {
    if !bundle.is_dir() {
        return None;
    }
    let plist = std::fs::read_to_string(bundle.join("Contents").join("Info.plist"));
    Some(
        plist
            .ok()
            .and_then(|text| bundle_version(&text))
            .unwrap_or_default(),
    )
}

/// What the app offers, from the versions of the bundle it carries and of
/// the installed one: Install, Update when they differ, Remove whenever one
/// is installed.
pub fn offers(bundled: Option<&str>, installed: Option<&str>) -> Vec<Change> {
    match (bundled, installed) {
        (Some(_), None) => vec![Change::Install],
        (Some(carried), Some(there)) if carried != there => vec![Change::Update, Change::Remove],
        (_, Some(_)) => vec![Change::Remove],
        (None, None) => Vec::new(),
    }
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.to_string())
}

/// `text` as one word of `/bin/sh`: in single quotes, each `'` as `'\''`.
pub fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// `text` as an AppleScript string literal: in double quotes, `\` and `"`
/// escaped by a backslash.
pub fn applescript_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', r"\\").replace('"', "\\\""))
}

/// The command the prompt runs as root. `source`: the bundle the app
/// carries, an absolute path without control characters; Remove needs none.
pub fn shell_command(change: Change, source: Option<&Path>) -> io::Result<String> {
    let target = shell_quote(&installed().to_string_lossy());
    let restart = "/usr/bin/killall coreaudiod";
    if change == Change::Remove {
        return Ok(format!("/bin/rm -rf {target} && {restart}"));
    }
    let source = source.ok_or_else(|| invalid("this copy of the app carries no plug-in"))?;
    let text = source
        .to_str()
        .ok_or_else(|| invalid("the app's path is not valid Unicode"))?;
    // `has_root`: absolute on macOS, and the same test on every OS.
    if !source.has_root() {
        return Err(invalid("the app's path is not absolute"));
    }
    if text.chars().any(char::is_control) {
        return Err(invalid("the app's path contains a control character"));
    }
    Ok(format!(
        "/bin/mkdir -p {dir} && /bin/rm -rf {target} && /usr/bin/ditto {source} {target} && \
         /usr/sbin/chown -R root:wheel {target} && /bin/chmod -R go-w {target} && {restart}",
        dir = shell_quote(INSTALL_DIR),
        source = shell_quote(text),
    ))
}

/// What macOS's administrator prompt says.
pub const PROMPT: &str = "Workstation Fabric wants to change its virtual microphone.";

/// The AppleScript that runs `command` as root after macOS's administrator
/// prompt.
pub fn applescript(command: &str) -> String {
    format!(
        "do shell script {} with prompt {} with administrator privileges",
        applescript_string(command),
        applescript_string(PROMPT)
    )
}

/// A sentence from what `osascript` printed when it failed: "Cancelled."
/// for the prompt's Cancel (error -128), else the message of the error.
pub fn failure(stderr: &str) -> String {
    let said = stderr.trim();
    if said.ends_with("(-128)") {
        return "Cancelled.".into();
    }
    let message = said
        .split_once("execution error: ")
        .map_or(said, |(_, message)| message)
        .trim();
    match message.is_empty() {
        true => "osascript failed without a message.".into(),
        false => message.to_string(),
    }
}

/// Makes `change` through macOS's administrator prompt and waits for it; the
/// prompt's Cancel and every failure come back as a sentence. `source`: the
/// bundle the app carries (Install and Update). macOS only.
pub fn run(change: Change, source: Option<&Path>) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("the virtual microphone plug-in exists only on macOS".into());
    }
    let command = shell_command(change, source).map_err(|e| format!("{e}."))?;
    let done = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(applescript(&command))
        .output()
        .map_err(|e| format!("Cannot start osascript: {e}."))?;
    match done.status.success() {
        true => Ok(()),
        false => Err(failure(&String::from_utf8_lossy(&done.stderr))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundles_are_in_the_apps_resources_and_in_the_hal_folder() {
        assert_eq!(
            installed(),
            Path::new("/Library/Audio/Plug-Ins/HAL/WorkstationFabricMicrophone.driver")
        );
        let exe = Path::new("/Applications/Workstation Fabric.app/Contents/MacOS/wsf-app");
        assert_eq!(
            bundled(exe),
            Some(PathBuf::from(
                "/Applications/Workstation Fabric.app/Contents/Resources/WorkstationFabricMicrophone.driver"
            ))
        );
        assert_eq!(bundled(Path::new("wsf-app")), None);
    }

    #[test]
    fn the_version_is_the_bundles_cfbundleversion() {
        let plist = "<dict>\n\t<key>CFBundleShortVersionString</key>\n\t<string>9.9.9</string>\n\t<key>CFBundleVersion</key>\n\t<string>1.2.3</string>\n</dict>";
        assert_eq!(bundle_version(plist), Some("1.2.3".into()));
        assert_eq!(
            bundle_version("<key>CFBundleVersion</key><string></string>"),
            None
        );
        assert_eq!(bundle_version("<key>CFBundleVersion</key><true/>"), None);
        assert_eq!(
            bundle_version("<key>CFBundleIdentifier</key><string>x</string>"),
            None
        );

        let dir = std::env::temp_dir().join(format!("wsf-microphone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(version(&dir), None);
        std::fs::create_dir_all(dir.join("Contents")).unwrap();
        // A bundle without a readable version is still installed.
        assert_eq!(version(&dir), Some(String::new()));
        std::fs::write(dir.join("Contents").join("Info.plist"), plist).unwrap();
        assert_eq!(version(&dir), Some("1.2.3".into()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_app_offers_install_update_and_remove_by_version() {
        use Change::*;
        assert_eq!(offers(Some("1.2.3"), None), [Install]);
        assert_eq!(offers(Some("1.2.3"), Some("1.2.3")), [Remove]);
        assert_eq!(offers(Some("1.2.4"), Some("1.2.3")), [Update, Remove]);
        // An older app offers to put its own version back too.
        assert_eq!(offers(Some("1.2.2"), Some("1.2.3")), [Update, Remove]);
        assert_eq!(offers(Some("1.2.3"), Some("")), [Update, Remove]);
        // A copy without the bundle (a development build) can only remove.
        assert_eq!(offers(None, Some("1.2.3")), [Remove]);
        assert!(offers(None, None).is_empty());
        assert_eq!(
            [Install, Update, Remove].map(Change::label),
            ["Install", "Update", "Remove"]
        );
    }

    /// Each path is one shell word inside one AppleScript string, whatever
    /// the app's folder is called.
    #[test]
    fn the_script_quotes_the_path_for_applescript_and_the_shell() {
        let source = Path::new(
            "/Apps/It's \"x\" \\ $HOME `id`.app/Contents/Resources/WorkstationFabricMicrophone.driver",
        );
        let target = "'/Library/Audio/Plug-Ins/HAL/WorkstationFabricMicrophone.driver'";
        let command = shell_command(Change::Install, Some(source)).unwrap();
        assert_eq!(
            command,
            format!(
                "/bin/mkdir -p '/Library/Audio/Plug-Ins/HAL' && /bin/rm -rf {target} && \
                 /usr/bin/ditto '/Apps/It'\\''s \"x\" \\ $HOME `id`.app/Contents/Resources/\
                 WorkstationFabricMicrophone.driver' {target} && /usr/sbin/chown -R root:wheel {target} \
                 && /bin/chmod -R go-w {target} && /usr/bin/killall coreaudiod"
            )
        );
        assert_eq!(
            shell_command(Change::Update, Some(source)).unwrap(),
            command
        );
        assert_eq!(
            shell_command(Change::Remove, None).unwrap(),
            format!("/bin/rm -rf {target} && /usr/bin/killall coreaudiod")
        );
        assert_eq!(
            applescript(r#"/usr/bin/ditto 'It'\''s "x" \' t"#),
            r#"do shell script "/usr/bin/ditto 'It'\\''s \"x\" \\' t" with prompt "Workstation Fabric wants to change its virtual microphone." with administrator privileges"#
        );
        assert_eq!(shell_quote("a'b"), r"'a'\''b'");
        assert_eq!(applescript_string(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn the_script_refuses_paths_it_cannot_quote_safely() {
        for source in [
            "Contents/Resources/WorkstationFabricMicrophone.driver",
            "/Apps/a\nb.app/Contents/Resources/WorkstationFabricMicrophone.driver",
            "/Apps/a\rb.app",
        ] {
            let refused = shell_command(Change::Install, Some(Path::new(source)));
            assert_eq!(
                refused.unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{source:?}"
            );
        }
        assert!(shell_command(Change::Install, None).is_err());
        assert!(shell_command(Change::Update, None).is_err());
    }

    #[test]
    fn a_failed_prompt_says_why_in_a_sentence() {
        assert_eq!(
            failure("40:182: execution error: User canceled. (-128)\n"),
            "Cancelled."
        );
        assert_eq!(
            failure("0:250: execution error: ditto: /x: No such file or directory (1)\n"),
            "ditto: /x: No such file or directory (1)"
        );
        assert_eq!(failure("something else"), "something else");
        assert_eq!(failure("  "), "osascript failed without a message.");
        if !cfg!(target_os = "macos") {
            assert!(run(Change::Remove, None).is_err());
        }
    }
}
