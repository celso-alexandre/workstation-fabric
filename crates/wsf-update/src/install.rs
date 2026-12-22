//! Installing a verified release file over this copy, in two steps so that the caller can stop
//! the background service between them: [`prepare`] finds where this copy lives, downloads and
//! checks the file and unpacks it beside that place; [`apply`] replaces the files. Programs run
//! by their absolute path with an argument list, never through a shell, and nothing ever asks
//! for administrator rights (docs/SECURITY.md, "Updates").

use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{Asset, Feed, Kind, LINUX, LINUX_ARM, MAC, TARGET, Transport, WINDOWS};

/// A program, by its absolute path, and its arguments. Run without a shell.
pub type Argv = (PathBuf, Vec<OsString>);

/// The file that names how a release package installs.
const MARKER: &str = "install-kind";
/// The app bundle, as the release tool names it.
const BUNDLE: &str = "Workstation Fabric.app";
/// The programs a release's app bundle must hold.
const APP_FILES: [&str; 2] = ["Contents/MacOS/wsf", "Contents/MacOS/wsf-app"];
/// How the hidden folder an update unpacks into begins; the version follows.
const UPDATE_FOLDER: &str = ".workstation-fabric-update-";

/// This copy, as an update replaces it.
#[derive(Debug, Clone)]
pub struct Installed {
    pub kind: Kind,
    /// The running executable ([`crate::running_exe`]).
    pub exe: PathBuf,
    /// The `APPIMAGE` variable: the AppImage this copy runs from.
    pub appimage: Option<PathBuf>,
    /// The `APPDIR` variable: where the AppImage's runtime mounted it.
    pub appdir: Option<PathBuf>,
    /// Where release files are downloaded: [`downloads`].
    pub downloads: PathBuf,
}

impl Installed {
    /// The running copy of `kind`, with its node home `home`.
    pub fn this(kind: Kind, home: &Path) -> std::io::Result<Installed> {
        Ok(Installed {
            kind,
            exe: crate::running_exe()?,
            appimage: std::env::var_os("APPIMAGE").map(PathBuf::from),
            appdir: std::env::var_os("APPDIR").map(PathBuf::from),
            downloads: downloads(home),
        })
    }
}

/// `updates` in the node home: where release files are downloaded.
pub fn downloads(home: &Path) -> PathBuf {
    home.join("updates")
}

/// Where the install step replaces this copy, found before anything is downloaded, with what
/// [`prepare`] made ready for it.
#[derive(Debug)]
enum Place {
    /// The saved setup.
    Setup(PathBuf),
    /// The AppImage file and the verified bytes of the new one.
    AppImage { file: PathBuf, bytes: Vec<u8> },
    /// The installed app bundle, and the hidden folder beside it holding the new one.
    Bundle { bundle: PathBuf, unpacked: PathBuf },
    /// The archive's folder, and the hidden folder in it holding the new top folder.
    Root { root: PathBuf, unpacked: PathBuf },
}

/// A release file that passed its checks, ready to replace this copy. Dropping it removes the
/// folder it was unpacked into.
#[derive(Debug)]
pub struct Ready {
    kind: Kind,
    version: String,
    place: Place,
}

impl Ready {
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    fn unpacked(&self) -> Option<&Path> {
        match &self.place {
            Place::Bundle { unpacked, .. } | Place::Root { unpacked, .. } => Some(unpacked),
            Place::Setup(_) | Place::AppImage { .. } => None,
        }
    }
}

impl Drop for Ready {
    fn drop(&mut self) {
        if let Some(unpacked) = self.unpacked() {
            let _ = remove(unpacked);
        }
    }
}

/// What installing did.
#[derive(Debug)]
pub struct Done {
    /// What happened and what comes next, for people.
    pub text: String,
    /// The caller should exit now: a setup runs on its own, or the app starts its new copy.
    pub exit: bool,
    /// What starts the new app, and the folder to start it in, when the app asked; started
    /// with [`start`] after the caller released its app lock.
    pub relaunch: Option<(Argv, PathBuf)>,
}

