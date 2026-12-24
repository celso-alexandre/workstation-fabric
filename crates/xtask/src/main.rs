//! `cargo run -p xtask --locked -- <command>`; see docs/RELEASING.md.
//!
//!   version                        Print the version; fail if Cargo.toml and Cargo.lock differ.
//!   version <x.y.z|patch|minor|major>
//!                                  Set the version and rename Unreleased in CHANGELOG.md.
//!   notes                          Print the version's CHANGELOG.md section as release notes.
//!   plan --repo <owner/name> --branch <branch>
//!                                  Decide what a push publishes (uses gh and git).
//!   package --target <triple> --out <dir>
//!                                  Archive the release binaries and check the archive.
//!   installers --target <triple> --out <dir>
//!                                  Make the target's installers with cargo-packager and check each.
//!   sign --dir <dir> --key <file>  Sign every asset in <dir> with minisign; the key's password
//!                                  comes from WSF_SIGNING_KEY_PASSWORD.
//!   feed --dir <dir>               Write <dir>/latest.json from the version, its notes and the
//!                                  .minisig files in <dir>.
//!   mac-sign --dir <dir> --keychain <file>
//!                                  Sign the three macOS assets in <dir> again with the project
//!                                  certificate (MAC_CERTIFICATE) from <file>; macOS only.
//!   mac-check --dir <dir>          Check the signed macOS assets: files, markers, programs,
//!                                  signatures, the certificate in each requirement, owner 0.
//!   check-assets --dir <dir>       Require exactly the version's files in <dir>: the assets,
//!                                  their .minisig files and latest.json.
//!   icons --dir <dir>              Pack <dir>/png into workstation-fabric.ico and <dir>/png/macos
//!                                  into workstation-fabric.icns.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use xtask::{
    DEB_DEPENDS, DEB_RECOMMENDS, DMG_SYSTEM_ENTRIES, FEED, Facts, Installer, MAC_CERTIFICATE,
    MARKER, NAME, Plan, RPM_RECOMMENDS, RPM_REQUIRES, Result, Target, archive_files, archive_name,
    asset_names, bump_version, check_assets, check_marker, check_no_apple_double, check_owners,
    check_requirement, check_same_contents, codesign_args, current_version, dmg_attach_args,
    dmg_create_args, downloads, feed_json, find_file, find_marker, icns, ico, installer_name,
    languages, list_files, mac_assets, mac_sign_targets, mac_tar_args, microphone_bundle,
    missing_files, missing_on_fresh_windows, package_name, packager_config, parse_releases,
    pkginfo, plan_notes, png_size, release_notes, release_plan, remote_tag, rpm_spec, sign_args,
    stage, target, usage_plist, utc_day, utc_time, version_line,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// The repository root: this crate is `crates/xtask`.
fn root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(2)
        .unwrap_or(manifest)
        .to_path_buf()
}

/// Seconds since 1970.
fn now() -> Result<i64> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| format!("The clock is before 1970: {error}"))?;
    Ok(i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
}

/// Today's UTC day, `2026-12-17`.
fn today() -> Result<String> {
    Ok(utc_day(now()?))
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|error| format!("Cannot read {}: {error}", path.display()))
}

fn version(root: &Path) -> Result<String> {
    current_version(
        &read(&root.join("Cargo.toml"))?,
        &read(&root.join("Cargo.lock"))?,
    )
}

/// The values of `--name value` options; anything else is an error.
fn options(args: &[String], names: &[&str]) -> Result<Vec<Option<String>>> {
    let mut values = vec![None; names.len()];
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let index = arg
            .strip_prefix("--")
            .and_then(|name| names.iter().position(|known| *known == name))
            .ok_or_else(|| format!("Unexpected argument {arg}."))?;
        values[index] = Some(
            rest.next()
                .ok_or_else(|| format!("{arg} needs a value."))?
                .clone(),
        );
    }
    Ok(values)
}

fn required(value: Option<String>, name: &str) -> Result<String> {
    value.ok_or_else(|| format!("Pass --{name}."))
}

