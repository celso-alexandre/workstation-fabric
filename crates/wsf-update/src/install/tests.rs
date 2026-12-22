use super::*;
use crate::tests::{ASSET, GOOD, PACKAGE, Script, feed_of, key, ok, temp_dir};
use crate::{Cap, Response};

fn args(argv: &Argv) -> Vec<String> {
    argv.1
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

/// `files` as (path, content) under `dir`, folders made as needed.
fn fill(dir: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// Every file under `dir`, relative with `/`, with its content.
fn contents(dir: &Path) -> Vec<(String, String)> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let name = format!("{prefix}{}", e.file_name().to_string_lossy());
            if e.path().is_dir() {
                walk(&e.path(), &format!("{name}/"), out);
            } else {
                out.push((name, std::fs::read_to_string(e.path()).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, "", &mut out);
    out.sort();
    out
}

fn s(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

/// A transport that must never be asked.
struct Nobody;

impl Transport for Nobody {
    fn get(&self, url: &str, _: Cap) -> Result<Response, String> {
        panic!("asked {url} before the place was found");
    }
}

#[test]
fn each_program_is_run_by_its_absolute_path_with_fixed_arguments() {
    let dir = temp_dir("argv");
    let file = |name: &str| dir.join(name);

    // Only the app asks the setup to start it again; `/NS`: a passive setup would otherwise
    // put back a shortcut the user removed.
    let setup = file("workstation-fabric_0.2.0_x64-setup.exe");
    let cli = setup_command(&setup, false, &[]);
    assert_eq!(cli.0, setup);
    assert_eq!(args(&cli), ["/P", "/NS"]);
    assert_eq!(args(&setup_command(&setup, true, &[])), ["/P", "/NS", "/R"]);
    // `/R` cannot pass the app's arguments: an app started with `--home` must not come back on
    // the default home.
    let started_with = [OsString::from("--home"), OsString::from("D:\\nodeB")];
    assert_eq!(
        args(&setup_command(&setup, true, &started_with)),
        ["/P", "/NS"]
    );

    let archive = file("workstation-fabric-0.2.0-x86_64-pc-windows-msvc.zip");
    let (tar_program, a) = tar_command(&tar(), &archive, &file("into"));
    assert!(tar_program.is_absolute(), "{}", tar_program.display());
    if cfg!(windows) {
        assert!(tar_program.ends_with("System32/tar.exe"));
        assert!(system32().is_absolute());
    } else {
        assert!(tar_program == Path::new("/usr/bin/tar") || tar_program == Path::new("/bin/tar"));
    }
    // Unpacking as root must not hand the files to the owner the archive names.
    assert_eq!(
        a,
        [
            OsString::from("--no-same-owner"),
            "-xf".into(),
            archive.into(),
            "-C".into(),
            file("into").into()
        ]
    );

    let open = |path: PathBuf| {
        Some((
            PathBuf::from("/usr/bin/open"),
            vec![OsString::from("-n"), path.into()],
        ))
    };
    let root = file("workstation-fabric-0.2.0");
    let image = file("workstation-fabric_0.2.0_amd64.AppImage");
    let bundle = file("Workstation Fabric.app");
    for (kind, target, path, want) in [
        (
            Kind::AppImage,
            LINUX,
            image.clone(),
            Some((image.clone(), Vec::new())),
        ),
        (Kind::App, MAC, bundle.clone(), open(bundle.clone())),
        (
            Kind::Archive,
            MAC,
            root.clone(),
            open(root.join("Workstation Fabric.app")),
        ),
        (
            Kind::Archive,
            WINDOWS,
            root.clone(),
            Some((root.join("wsf-app.exe"), Vec::new())),
        ),
        (
            Kind::Archive,
            LINUX,
            root.clone(),
            Some((root.join("wsf-app"), Vec::new())),
        ),
        // ARM Linux has no app; the setup starts the app itself; apt owns the `.deb`.
        (Kind::Archive, LINUX_ARM, root.clone(), None),
        (Kind::Nsis, WINDOWS, root.clone(), None),
        (Kind::Deb, LINUX, root.clone(), None),
        (Kind::Rpm, LINUX, root.clone(), None),
        (Kind::Pacman, LINUX, root.clone(), None),
    ] {
        let got = relaunch_command(kind, target, &path, &[]);
        if let Some((program, _)) = &got {
            // `/usr/bin/open` has no drive, so Windows calls it relative; macOS does not.
            assert!(program.has_root(), "{kind:?}");
        }
        assert_eq!(got, want, "{kind:?} on {target}");
    }
    // The new app gets the arguments the old one was started with.
    let with: Vec<OsString> = ["--home", "/nodeB", "--no-focus"]
        .map(OsString::from)
        .into();
    let open_with = |bundle: PathBuf| {
        let mut a = vec![OsString::from("-n"), bundle.into()];
        a.push("--args".into());
        a.extend(with.iter().cloned());
        Some((PathBuf::from("/usr/bin/open"), a))
    };
    for (kind, target, path, want) in [
        (
            Kind::AppImage,
            LINUX,
            image.clone(),
            Some((image.clone(), with.clone())),
        ),
        (Kind::App, MAC, bundle.clone(), open_with(bundle.clone())),
        (
            Kind::Archive,
            MAC,
            root.clone(),
            open_with(root.join("Workstation Fabric.app")),
        ),
        (
            Kind::Archive,
            WINDOWS,
            root.clone(),
            Some((root.join("wsf-app.exe"), with.clone())),
        ),
        (
            Kind::Archive,
            LINUX,
            root.clone(),
            Some((root.join("wsf-app"), with.clone())),
        ),
    ] {
        assert_eq!(
            relaunch_command(kind, target, &path, &with),
            want,
            "{kind:?} on {target}"
        );
    }

    // A program found through PATH is never run. Names that no system has, so a broken guard
    // fails to start rather than runs anything.
    for relative in [
        PathBuf::from("wsf-test-no-such-program.exe"),
        PathBuf::from("bin/wsf-test-no-such-program"),
    ] {
        let argv = (relative, Vec::new());
        assert!(run(&argv).unwrap_err().contains("not an absolute path"));
        assert!(
            start(&argv, &dir)
                .unwrap_err()
                .contains("not an absolute path")
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_swap_replaces_each_entry_and_undoes_everything_on_a_failure() {
    let old = [
        ("wsf.exe", "old cli"),
        ("wsf.exe.old", "stale"),
        ("Workstation Fabric.app/inside", "old app"),
        ("notes.txt", "the user's"),
    ];
    let new = [
        ("wsf.exe", "new cli"),
        ("Workstation Fabric.app/inside", "new app"),
        ("install-kind", "archive\n"),
    ];
    let names: Vec<OsString> = {
        let mut n: Vec<OsString> = ["wsf.exe", "Workstation Fabric.app", "install-kind"]
            .map(OsString::from)
            .into();
        n.sort();
        n
    };
    let setup = |tag: &str| {
        let dir = temp_dir(tag);
        let (root, top) = (dir.join("root"), dir.join("top"));
        fill(&root, &old);
        fill(&top, &new);
        (dir, root, top)
    };

    let (dir, root, top) = setup("swap");
    swap(&root, &top, &names).unwrap();
    assert_eq!(
        contents(&root),
        [
            s("Workstation Fabric.app.old/inside", "old app"),
            s("Workstation Fabric.app/inside", "new app"),
            s("install-kind", "archive\n"),
            s("notes.txt", "the user's"),
            s("wsf.exe", "new cli"),
            s("wsf.exe.old", "old cli"),
        ]
    );
    assert!(contents(&top).is_empty());
    // The next update removes what the last one set aside.
    fill(&top, &[("wsf.exe", "newest cli")]);
    swap(&root, &top, &["wsf.exe".into()]).unwrap();
    assert!(contents(&root).contains(&s("wsf.exe.old", "new cli")));

    // On Windows a copy from before the last update that still runs keeps its `.old`: a running
    // program cannot be deleted, as a file opened without sharing cannot.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        fill(&top, &[("wsf.exe", "next cli")]);
        let before = contents(&root);
        let running = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(root.join("wsf.exe.old"))
            .unwrap();
        let e = swap(&root, &top, &["wsf.exe".into()]).unwrap_err();
        drop(running);
        assert!(
            e.contains("wsf.exe.old is still in use")
                && e.contains("close every Workstation Fabric window and command, then try again"),
            "{e}"
        );
        assert!(!e.contains("cannot write"), "{e}");
        assert_eq!(contents(&root), before);
    }
    std::fs::remove_dir_all(&dir).unwrap();

    // Five renames (set aside and move in for the two present entries, move in for the
    // marker): each one failing leaves both folders as they were, but for the stale copy,
    // which is gone once its entry was reached.
    let order: Vec<String> = names
        .iter()
        .map(|n| n.to_string_lossy().into_owned())
        .collect();
    assert_eq!(order, ["Workstation Fabric.app", "install-kind", "wsf.exe"]);
    for fail in 1..=5 {
        let (dir, root, top) = setup("swap-fail");
        let mut calls = 0;
        let e = swap_with(&root, &top, &names, &mut |from, to| {
            calls += 1;
            if calls == fail {
                return Err(std::io::Error::other("injected"));
            }
            std::fs::rename(from, to)
        })
        .unwrap_err();
        assert!(e.ends_with("every file was put back"), "{fail}: {e}");
        // `wsf.exe` is reached with rename 4.
        let mut want: Vec<_> = old
            .iter()
            .filter(|(n, _)| *n != "wsf.exe.old" || fail < 4)
            .map(|(n, t)| s(n, t))
            .collect();
        want.sort();
        assert_eq!(contents(&root), want, "rename {fail} failed");
        let mut back: Vec<_> = new.iter().map(|(n, t)| s(n, t)).collect();
        back.sort();
        assert_eq!(contents(&top), back, "rename {fail} failed");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn only_its_own_appimage_is_replaced_in_place_with_its_permissions() {
    let dir = temp_dir("appimage");
    let file = dir.join("workstation-fabric_0.1.0_amd64.AppImage");
    std::fs::write(&file, "old").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o750)).unwrap();
    }
    // The runtime mounts the AppImage on APPDIR, and the program runs from inside it.
    let mnt = dir.join("tmp");
    let program = |path: &str| {
        let path = mnt.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        path
    };
    let (mount, exe) = (
        mnt.join(".mount_wsf"),
        program(".mount_wsf/usr/bin/wsf-app"),
    );
    assert_eq!(
        appimage_file(Some(&file), Some(&mount), &exe),
        Ok(file.clone())
    );

    // Started from a terminal another AppImage opened, an extracted copy inherits that one's
    // APPIMAGE and APPDIR, or the APPIMAGE alone.
    let other = dir.join("Other.AppImage");
    std::fs::write(&other, "another program").unwrap();
    program(".mount_other/AppRun");
    program(".mount_ws/AppRun");
    let extracted = program("squashfs-root/usr/bin/wsf-app");
    for (appdir, exe) in [
        (Some(mnt.join(".mount_other")), &extracted),
        (None, &extracted),
        (None, &exe),
        (Some(PathBuf::from(".mount_wsf")), &exe),
        // A folder whose name only starts the same does not hold it.
        (Some(mnt.join(".mount_ws")), &exe),
    ] {
        let e = appimage_file(Some(&other), appdir.as_deref(), exe).unwrap_err();
        assert!(
            e.contains("run Workstation Fabric from its own AppImage"),
            "{appdir:?}: {e}"
        );
    }
    assert_eq!(std::fs::read(&other).unwrap(), b"another program");

    // A file left where the new one is written is replaced; a link there is not followed.
    let temporary = dir.join(".workstation-fabric_0.1.0_amd64.AppImage.update");
    std::fs::write(&temporary, "left by an update that failed").unwrap();
    #[cfg(unix)]
    {
        std::fs::remove_file(&temporary).unwrap();
        std::os::unix::fs::symlink(&other, &temporary).unwrap();
    }
    replace_file(&file, b"new").unwrap();
    assert_eq!(std::fs::read(&other).unwrap(), b"another program");
    assert!(file.symlink_metadata().unwrap().is_file());
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o750);
    }
    assert!(!temporary.exists(), "no temporary file is left");

    for wrong in [
        None,
        Some(PathBuf::from("wsf.AppImage")),
        // Relative to the working folder, where a file of that name exists.
        Some(PathBuf::from("Cargo.toml")),
        Some(dir.clone()),
        Some(dir.join("missing.AppImage")),
    ] {
        let found = appimage_file(wrong.as_deref(), Some(&mount), &exe);
        assert!(found.is_err(), "{wrong:?}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_install_folders_are_found_from_the_running_executable() {
    let dir = temp_dir("folders");
    let root = dir.join("workstation-fabric-0.1.0-aarch64-apple-darwin");
    let macos = root.join("Workstation Fabric.app/Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    assert!(archive_root(&root.join("wsf")).is_err(), "no marker");
    std::fs::write(root.join("install-kind"), "archive\n").unwrap();
    assert_eq!(archive_root(&root.join("wsf")), Ok(root.clone()));
    assert_eq!(archive_root(&macos.join("wsf-app")), Ok(root.clone()));
    assert!(archive_root(&dir.join("other/Contents/MacOS/wsf-app")).is_err());

    let bundle = root.join("Workstation Fabric.app");
    assert_eq!(app_bundle(&macos.join("wsf-app")), Ok(bundle.clone()));
    assert_eq!(app_bundle(&macos.join("wsf")), Ok(bundle));
    for wrong in ["wsf", "Workstation Fabric.app/wsf", "x/Contents/MacOS/wsf"] {
        assert!(app_bundle(&dir.join(wrong)).is_err(), "{wrong}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The files an unpacked archive must hold are files the release tool puts in it, and a
/// missing one is named.
#[test]
fn each_archive_must_hold_its_programs_and_markers() {
    let dir = temp_dir("require");
    for target in xtask::TARGETS.iter() {
        let files = archive_files(target.triple);
        assert!(files.contains(&"install-kind"), "{}", target.triple);
        let packed = xtask::archive_files("0.2.0", target);
        let top = format!("workstation-fabric-0.2.0-{}/", target.triple);
        for f in files {
            assert!(
                packed.contains(&format!("{top}{f}")),
                "{f} is not in the {} archive",
                target.triple
            );
        }
        // Every program the release tool puts in the archive is required.
        for (_, program) in target.binaries {
            assert!(files.contains(program), "{program} on {}", target.triple);
        }
        let folder = dir.join(target.triple);
        fill(
            &folder,
            &files.iter().map(|f| (*f, "x")).collect::<Vec<_>>(),
        );
        assert_eq!(require(&folder, files), Ok(()));
        std::fs::remove_file(folder.join(files[0])).unwrap();
        assert_eq!(
            require(&folder, files).unwrap_err(),
            format!("the release file has no {}; nothing was replaced", files[0])
        );
    }
    assert!(archive_files("").is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_download_is_saved_in_its_version_folder_after_older_ones_are_removed() {
    let dir = temp_dir("save");
    let downloads = dir.join("updates");
    fill(
        &downloads,
        &[
            ("0.1.0/old.zip", "older"),
            ("0.1.10/old.zip", "older"),
            ("other/file", "kept"),
            ("notes.txt", "kept"),
        ],
    );
    let file = save(&downloads, "0.2.0", "wsf.zip", b"verified").unwrap();
    assert_eq!(file, downloads.join("0.2.0").join("wsf.zip"));
    assert_eq!(
        contents(&downloads),
        [
            s("0.2.0/wsf.zip", "verified"),
            s("notes.txt", "kept"),
            s("other/file", "kept"),
        ]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(downloads.join("0.2.0"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

fn installed(kind: Kind, exe: &Path, downloads: &Path) -> Installed {
    Installed {
        kind,
        exe: exe.to_path_buf(),
        appimage: None,
        appdir: None,
        downloads: downloads.to_path_buf(),
    }
}

/// A feed of 0.2.0 that signs every file of every kind with the fixture signature.
fn signed_everything() -> Feed {
    let names: Vec<String> = xtask::asset_names("0.2.0");
    let pairs: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), GOOD)).collect();
    feed_of("0.2.0", &pairs)
}

#[test]
fn nothing_is_asked_before_the_place_is_found() {
    let dir = temp_dir("place");
    let downloads = dir.join("updates");
    // A plain folder: no marker, no bundle, no AppImage variables.
    let bin = dir.join(format!("workstation-fabric-0.1.0-{WINDOWS}"));
    let exe = bin.join("wsf");
    let feed = signed_everything();
    // Each kind on a target that publishes its file, whatever this machine is.
    let refused = |kind, target, this: &Installed, feed: &Feed, key: &str| {
        let mut this = this.clone();
        this.kind = kind;
        prepare_for(target, &Nobody, feed, &this, key).unwrap_err()
    };
    let plain = installed(Kind::Archive, &exe, &downloads);
    for (kind, target, why) in [
        (
            Kind::AppImage,
            LINUX,
            "APPIMAGE does not name this AppImage",
        ),
        (Kind::App, MAC, "is not inside an app bundle"),
        (Kind::Archive, WINDOWS, "no archive's install-kind beside"),
        (Kind::Archive, LINUX_ARM, "no archive's install-kind beside"),
        (Kind::Deb, LINUX, "apt manages this copy: download https://"),
        (Kind::Rpm, LINUX, "rpm manages this copy: download https://"),
        (
            Kind::Pacman,
            LINUX,
            "pacman manages this copy: download https://",
        ),
    ] {
        let e = refused(kind, target, &plain, &feed, key());
        assert!(e.contains(why), "{kind:?} on {target}: {e}");
    }
    // An AppImage whose program runs outside its mount.
    let image = dir.join("wsf.AppImage");
    std::fs::write(&image, "old").unwrap();
    let mut appimage = installed(Kind::AppImage, &exe, &downloads);
    appimage.appimage = Some(image.clone());
    appimage.appdir = Some(dir.join("mnt"));
    let e = refused(Kind::AppImage, LINUX, &appimage, &feed, key());
    assert!(e.contains("does not run from the mounted AppImage"), "{e}");

    // With the place found, no key and no signature still ask nothing.
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("install-kind"), "archive\n").unwrap();
    for kind in [Kind::Archive, Kind::Nsis] {
        assert_eq!(
            refused(kind, WINDOWS, &plain, &feed, ""),
            crate::NO_KEY,
            "{kind:?}"
        );
        let unsigned = feed_of("0.2.0", &[]);
        let e = refused(kind, WINDOWS, &plain, &unsigned, key());
        assert!(e.starts_with("the release does not sign"), "{e}");
    }
    // An archive's files moved into a folder of another name, a shared one for all it knows:
    // refused before anything is asked.
    let shared = dir.join("Downloads");
    fill(
        &shared,
        &[("install-kind", "archive\n"), ("notes.txt", "mine")],
    );
    let moved = installed(Kind::Archive, &shared.join("wsf"), &downloads);
    let e = refused(Kind::Archive, WINDOWS, &moved, &feed, key());
    assert!(
        e.contains("is not the archive's own folder (workstation-fabric-<version>-"),
        "{e}"
    );
    assert!(!downloads.exists(), "nothing was written");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn nothing_is_written_when_the_download_fails_its_check() {
    let dir = temp_dir("unverified");
    let root = dir.join(format!("workstation-fabric-0.1.0-{TARGET}"));
    let downloads = dir.join("updates");
    fill(&root, &[("install-kind", "archive\n"), ("wsf", "old")]);
    let exe = root.join("wsf");
    let Ok(Asset::Download { name }) = crate::asset(Kind::Archive, TARGET, "0.2.0") else {
        return;
    };
    // The fixture signs `package.bin` as the setup, not as this archive.
    let feed = feed_of("0.2.0", &[(&name, GOOD)]);
    let net = Script::new([ok(PACKAGE)]);
    let e = prepare(
        &net,
        &feed,
        &installed(Kind::Archive, &exe, &downloads),
        key(),
    )
    .unwrap_err();
    assert!(e.starts_with("the signature is for"), "{e}");
    assert_eq!(net.urls().len(), 1);
    let changed = Script::new([ok(b"workstation-fabric test packagf\n")]);
    let feed = feed_of("0.2.0", &[(&name, GOOD), (ASSET, GOOD)]);
    assert!(
        prepare(
            &changed,
            &feed,
            &installed(Kind::Archive, &exe, &downloads),
            key()
        )
        .is_err()
    );
    assert_eq!(
        contents(&root),
        [s("install-kind", "archive\n"), s("wsf", "old")]
    );
    assert!(!downloads.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The system's tar, as `unpack` runs it, on an archive it made itself.
#[test]
fn an_archive_is_unpacked_by_the_system_tar_into_a_hidden_folder() {
    let dir = temp_dir("unpack");
    let src = dir.join("src");
    fill(
        &src,
        &[("top/wsf", "cli"), ("top/install-kind", "archive\n")],
    );
    let archive = dir.join("release.tar.gz");
    let made = Command::new(tar())
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&src)
        .arg("top")
        .status()
        .unwrap();
    assert!(made.success());
    let beside = dir.join("place");
    std::fs::create_dir_all(&beside).unwrap();
    let into = unpack(&archive, "0.2.0", &beside).unwrap();
    assert_eq!(into, beside.join(".workstation-fabric-update-0.2.0"));
    assert_eq!(
        contents(&into),
        [s("top/install-kind", "archive\n"), s("top/wsf", "cli")]
    );
    // A file tar cannot read leaves no folder behind.
    std::fs::write(&archive, "not an archive").unwrap();
    let e = unpack(&archive, "0.2.1", &beside).unwrap_err();
    assert!(e.contains("failed"), "{e}");
    assert!(!beside.join(".workstation-fabric-update-0.2.1").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn applying_an_archive_swaps_its_entries_only_in_its_own_folder() {
    let dir = temp_dir("apply-archive");
    let root = dir.join(format!("workstation-fabric-0.1.0-{TARGET}"));
    let programs = archive_files(TARGET);
    let old: Vec<(&str, &str)> = programs.iter().map(|p| (*p, "old")).collect();
    fill(&root, &old);
    // A file an earlier release shipped and the new one does not: it stays, and is no reason
    // to refuse.
    fill(&root, &[("DROPPED.md", "old"), ("DROPPED.md.old", "older")]);
    let app_args = [OsString::from("--home"), OsString::from("/nodeB")];
    let make = |root: &Path, from_app: bool| {
        let unpacked = root.join(".workstation-fabric-update-0.2.0");
        fill(
            &top_folder(&unpacked, "0.2.0", TARGET),
            &programs.iter().map(|p| (*p, "new")).collect::<Vec<_>>(),
        );
        let ready = Ready {
            kind: Kind::Archive,
            version: "0.2.0".into(),
            place: Place::Root {
                root: root.to_path_buf(),
                unpacked,
            },
        };
        apply(ready, from_app, &app_args)
    };

    // The archive's files moved into a folder of another name: an update would take over
    // files of the same names there.
    let shared = dir.join("Downloads");
    fill(&shared, &old);
    fill(&shared, &[("README.md", "the user's")]);
    let before = contents(&shared);
    let e = make(&shared, false).unwrap_err();
    assert!(
        e.starts_with(&format!(
            "{} is not the archive's own folder (workstation-fabric-<version>-{TARGET})",
            shared.display()
        )),
        "{e}"
    );
    assert!(e.ends_with("nothing was replaced"), "{e}");
    assert_eq!(
        contents(&shared),
        before,
        "nothing changed, the unpacked folder is gone"
    );

    let done = make(&root, false).unwrap();
    assert!(
        done.text.ends_with("Run wsf again to use it."),
        "{}",
        done.text
    );
    assert!(!done.exit && done.relaunch.is_none());
    assert!(!root.join(".workstation-fabric-update-0.2.0").exists());
    let after = contents(&root);
    for p in programs {
        if !p.contains('/') {
            assert!(after.contains(&s(p, "new")), "{p}");
            assert!(after.contains(&s(&format!("{p}.old"), "old")), "{p}");
        }
    }
    assert!(after.contains(&s("DROPPED.md", "old")));
    // A second update: the `.old` entries of the first are its own.
    let done = make(&root, true).unwrap();
    assert!(done.exit);
    assert_eq!(
        done.relaunch,
        relaunch_command(Kind::Archive, TARGET, &root, &app_args).map(|argv| (argv, root.clone()))
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn only_the_archives_own_folder_name_counts() {
    let t = "x86_64-pc-windows-msvc";
    for name in [
        "workstation-fabric-0.1.0-x86_64-pc-windows-msvc",
        "workstation-fabric-12.0.3-x86_64-pc-windows-msvc",
        // Unpacked again beside the first by Finder's Archive Utility.
        "workstation-fabric-0.1.0-x86_64-pc-windows-msvc 2",
    ] {
        assert!(archive_folder_name(name, t), "{name}");
    }
    for name in [
        "Downloads",
        "bin",
        "workstation-fabric",
        "workstation-fabric-0.1.0-x86_64-unknown-linux-gnu",
        "workstation-fabric-0.1-x86_64-pc-windows-msvc",
        "workstation-fabric-v0.1.0-x86_64-pc-windows-msvc",
        "workstation-fabric-0.1.0x86_64-pc-windows-msvc",
        "workstation-fabric-0.1.0-x86_64-pc-windows-msvc-copy",
        "workstation-fabric-0.1.0-x86_64-pc-windows-msvc.old",
        "workstation-fabric-0.1.0-x86_64-pc-windows-msvc copy",
        "workstation-fabric-0.1.0-x86_64-pc-windows-msvc ",
        "Downloads 2",
    ] {
        assert!(!archive_folder_name(name, t), "{name}");
    }
}

/// GNU tar runs `gzip` through `PATH`: the user's `PATH` must not choose it.
#[test]
fn tar_runs_with_the_systems_path() {
    let command = command(&(PathBuf::from("/usr/bin/tar"), Vec::new()));
    let path = command
        .get_envs()
        .find(|(name, _)| *name == "PATH")
        .and_then(|(_, value)| value);
    if cfg!(unix) {
        assert_eq!(path, Some(OsStr::new("/usr/bin:/bin")));
    } else {
        assert_eq!(path, None, "Windows keeps its own");
    }
}

/// A folder or a link planted where a download or an unpacked release goes is refused, never
/// followed.
#[test]
fn private_folders_are_made_new() {
    let dir = temp_dir("private");
    let fresh = dir.join("updates").join("0.2.0");
    create_private(&fresh).unwrap();
    assert!(create_private(&fresh).is_err(), "it exists now");
    #[cfg(unix)]
    {
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let link = dir.join("updates").join("0.2.1");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        assert!(create_private(&link).is_err());
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn applying_an_app_swaps_the_bundle_under_its_installed_name() {
    let dir = temp_dir("apply-app");
    let parent = dir.join("Applications");
    let bundle = parent.join("Fabric.app");
    fill(
        &bundle,
        &[
            ("Contents/MacOS/wsf", "old"),
            ("Contents/MacOS/wsf-app", "old"),
        ],
    );
    let unpacked = parent.join(".workstation-fabric-update-0.2.0");
    fill(
        &unpacked.join(BUNDLE),
        &[
            ("Contents/MacOS/wsf", "new"),
            ("Contents/MacOS/wsf-app", "new"),
        ],
    );
    let ready = Ready {
        kind: Kind::App,
        version: "0.2.0".into(),
        place: Place::Bundle {
            bundle: bundle.clone(),
            unpacked: unpacked.clone(),
        },
    };
    let done = apply(ready, true, &[]).unwrap();
    assert_eq!(
        contents(&parent),
        [
            s("Fabric.app/Contents/MacOS/wsf", "new"),
            s("Fabric.app/Contents/MacOS/wsf-app", "new"),
        ],
        "no old bundle and no unpacked folder are left"
    );
    assert_eq!(
        done.relaunch,
        Some((
            (
                PathBuf::from("/usr/bin/open"),
                vec![OsString::from("-n"), bundle.into()]
            ),
            parent.clone()
        ))
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn dropping_a_ready_file_removes_what_was_unpacked() {
    let dir = temp_dir("drop");
    let unpacked = dir.join(".workstation-fabric-update-0.2.0");
    fill(&unpacked, &[("Workstation Fabric.app/x", "new")]);
    drop(Ready {
        kind: Kind::App,
        version: "0.2.0".into(),
        place: Place::Bundle {
            bundle: dir.join("Workstation Fabric.app"),
            unpacked: unpacked.clone(),
        },
    });
    assert!(!unpacked.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}