/// Gets the release `feed` names ready to replace `this` copy: finds the place first, then
/// downloads the file, returned only once it passed [`crate::verify`] with `public_key`, saves
/// it in `<downloads>/<version>/` and, for an app bundle or an archive, unpacks it into a new
/// hidden folder beside the place and requires its files. Nothing outside `<downloads>` and
/// that folder is touched.
pub fn prepare<T: Transport + ?Sized>(
    transport: &T,
    feed: &Feed,
    this: &Installed,
    public_key: &str,
) -> Result<Ready, String> {
    prepare_for(TARGET, transport, feed, this, public_key)
}

/// [`prepare`] for a copy built for `target`.
fn prepare_for<T: Transport + ?Sized>(
    target: &str,
    transport: &T,
    feed: &Feed,
    this: &Installed,
    public_key: &str,
) -> Result<Ready, String> {
    // ponytail: no lock against two installs at once (the app and `wsf update`); the later
    // rename or setup wins, or fails. The callers' home lock covers the service only.
    let (kind, version) = (this.kind, &feed.version);
    let name = match crate::asset(kind, target, version)? {
        Asset::Download { name } => name,
        Asset::Notice {
            manager,
            url,
            command,
            ..
        } => {
            return Err(format!(
                "{manager} manages this copy: download {url} and install it with `{command}`"
            ));
        }
    };
    enum Found {
        Setup,
        AppImage(PathBuf),
        Bundle(PathBuf),
        Root(PathBuf),
    }
    let found = match kind {
        Kind::Nsis => Found::Setup,
        Kind::AppImage => Found::AppImage(appimage_file(
            this.appimage.as_deref(),
            this.appdir.as_deref(),
            &this.exe,
        )?),
        Kind::App => Found::Bundle(app_bundle(&this.exe)?),
        Kind::Archive => {
            let root = archive_root(&this.exe)?;
            own_folder(&root, target)?;
            Found::Root(root)
        }
        Kind::Deb | Kind::Rpm | Kind::Pacman => {
            return Err(format!("there is no {} to install", kind.title()));
        }
    };
    let bytes = crate::download(transport, feed, &name, public_key)?;
    let place = match found {
        Found::Setup => Place::Setup(save(&this.downloads, version, &name, &bytes)?),
        Found::AppImage(file) => Place::AppImage { file, bytes },
        Found::Bundle(bundle) => {
            let parent = bundle.parent().unwrap_or(&bundle).to_path_buf();
            let file = save(&this.downloads, version, &name, &bytes)?;
            let unpacked = unpack(&file, version, &parent)?;
            Place::Bundle { bundle, unpacked }
        }
        Found::Root(root) => {
            let file = save(&this.downloads, version, &name, &bytes)?;
            let unpacked = unpack(&file, version, &root)?;
            Place::Root { root, unpacked }
        }
    };
    let ready = Ready {
        kind,
        version: version.clone(),
        place,
    };
    // A failure here drops `ready`, which removes the unpacked folder.
    match &ready.place {
        Place::Bundle { unpacked, .. } => require(&unpacked.join(BUNDLE), &APP_FILES)?,
        Place::Root { unpacked, .. } => {
            require(
                &top_folder(unpacked, version, target),
                archive_files(target),
            )?;
        }
        Place::Setup(_) | Place::AppImage { .. } => {}
    }
    Ok(ready)
}

/// The top folder of an unpacked archive of `version` for `target`.
fn top_folder(unpacked: &Path, version: &str, target: &str) -> PathBuf {
    unpacked.join(format!("workstation-fabric-{version}-{target}"))
}