/// Runs a program and returns its standard output; fails on a non-zero exit.
fn output(program: &Path, args: &[&str], dir: &Path) -> Result<String> {
    let result = Command::new(program)
        .args(args)
        .current_dir(dir)
        .env("COPYFILE_DISABLE", "1")
        .output()
        .map_err(|error| format!("Cannot run {}: {error}", program.display()))?;
    if !result.status.success() {
        // Some tools (cargo-packager among them) report errors on standard output.
        let said = [&result.stdout, &result.stderr]
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            .join("\n");
        let lines: Vec<&str> = said.trim().lines().collect();
        return Err(format!(
            "{} {} failed ({}):\n{}",
            program.display(),
            args.join(" "),
            result.status,
            lines[lines.len().saturating_sub(60)..].join("\n")
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

fn run(args: &[String]) -> Result<()> {
    let root = root();
    let (command, rest) = args.split_first().ok_or(USAGE)?;
    match command.as_str() {
        "version" => match rest {
            [] => println!("{}", version(&root)?),
            [request] => println!("{}", bump_version(&root, request, &today()?)?),
            _ => return Err(USAGE.to_string()),
        },
        "notes" => {
            if !rest.is_empty() {
                return Err(USAGE.to_string());
            }
            let changelog = read(&root.join("CHANGELOG.md"))?;
            println!("{}", release_notes(&changelog, &version(&root)?)?);
        }
        "plan" => {
            let [repo, branch] = options(rest, &["repo", "branch"])?
                .try_into()
                .map_err(|_| USAGE)?;
            plan(
                &root,
                &required(repo, "repo")?,
                &required(branch, "branch")?,
            )?;
        }
        "package" => {
            let [triple, out] = options(rest, &["target", "out"])?
                .try_into()
                .map_err(|_| USAGE)?;
            let out = PathBuf::from(required(out, "out")?);
            package(&root, &required(triple, "target")?, &out)?;
        }
        "installers" => {
            let [triple, out] = options(rest, &["target", "out"])?
                .try_into()
                .map_err(|_| USAGE)?;
            let out = PathBuf::from(required(out, "out")?);
            installers(&root, &required(triple, "target")?, &out)?;
        }
        "icons" => {
            let [dir] = options(rest, &["dir"])?.try_into().map_err(|_| USAGE)?;
            let dir = PathBuf::from(required(dir, "dir")?);
            let windows: Vec<Vec<u8>> = pngs(&dir.join("png"))?
                .into_iter()
                .filter(|png| png_size(png).is_ok_and(|(side, _)| side <= 256))
                .collect();
            for (name, bytes) in [
                (format!("{NAME}.ico"), ico(&windows)?),
                (
                    format!("{NAME}.icns"),
                    icns(&pngs(&dir.join("png").join("macos"))?)?,
                ),
            ] {
                let path = dir.join(name);
                fs::write(&path, &bytes)
                    .map_err(|error| format!("Cannot write {}: {error}", path.display()))?;
                println!("{} ({} bytes)", path.display(), bytes.len());
            }
        }
        "sign" => {
            let [dir, key] = options(rest, &["dir", "key"])?
                .try_into()
                .map_err(|_| USAGE)?;
            sign(
                &root,
                Path::new(&required(dir, "dir")?),
                Path::new(&required(key, "key")?),
            )?;
        }
        "feed" => {
            let [dir] = options(rest, &["dir"])?.try_into().map_err(|_| USAGE)?;
            let dir = PathBuf::from(required(dir, "dir")?);
            let version = version(&root)?;
            let notes = release_notes(&read(&root.join("CHANGELOG.md"))?, &version)?;
            let signatures = asset_names(&version)
                .into_iter()
                .map(|asset| {
                    let text = read(&dir.join(format!("{asset}.minisig")))?;
                    Ok((asset, text))
                })
                .collect::<Result<Vec<_>>>()?;
            let path = dir.join(FEED);
            fs::write(
                &path,
                feed_json(&version, &utc_time(now()?), &notes, &signatures),
            )
            .map_err(|error| format!("Cannot write {}: {error}", path.display()))?;
            println!("{}", path.display());
        }
        "mac-sign" => {
            let [dir, keychain] = options(rest, &["dir", "keychain"])?
                .try_into()
                .map_err(|_| USAGE)?;
            mac_sign(
                &root,
                Path::new(&required(dir, "dir")?),
                Path::new(&required(keychain, "keychain")?),
            )?;
        }
        "mac-check" => {
            let [dir] = options(rest, &["dir"])?.try_into().map_err(|_| USAGE)?;
            mac_check(&root, Path::new(&required(dir, "dir")?))?;
        }
        "check-assets" => {
            let [dir] = options(rest, &["dir"])?.try_into().map_err(|_| USAGE)?;
            let dir = PathBuf::from(required(dir, "dir")?);
            let version = version(&root)?;
            let names = fs::read_dir(&dir)
                .map_err(|error| format!("Cannot list {}: {error}", dir.display()))?
                .map(|entry| {
                    entry
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .map_err(|error| error.to_string())
                })
                .collect::<Result<Vec<_>>>()?;
            check_assets(&names, &version)?;
            println!("{} holds every file of {version}.", dir.display());
        }
        _ => return Err(USAGE.to_string()),
    }
    Ok(())
}

/// The PNG files directly in `dir`, by name.
fn pngs(dir: &Path) -> Result<Vec<Vec<u8>>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|error| format!("Cannot list {}: {error}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "png"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| {
            fs::read(path).map_err(|error| format!("Cannot read {}: {error}", path.display()))
        })
        .collect()
}

const USAGE: &str = "Usage: cargo run -p xtask -- version [x.y.z|patch|minor|major] | notes | plan --repo owner/name --branch name | package --target triple --out dir | installers --target triple --out dir | sign --dir dir --key file | feed --dir dir | mac-sign --dir dir --keychain file | mac-check --dir dir | check-assets --dir dir | icons --dir dir";

/// Signs every asset of the version in `dir` with minisign and the secret key `key`, whose
/// password `WSF_SIGNING_KEY_PASSWORD` holds. Nothing is signed unless the password is set,
/// every asset is there and the key exists; the first failure stops it.
fn sign(root: &Path, dir: &Path, key: &Path) -> Result<()> {
    let password = std::env::var("WSF_SIGNING_KEY_PASSWORD")
        .ok()
        .filter(|password| !password.is_empty())
        .ok_or("Set WSF_SIGNING_KEY_PASSWORD to the signing key's password.")?;
    let version = version(root)?;
    let assets = asset_names(&version);
    let missing: Vec<&String> = assets
        .iter()
        .filter(|asset| !dir.join(asset).is_file())
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} lacks {missing:?}; nothing was signed.",
            dir.display()
        ));
    }
    if !key.is_file() {
        return Err(format!("No signing key at {}.", key.display()));
    }
    for asset in &assets {
        let mut child = Command::new("minisign")
            .args(sign_args(dir, key, asset))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Cannot run minisign; is it installed? {error}"))?;
        // minisign reads the password from its standard input when that is not a terminal.
        let written = child
            .stdin
            .take()
            .map(|mut stdin| stdin.write_all(format!("{password}\n").as_bytes()));
        let result = child
            .wait_with_output()
            .map_err(|error| format!("minisign: {error}"))?;
        if !result.status.success() {
            return Err(format!(
                "minisign could not sign {asset} ({}): {}",
                result.status,
                String::from_utf8_lossy(&result.stderr).trim()
            ));
        }
        if let Some(Err(error)) = written {
            return Err(format!("Cannot pass the password to minisign: {error}"));
        }
        println!("{asset}.minisig");
    }
    Ok(())
}

