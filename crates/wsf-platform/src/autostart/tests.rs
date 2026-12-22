//! The texts against the specifications they follow, and each kind of entry
//! written and removed again at a scratch location; never the real Run key,
//! LaunchAgents or autostart folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

/// A unique name for a scratch location of this test run.
fn scratch_name() -> String {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        "wsf-autostart-test-{}-{nanos}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    )
}

/// A temporary folder, removed when dropped (also when a test fails).
struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        let path = std::env::temp_dir().join(scratch_name());
        fs::create_dir_all(&path).unwrap();
        Temp(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_run_value_is_the_quoted_program_in_the_tray() {
    let exe = Path::new(r"C:\Users\A B\AppData\Local\Workstation Fabric\wsf-app.exe");
    assert_eq!(
        run_command(exe).unwrap(),
        r#""C:\Users\A B\AppData\Local\Workstation Fabric\wsf-app.exe" --tray"#
    );
    // Windows paths cannot hold a quote; one would end the program early.
    assert!(run_command(Path::new(r#"C:\a"b\wsf-app.exe"#)).is_err());
}

#[test]
fn the_launch_agent_starts_the_app_once_at_sign_in() {
    let program = Path::new("/Applications/Workstation Fabric.app/Contents/MacOS/wsf-app");
    assert_eq!(
        launch_agent("workstation-fabric.app", program).unwrap(),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>workstation-fabric.app</string>
	<key>ProgramArguments</key>
	<array>
		<string>/Applications/Workstation Fabric.app/Contents/MacOS/wsf-app</string>
		<string>--tray</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
"#
    );
    // XML's reserved characters in a folder name.
    let odd = launch_agent(LABEL, Path::new("/Users/a/A&B <c> \"d\" 'e'.app/wsf-app")).unwrap();
    assert!(
        odd.contains(
            "<string>/Users/a/A&amp;B &lt;c&gt; &quot;d&quot; &apos;e&apos;.app/wsf-app</string>"
        ),
        "{odd}"
    );
}

#[test]
fn exec_arguments_are_quoted_as_the_desktop_entry_specification_says() {
    // Spaces: quoted in whole.
    assert_eq!(
        exec_arg("/opt/Workstation Fabric/wsf-app"),
        "\"/opt/Workstation Fabric/wsf-app\""
    );
    // `"`, `` ` ``, `$` and `\` get a backslash inside the quotes, and the
    // string escapes double every backslash again: a literal backslash is
    // four. `%` would start a field code.
    assert_eq!(exec_arg(r#"/a$b"c`d\e%f"#), r#""/a\\$b\\"c\\`d\\\\e%%f""#);
    // Characters that only need the quotes.
    assert_eq!(exec_arg("/a;b&c|d'e"), "\"/a;b&c|d'e\"");
    // Control characters as string escapes.
    assert_eq!(exec_arg("/a\tb\nc"), r#""/a\tb\nc""#);
}

#[test]
fn the_desktop_entry_runs_the_command_in_the_tray() {
    assert_eq!(
        desktop_entry(Path::new("/home/a/Apps/Workstation Fabric.AppImage")).unwrap(),
        "[Desktop Entry]\nType=Application\nName=Workstation Fabric\nComment=Runs in the tray.\nExec=\"/home/a/Apps/Workstation Fabric.AppImage\" --tray\nIcon=wsf-app\nTerminal=false\n"
    );
}

#[test]
fn an_appimage_starts_itself_only_when_the_app_runs_inside_it() {
    let exe = Path::new("/tmp/.mount_wsfAbc/usr/bin/wsf-app");
    let image = Path::new("/home/a/wsf.AppImage");
    let dir = Path::new("/tmp/.mount_wsfAbc");
    assert_eq!(linux_command(exe, Some(image), Some(dir)), image);
    // Inherited from another AppImage that started this program.
    let other = Path::new("/tmp/.mount_otherXyz");
    let installed = Path::new("/usr/bin/wsf-app");
    assert_eq!(
        linux_command(installed, Some(image), Some(other)),
        installed
    );
    assert_eq!(linux_command(installed, Some(image), Some(dir)), installed);
    // A look-alike folder is not the mount.
    let look_alike = Path::new("/tmp/.mount_wsfAbcd/usr/bin/wsf-app");
    assert_eq!(
        linux_command(look_alike, Some(image), Some(dir)),
        look_alike
    );
    // One of the two missing, or relative.
    assert_eq!(linux_command(exe, Some(image), None), exe);
    assert_eq!(linux_command(exe, None, Some(dir)), exe);
    assert_eq!(
        linux_command(exe, Some(Path::new("wsf.AppImage")), Some(dir)),
        exe
    );
}

#[test]
fn the_autostart_folder_follows_the_xdg_base_directory_specification() {
    let home = Path::new("/home/a");
    assert_eq!(
        autostart_dir(Some(Path::new("/cfg")), Some(home)),
        Some(PathBuf::from("/cfg/autostart"))
    );
    // Unset, empty or relative: the default under HOME.
    for config in [None, Some(Path::new("")), Some(Path::new("cfg"))] {
        assert_eq!(
            autostart_dir(config, Some(home)),
            Some(PathBuf::from("/home/a/.config/autostart")),
            "{config:?}"
        );
    }
    assert_eq!(autostart_dir(None, None), None);
    assert_eq!(autostart_dir(None, Some(Path::new("relative"))), None);
}

/// Writes, reads and removes `entry`, whose file is `path` with `text`.
fn file_round_trip(entry: &Entry, path: &Path, text: &str) {
    assert!(!entry.is_set().unwrap());
    // Removing a missing entry succeeds.
    entry.set(false).unwrap();
    // Writing creates the folder.
    entry.set(true).unwrap();
    assert!(entry.is_set().unwrap());
    assert_eq!(fs::read_to_string(path).unwrap(), text);
    // Writing again replaces it.
    entry.set(true).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), text);
    entry.set(false).unwrap();
    assert!(!entry.is_set().unwrap());
    assert!(!path.exists());
}

#[test]
fn a_launch_agent_is_written_and_removed_in_its_folder() {
    let temp = Temp::new();
    let folder = temp.0.join("Library").join("LaunchAgents");
    let program = Path::new("/Applications/Workstation Fabric.app/Contents/MacOS/wsf-app");
    let entry = Entry::launch_agent(&folder, LABEL, program).unwrap();
    let path = folder.join("workstation-fabric.app.plist");
    assert_eq!(entry.location(), path.display().to_string());
    file_round_trip(&entry, &path, &launch_agent(LABEL, program).unwrap());
}

#[test]
fn a_desktop_entry_is_written_and_removed_in_its_folder() {
    let temp = Temp::new();
    let folder = temp.0.join(".config").join("autostart");
    let command = Path::new("/usr/bin/wsf-app");
    let entry = Entry::desktop(&folder, command).unwrap();
    let path = folder.join("wsf-app.desktop");
    file_round_trip(&entry, &path, &desktop_entry(command).unwrap());
}

/// `found` in the entry's file, before and after an update.
fn updated(entry: &Entry, path: &Path, found: &str) -> String {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, found).unwrap();
    entry.update().unwrap();
    fs::read_to_string(path).unwrap()
}

/// 0.2.0 wrote entries without an option, which now would open the window at
/// every sign-in.
#[test]
fn an_older_entry_of_this_program_starts_in_the_tray_after_an_update() {
    let temp = Temp::new();
    let program = Path::new("/opt/wsf-app");

    let entry = Entry::desktop(&temp.0, program).unwrap();
    let path = temp.0.join(DESKTOP_FILE);
    // A missing entry stays missing: the switch is off.
    entry.update().unwrap();
    assert!(!entry.is_set().unwrap());
    let old = "[Desktop Entry]\nType=Application\nName=Workstation Fabric\nComment=Runs in the tray.\nExec=\"/opt/wsf-app\"\nIcon=wsf-app\nTerminal=false\n";
    let new = old.replace("wsf-app\"\n", "wsf-app\" --tray\n");
    assert_eq!(updated(&entry, &path, old), new);
    assert_eq!(updated(&entry, &path, &new), new);
    // Another copy's entry, and one the user changed.
    for other in [
        old.replace("/opt", "/home/a"),
        format!("{old}X-GNOME-Autostart-enabled=false\n"),
    ] {
        assert_eq!(updated(&entry, &path, &other), other);
    }

    let entry = Entry::launch_agent(&temp.0, "test", program).unwrap();
    let old = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\">
<dict>
	<key>Label</key>
	<string>test</string>
	<key>ProgramArguments</key>
	<array>
		<string>/opt/wsf-app</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
";
    assert_eq!(
        updated(&entry, &temp.0.join("test.plist"), old),
        old.replace("\t</array>", "\t\t<string>--tray</string>\n\t</array>")
    );
}

/// A scratch subkey of `HKEY_CURRENT_USER\Software`, deleted when dropped.
#[cfg(windows)]
struct ScratchKey(String);

#[cfg(windows)]
impl Drop for ScratchKey {
    fn drop(&mut self) {
        registry::delete_tree(&self.0);
    }
}

/// The data of a value as `reg query` prints it.
#[cfg(windows)]
fn reg_query(subkey: &str, name: &str) -> Option<String> {
    let out = std::process::Command::new("reg")
        .args(["query", &format!(r"HKCU\{subkey}"), "/v", name])
        .output()
        .unwrap();
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text.lines().find(|l| l.trim_start().starts_with(name))?;
    Some(line.split("REG_SZ").nth(1)?.trim().to_string())
}

#[cfg(windows)]
#[test]
fn a_run_value_is_written_and_removed_under_its_subkey() {
    let key = ScratchKey(format!(r"Software\{}", scratch_name()));
    let exe = Path::new(r"C:\Program Files\Workstation Fabric Test\wsf-app.exe");
    let entry = Entry::registry(&key.0, RUN_VALUE, exe).unwrap();
    assert_eq!(
        entry.location(),
        format!(r"HKEY_CURRENT_USER\{}\Workstation Fabric", key.0)
    );
    // Neither the subkey nor the value exists yet.
    assert!(!entry.is_set().unwrap());
    entry.set(false).unwrap();
    entry.set(true).unwrap();
    assert!(entry.is_set().unwrap());
    assert_eq!(
        reg_query(&key.0, RUN_VALUE).as_deref(),
        Some(r#""C:\Program Files\Workstation Fabric Test\wsf-app.exe" --tray"#)
    );
    entry.set(false).unwrap();
    assert!(!entry.is_set().unwrap());
    assert_eq!(reg_query(&key.0, RUN_VALUE), None);
    entry.set(false).unwrap();
}

#[cfg(windows)]
#[test]
fn an_older_run_value_of_this_program_starts_in_the_tray_after_an_update() {
    let key = ScratchKey(format!(r"Software\{}", scratch_name()));
    let entry = Entry::registry(&key.0, RUN_VALUE, Path::new(r"C:\a b\wsf-app.exe")).unwrap();
    // A missing value stays missing: the switch is off.
    entry.update().unwrap();
    assert_eq!(reg_query(&key.0, RUN_VALUE), None);
    let tray = r#""C:\a b\wsf-app.exe" --tray"#;
    for (found, after) in [
        (r#""C:\a b\wsf-app.exe""#, tray),
        (tray, tray),
        // Another copy's value, one with an option of the user, a shorter one.
        (r#""D:\a b\wsf-app.exe""#, r#""D:\a b\wsf-app.exe""#),
        (
            r#""C:\a b\wsf-app.exe" --display 1"#,
            r#""C:\a b\wsf-app.exe" --display 1"#,
        ),
        (r#""C:\a b\wsf-app.ex"#, r#""C:\a b\wsf-app.ex"#),
    ] {
        registry::write(&key.0, RUN_VALUE, found).unwrap();
        entry.update().unwrap();
        assert_eq!(reg_query(&key.0, RUN_VALUE).as_deref(), Some(after));
    }
}