/// Replaces this copy with what `ready` holds. `from_app` is true when the app asked, and
/// `app_args` are the arguments the app was started with (none from the CLI): the setup then
/// starts the app again itself (`/R`) when there are none, and for the other kinds
/// [`Done::relaunch`] says what starts the new app with them.
pub fn apply(ready: Ready, from_app: bool, app_args: &[OsString]) -> Result<Done, String> {
    let version = ready.version.clone();
    let (replaced, relaunch_path, folder) = match &ready.place {
        Place::Setup(setup) => {
            let dir = setup.parent().unwrap_or(setup);
            start(&setup_command(setup, from_app, app_args), dir)?;
            let then = match (from_app, app_args.is_empty()) {
                (true, true) => "then starts the app again",
                // `/R` cannot pass the app's arguments.
                (true, false) => {
                    "it does not start the app again: start it again with the same options"
                }
                (false, _) => "then run wsf again",
            };
            return Ok(Done {
                text: format!(
                    "The setup of Workstation Fabric {version} runs on its own now: it closes the \
                     app and replaces Workstation Fabric; {then}."
                ),
                exit: true,
                relaunch: None,
            });
        }
        Place::AppImage { file, bytes } => {
            replace_file(file, bytes)?;
            let parent = file.parent().unwrap_or(file).to_path_buf();
            (file.clone(), file.clone(), parent)
        }
        Place::Bundle { bundle, unpacked } => {
            let parent = bundle.parent().unwrap_or(bundle).to_path_buf();
            let name = bundle
                .file_name()
                .ok_or_else(|| format!("{} is not an app bundle", bundle.display()))?
                .to_os_string();
            let new = unpacked.join(BUNDLE);
            // The installed bundle keeps its name, whatever the user renamed it to.
            if name != BUNDLE {
                std::fs::rename(&new, unpacked.join(&name)).map_err(|e| written(&new, &e))?;
            }
            swap(&parent, unpacked, std::slice::from_ref(&name))?;
            // Nothing runs from the old bundle any more that needs its files.
            let _ = remove(&parent.join(aside(&name)));
            (bundle.clone(), bundle.clone(), parent)
        }
        Place::Root { root, unpacked } => {
            let top = top_folder(unpacked, &version, TARGET);
            own_folder(root, TARGET)?;
            let mut names = names(&top)?;
            names.sort();
            swap(root, &top, &names)?;
            (root.clone(), root.clone(), root.clone())
        }
    };
    let kind = ready.kind;
    // Removes the unpacked folder.
    drop(ready);
    let text = format!(
        "Replaced Workstation Fabric in {} with version {version}.",
        replaced.display()
    );
    if !from_app {
        return Ok(Done {
            text: format!("{text} Run wsf again to use it."),
            exit: false,
            relaunch: None,
        });
    }
    Ok(Done {
        text,
        exit: true,
        relaunch: relaunch_command(kind, TARGET, &relaunch_path, app_args)
            .map(|argv| (argv, folder)),
    })
}

/// The NSIS setup, passive (a progress bar, no questions; it closes a running app), with `/NS`,
/// so that it does not create a shortcut the user removed, and with `/R`, which starts the app
/// again, only when the app asked and was started without arguments: `/R` cannot pass them.
pub fn setup_command(setup: &Path, from_app: bool, app_args: &[OsString]) -> Argv {
    let mut args = vec![OsString::from("/P"), "/NS".into()];
    if from_app && app_args.is_empty() {
        args.push("/R".into());
    }
    (setup.to_path_buf(), args)
}

/// The system's `tar` unpacking `archive` (a `.zip` or a `.tar.gz`) into `into`, the files
/// owned by whoever runs it, never by the owner the archive names.
pub fn tar_command(tar: &Path, archive: &Path, into: &Path) -> Argv {
    let args = [
        "--no-same-owner".into(),
        "-xf".into(),
        archive.into(),
        "-C".into(),
        into.into(),
    ];
    (tar.to_path_buf(), args.into())
}

/// What starts the new app of a copy of `kind` after its files were replaced in `path`, with
/// `app_args`, the arguments the running app was started with (`--home`, `--display`, ...): the
/// AppImage file, the app bundle through `open` (`--args` only when there are any), or the
/// archive's app in `path`, its folder. The ARM Linux archive has no app.
pub fn relaunch_command(
    kind: Kind,
    target: &str,
    path: &Path,
    app_args: &[OsString],
) -> Option<Argv> {
    let open = |bundle: PathBuf| {
        let mut args = vec!["-n".into(), bundle.into_os_string()];
        if !app_args.is_empty() {
            args.push("--args".into());
            args.extend_from_slice(app_args);
        }
        (PathBuf::from("/usr/bin/open"), args)
    };
    let direct = |program: PathBuf| (program, app_args.to_vec());
    match (kind, target) {
        (Kind::AppImage, _) => Some(direct(path.to_path_buf())),
        (Kind::App, _) => Some(open(path.to_path_buf())),
        (Kind::Archive, MAC) => Some(open(path.join(BUNDLE))),
        (Kind::Archive, WINDOWS) => Some(direct(path.join("wsf-app.exe"))),
        (Kind::Archive, LINUX) => Some(direct(path.join("wsf-app"))),
        _ => None,
    }
}