fn plan(root: &Path, repo: &str, branch: &str) -> Result<()> {
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    if !repo
        .split_once('/')
        .is_some_and(|(owner, name)| valid(owner) && valid(name))
    {
        return Err(format!("Invalid repository {repo}."));
    }
    let version = version(root)?;
    let tag = format!("v{version}");
    let releases = parse_releases(&output(
        Path::new("gh"),
        &[
            "api",
            "--paginate",
            &format!("repos/{repo}/releases?per_page=100"),
            "--jq",
            ".[] | [.tag_name, .draft] | @tsv",
        ],
        root,
    )?);
    let git = Path::new("git");
    let remote = output(
        git,
        &[
            "ls-remote",
            "--tags",
            "origin",
            &format!("refs/tags/{tag}"),
            &format!("refs/tags/{tag}^{{}}"),
        ],
        root,
    )?;
    let head = output(git, &["rev-parse", "HEAD"], root)?;
    let remote_tag = remote_tag(&remote, &tag);
    let plan = release_plan(&Facts {
        branch,
        version: &version,
        releases: &releases,
        remote_tag: remote_tag.as_ref(),
        head: head.trim(),
    });
    // Missing or empty notes stop the run here, before anything is built or tagged.
    plan_notes(&read(&root.join("CHANGELOG.md"))?, &version, &plan)
        .map_err(|error| format!("{error} The release would have no notes."))?;
    let (action, tagged) = match &plan {
        Plan::Publish { tagged } => ("publish", *tagged),
        Plan::None(_) => ("none", false),
    };
    if let Some(path) = std::env::var_os("GITHUB_OUTPUT") {
        let mut file = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
            .map_err(|error| format!("Cannot open GITHUB_OUTPUT: {error}"))?;
        write!(
            file,
            "action={action}\nversion={version}\ntagged={tagged}\n"
        )
        .map_err(|error| format!("Cannot write GITHUB_OUTPUT: {error}"))?;
    }
    match plan {
        Plan::None(reason) => println!("::warning::{reason}"),
        Plan::Publish { .. } => println!(
            "Publish {version} as the latest release{}.",
            if tagged {
                "; its tag exists already"
            } else {
                ""
            }
        ),
    }
    Ok(())
}

/// A fresh, empty folder.
fn fresh(dir: &Path) -> Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))
}

/// Makes the `.rpm` or the Arch package from the files of the `.deb`, so that all three install
/// the same, with a marker of its own.
fn from_deb(deb: &Path, format: &str, version: &str, marker: &Path, asset: &Path) -> Result<()> {
    let work = asset.with_extension("work");
    let tree = work.join("tree");
    fresh(&tree)?;
    let (deb, into) = (deb.to_string_lossy(), tree.to_string_lossy());
    output(Path::new("dpkg-deb"), &["-x", &deb, &into], &work)?;
    let place = tree.join("usr/lib/wsf-app").join(MARKER);
    fs::copy(marker, &place).map_err(|error| format!("{}: {error}", place.display()))?;
    let write = |path: &Path, text: String| {
        fs::write(path, text).map_err(|error| format!("{}: {error}", path.display()))
    };
    let made = match format {
        "rpm" => {
            let spec = work.join(format!("{NAME}.spec"));
            write(&spec, rpm_spec(version, &tree))?;
            let top = format!("_topdir {}", work.join("rpm").display());
            let spec = spec.to_string_lossy();
            let args = ["-bb", "--target", "x86_64", "--define", &top, &spec];
            output(Path::new("rpmbuild"), &args, &work)?;
            work.join(format!("rpm/RPMS/x86_64/{NAME}-{version}-1.x86_64.rpm"))
        }
        // ponytail: no .MTREE, so `pacman -Qkk` has nothing to compare the files with; bsdtar
        // writes one if somebody asks for it.
        _ => {
            let mut size = 0;
            for file in list_files(&tree)? {
                let path = tree.join(file);
                let about =
                    fs::metadata(&path).map_err(|error| format!("{}: {error}", path.display()))?;
                size += about.len();
            }
            let built = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|error| error.to_string())?
                .as_secs();
            write(&tree.join(".PKGINFO"), pkginfo(version, size, built))?;
            let made = work.join("package");
            let file = made.to_string_lossy().into_owned();
            let create = ["--zstd", "-cf", &file, "-C", &into, ".PKGINFO", "usr"];
            output(&tar(), &[OWNED_BY_ROOT, &create].concat(), &work)?;
            made
        }
    };
    fs::rename(&made, asset).map_err(|error| format!("{}: {error}", made.display()))?;
    fs::remove_dir_all(&work).map_err(|error| format!("{}: {error}", work.display()))
}