/// The names in `dir`.
fn names(dir: &Path) -> Result<Vec<OsString>, String> {
    std::fs::read_dir(dir)
        .and_then(|d| d.map(|e| e.map(|e| e.file_name())).collect())
        .map_err(|e: std::io::Error| format!("{}: {e}", dir.display()))
}

/// Whether `name` is the top folder of a release archive for `target`,
/// `workstation-fabric-<version>-<target>`, of any plain version: it keeps that name after
/// updates.
fn archive_folder_name(name: &str, target: &str) -> bool {
    // Finder's Archive Utility adds " 2", " 3"... when the folder exists already.
    let name = match name.rsplit_once(' ') {
        Some((base, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => base,
        _ => name,
    };
    name.strip_prefix("workstation-fabric-")
        .and_then(|rest| rest.strip_suffix(target))
        .and_then(|rest| rest.strip_suffix('-'))
        .is_some_and(|version| crate::plain_version(version).is_some())
}

/// Fails unless `root`, an archive's folder, is still the archive's own top folder: an update
/// swaps in every name of the new release, which in a shared folder (the archive's contents
/// moved into Downloads or `~/bin`) would take over files of the same names.
fn own_folder(root: &Path, target: &str) -> Result<(), String> {
    let name = root.file_name().and_then(OsStr::to_str).unwrap_or_default();
    if archive_folder_name(name, target) {
        return Ok(());
    }
    Err(format!(
        "{} is not the archive's own folder (workstation-fabric-<version>-{target}): updates \
         replace files only there, so that files of the same names elsewhere are never taken \
         over. Keep the folder the archive unpacked into, or install the new version yourself; \
         nothing was replaced",
        root.display()
    ))
}

/// `%SystemRoot%\System32`, absolute so that `PATH` cannot redirect a program.
fn system32() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
}

/// The system's `tar`: bsdtar in System32 on Windows, which also reads zip files.
fn tar() -> PathBuf {
    if cfg!(windows) {
        system32().join("tar.exe")
    } else if Path::new("/usr/bin/tar").is_file() {
        PathBuf::from("/usr/bin/tar")
    } else {
        PathBuf::from("/bin/tar")
    }
}

/// What the top folder of a release archive for `target` holds at least: the programs the
/// release tool (`TARGETS` in crates/xtask) puts in it, and its markers.
fn archive_files(target: &str) -> &'static [&'static str] {
    match target {
        WINDOWS => &["wsf.exe", "wsf-app.exe", MARKER],
        LINUX => &["wsf", "wsf-app", MARKER],
        LINUX_ARM => &["wsf", MARKER],
        MAC => &[
            "wsf",
            "Workstation Fabric.app/Contents/MacOS/wsf",
            "Workstation Fabric.app/Contents/MacOS/wsf-app",
            "Workstation Fabric.app/Contents/Resources/install-kind",
            MARKER,
        ],
        _ => &[],
    }
}

/// Fails unless each of `files` is a file in `dir`.
fn require(dir: &Path, files: &[&str]) -> Result<(), String> {
    match files.iter().find(|f| !dir.join(f).is_file()) {
        Some(f) => Err(format!("the release file has no {f}; nothing was replaced")),
        None => Ok(()),
    }
}

/// The AppImage to replace: `APPIMAGE`, which the AppImage's runtime sets, naming an existing
/// regular file by its absolute path. Every program started from an AppImage inherits its
/// `APPIMAGE`, so it counts only when the running executable `exe` lies under `APPDIR`, the
/// absolute folder the same runtime mounted the AppImage on.
pub fn appimage_file(
    appimage: Option<&Path>,
    appdir: Option<&Path>,
    exe: &Path,
) -> Result<PathBuf, String> {
    let path = appimage
        .filter(|p| p.is_absolute())
        .ok_or("APPIMAGE does not name this AppImage: run Workstation Fabric from its AppImage")?;
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if !appdir.is_some_and(|d| d.is_absolute() && real(exe).starts_with(real(d))) {
        return Err(format!(
            "this program does not run from the mounted AppImage (APPDIR), so {} may belong to \
             another program and is not replaced: run Workstation Fabric from its own AppImage",
            path.display()
        ));
    }
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(path.to_path_buf()),
        _ => Err(format!("{} is not an AppImage file", path.display())),
    }
}

/// The `.app` bundle the running executable sits in: `<bundle>/Contents/MacOS/<exe>`.
pub fn app_bundle(exe: &Path) -> Result<PathBuf, String> {
    let macos = exe
        .parent()
        .filter(|d| d.file_name() == Some(OsStr::new("MacOS")));
    let contents = macos
        .and_then(Path::parent)
        .filter(|d| d.file_name() == Some(OsStr::new("Contents")));
    contents
        .and_then(Path::parent)
        .filter(|b| b.extension() == Some(OsStr::new("app")))
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("{} is not inside an app bundle", exe.display()))
}

/// The folder a release archive was unpacked into: the one holding its marker. That is the
/// executable's own folder, or, for a program of the macOS archive's app bundle, which runs from
/// `Workstation Fabric.app/Contents/MacOS`, the folder holding the bundle.
pub fn archive_root(exe: &Path) -> Result<PathBuf, String> {
    let dir = exe.parent().ok_or(crate::NOT_FROM_A_RELEASE)?;
    let root = if dir.ends_with(Path::new(BUNDLE).join("Contents/MacOS")) {
        dir.ancestors().nth(3)
    } else {
        Some(dir)
    };
    root.filter(|r| r.join(MARKER).is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("no archive's {} beside {}", MARKER, exe.display()))
}

/// `<name>.old`: where the current file waits while it is replaced.
fn aside(name: &OsStr) -> OsString {
    let mut old = name.to_os_string();
    old.push(".old");
    old
}

/// Removes a file or a folder, if it is there. A link is removed, never followed.
fn remove(path: &Path) -> std::io::Result<()> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Creates `dir` as a new folder, mode 0700 on unix, after its parents. Whatever already has
/// its name, a folder or a link planted there, is an error, never followed. A folder the user
/// cannot write says so.
fn create_private(dir: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    if let Some(parent) = dir.parent() {
        builder
            .recursive(true)
            .create(parent)
            .map_err(|e| written(parent, &e))?;
    }
    builder
        .recursive(false)
        .create(dir)
        .map_err(|e| written(dir, &e))
}

fn written(path: &Path, e: &std::io::Error) -> String {
    let folder = path.parent().unwrap_or(path).display();
    match e.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => format!(
            "cannot write to {folder}, and Workstation Fabric never asks for administrator \
             rights; install the new version yourself, or move Workstation Fabric to a folder \
             you can write"
        ),
        _ => format!("{}: {e}", path.display()),
    }
}

/// Moves each entry of `new` named in `names` into `root`: a stale `<name>.old` is removed, the
/// current `<name>` becomes `<name>.old` (Windows allows that for a running program), and the
/// new one moves in. On any failure the steps done are undone in reverse.
pub fn swap(root: &Path, new: &Path, names: &[OsString]) -> Result<(), String> {
    swap_with(root, new, names, &mut |from, to| std::fs::rename(from, to))
}