/// Makes the installers of `triple` with cargo-packager from the release build, names them as
/// published in `out`, and checks each one.
fn installers(root: &Path, triple: &str, out: &Path) -> Result<()> {
    let target = target(triple)?;
    if target.installers.is_empty() {
        return Err(format!("{triple} has no installers."));
    }
    let version = version(root)?;
    let out = &std::path::absolute(out).map_err(|error| format!("{}: {error}", out.display()))?;
    let work = out.join(format!("packager-{triple}"));
    fresh(&work)?;
    let binaries = root.join("target").join(triple).join("release");
    let icons = root.join("crates").join("wsf-app").join("icons");
    // What the app bundle's Info.plist gets on macOS (microphone, system audio).
    let usage = work.join("usage.plist");
    fs::write(&usage, usage_plist()).map_err(|error| format!("{}: {error}", usage.display()))?;
    // The virtual microphone's plug-in for the app's Resources, signed ad hoc as a bundle first,
    // so that its signature's files are there before mac-sign signs it again (D56).
    let microphone = match target.app {
        true => {
            let bundle = microphone_bundle(&binaries, &work, &version)?;
            output(
                Path::new("codesign"),
                &["--force", "--sign", "-", &bundle.to_string_lossy()],
                &work,
            )?;
            Some(bundle)
        }
        false => None,
    };
    let questions = match target.app {
        true => languages::write_usages(&work)?,
        false => Vec::new(),
    };
    // One run per format, each with its own install-kind marker.
    for installer in target.installers {
        let format = installer.format;
        let made = work.join(format!("out-{format}"));
        let marker = work.join(format!("marker-{format}")).join(MARKER);
        fresh(marker.parent().unwrap_or(&work))?;
        fs::write(&marker, format!("{}\n", installer.kind))
            .map_err(|error| format!("{}: {error}", marker.display()))?;
        let asset = out.join(installer_name(&version, installer));
        if asset.exists() {
            fs::remove_file(&asset).map_err(|error| format!("{}: {error}", asset.display()))?;
        }
        if matches!(format, "rpm" | "pacman") {
            // The target lists the `.deb` first.
            let deb = target.installers.iter().find(|i| i.format == "deb");
            let deb =
                deb.ok_or_else(|| format!("{triple} has no .deb to make the {format} from."))?;
            let deb = out.join(installer_name(&version, deb));
            from_deb(&deb, format, &version, &marker, &asset)?;
            check_installer(target, installer, &asset, &work, &version)?;
            println!("{}", asset.display());
            continue;
        }
        let config = work.join(format!("packager-{format}.json"));
        fs::write(
            &config,
            packager_config(
                target,
                installer,
                &version,
                root,
                &binaries,
                &made,
                &icons,
                &marker,
                &usage,
                microphone.as_deref(),
                &questions,
            ),
        )
        .map_err(|error| format!("{}: {error}", config.display()))?;
        // Verbose, so that every download shows in the log.
        let log = output(
            Path::new("cargo"),
            &[
                "packager",
                "-v",
                "--config",
                &config.to_string_lossy(),
                "--formats",
                format,
            ],
            root,
        )?;
        let downloaded = downloads(&log);
        if !downloaded.is_empty() {
            return Err(format!(
                "cargo-packager downloaded its tools during the build: {downloaded:?}. Pin them \
                 first, as the release job does (RELEASING.md, \"Tools downloaded during the build\")."
            ));
        }
        let made_names: Vec<String> = fs::read_dir(&made)
            .map_err(|error| format!("Cannot list {}: {error}", made.display()))?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        let found: Vec<&String> = made_names
            .iter()
            .filter(|name| name.ends_with(installer.output))
            .collect();
        let [made_name] = found[..] else {
            return Err(format!(
                "cargo-packager made {found:?} for {}, expected one *{}.",
                installer.format, installer.output
            ));
        };
        if installer.format == "app" {
            let (asset, made) = (asset.to_string_lossy(), made.to_string_lossy());
            let create = [OWNED_BY_ROOT, &["-czf", &asset, "-C", &made, made_name]].concat();
            output(&tar(), &create, out)?;
        } else {
            fs::rename(made.join(made_name), &asset)
                .map_err(|error| format!("{}: {error}", asset.display()))?;
        }
        check_installer(target, installer, &asset, &work, &version)?;
        println!("{}", asset.display());
    }
    fs::remove_dir_all(&work).map_err(|error| format!("{}: {error}", work.display()))
}