/// [`swap`] with `mv` for every rename, so tests can make one fail.
fn swap_with(
    root: &Path,
    new: &Path,
    names: &[OsString],
    mv: &mut dyn FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), String> {
    // (name, whether the current one was set aside, whether the new one moved in)
    let mut done: Vec<(&OsStr, bool, bool)> = Vec::new();
    let mut failed = None;
    for name in names {
        let (current, old) = (root.join(name), root.join(aside(name)));
        // On Windows a copy from before the last update that still runs keeps it.
        if let Err(e) = remove(&old) {
            failed = Some(format!(
                "{} is still in use ({e}): close every Workstation Fabric window and command, \
                 then try again",
                old.display()
            ));
            break;
        }
        let present = current.symlink_metadata().is_ok();
        if present && let Err(e) = mv(&current, &old) {
            failed = Some(written(&current, &e));
            break;
        }
        done.push((name, present, false));
        if let Err(e) = mv(&new.join(name), &current) {
            failed = Some(written(&current, &e));
            break;
        }
        if let Some(last) = done.last_mut() {
            last.2 = true;
        }
    }
    let Some(why) = failed else {
        return Ok(());
    };
    let mut stuck = Vec::new();
    for (name, present, moved) in done.into_iter().rev() {
        let current = root.join(name);
        let back = (!moved || mv(&current, &new.join(name)).is_ok())
            && (!present || mv(&root.join(aside(name)), &current).is_ok());
        if !back {
            stuck.push(current.display().to_string());
        }
    }
    Err(if stuck.is_empty() {
        format!("{why}; every file was put back")
    } else {
        format!(
            "{why}; could not put back {}: the old ones end in .old",
            stuck.join(", ")
        )
    })
}

/// Replaces the file `target` with `bytes`: written beside it as a new hidden file (whatever had
/// that name is removed first, so a link there is never followed) with its permissions, then
/// renamed over it.
pub fn replace_file(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(format!("{} is not a file", target.display()));
    };
    let permissions = std::fs::metadata(target)
        .map_err(|e| format!("{}: {e}", target.display()))?
        .permissions();
    let mut hidden = OsString::from(".");
    hidden.push(name);
    hidden.push(".update");
    let new = dir.join(hidden);
    remove(&new).map_err(|e| written(&new, &e))?;
    let result = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&new)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.set_permissions(permissions)?;
            // On disk before it takes the old file's name.
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&new, target))
        .map_err(|e| written(&new, &e));
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    result
}

/// The command `run` runs: `argv` without standard input or a console window. On unix its
/// `PATH` is `/usr/bin:/bin`, so that GNU tar finds the system's `gzip`, not one earlier in the
/// user's `PATH`.
fn command(argv: &Argv) -> Command {
    let (program, args) = argv;
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    #[cfg(unix)]
    command.env("PATH", "/usr/bin:/bin");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
    command
}

/// Runs `argv` to its end, without a shell, a console window or standard input.
fn run(argv: &Argv) -> Result<(), String> {
    let program = &argv.0;
    if !program.is_absolute() {
        return Err(format!("{} is not an absolute path", program.display()));
    }
    let out = command(argv)
        .output()
        .map_err(|e| format!("could not run {}: {e}", program.display()))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let said = crate::quote(said.lines().next().unwrap_or_default());
    Err(format!(
        "{} failed ({}): {said}",
        program.display(),
        out.status
    ))
}

/// Starts `argv` on its own in `dir`, without a shell or standard streams, and does not wait
/// for it.
pub fn start(argv: &Argv, dir: &Path) -> Result<(), String> {
    let (program, args) = argv;
    if !program.is_absolute() {
        return Err(format!("{} is not an absolute path", program.display()));
    }
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0000_0208); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    command
        .spawn()
        .map(drop)
        .map_err(|e| format!("could not start {}: {e}", program.display()))
}

/// Saves the verified `bytes` of release file `name` as `<downloads>/<version>/<name>`, after
/// removing the version folders earlier updates left there (a setup that still runs keeps its
/// file).
fn save(downloads: &Path, version: &str, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    for entry in std::fs::read_dir(downloads).into_iter().flatten().flatten() {
        if entry
            .file_name()
            .to_str()
            .and_then(crate::plain_version)
            .is_some()
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let dir = downloads.join(version);
    create_private(&dir)?;
    let file = dir.join(name);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(|e| written(&file, &e))?;
    Ok(file)
}

/// Unpacks the release file `file` with the system's `tar` into a new hidden folder in
/// `beside`, which it returns.
fn unpack(file: &Path, version: &str, beside: &Path) -> Result<PathBuf, String> {
    let into = beside.join(format!("{UPDATE_FOLDER}{version}"));
    remove(&into).map_err(|e| written(&into, &e))?;
    create_private(&into)?;
    let unpacked = run(&tar_command(&tar(), file, &into));
    if unpacked.is_err() {
        let _ = remove(&into);
    }
    unpacked.map(|()| into)
}

#[cfg(test)]
mod tests;