/// Unpacks an installer without installing it, requires its files and markers, runs its
/// programs' `--version` when they are built for this machine, and on macOS verifies the app's
/// signature.
fn check_installer(
    target: &Target,
    installer: &Installer,
    asset: &Path,
    work: &Path,
    version: &str,
) -> Result<()> {
    let dir = work.join(format!("check-{}", installer.format));
    fresh(&dir)?;
    let (file, into) = (asset.to_string_lossy(), dir.to_string_lossy());
    let mut mounted = false;
    match installer.format {
        "nsis" => {
            output(
                Path::new("7z"),
                &["x", "-y", &format!("-o{into}"), &file],
                work,
            )?;
        }
        "deb" => {
            output(Path::new("dpkg-deb"), &["-x", &file, &into], work)?;
            for (field, expected) in [
                ("Package", NAME),
                ("Depends", DEB_DEPENDS),
                ("Recommends", DEB_RECOMMENDS),
            ] {
                let value = output(Path::new("dpkg-deb"), &["-f", &file, field], work)?;
                if value.trim() != expected {
                    return Err(format!("{file} has {field} {value:?}, not {expected:?}."));
                }
            }
        }
        "rpm" => {
            let ask = |query: &[&str]| {
                output(
                    Path::new("rpm"),
                    &[&["-qp"], query, &[&file]].concat(),
                    work,
                )
            };
            let name = ask(&["--qf", "%{NAME} %{VERSION}-%{RELEASE} %{ARCH}"])?;
            if name != format!("{NAME} {version}-1 x86_64") {
                return Err(format!("{file} is {name:?}."));
            }
            let (requires, recommends) = (ask(&["--requires"])?, ask(&["--recommends"])?);
            // The first three by rpmbuild from the programs, so its scan ran.
            let linked = [
                "libc.so.6(GLIBC_2.39)(64bit)",
                "libxcb.so.1()(64bit)",
                "libxkbcommon-x11.so.0()(64bit)",
            ];
            let needed = linked.iter().chain([&RPM_REQUIRES]).map(|l| (l, &requires));
            for (library, listed) in needed.chain(RPM_RECOMMENDS.iter().map(|l| (l, &recommends))) {
                if !listed.lines().any(|line| line.trim() == *library) {
                    return Err(format!("{file} does not name {library}: {listed}"));
                }
            }
            // From standard input to standard output, which every version of it can.
            let unpacked = dir.join("package.tgz");
            let open =
                |path: &Path| fs::File::open(path).map_err(|error| format!("{file}: {error}"));
            let into = fs::File::create(&unpacked).map_err(|error| format!("{file}: {error}"))?;
            let status = Command::new("rpm2archive")
                .arg("-")
                .stdin(open(asset)?)
                .stdout(into)
                .status()
                .map_err(|error| format!("Cannot run rpm2archive: {error}"))?;
            if !status.success() {
                return Err(format!("rpm2archive failed on {file} ({status})."));
            }
            output(&tar(), &["-xzf", "package.tgz"], &dir)?;
        }
        "pacman" => {
            output(&tar(), &["--zstd", "-xf", &file, "-C", &into], work)?;
            let info = read(&dir.join(".PKGINFO"))?;
            let named = [format!("pkgname = {NAME}"), format!("pkgver = {version}-1")];
            if !named.iter().all(|line| info.lines().any(|l| l == line)) {
                return Err(format!("{file} has another .PKGINFO: {info}"));
            }
        }
        "appimage" => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(asset, fs::Permissions::from_mode(0o755))
                    .map_err(|error| format!("{file}: {error}"))?;
            }
            output(asset, &["--appimage-extract"], &dir)?;
        }
        "dmg" => {
            output(
                Path::new("hdiutil"),
                &[
                    "attach",
                    "-nobrowse",
                    "-readonly",
                    "-noautoopen",
                    "-mountpoint",
                    &into,
                    &file,
                ],
                work,
            )?;
            mounted = true;
        }
        "app" => {
            output(&tar(), &["-xzf", &file, "-C", &into], work)?;
        }
        other => return Err(format!("No check for {other}.")),
    }
    let checked = check_unpacked(target, installer, &dir, version);
    if mounted {
        output(Path::new("hdiutil"), &["detach", &into], work)?;
    }
    checked
}

fn check_unpacked(target: &Target, installer: &Installer, dir: &Path, version: &str) -> Result<()> {
    let files = list_files(dir)?;
    let missing = missing_files(installer, &files);
    if !missing.is_empty() {
        return Err(format!(
            "The {} installer lacks {missing:?}; it holds {files:?}.",
            installer.format
        ));
    }
    // The CLI and the app come first.
    for wanted in &installer.required[..2] {
        let program = find_file(&files, wanted).ok_or_else(|| format!("No {wanted}."))?;
        check_program(dir, program, &files, installer.kind, target, version)?;
    }
    if target.app
        && let Some(plist) = find_file(&files, "Workstation Fabric.app/Contents/Info.plist")
        && let Some(app) = dir.join(plist).parent().and_then(Path::parent)
    {
        output(
            Path::new("codesign"),
            &["--verify", "--strict", &app.to_string_lossy()],
            dir,
        )?;
    }
    Ok(())
}

/// Checks the program `program` (a path among `files`, relative to `dir`): the marker it finds
/// holds `kind`, it needs nothing that a fresh Windows lacks, and when it is built for this
/// machine, `--version` prints its version line.
fn check_program(
    dir: &Path,
    program: &str,
    files: &[String],
    kind: &str,
    target: &Target,
    version: &str,
) -> Result<()> {
    let marker = find_marker(program, files).ok_or_else(|| {
        format!("{program} has no {MARKER} where it looks for one; the package holds {files:?}.")
    })?;
    check_marker(&read(&dir.join(marker))?, kind)?;
    let path = dir.join(program);
    // `--version` cannot tell: the machine that builds has the Visual C++ runtime.
    let bytes = fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if let Some(library) = missing_on_fresh_windows(&bytes) {
        return Err(format!(
            "{program} needs {library}, which a fresh Windows does not have (.cargo/config.toml)."
        ));
    }
    if target.triple == xtask::HOST {
        let printed = output(&path, &["--version"], dir)?;
        let expected = version_line(program, version);
        if printed.trim() != expected {
            return Err(format!(
                "{} --version printed {printed:?}, not {expected:?}.",
                path.display()
            ));
        }
        println!("{program}: {expected}");
    }
    Ok(())
}

/// What makes `tar` store every entry of a `.tar.gz` as owned by user and group 0, so that
/// unpacking it as root does not give its files to the build machine's user: bsdtar's spelling
/// on macOS, GNU tar's on Linux.
const OWNED_BY_ROOT: &[&str] = if cfg!(target_os = "macos") {
    // Without the `._` entries macOS's tar writes for extended attributes.
    &["--uid", "0", "--gid", "0", "--no-mac-metadata"]
} else {
    &["--owner=0", "--group=0", "--numeric-owner"]
};

/// `tar` that writes the archive format: on Windows the system's bsdtar, which writes zip
/// files (Git Bash's GNU tar cannot).
fn tar() -> PathBuf {
    match std::env::var_os("SystemRoot") {
        Some(system) if cfg!(windows) => Path::new(&system).join("System32").join("tar.exe"),
        _ => PathBuf::from("tar"),
    }
}

fn package(root: &Path, triple: &str, out: &Path) -> Result<()> {
    let target = target(triple)?;
    let version = version(root)?;
    // Absolute, because tar and the unpacked programs run in `out`.
    let out = &std::path::absolute(out).map_err(|error| format!("{}: {error}", out.display()))?;
    fs::create_dir_all(out).map_err(|error| format!("{}: {error}", out.display()))?;
    let staged = stage(root, out, target, &version)?;
    let name = package_name(&version, target);
    if target.app {
        // Inside out, as mac-sign does: the plug-in bundle and the CLI in the app first, then
        // the app, which seals its files.
        for (path, _) in mac_sign_targets(&staged, false) {
            output(
                Path::new("codesign"),
                &["--force", "--sign", "-", &path.to_string_lossy()],
                out,
            )?;
        }
    }
    let archive = out.join(archive_name(&version, target));
    if archive.exists() {
        fs::remove_file(&archive).map_err(|error| format!("{}: {error}", archive.display()))?;
    }
    let archive_arg = archive.to_string_lossy();
    let out_arg = out.to_string_lossy();
    let create = if target.zip {
        vec!["-a", "-cf", &archive_arg, "-C", &out_arg, &name]
    } else {
        [
            OWNED_BY_ROOT,
            &["-czf", &archive_arg, "-C", &out_arg, &name],
        ]
        .concat()
    };
    output(&tar(), &create, out)?;
    check_archive(
        target,
        &archive,
        &out.join(format!("{name}-check")),
        &version,
    )?;
    println!("{}", archive.display());
    Ok(())
}

/// Checks an archive of `target`: unpacks it into the fresh folder `check` and requires its
/// exact file list, every marker word, each program's marker and `--version` (when built for
/// this machine) and, with an app bundle, its signature. Removes `check` afterwards.
fn check_archive(target: &Target, archive: &Path, check: &Path, version: &str) -> Result<()> {
    let name = package_name(version, target);
    let mut expected = archive_files(version, target);
    if target.app {
        // The signatures of the app and of the plug-in bundle in it.
        let app = format!("{name}/{}/Contents", xtask::APP_BUNDLE);
        expected.push(format!("{app}/_CodeSignature/CodeResources"));
        expected.push(format!(
            "{app}/Resources/{}/Contents/_CodeSignature/CodeResources",
            xtask::microphone_names::BUNDLE
        ));
        expected.sort();
    }
    fresh(check)?;
    output(
        &tar(),
        &[
            "-xf",
            &archive.to_string_lossy(),
            "-C",
            &check.to_string_lossy(),
        ],
        check,
    )?;
    let found = list_files(check)?;
    if found != expected {
        return Err(format!(
            "{} holds {found:?}, expected {expected:?}.",
            archive.display()
        ));
    }
    for marker in found.iter().filter(|file| file.ends_with(MARKER)) {
        check_marker(&read(&check.join(marker))?, "archive")?;
    }
    for (_, path) in target.binaries {
        check_program(
            check,
            &format!("{name}/{path}"),
            &found,
            "archive",
            target,
            version,
        )?;
    }
    if target.app {
        let app = check.join(&name).join(xtask::APP_BUNDLE);
        output(
            Path::new("codesign"),
            &["--verify", "--strict", &app.to_string_lossy()],
            check,
        )?;
    }
    fs::remove_dir_all(check).map_err(|error| format!("{}: {error}", check.display()))?;
    Ok(())
}

/// The macOS assets of the version in `dir`, as absolute paths; fails naming any missing one.
fn mac_files(root: &Path, dir: &Path) -> Result<(String, [PathBuf; 3])> {
    let version = version(root)?;
    let dir = std::path::absolute(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let files = mac_assets(&version)?.map(|name| dir.join(name));
    let missing: Vec<&PathBuf> = files.iter().filter(|file| !file.is_file()).collect();
    if !missing.is_empty() {
        return Err(format!("{} lacks {missing:?}.", dir.display()));
    }
    Ok((version, files))
}

/// Signs the three macOS assets of the version in `dir` again with the project certificate in
/// `keychain`: unpacks each into a work folder, signs inside out, and packs it again under the
/// same name, then requires that it holds exactly what it held before (hidden files and links
/// included; a disk image may gain only `DMG_SYSTEM_ENTRIES`). Runs only Apple's tools and
/// `tar`, never a program from the packages.
fn mac_sign(root: &Path, dir: &Path, keychain: &Path) -> Result<()> {
    if MAC_CERTIFICATE.is_empty() {
        return Err("MAC_CERTIFICATE is empty: no certificate to sign with.".into());
    }
    if !cfg!(target_os = "macos") {
        return Err("mac-sign runs on macOS only.".into());
    }
    if !keychain.is_file() {
        return Err(format!("No keychain at {}.", keychain.display()));
    }
    let keychain = &std::path::absolute(keychain)
        .map_err(|error| format!("{}: {error}", keychain.display()))?;
    let (version, files) = mac_files(root, dir)?;
    // The archive, the .app.tar.gz and the .dmg, in that order (`mac_assets`).
    let [archive, app, dmg] = &files;
    let parent = archive.parent().unwrap_or(archive);
    let work = parent.join(".mac-sign");
    fresh(&work)?;
    let sign = |dir: &Path, cli_beside: bool| -> Result<()> {
        for (path, identifier) in mac_sign_targets(dir, cli_beside) {
            let args = codesign_args(&path, keychain, identifier);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            output(Path::new("/usr/bin/codesign"), &args, dir)?;
        }
        Ok(())
    };
    let tar = Path::new("/usr/bin/tar");
    let unpack = |file: &Path, into: &Path| -> Result<()> {
        fresh(into)?;
        output(
            tar,
            &[
                "-xzf",
                &file.to_string_lossy(),
                "-C",
                &into.to_string_lossy(),
            ],
            into,
        )
        .map(drop)
    };
    let pack = |file: &Path, from: &Path, name: &str| -> Result<()> {
        let args = mac_tar_args(file, from, name);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        output(tar, &args, from).map(drop)
    };

    // Packed again, `file` must hold exactly what it held before: `before`, as `list_files`
    // listed it unpacked.
    let same = |file: &Path, before: &[String], into: &Path| -> Result<()> {
        unpack(file, into)?;
        check_same_contents(before, &list_files(into)?, &[])
            .map_err(|error| format!("{}: {error}", file.display()))
    };

    // The archive: the bundle and the CLI beside it, in the top folder.
    let target = target("aarch64-apple-darwin")?;
    let name = package_name(&version, target);
    let unpacked = work.join("archive");
    unpack(archive, &unpacked)?;
    let before = list_files(&unpacked)?;
    sign(&unpacked.join(&name), true)?;
    pack(archive, &unpacked, &name)?;
    same(archive, &before, &work.join("archive-again"))?;
    println!("{}", archive.display());

    // The `.app.tar.gz`: the bundle alone.
    let unpacked = work.join("app");
    unpack(app, &unpacked)?;
    let before = list_files(&unpacked)?;
    sign(&unpacked, false)?;
    pack(app, &unpacked, xtask::APP_BUNDLE)?;
    same(app, &before, &work.join("app-again"))?;
    println!("{}", app.display());

    // The `.dmg`: its whole volume copied out, signed and made into a new image.
    let hdiutil = Path::new("/usr/bin/hdiutil");
    let mounted = work.join("mounted");
    let volume = work.join("volume");
    fresh(&mounted)?;
    let args = dmg_attach_args(dmg, &mounted);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    output(hdiutil, &args, &work)?;
    // Entry by entry, without the system's own (`.fseventsd` is root's, mode 0700, on an image
    // that was ever mounted writable, so copying it would fail).
    let copied = list_volume(&mounted).and_then(|before| {
        fresh(&volume)?;
        let entries = fs::read_dir(&mounted)
            .map_err(|error| format!("Cannot list {}: {error}", mounted.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("Cannot list {}: {error}", mounted.display()))?;
            let name = entry.file_name();
            if DMG_SYSTEM_ENTRIES.contains(&name.to_string_lossy().as_ref()) {
                continue;
            }
            // The `Applications` link: made again as a link, never followed.
            if entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
                let to = fs::read_link(entry.path())
                    .map_err(|error| format!("{}: {error}", entry.path().display()))?;
                #[cfg(unix)]
                std::os::unix::fs::symlink(&to, volume.join(&name))
                    .map_err(|error| format!("{}: {error}", volume.join(&name).display()))?;
                #[cfg(not(unix))]
                return Err(format!("Cannot make the link to {}.", to.display()));
                #[cfg(unix)]
                continue;
            }
            output(
                Path::new("/usr/bin/ditto"),
                &[
                    &entry.path().to_string_lossy(),
                    &volume.join(&name).to_string_lossy(),
                ],
                &work,
            )?;
        }
        Ok(before)
    });
    output(hdiutil, &["detach", &mounted.to_string_lossy()], &work)?;
    let before = copied?;
    sign(&volume, false)?;
    let made = work.join("signed.dmg");
    let args = dmg_create_args(&volume, &made);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    output(hdiutil, &args, &work)?;
    let again = work.join("mounted-again");
    fresh(&again)?;
    let args = dmg_attach_args(&made, &again);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    output(hdiutil, &args, &work)?;
    let after = list_volume(&again);
    output(hdiutil, &["detach", &again.to_string_lossy()], &work)?;
    check_same_contents(&before, &after?, &DMG_SYSTEM_ENTRIES)
        .map_err(|error| format!("{}: {error}", dmg.display()))?;
    fs::rename(&made, dmg).map_err(|error| format!("{}: {error}", dmg.display()))?;
    println!("{}", dmg.display());
    fs::remove_dir_all(&work).map_err(|error| format!("{}: {error}", work.display()))
}

/// Checks the three macOS assets of the version in `dir` after `mac-sign`: everything `package`
/// and `installers` check, every signed program and bundle's designated requirement is exactly
/// its identifier and the project certificate, and every entry of both `.tar.gz` files is owned
/// by 0, none an AppleDouble `._` entry.
fn mac_check(root: &Path, dir: &Path) -> Result<()> {
    let (version, files) = mac_files(root, dir)?;
    // The archive, the .app.tar.gz and the .dmg, in that order (`mac_assets`).
    let [archive, app, dmg] = &files;
    let target = target("aarch64-apple-darwin")?;
    let parent = archive.parent().unwrap_or(archive);
    let work = parent.join(".mac-check");
    fresh(&work)?;
    check_archive(target, archive, &work.join("archive"), &version)?;
    for installer in target.installers {
        let file = parent.join(installer_name(&version, installer));
        check_installer(target, installer, &file, &work, &version)?;
    }
    for file in [archive, app] {
        let listing = output(
            Path::new("/usr/bin/tar"),
            &["--numeric-owner", "-tvzf", &file.to_string_lossy()],
            &work,
        )?;
        check_owners(&listing).map_err(|error| format!("{}: {error}", file.display()))?;
        let names = output(
            Path::new("/usr/bin/tar"),
            &["-tzf", &file.to_string_lossy()],
            &work,
        )?;
        check_no_apple_double(&names).map_err(|error| format!("{}: {error}", file.display()))?;
    }
    let requirements = |dir: &Path, cli_beside: bool| -> Result<()> {
        for (path, identifier) in mac_sign_targets(dir, cli_beside) {
            output(
                Path::new("/usr/bin/codesign"),
                &["--verify", "--strict", &path.to_string_lossy()],
                dir,
            )?;
            let said = output_all(
                Path::new("/usr/bin/codesign"),
                &["-d", "-r-", &path.to_string_lossy()],
                dir,
            )?;
            // The bundle takes its identifier from Info.plist.
            check_requirement(
                &said,
                identifier.unwrap_or(xtask::IDENTIFIER),
                MAC_CERTIFICATE,
            )
            .map_err(|error| format!("{}: {error}", path.display()))?;
            println!("{}: signed with the project certificate", path.display());
        }
        Ok(())
    };
    let tar = Path::new("/usr/bin/tar");
    let unpacked = work.join("archive-requirements");
    fresh(&unpacked)?;
    output(
        tar,
        &[
            "-xzf",
            &archive.to_string_lossy(),
            "-C",
            &unpacked.to_string_lossy(),
        ],
        &work,
    )?;
    requirements(&unpacked.join(package_name(&version, target)), true)?;
    let unpacked = work.join("app-requirements");
    fresh(&unpacked)?;
    output(
        tar,
        &[
            "-xzf",
            &app.to_string_lossy(),
            "-C",
            &unpacked.to_string_lossy(),
        ],
        &work,
    )?;
    requirements(&unpacked, false)?;
    let mounted = work.join("dmg-requirements");
    fresh(&mounted)?;
    let hdiutil = Path::new("/usr/bin/hdiutil");
    let args = dmg_attach_args(dmg, &mounted);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    output(hdiutil, &args, &work)?;
    let checked = requirements(&mounted, false);
    output(hdiutil, &["detach", &mounted.to_string_lossy()], &work)?;
    checked?;
    fs::remove_dir_all(&work).map_err(|error| format!("{}: {error}", work.display()))?;
    println!(
        "{} holds the signed macOS files of {version}.",
        parent.display()
    );
    Ok(())
}

/// Runs a program and returns what it printed on both outputs; fails on a non-zero exit.
/// `codesign -d` prints part of its answer on standard error.
fn output_all(program: &Path, args: &[&str], dir: &Path) -> Result<String> {
    let result = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|error| format!("Cannot run {}: {error}", program.display()))?;
    let said = [&result.stdout, &result.stderr]
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .join("\n");
    if !result.status.success() {
        return Err(format!(
            "{} {} failed ({}): {}",
            program.display(),
            args.join(" "),
            result.status,
            said.trim()
        ));
    }
    Ok(said)
}

/// Every file of a disk image's volume mounted at `mount`, as `list_files` lists a folder,
/// hidden files and links included; the entries the system may add at its top
/// (`DMG_SYSTEM_ENTRIES`) are listed by name only, never read.
fn list_volume(mount: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    let entries =
        fs::read_dir(mount).map_err(|error| format!("Cannot list {}: {error}", mount.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("Cannot list {}: {error}", mount.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if folder && !DMG_SYSTEM_ENTRIES.contains(&name.as_str()) {
            files.extend(
                list_files(&entry.path())?
                    .into_iter()
                    .map(|file| format!("{name}/{file}")),
            );
        } else {
            files.push(name);
        }
    }
    files.sort();
    Ok(files)
}
