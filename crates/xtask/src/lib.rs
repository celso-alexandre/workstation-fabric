//! Workstation Fabric's release tool: version bumps, release notes, the release plan, the
//! archives and the installers. `docs/RELEASING.md` describes how the release workflow uses it.
//! The functions here decide; `main.rs` reads the arguments and runs `gh`, `git`, `tar`,
//! `cargo packager` and the unpacking tools.

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};

pub mod languages;

/// The names the macOS virtual microphone's plug-in (`crates/wsf-microphone`) and its bundle
/// share; the plug-in's own file, so this crate still compiles nothing but its own code.
#[path = "../../wsf-microphone/src/names.rs"]
pub mod microphone_names;
use microphone_names as mic;

pub type Result<T> = std::result::Result<T, String>;

const BUMP: &str = "Bump the version with `cargo run -p xtask -- version patch`.";

/// The name of packages and archives, and of the `.deb`.
pub const NAME: &str = "workstation-fabric";
/// The name users see: the app bundle, the setup, the desktop entry and the release title.
pub const PRODUCT: &str = "Workstation Fabric";
/// The bundle identifier of the macOS app.
pub const IDENTIFIER: &str = "workstation-fabric.app";

/// `x.y.z` with plain numbers: digits only, no leading zeros.
pub fn parse_version(text: &str) -> Option<[u64; 3]> {
    let mut parts = text.split('.');
    let mut version = [0; 3];
    for slot in &mut version {
        let part = parts.next()?;
        if part.is_empty()
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(version)
}

/// Orders two versions; anything that is not x.y.z sorts below every version.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    parse_version(a).cmp(&parse_version(b))
}

/// The version `request` (`patch`, `minor`, `major` or x.y.z) names after `current`.
pub fn next_version(current: &str, request: &str) -> Result<String> {
    let [major, minor, patch] = parse_version(current)
        .ok_or_else(|| format!("The current version {current} is not x.y.z."))?;
    let next = match request {
        "major" => format!("{}.0.0", major + 1),
        "minor" => format!("{major}.{}.0", minor + 1),
        "patch" => format!("{major}.{minor}.{}", patch + 1),
        _ if parse_version(request).is_some() => request.to_string(),
        _ => return Err(format!("Use x.y.z, patch, minor or major, not {request}.")),
    };
    if compare_versions(&next, current) != Ordering::Greater {
        return Err(format!(
            "The new version {next} must be greater than {current}."
        ));
    }
    Ok(next)
}

/// The version a bump to `request` releases. Normally the next one (`next_version`); naming the
/// current version itself releases it as it is when `CHANGELOG.md` has no section for it yet,
/// so the first release keeps the version the workspace started with.
pub fn release_version(current: &str, request: &str, changelog: &str) -> Result<String> {
    if request == current && !has_section(changelog, current) {
        return Ok(current.to_string());
    }
    next_version(current, request)
}

/// Whether CHANGELOG.md has a `## [version]` section.
fn has_section(changelog: &str, version: &str) -> bool {
    let heading = format!("## [{version}]");
    changelog.lines().any(|line| line.starts_with(&heading))
}

/// The quoted value of `key = "value"`, a line of Cargo.toml or Cargo.lock.
fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line
        .trim()
        .strip_prefix(key)?
        .trim_start()
        .strip_prefix('=')?;
    rest.trim().strip_prefix('"')?.strip_suffix('"')
}

/// Line index and value of `version` in `[workspace.package]`.
fn manifest_version(cargo_toml: &str) -> Result<(usize, String)> {
    let mut section = "";
    for (index, line) in cargo_toml.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed;
        } else if section == "[workspace.package]"
            && let Some(version) = quoted(line, "version")
        {
            return Ok((index, version.to_string()));
        }
    }
    Err("Cargo.toml has no version in [workspace.package].".to_string())
}

/// Name, version and the version's line index of each `[[package]]` in Cargo.lock without a
/// `source`: the workspace's own crates.
fn lock_members(cargo_lock: &str) -> Vec<(String, String, usize)> {
    #[derive(Default)]
    struct Block {
        name: String,
        version: Option<(String, usize)>,
        source: bool,
    }
    let mut members = Vec::new();
    let mut finish = |block: Option<Block>| {
        if let Some(Block {
            name,
            version: Some((version, index)),
            source: false,
        }) = block
        {
            members.push((name, version, index));
        }
    };
    let mut block: Option<Block> = None;
    for (index, line) in cargo_lock.lines().enumerate() {
        if line.trim().starts_with('[') {
            finish(block.take());
            block = (line.trim() == "[[package]]").then(Block::default);
        } else if let Some(block) = &mut block {
            if let Some(name) = quoted(line, "name") {
                block.name = name.to_string();
            } else if let Some(version) = quoted(line, "version") {
                block.version = Some((version.to_string(), index));
            } else if quoted(line, "source").is_some() {
                block.source = true;
            }
        }
    }
    finish(block);
    members
}

/// The workspace version; fails when Cargo.toml and the workspace crates in Cargo.lock differ.
pub fn current_version(cargo_toml: &str, cargo_lock: &str) -> Result<String> {
    let (_, version) = manifest_version(cargo_toml)?;
    let members = lock_members(cargo_lock);
    if members.is_empty() {
        return Err("Cargo.lock lists no workspace crate.".to_string());
    }
    let other: Vec<String> = members
        .iter()
        .filter(|(_, member, _)| *member != version)
        .map(|(name, member, _)| format!("{name} {member}"))
        .collect();
    if !other.is_empty() {
        return Err(format!(
            "Versions disagree: Cargo.toml has {version}, Cargo.lock has {}. Run `cargo check` to update Cargo.lock, or undo the partial bump.",
            other.join(", ")
        ));
    }
    Ok(version)
}

/// Replaces the quoted value on the given lines, keeping everything else byte for byte.
fn replace_on_lines(text: &str, lines: &[usize], old: &str, new: &str) -> String {
    text.split_inclusive('\n')
        .enumerate()
        .map(|(index, line)| {
            if lines.contains(&index) {
                line.replacen(&format!("\"{old}\""), &format!("\"{new}\""), 1)
            } else {
                line.to_string()
            }
        })
        .collect()
}

/// Cargo.toml and Cargo.lock with every workspace version set to `version`.
pub fn set_version(cargo_toml: &str, cargo_lock: &str, version: &str) -> Result<(String, String)> {
    let current = current_version(cargo_toml, cargo_lock)?;
    if parse_version(version).is_none() {
        return Err(format!("{version} is not x.y.z."));
    }
    let (line, _) = manifest_version(cargo_toml)?;
    let members: Vec<usize> = lock_members(cargo_lock)
        .into_iter()
        .map(|(_, _, index)| index)
        .collect();
    Ok((
        replace_on_lines(cargo_toml, &[line], &current, version),
        replace_on_lines(cargo_lock, &members, &current, version),
    ))
}

const UNRELEASED: &str = "## [Unreleased]";

/// CHANGELOG.md with `Unreleased` renamed to `[version] - day` under a new empty `Unreleased`.
pub fn release_changelog(text: &str, version: &str, day: &str) -> Result<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let start = lines
        .iter()
        .position(|line| line.trim_end() == UNRELEASED)
        .ok_or("CHANGELOG.md has no `## [Unreleased]` section.")?;
    if has_section(text, version) {
        return Err(format!("CHANGELOG.md already has a section for {version}."));
    }
    let listed = lines[start + 1..]
        .iter()
        .take_while(|line| !line.starts_with("## "))
        .any(|line| line.starts_with("- "));
    if !listed {
        return Err("Nothing is listed under Unreleased in CHANGELOG.md.".to_string());
    }
    let end = if lines[start].ends_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut updated = String::with_capacity(text.len() + 32);
    for (index, line) in lines.iter().enumerate() {
        if index == start {
            updated.push_str(&format!(
                "{UNRELEASED}{end}{end}## [{version}] - {day}{end}"
            ));
        } else {
            updated.push_str(line);
        }
    }
    Ok(updated)
}

/// The UTC day of `seconds` since 1970, `2026-12-17`.
pub fn utc_day(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    // Civil date from days (Howard Hinnant), proleptic Gregorian calendar.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// The UTC time of `seconds` since 1970 in RFC 3339 to the second, `2026-12-17T09:05:00Z`.
pub fn utc_time(seconds: i64) -> String {
    let second = seconds.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        utc_day(seconds),
        second / 3600,
        second / 60 % 60,
        second % 60
    )
}

/// Sets the version in Cargo.toml, Cargo.lock and CHANGELOG.md under `root`, and returns it.
/// Every file is prepared before any is written, so a failure changes nothing.
pub fn bump_version(root: &Path, request: &str, day: &str) -> Result<String> {
    let read = |name: &str| {
        fs::read_to_string(root.join(name)).map_err(|error| format!("Cannot read {name}: {error}"))
    };
    let (cargo_toml, cargo_lock, changelog) = (
        read("Cargo.toml")?,
        read("Cargo.lock")?,
        read("CHANGELOG.md")?,
    );
    let next = release_version(
        &current_version(&cargo_toml, &cargo_lock)?,
        request,
        &changelog,
    )?;
    let changelog = release_changelog(&changelog, &next, day)?;
    let (cargo_toml, cargo_lock) = set_version(&cargo_toml, &cargo_lock, &next)?;
    for (name, text) in [
        ("Cargo.toml", cargo_toml),
        ("Cargo.lock", cargo_lock),
        ("CHANGELOG.md", changelog),
    ] {
        fs::write(root.join(name), text)
            .map_err(|error| format!("Cannot write {name}: {error}"))?;
    }
    Ok(next)
}

/// The release notes of `version`: its CHANGELOG.md section as plain text. A summary paragraph
/// if the section has one, then each group as its title line (`Added`, no `###`) followed by
/// its items as `- item`, each on one line; a blank line between them, and no version heading.
pub fn release_notes(text: &str, version: &str) -> Result<String> {
    let heading = format!("## [{version}]");
    let mut lines = text.lines();
    if !lines.any(|line| line.starts_with(&heading)) {
        return Err(format!("CHANGELOG.md has no section for {version}."));
    }
    let mut summary: Vec<&str> = Vec::new();
    // (title, items) of each group.
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for line in lines.take_while(|line| !line.starts_with("## ")) {
        if let Some(title) = line.strip_prefix("### ") {
            groups.push((title.trim(), Vec::new()));
        } else if line.trim().is_empty() {
            continue;
        } else if let Some((_, items)) = groups.last_mut() {
            if let Some(item) = line.strip_prefix("- ") {
                items.push(item.trim().to_string());
            } else if let Some(item) = items.last_mut().filter(|_| line.starts_with(' ')) {
                // A wrapped item continues on an indented line.
                item.push(' ');
                item.push_str(line.trim());
            } else {
                return Err(format!(
                    "CHANGELOG.md, {version}: write changes as `- ` items, not {line:?}."
                ));
            }
        } else {
            summary.push(line.trim());
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if !summary.is_empty() {
        parts.push(summary.join(" "));
    }
    for (title, items) in groups.iter().filter(|(_, items)| !items.is_empty()) {
        let items: Vec<String> = items.iter().map(|item| format!("- {item}")).collect();
        parts.push(format!("{title}\n{}", items.join("\n")));
    }
    if groups.iter().all(|(_, items)| items.is_empty()) {
        return Err(format!(
            "The {version} section of CHANGELOG.md lists no changes."
        ));
    }
    Ok(parts.join("\n\n"))
}

/// A GitHub release, as `gh api repos/{repo}/releases` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub draft: bool,
}

/// Releases from lines of `tag<TAB>draft`.
pub fn parse_releases(tsv: &str) -> Vec<Release> {
    tsv.lines()
        .filter_map(|line| {
            let mut fields = line.trim_end_matches('\r').split('\t');
            let tag = fields.next().filter(|tag| !tag.is_empty())?;
            Some(Release {
                tag: tag.to_string(),
                draft: fields.next() == Some("true"),
            })
        })
        .collect()
}

/// Tag `v{version}` on the remote, as `git ls-remote` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteTag {
    /// An annotated tag, with the commit it tags (its `^{}` line).
    Annotated(String),
    /// A tag without a `^{}` line, which the workflow never makes.
    Lightweight,
}

/// Tag `tag` from `git ls-remote` output; `None` when it does not exist.
pub fn remote_tag(ls_remote: &str, tag: &str) -> Option<RemoteTag> {
    let name = format!("refs/tags/{tag}");
    let find = |wanted: &str| {
        ls_remote.lines().find_map(|line| {
            let (commit, reference) = line.split_once('\t')?;
            (reference.trim() == wanted).then(|| commit.trim().to_string())
        })
    };
    match find(&format!("{name}^{{}}")) {
        Some(commit) => Some(RemoteTag::Annotated(commit)),
        None => find(&name).map(|_| RemoteTag::Lightweight),
    }
}

/// What the plan reads from GitHub and git.
pub struct Facts<'a> {
    pub branch: &'a str,
    pub version: &'a str,
    pub releases: &'a [Release],
    /// Tag `v{version}` on the remote, if it exists.
    pub remote_tag: Option<&'a RemoteTag>,
    pub head: &'a str,
}

/// What a push to `main` does.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Build and publish the version as the latest release; `tagged` says its tag already
    /// exists at this commit.
    Publish {
        tagged: bool,
    },
    None(String),
}

/// What a push to `branch` at `version` does: `main` publishes a version newer than every
/// release; everything else publishes nothing.
pub fn release_plan(facts: &Facts) -> Plan {
    let Facts {
        branch,
        version,
        releases,
        remote_tag,
        head,
    } = *facts;
    let tag = format!("v{version}");
    if branch != "main" {
        return Plan::None("Only main publishes releases.".to_string());
    }
    if parse_version(version).is_none() {
        return Plan::None(format!(
            "The version {version} is not plain x.y.z, the only kind {PRODUCT} publishes."
        ));
    }
    let existing = releases.iter().find(|release| release.tag == tag);
    // Only a token that can write sees drafts: the release job's second plan.
    if existing.is_some_and(|release| release.draft) {
        return Plan::None(format!(
            "{tag} is a draft on GitHub, as a release creation stopped during its uploads leaves behind: delete the draft on GitHub, then run the workflow again."
        ));
    }
    if existing.is_some() {
        return Plan::None(format!("{tag} is already released. {BUMP}"));
    }
    let tag_commit = match remote_tag {
        Some(RemoteTag::Lightweight) => {
            return Plan::None(format!(
                "{tag} is a lightweight tag; delete it on GitHub, the workflow creates an annotated one."
            ));
        }
        Some(RemoteTag::Annotated(commit)) => Some(commit.as_str()),
        None => None,
    };
    // A tag without a release at this commit: a run stopped between tagging and releasing.
    let tagged = tag_commit == Some(head);
    if tag_commit.is_some() && !tagged {
        return Plan::None(format!(
            "{tag} already tags another commit; delete it on GitHub or bump the version."
        ));
    }
    let newest = releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| release.tag.strip_prefix('v'))
        .filter(|version| parse_version(version).is_some())
        .max_by(|a, b| compare_versions(a, b));
    if let Some(newest) = newest
        && compare_versions(version, newest) != Ordering::Greater
    {
        return Plan::None(format!("{version} is not newer than {newest}. {BUMP}"));
    }
    Plan::Publish { tagged }
}

/// The notes the release of `plan` will carry, `None` when nothing is released; an error when
/// they would be missing or empty, so the plan fails before anything is built or tagged.
pub fn plan_notes(changelog: &str, version: &str, plan: &Plan) -> Result<Option<String>> {
    match plan {
        Plan::None(_) => Ok(None),
        Plan::Publish { .. } => release_notes(changelog, version).map(Some),
    }
}

/// Width and height of a PNG, from its IHDR chunk.
pub fn png_size(png: &[u8]) -> Result<(u32, u32)> {
    let field = |at: usize| png.get(at..at + 4).and_then(|b| b.try_into().ok());
    match (png.get(..8), png.get(12..16), field(16), field(20)) {
        (Some(b"\x89PNG\r\n\x1a\n"), Some(b"IHDR"), Some(w), Some(h)) => {
            Ok((u32::from_be_bytes(w), u32::from_be_bytes(h)))
        }
        _ => Err("Not a PNG file.".to_string()),
    }
}

/// A Windows `.ico` holding each square PNG of at most 256 pixels as it is, smallest first;
/// Windows reads PNG entries since Vista.
pub fn ico(pngs: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut images = Vec::new();
    for png in pngs {
        let (w, h) = png_size(png)?;
        if w != h || w > 256 {
            return Err(format!(
                "An icon image must be square and at most 256 pixels, not {w}x{h}."
            ));
        }
        images.push((w, png));
    }
    images.sort_by_key(|(size, _)| *size);
    let count = u16::try_from(images.len()).map_err(|_| "Too many icon images.")?;
    let mut out = [0u16, 1, count]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect::<Vec<u8>>();
    let mut offset = 6 + 16 * images.len();
    for (size, png) in &images {
        // 0 stands for 256 in the one-byte width and height.
        let side = u8::try_from(*size).unwrap_or(0);
        out.extend([side, side, 0, 0]);
        out.extend(1u16.to_le_bytes());
        out.extend(32u16.to_le_bytes());
        for value in [png.len(), offset] {
            out.extend(
                u32::try_from(value)
                    .map_err(|_| "Icon too large.")?
                    .to_le_bytes(),
            );
        }
        offset += png.len();
    }
    for (_, png) in images {
        out.extend(png);
    }
    Ok(out)
}

/// Apple's `.icns` types that hold a PNG of each side: the plain size and the double-density
/// size it also serves. Not `icp4`, `icp5` and `icp6` (16, 32 and 64 pixels, plain): macOS draws
/// a PNG in them as noise in an app's icon, and without them scales the double-density ones.
const ICNS_TYPES: [(u32, &[&[u8; 4]]); 6] = [
    (32, &[b"ic11"]),
    (64, &[b"ic12"]),
    (128, &[b"ic07"]),
    (256, &[b"ic08", b"ic13"]),
    (512, &[b"ic09", b"ic14"]),
    (1024, &[b"ic10"]),
];

/// A macOS `.icns` holding the square PNGs of 32 to 1024 pixels under Apple's types for them.
pub fn icns(pngs: &[Vec<u8>]) -> Result<Vec<u8>> {
    let mut entries = Vec::new();
    for png in pngs {
        let (w, h) = png_size(png)?;
        let types = ICNS_TYPES
            .iter()
            .find(|(side, _)| *side == w && w == h)
            .ok_or_else(|| format!("No .icns type holds a {w}x{h} image."))?
            .1;
        for kind in types {
            entries.push((**kind, png));
        }
    }
    entries.sort_by_key(|(kind, _)| *kind);
    let mut body = Vec::new();
    for (kind, png) in entries {
        body.extend(kind);
        let length = u32::try_from(png.len() + 8).map_err(|_| "Icon too large.")?;
        body.extend(length.to_be_bytes());
        body.extend(png);
    }
    let total = u32::try_from(body.len() + 8).map_err(|_| "Icon too large.")?;
    let mut out = b"icns".to_vec();
    out.extend(total.to_be_bytes());
    out.extend(body);
    Ok(out)
}

/// A platform Workstation Fabric publishes an archive for.
pub struct Target {
    pub triple: &'static str,
    /// (file in `target/{triple}/release/`, path in the archive). Each is a program whose
    /// `--version` the checks run; the CLI comes first.
    pub binaries: &'static [(&'static str, &'static str)],
    /// A `.zip` instead of a `.tar.gz`.
    pub zip: bool,
    /// The archive holds the app in a minimal `Workstation Fabric.app`, which `package` signs
    /// ad hoc.
    pub app: bool,
    /// The installers cargo-packager makes for the target, holding the app and the CLI.
    pub installers: &'static [Installer],
}

/// An installer cargo-packager makes.
#[derive(Debug, PartialEq, Eq)]
pub struct Installer {
    /// cargo-packager's name for the format.
    pub format: &'static str,
    /// The word its `install-kind` marker holds, which tells the updater how this copy was
    /// installed.
    pub kind: &'static str,
    /// How cargo-packager's output name ends; for `app` it is a folder, which `installers`
    /// archives.
    pub output: &'static str,
    /// The asset name, with `{version}` for the version.
    pub asset: &'static str,
    /// Paths, relative to where the installer unpacks, that must exist: each found as the last
    /// whole components of an unpacked file's path (`find_file`). The first is the CLI, the
    /// second the app, the last the `install-kind` marker.
    pub required: &'static [&'static str],
}

/// The library of the Visual C++ runtime that `program` loads at its start, if it is a Windows
/// program that needs one. Windows itself does not bring them (D86).
pub fn missing_on_fresh_windows(program: &[u8]) -> Option<&'static str> {
    // As the import table spells them, with the end of the name.
    [
        "VCRUNTIME140.dll\0",
        "VCRUNTIME140_1.dll\0",
        "MSVCP140.dll\0",
    ]
    .into_iter()
    .find(|name| program.windows(name.len()).any(|w| w == name.as_bytes()))
    .map(|name| name.trim_end_matches('\0'))
}

/// The file that tells a copy how it was installed. It holds the kind's word and a newline.
/// The updater (`crates/wsf-update`) reads it from the places `marker_places` lists.
pub const MARKER: &str = "install-kind";

/// The files every archive and installer carries besides the programs.
pub const LICENSES: [&str; 4] = [
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "THIRD_PARTY_LICENSES.md",
    "THIRD_PARTY_NOTICES.md",
];

/// The app bundle, as cargo-packager names it after the product.
pub const APP_BUNDLE: &str = "Workstation Fabric.app";

const WINDOWS_INSTALLED: &[&str] = &[
    "wsf.exe",
    "wsf-app.exe",
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "THIRD_PARTY_LICENSES.md",
    "THIRD_PARTY_NOTICES.md",
    "install-kind",
];
const LINUX_INSTALLED: &[&str] = &[
    "usr/bin/wsf",
    "usr/bin/wsf-app",
    "usr/share/applications/wsf-app.desktop",
    "usr/share/icons/hicolor/256x256/apps/wsf-app.png",
    "usr/lib/wsf-app/LICENSE-MIT",
    "usr/lib/wsf-app/LICENSE-APACHE",
    "usr/lib/wsf-app/THIRD_PARTY_LICENSES.md",
    "usr/lib/wsf-app/THIRD_PARTY_NOTICES.md",
    "usr/lib/wsf-app/install-kind",
];
const MAC_APP: &[&str] = &[
    "Workstation Fabric.app/Contents/MacOS/wsf",
    "Workstation Fabric.app/Contents/MacOS/wsf-app",
    "Workstation Fabric.app/Contents/Info.plist",
    "Workstation Fabric.app/Contents/Resources/workstation-fabric.icns",
    "Workstation Fabric.app/Contents/Resources/LICENSE-MIT",
    "Workstation Fabric.app/Contents/Resources/LICENSE-APACHE",
    "Workstation Fabric.app/Contents/Resources/THIRD_PARTY_LICENSES.md",
    "Workstation Fabric.app/Contents/Resources/THIRD_PARTY_NOTICES.md",
    "Workstation Fabric.app/Contents/_CodeSignature/CodeResources",
    // The virtual microphone's plug-in, signed (D56).
    "Workstation Fabric.app/Contents/Resources/WorkstationFabricMicrophone.driver/Contents/Info.plist",
    "Workstation Fabric.app/Contents/Resources/WorkstationFabricMicrophone.driver/Contents/MacOS/WorkstationFabricMicrophone",
    "Workstation Fabric.app/Contents/Resources/WorkstationFabricMicrophone.driver/Contents/_CodeSignature/CodeResources",
    // The questions macOS asks for the app, in each language (D91).
    "Workstation Fabric.app/Contents/Resources/en.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/pt-BR.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/es-419.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/de.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/fr.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/ru.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/zh-Hans.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/ko.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/ja.lproj/InfoPlist.strings",
    "Workstation Fabric.app/Contents/Resources/install-kind",
];

pub const TARGETS: [Target; 4] = [
    Target {
        triple: "x86_64-pc-windows-msvc",
        binaries: &[("wsf.exe", "wsf.exe"), ("wsf-app.exe", "wsf-app.exe")],
        zip: true,
        app: false,
        // No MSI: it installs for all users as administrator and could not stop the user's
        // own running service (D40).
        installers: &[Installer {
            format: "nsis",
            kind: "nsis",
            output: "-setup.exe",
            asset: "workstation-fabric_{version}_x64-setup.exe",
            required: WINDOWS_INSTALLED,
        }],
    },
    Target {
        triple: "x86_64-unknown-linux-gnu",
        binaries: &[("wsf", "wsf"), ("wsf-app", "wsf-app")],
        zip: false,
        app: false,
        installers: &[
            Installer {
                format: "deb",
                kind: "deb",
                output: ".deb",
                asset: "workstation-fabric_{version}_amd64.deb",
                required: LINUX_INSTALLED,
            },
            // Both are made from the `.deb`'s files by the release tool itself (`from_deb`):
            // cargo-packager makes no RPM, and for Arch only a recipe to build one.
            Installer {
                format: "rpm",
                kind: "rpm",
                output: ".rpm",
                asset: "workstation-fabric-{version}-1.x86_64.rpm",
                required: LINUX_INSTALLED,
            },
            Installer {
                format: "pacman",
                kind: "pacman",
                output: ".pkg.tar.zst",
                asset: "workstation-fabric-{version}-1-x86_64.pkg.tar.zst",
                required: LINUX_INSTALLED,
            },
            Installer {
                format: "appimage",
                kind: "appimage",
                output: ".AppImage",
                asset: "workstation-fabric_{version}_amd64.AppImage",
                required: &[
                    "squashfs-root/usr/bin/wsf",
                    "squashfs-root/usr/bin/wsf-app",
                    "squashfs-root/wsf-app.desktop",
                    "squashfs-root/AppRun",
                    "squashfs-root/usr/lib/wsf-app/LICENSE-MIT",
                    "squashfs-root/usr/lib/wsf-app/LICENSE-APACHE",
                    "squashfs-root/usr/lib/wsf-app/THIRD_PARTY_LICENSES.md",
                    "squashfs-root/usr/lib/wsf-app/THIRD_PARTY_NOTICES.md",
                    "squashfs-root/usr/lib/wsf-app/install-kind",
                ],
            },
        ],
    },
    // The command-line tool only: the app has never been opened on ARM Linux (D40).
    Target {
        triple: "aarch64-unknown-linux-gnu",
        binaries: &[("wsf", "wsf")],
        zip: false,
        app: false,
        installers: &[],
    },
    // The app starts `wsf service` from its own folder, so the bundle holds both programs.
    Target {
        triple: "aarch64-apple-darwin",
        binaries: &[
            ("wsf", "wsf"),
            ("wsf-app", "Workstation Fabric.app/Contents/MacOS/wsf-app"),
            ("wsf", "Workstation Fabric.app/Contents/MacOS/wsf"),
        ],
        zip: false,
        app: true,
        installers: &[
            Installer {
                format: "dmg",
                kind: "app",
                output: ".dmg",
                asset: "workstation-fabric_{version}_aarch64.dmg",
                required: MAC_APP,
            },
            Installer {
                format: "app",
                kind: "app",
                output: ".app",
                asset: "workstation-fabric_{version}_aarch64.app.tar.gz",
                required: MAC_APP,
            },
        ],
    },
];

/// The target this tool runs on, the only one whose binaries it can start.
pub const HOST: &str = if cfg!(all(
    target_os = "windows",
    target_env = "msvc",
    target_arch = "x86_64"
)) {
    "x86_64-pc-windows-msvc"
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "x86_64"
)) {
    "x86_64-unknown-linux-gnu"
} else if cfg!(all(
    target_os = "linux",
    target_env = "gnu",
    target_arch = "aarch64"
)) {
    "aarch64-unknown-linux-gnu"
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "aarch64-apple-darwin"
} else {
    ""
};

pub fn target(triple: &str) -> Result<&'static Target> {
    TARGETS
        .iter()
        .find(|target| target.triple == triple)
        .ok_or_else(|| {
            let known: Vec<&str> = TARGETS.iter().map(|target| target.triple).collect();
            format!("Unknown target {triple}; use one of {}.", known.join(", "))
        })
}

/// `workstation-fabric-{version}-{triple}`, the archive's top folder.
pub fn package_name(version: &str, target: &Target) -> String {
    format!("{NAME}-{version}-{}", target.triple)
}

pub fn archive_name(version: &str, target: &Target) -> String {
    let extension = if target.zip { "zip" } else { "tar.gz" };
    format!("{}.{extension}", package_name(version, target))
}

/// Every asset a release of `version` publishes: the archives and the installers.
pub fn asset_names(version: &str) -> Vec<String> {
    TARGETS
        .iter()
        .flat_map(|target| {
            std::iter::once(archive_name(version, target)).chain(
                target
                    .installers
                    .iter()
                    .map(|installer| installer_name(version, installer)),
            )
        })
        .collect()
}

/// The release's feed for the updater: the version, its notes and every asset's signature.
pub const FEED: &str = "latest.json";

/// Every file a release of `version` publishes: its assets, a minisign signature
/// `<asset>.minisig` for each, and the feed.
pub fn release_files(version: &str) -> Vec<String> {
    let assets = asset_names(version);
    let signatures: Vec<String> = assets
        .iter()
        .map(|asset| format!("{asset}.minisig"))
        .collect();
    assets
        .into_iter()
        .chain(signatures)
        .chain([FEED.to_string()])
        .collect()
}

/// The SHA-1 fingerprint of the project's self-signed code-signing certificate (common name
/// "Workstation Fabric", RSA 3072), made on 2026-12-18 and valid until 2046-12-13. `mac-sign`
/// signs the macOS release files with it, so that macOS can keep the permissions granted to the
/// app across updates (DECISIONS.md D41, decision 8). Empty, `mac-sign` refuses to run: the
/// release then fails closed instead of shipping ad hoc signatures.
pub const MAC_CERTIFICATE: &str = "772947B9FDB77C8E20A691A7D133128DC1052D44";

/// The volume name of the `.dmg`: cargo-packager names it after the product.
pub const DMG_VOLUME: &str = PRODUCT;

/// The macOS assets of `version` that `mac-sign` signs again, in this order, which its callers
/// rely on: the archive, the `.app.tar.gz` and the `.dmg`, each picked by its format, not by
/// where `TARGETS` lists it.
pub fn mac_assets(version: &str) -> Result<[String; 3]> {
    let mac = target("aarch64-apple-darwin")?;
    let installer = |format: &str| {
        mac.installers
            .iter()
            .find(|installer| installer.format == format)
            .map(|installer| installer_name(version, installer))
            .ok_or_else(|| format!("No macOS {format} installer."))
    };
    Ok([
        archive_name(version, mac),
        installer("app")?,
        installer("dmg")?,
    ])
}

/// What `mac-sign` signs in a folder holding the app bundle, inside out: the virtual
/// microphone's plug-in bundle in the app's `Resources` (its own identifier, D56) and the CLI
/// in the bundle (identifier `wsf`), then the app bundle, whose identifier comes from its
/// `Info.plist`; with `cli_beside` (the archive) also the CLI beside the bundle. Each with its
/// identifier, if it needs one.
pub fn mac_sign_targets(dir: &Path, cli_beside: bool) -> Vec<(PathBuf, Option<&'static str>)> {
    let app = dir.join(APP_BUNDLE);
    let contents = app.join("Contents");
    let mut targets = vec![
        (
            contents.join("Resources").join(mic::BUNDLE),
            Some(mic::BUNDLE_ID),
        ),
        (contents.join("MacOS").join("wsf"), Some("wsf")),
        (app, None),
    ];
    if cli_beside {
        targets.push((dir.join("wsf"), Some("wsf")));
    }
    targets
}

/// `codesign`'s arguments that sign `path` with the project certificate from `keychain`, with
/// no timestamp, which would ask Apple's server, and the identifier `identifier` when given.
pub fn codesign_args(path: &Path, keychain: &Path, identifier: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--force".to_string(),
        "--sign".to_string(),
        MAC_CERTIFICATE.to_string(),
        "--keychain".to_string(),
        keychain.to_string_lossy().into_owned(),
        "--timestamp=none".to_string(),
    ];
    if let Some(identifier) = identifier {
        args.extend(["--identifier".to_string(), identifier.to_string()]);
    }
    args.push(path.to_string_lossy().into_owned());
    args
}

/// macOS `tar` (bsdtar) writing `archive` from `name` in `dir`, every entry owned by user and
/// group 0, without the `._` entries it would write for extended attributes.
pub fn mac_tar_args(archive: &Path, dir: &Path, name: &str) -> Vec<String> {
    [
        "--uid",
        "0",
        "--gid",
        "0",
        "--no-mac-metadata",
        "-czf",
        &archive.to_string_lossy(),
        "-C",
        &dir.to_string_lossy(),
        name,
    ]
    .map(String::from)
    .to_vec()
}

/// `hdiutil` attaching `dmg` read-only at `mountpoint`, without Finder.
pub fn dmg_attach_args(dmg: &Path, mountpoint: &Path) -> Vec<String> {
    [
        "attach",
        "-nobrowse",
        "-readonly",
        "-noautoopen",
        "-mountpoint",
        &mountpoint.to_string_lossy(),
        &dmg.to_string_lossy(),
    ]
    .map(String::from)
    .to_vec()
}

/// `hdiutil` making the compressed disk image `dmg` from `folder`, under the volume name
/// cargo-packager gives it.
pub fn dmg_create_args(folder: &Path, dmg: &Path) -> Vec<String> {
    [
        "create",
        "-volname",
        DMG_VOLUME,
        "-srcfolder",
        &folder.to_string_lossy(),
        "-format",
        "UDZO",
        "-ov",
        &dmg.to_string_lossy(),
    ]
    .map(String::from)
    .to_vec()
}

/// Fails unless `text`, what `codesign -d -r-` printed, has the designated requirement codesign
/// derives for the project certificate, exactly: `identifier "<identifier>" and certificate
/// root = H"<sha1>"`, or the same with `certificate leaf`, the hash in either case. Anything
/// more (an `or` or `and` clause, another identifier or hash, a `cdhash`, which an ad hoc
/// signature has) is refused.
pub fn check_requirement(text: &str, identifier: &str, sha1: &str) -> Result<()> {
    let refused = || {
        format!(
            "The designated requirement is not `identifier \"{identifier}\" and certificate root \
             = H\"{sha1}\"`: {text:?}."
        )
    };
    let designated = text
        .lines()
        // codesign marks a requirement it derived rather than one embedded with `#`.
        .find_map(|line| {
            let line = line.trim();
            line.strip_prefix("designated => ")
                .or_else(|| line.strip_prefix("# designated => "))
        })
        .ok_or_else(refused)?;
    // codesign quotes an identifier only when it is not a bare word: `identifier wsf`, but
    // `identifier "workstation-fabric.app"` (seen on macOS 27.2.1 on 2026-12-20).
    let hash = designated
        .strip_prefix(&format!("identifier \"{identifier}\" and certificate "))
        .or_else(|| designated.strip_prefix(&format!("identifier {identifier} and certificate ")))
        .and_then(|rest| {
            rest.strip_prefix("root")
                .or_else(|| rest.strip_prefix("leaf"))
        })
        .and_then(|rest| rest.strip_prefix(" = H\""))
        .and_then(|rest| rest.strip_suffix('"'))
        .ok_or_else(refused)?;
    if !hash.eq_ignore_ascii_case(sha1) {
        return Err(refused());
    }
    Ok(())
}

/// What the system may add at the top of a disk image's volume when it is attached.
pub const DMG_SYSTEM_ENTRIES: [&str; 3] = [".fseventsd", ".Trashes", ".Spotlight-V100"];

/// What a macOS asset holds, as `list_files` lists it, before and after `mac-sign` packed it
/// again: the same entries, but for those under the top-level names in `allowed`
/// ([`DMG_SYSTEM_ENTRIES`] for a disk image's volume, none for an archive).
pub fn check_same_contents(before: &[String], after: &[String], allowed: &[&str]) -> Result<()> {
    let kept = |files: &[String]| -> Vec<String> {
        let mut kept: Vec<String> = files
            .iter()
            .filter(|file| !allowed.contains(&file.split('/').next().unwrap_or(file)))
            .cloned()
            .collect();
        kept.sort();
        kept
    };
    let (before, after) = (kept(before), kept(after));
    let lost: Vec<&String> = before.iter().filter(|f| !after.contains(f)).collect();
    let gained: Vec<&String> = after.iter().filter(|f| !before.contains(f)).collect();
    if lost.is_empty() && gained.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Signing again changed the contents: lost {lost:?}, gained {gained:?}."
    ))
}

/// Fails when `listing`, what `tar -tzf` listed, holds an AppleDouble entry (a last path
/// component starting with `._`), which macOS's tar writes for extended attributes.
pub fn check_no_apple_double(listing: &str) -> Result<()> {
    let found: Vec<&str> = listing
        .lines()
        .map(|line| line.trim().trim_end_matches('/'))
        .filter(|entry| {
            entry
                .rsplit('/')
                .next()
                .is_some_and(|last| last.starts_with("._"))
        })
        .collect();
    if found.is_empty() {
        Ok(())
    } else {
        Err(format!("The archive holds AppleDouble entries: {found:?}."))
    }
}

/// Fails unless every entry `tar --numeric-owner -tvzf` listed in `listing` is owned by user
/// and group 0: bsdtar prints `mode links uid gid size ...`, GNU tar `mode uid/gid size ...`.
pub fn check_owners(listing: &str) -> Result<()> {
    let mut entries = 0;
    for line in listing.lines().filter(|line| !line.trim().is_empty()) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let owner = match fields.get(1) {
            Some(both) if both.contains('/') => both.split_once('/'),
            _ => fields
                .get(2)
                .zip(fields.get(3))
                .map(|(uid, gid)| (*uid, *gid)),
        };
        if owner != Some(("0", "0")) {
            return Err(format!("An archive entry is not owned by 0: {line:?}."));
        }
        entries += 1;
    }
    if entries == 0 {
        return Err("The archive lists no entries.".into());
    }
    Ok(())
}

/// minisign's arguments that sign `dir/asset` with the secret key `key` into
/// `dir/asset.minisig`, with the trusted comment `file:<asset>` that the updater requires.
/// minisign reads the key's password from its standard input.
pub fn sign_args(dir: &Path, key: &Path, asset: &str) -> Vec<String> {
    let file = dir.join(asset).to_string_lossy().into_owned();
    vec![
        "-S".to_string(),
        "-s".to_string(),
        key.to_string_lossy().into_owned(),
        "-m".to_string(),
        file.clone(),
        "-t".to_string(),
        format!("file:{asset}"),
        "-x".to_string(),
        format!("{file}.minisig"),
    ]
}

/// `latest.json`: the version, when it was published (`utc_time`), its release notes and each
/// asset's signature file as text, in the order given.
pub fn feed_json(
    version: &str,
    pub_date: &str,
    notes: &str,
    signatures: &[(String, String)],
) -> String {
    let entries: Vec<String> = signatures
        .iter()
        .map(|(asset, text)| format!("    {}: {}", json(asset), json(text)))
        .collect();
    format!(
        "{{\n  \"version\": {},\n  \"pub_date\": {},\n  \"notes\": {},\n  \"signatures\": {{\n{}\n  }}\n}}\n",
        json(version),
        json(pub_date),
        json(notes),
        entries.join(",\n")
    )
}

/// Fails unless `text`, a marker's content, is `kind` and a newline, as `stage` and
/// `installers` write it.
pub fn check_marker(text: &str, kind: &str) -> Result<()> {
    if text != format!("{kind}\n") {
        return Err(format!("The {MARKER} marker holds {text:?}, not {kind:?}."));
    }
    Ok(())
}

/// The folder of a `/`-separated path, `""` at the top.
fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Where the updater looks for the marker of the program `program`, a `/`-separated path,
/// first match wins: beside it (Windows installers, archives), in `../lib/wsf-app/` (the `.deb`
/// and the AppImage, where cargo-packager puts resources) and in `../Resources/` (the macOS
/// app). A copy without a marker, a development build for one, will never update itself.
pub fn marker_places(program: &str) -> Vec<String> {
    let dir = folder(program);
    let mut places = vec![if dir.is_empty() {
        MARKER.to_string()
    } else {
        format!("{dir}/{MARKER}")
    }];
    // Nothing above the top folder belongs to the package.
    if !dir.is_empty() {
        let up = folder(dir);
        for place in ["lib/wsf-app", "Resources"] {
            places.push(if up.is_empty() {
                format!("{place}/{MARKER}")
            } else {
                format!("{up}/{place}/{MARKER}")
            });
        }
    }
    places
}

/// The marker among `files` that the program `program` finds (`marker_places`).
pub fn find_marker<'a>(program: &str, files: &'a [String]) -> Option<&'a String> {
    marker_places(program)
        .into_iter()
        .find_map(|place| files.iter().find(|file| **file == place))
}

/// The asset name of an installer of `version`.
pub fn installer_name(version: &str, installer: &Installer) -> String {
    installer.asset.replace("{version}", version)
}

/// The first of `files` that is `path` or ends with `/` and `path`: whole path components, so
/// `xusr/bin/wsf` is not `usr/bin/wsf`.
pub fn find_file<'a>(files: &'a [String], path: &str) -> Option<&'a String> {
    files.iter().find(|file| {
        file.strip_suffix(path)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
    })
}

/// The required paths of `installer` that no file of `files` ends with (`find_file`).
pub fn missing_files<'a>(installer: &'a Installer, files: &[String]) -> Vec<&'a str> {
    installer
        .required
        .iter()
        .filter(|path| find_file(files, path).is_none())
        .copied()
        .collect()
}

/// What `program --version` must print: its name without `.exe` and the version, as clap
/// prints it for `wsf` and `wsf-app` prints it itself.
pub fn version_line(program: &str, version: &str) -> String {
    let name = program.rsplit('/').next().unwrap_or(program);
    format!("{} {version}", name.strip_suffix(".exe").unwrap_or(name))
}

/// The lines of cargo-packager's verbose log (`-v`, which also relays its tools' output) that
/// report a download: its own (`Downloading https://...`) and appimagetool's runtime
/// (`Downloading runtime file from ...`). The release job pins every tool beforehand, so a
/// release build downloads nothing.
pub fn downloads(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|line| line.contains("Downloading "))
        .map(str::trim)
        .collect()
}

/// A JSON string literal.
fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// NSIS code cargo-packager puts before the setup's install section (`preinstallSection`).
///
/// First the service: a running `wsf.exe` cannot be replaced or deleted, and cargo-packager's
/// script closes only the app. Before the files are copied, and in the uninstaller before they
/// are deleted, a `wsf.exe` in the install folder is asked to stop the user's own service over
/// its control channel (`wsf console shutdown`, D37), run hidden; it fails when none runs,
/// which is fine. `wsf console shutdown` returns once the service has the request, not when it
/// has exited, so the script then waits up to 10 s until `wsf.exe` can be opened for writing,
/// which Windows refuses while any program runs from that file.
///
/// The uninstaller also removes the app's "Start when I sign in" entry, the
/// value `Workstation Fabric` under the user's `Run` key, unless it runs with
/// `/P` as the setup runs the old uninstaller before it installs another
/// version: then the user's choice stays.
///
/// The uninstaller also removes the lock screen service (`wsf lock-screen remove`, D85), which
/// runs from Program Files and so takes Windows' question for an administrator; not with `/P`
/// either. Answered with No, the service stays, and `wsf` of any copy can remove it later.
///
/// Then the user's `Path`: the install folder is appended to the current user's `Path` (HKCU,
/// no administrator rights needed) unless it is there, and the uninstaller removes it after a
/// successful uninstall. NSIS strings hold at most 1023 characters, so a longer `Path` is
/// never rewritten.
const NSIS_PREINSTALL: &str = r#"!include WinMessages.nsh

!macro StopService
  IfFileExists "$INSTDIR\wsf.exe" 0 service_stopped
  nsExec::Exec /TIMEOUT=10000 '"$INSTDIR\wsf.exe" console shutdown'
  Pop $0
  StrCpy $1 0
  service_wait:
    ClearErrors
    FileOpen $0 "$INSTDIR\wsf.exe" a
    IfErrors service_busy
    FileClose $0
    Goto service_stopped
  service_busy:
    IntOp $1 $1 + 1
    IntCmp $1 40 service_stopped
    Sleep 250
    Goto service_wait
  service_stopped:
!macroend

Section -StopService
  !insertmacro StopService
SectionEnd

Section un.StopService
  !insertmacro StopService
SectionEnd

Section un.RemoveSignIn
  ; The uninstall the setup runs before it installs another version passes /P:
  ; the user's choice to start at sign-in stays.
  ClearErrors
  ${GetOptions} $CMDLINE "/P" $0
  IfErrors 0 sign_in_kept
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Workstation Fabric"
  sign_in_kept:
SectionEnd

Section un.RemoveLockScreen
  ClearErrors
  ${GetOptions} $CMDLINE "/P" $0
  IfErrors 0 lock_screen_kept
  IfFileExists "$PROGRAMFILES64\Workstation Fabric Lock Screen\wsf.exe" 0 lock_screen_kept
  ExecShellWait "runas" "$INSTDIR\wsf.exe" "lock-screen remove" SW_HIDE
  lock_screen_kept:
SectionEnd

Section -AddToUserPath
  ClearErrors
  ReadRegStr $0 HKCU "Environment" "Path"
  IfErrors 0 path_read
  ; No Path value, or one too long to read: only a missing one is created.
  StrCpy $1 0
  path_find:
    EnumRegValue $2 HKCU "Environment" $1
    StrCmp $2 "" path_none
    StrCmp $2 "Path" path_skip
    IntOp $1 $1 + 1
    Goto path_find
  path_none:
    WriteRegExpandStr HKCU "Environment" "Path" "$INSTDIR"
    Goto path_changed
  path_read:
    StrCpy $1 ";$0;"
    StrLen $2 ";$INSTDIR;"
    StrCpy $3 0
  path_scan:
    StrCpy $4 $1 $2 $3
    StrCmp $4 "" path_add
    StrCmp $4 ";$INSTDIR;" path_done
    IntOp $3 $3 + 1
    Goto path_scan
  path_add:
    StrLen $3 $0
    StrLen $4 $INSTDIR
    IntOp $3 $3 + $4
    IntOp $3 $3 + 1
    IntCmp $3 ${NSIS_MAX_STRLEN} path_skip 0 path_skip
    StrCpy $4 $0 1 -1
    StrCmp $4 ";" 0 +2
    StrCpy $0 $0 -1
    StrCmp $0 "" 0 +3
    StrCpy $0 "$INSTDIR"
    Goto +2
    StrCpy $0 "$0;$INSTDIR"
    WriteRegExpandStr HKCU "Environment" "Path" $0
  path_changed:
    SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
    Goto path_done
  path_skip:
    DetailPrint "Path is too long to change; add $INSTDIR to it yourself."
  path_done:
SectionEnd

Function un.onUninstSuccess
  ClearErrors
  ReadRegStr $0 HKCU "Environment" "Path"
  IfErrors path_done
  StrLen $1 $0
  IntCmp $1 1021 0 0 path_done
  StrCpy $1 ";$0;"
  StrLen $2 ";$INSTDIR;"
  StrCpy $3 0
  path_scan:
    StrCpy $4 $1 $2 $3
    StrCmp $4 "" path_scanned
    StrCmp $4 ";$INSTDIR;" 0 path_next
    StrCpy $4 $1 $3
    IntOp $5 $3 + $2
    StrCpy $5 $1 "" $5
    StrCpy $1 "$4;$5"
    Goto path_scan
  path_next:
    IntOp $3 $3 + 1
    Goto path_scan
  path_scanned:
    StrCpy $1 $1 "" 1
    StrCpy $1 $1 -1
    StrCmp $1 $0 path_done
    StrCmp $1 "" 0 +3
    DeleteRegValue HKCU "Environment" "Path"
    Goto +2
    WriteRegExpandStr HKCU "Environment" "Path" $1
    SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
  path_done:
FunctionEnd
"#;

/// The `.deb`'s `Depends`: what `wsf` and `wsf-app` link to, glibc as the Ubuntu 24.04 build
/// needs it, and the Vulkan loader, which GPUI loads at run time to draw.
pub const DEB_DEPENDS: &str =
    "libc6 (>= 2.39), libgcc-s1, libxcb1, libxkbcommon0, libxkbcommon-x11-0, libvulkan1";
/// The `.deb`'s `Recommends`: Mesa's Vulkan drivers, the software fallback for a GPU without
/// one of its own, the libraries `wsf` opens at run time to stream a Linux desktop (D34):
/// PipeWire and libva with its DRM part, and the Wayland client library, which it opens to show
/// displays of peers, under their Ubuntu 24.04 package names. NVIDIA's libraries come with the
/// driver.
pub const DEB_RECOMMENDS: &str =
    "mesa-vulkan-drivers, libpipewire-0.3-0t64, libva2, libva-drm2, libwayland-client0";

/// Where the project lives, for the packages that name a home page.
pub const HOMEPAGE: &str = "https://github.com/gabaeba/workstation-fabric";
const DESCRIPTION: &str = "Combines several computers into one workstation over the local network";

/// What the `.rpm` needs besides the libraries the programs link, which `rpmbuild` finds by
/// itself: the Vulkan loader ([`DEB_DEPENDS`]). By library, not by package: Fedora and openSUSE
/// name their packages differently and both provide these.
pub const RPM_REQUIRES: &str = "libvulkan.so.1()(64bit)";
/// The `.rpm`'s `Recommends`, as in [`DEB_RECOMMENDS`]; the Vulkan drivers come with the desktop.
pub const RPM_RECOMMENDS: [&str; 4] = [
    "libpipewire-0.3.so.0()(64bit)",
    "libva.so.2()(64bit)",
    "libva-drm.so.2()(64bit)",
    "libwayland-client.so.0()(64bit)",
];

/// The spec file that packs the folder `tree`, laid out as the installed system, into the
/// `.rpm`. The files go in as they are: nothing is built, stripped or compiled again.
pub fn rpm_spec(version: &str, tree: &Path) -> String {
    let recommends: String = RPM_RECOMMENDS
        .iter()
        .map(|library| format!("Recommends: {library}\n"))
        .collect();
    format!(
        r#"%global debug_package %{{nil}}
%global _build_id_links none
%global __os_install_post %{{nil}}
%global _binary_payload w19.zstdio
Name: {NAME}
Version: {version}
Release: 1
Summary: {DESCRIPTION}
License: MIT OR Apache-2.0
URL: {HOMEPAGE}
Requires: {RPM_REQUIRES}
{recommends}
%description
{PRODUCT} shares one keyboard and mouse, monitors, sound, the clipboard and files
between computers on the same network.

%install
mkdir -p %{{buildroot}}
cp -a "{tree}/usr" %{{buildroot}}/

%files
%defattr(-,root,root,-)
/usr/bin/wsf
/usr/bin/wsf-app
/usr/lib/wsf-app
/usr/share/applications/wsf-app.desktop
/usr/share/icons/hicolor/*/apps/wsf-app.png
"#,
        tree = tree.display(),
    )
}

/// What the Arch package needs and what it can use, under Arch's package names, as
/// [`DEB_DEPENDS`] and [`DEB_RECOMMENDS`]. pacman's optional dependencies are only shown.
pub const ARCH_DEPENDS: [&str; 6] = [
    "glibc>=2.39",
    "gcc-libs",
    "libxcb",
    "libxkbcommon",
    "libxkbcommon-x11",
    "vulkan-icd-loader",
];
pub const ARCH_OPTIONAL: [&str; 3] = [
    "libpipewire: sound, and showing this computer's screens on another",
    "libva: showing screens with an AMD or Intel GPU",
    "wayland: showing another computer's screens",
];

/// The `.PKGINFO` that makes a `.tar.zst` of an installed layout an Arch package. `size` is that
/// of its files in bytes, `built` in seconds since 1970.
pub fn pkginfo(version: &str, size: u64, built: u64) -> String {
    let mut text = format!(
        "pkgname = {NAME}\npkgbase = {NAME}\npkgver = {version}-1\npkgdesc = {DESCRIPTION}\n\
         url = {HOMEPAGE}\nbuilddate = {built}\npackager = {PRODUCT}\nsize = {size}\n\
         arch = x86_64\nlicense = MIT OR Apache-2.0\n"
    );
    for package in ARCH_DEPENDS {
        text.push_str(&format!("depend = {package}\n"));
    }
    for package in ARCH_OPTIONAL {
        text.push_str(&format!("optdepend = {package}\n"));
    }
    text
}

/// cargo-packager's configuration for one installer of `target`: the app as the main binary
/// with the CLI beside it, from `binaries` (the release folder), into `out`, with the icons in
/// `icons` (`crates/wsf-app/icons`), the licenses from `root`, and the file `marker` as the
/// package's `install-kind` resource. On macOS the app bundle's `Info.plist` gets the keys of
/// the file `usage` (`usage_plist`), and `microphone`, the virtual microphone's signed plug-in
/// bundle, goes into its `Resources` (D56) with the folders `questions` (`languages`). The setup stops the user's service before it
/// replaces or deletes files, and adds the install folder to the user's `PATH`
/// (`NSIS_PREINSTALL`).
#[allow(clippy::too_many_arguments)]
pub fn packager_config(
    target: &Target,
    installer: &Installer,
    version: &str,
    root: &Path,
    binaries: &Path,
    out: &Path,
    icons: &Path,
    marker: &Path,
    usage: &Path,
    microphone: Option<&Path>,
    questions: &[PathBuf],
) -> String {
    let path = |p: &Path| json(&p.to_string_lossy());
    let mut pngs: Vec<String> = [32, 64, 128, 256, 512]
        .iter()
        .map(|side| path(&icons.join("png").join(format!("{NAME}-{side}.png"))))
        .collect();
    pngs.push(path(&icons.join(format!("{NAME}.ico"))));
    pngs.push(path(&icons.join(format!("{NAME}.icns"))));
    let resources: Vec<String> = LICENSES
        .iter()
        .map(|name| (root.join(name), *name))
        .chain([(marker.to_path_buf(), MARKER)])
        // A folder: cargo-packager copies every file under it.
        .chain(microphone.map(|bundle| (bundle.to_path_buf(), mic::BUNDLE)))
        .map(|(src, name)| (src, name.to_string()))
        .chain(questions.iter().map(|folder| {
            let name = folder.file_name().unwrap_or_default();
            (folder.clone(), name.to_string_lossy().into_owned())
        }))
        .map(|(src, name)| format!("{{ \"src\": {}, \"target\": {} }}", path(&src), json(&name)))
        .collect();
    let setup_files = languages::SETUP_FILES.map(|language| {
        let file = root.join(format!("crates/xtask/nsis/{language}.nsh"));
        format!("{}: {}", json(language), path(&file))
    });
    format!(
        r#"{{
  "name": {name},
  "productName": {product},
  "version": {version},
  "identifier": {identifier},
  "publisher": {product},
  "description": {description},
  "category": "Utility",
  "targetTriple": {triple},
  "binariesDir": {binaries},
  "outDir": {out},
  "formats": [{format}],
  "binaries": [{{ "path": "wsf-app", "main": true }}, {{ "path": "wsf" }}],
  "icons": [{icons}],
  "resources": [{resources}],
  "deb": {{
    "packageName": {name},
    "section": "net",
    "priority": {priority},
    "depends": [{depends}]
  }},
  "nsis": {{
    "installerIcon": {ico},
    "preinstallSection": {nsis},
    "languages": [{setup_languages}],
    "customLanguageFiles": {{ {setup_files} }}
  }},
  "macos": {{ "minimumSystemVersion": "11.0", "signingIdentity": "-", "infoPlistPath": {usage} }}
}}
"#,
        name = json(NAME),
        product = json(PRODUCT),
        description = json(DESCRIPTION),
        identifier = json(IDENTIFIER),
        // cargo-packager 0.11.8 has no field for Recommends and writes the priority as the
        // control file's `Priority:` line as it is, so Recommends follows it on its own line.
        // `xtask installers` reads both fields back from the built package.
        priority = json(&format!("optional\nRecommends: {DEB_RECOMMENDS}")),
        depends = DEB_DEPENDS
            .split(", ")
            .map(json)
            .collect::<Vec<_>>()
            .join(", "),
        nsis = json(NSIS_PREINSTALL),
        setup_languages = languages::SETUP.map(json).join(", "),
        setup_files = setup_files.join(", "),
        version = json(version),
        triple = json(target.triple),
        binaries = path(binaries),
        out = path(out),
        format = json(installer.format),
        icons = pngs.join(", "),
        resources = resources.join(", "),
        ico = path(&icons.join(format!("{NAME}.ico"))),
        usage = path(usage),
    )
}

/// Fails unless `names` are exactly the files a release of `version` publishes
/// (`release_files`).
pub fn check_assets(names: &[String], version: &str) -> Result<()> {
    let expected = release_files(version);
    let missing: Vec<&String> = expected
        .iter()
        .filter(|name| !names.contains(name))
        .collect();
    let extra: Vec<&String> = names
        .iter()
        .filter(|name| !expected.contains(name))
        .collect();
    if missing.is_empty() && extra.is_empty() {
        return Ok(());
    }
    Err(format!(
        "Release assets for {version}: missing {missing:?}, unexpected {extra:?}."
    ))
}

/// Why the app asks for the microphone (`NSMicrophoneUsageDescription`): macOS shows it
/// in its question the first time a peer listens to this Mac's microphone.
pub const MICROPHONE_USAGE: &str =
    "Peers that you allow can hear this Mac's microphone, while they listen to it.";

/// Why the app asks to record what the Mac plays (`NSAudioCaptureUsageDescription`), for the
/// process tap of system audio (macOS 14.2 and later).
pub const AUDIO_CAPTURE_USAGE: &str =
    "Peers that you allow can hear what this Mac plays, while they listen to it.";

/// Why the app asks for the camera (`NSCameraUsageDescription`): without the key macOS ends
/// a program that opens one.
pub const CAMERA_USAGE: &str = "Shows the camera of another device in your calls, and gives this Mac's camera to peers that you allow.";

/// The keys that cargo-packager merges into the `Info.plist` of the `.dmg`'s app bundle
/// (`infoPlistPath`), and that `info_plist` carries for the archive.
pub fn usage_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>NSAudioCaptureUsageDescription</key>
	<string>{AUDIO_CAPTURE_USAGE}</string>
	<key>NSCameraUsageDescription</key>
	<string>{CAMERA_USAGE}</string>
	<key>NSMicrophoneUsageDescription</key>
	<string>{MICROPHONE_USAGE}</string>
</dict>
</plist>
"#
    )
}

/// `Info.plist` of the minimal app bundle that holds the app in the macOS archive.
pub fn info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleExecutable</key>
	<string>wsf-app</string>
	<key>CFBundleIdentifier</key>
	<string>{IDENTIFIER}</string>
	<key>CFBundleName</key>
	<string>{PRODUCT}</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>LSMinimumSystemVersion</key>
	<string>11.0</string>
	<key>NSAudioCaptureUsageDescription</key>
	<string>{AUDIO_CAPTURE_USAGE}</string>
	<key>NSCameraUsageDescription</key>
	<string>{CAMERA_USAGE}</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSMicrophoneUsageDescription</key>
	<string>{MICROPHONE_USAGE}</string>
</dict>
</plist>
"#
    )
}

/// The file Cargo builds the virtual microphone's plug-in (`crates/wsf-microphone`) into, in
/// `target/aarch64-apple-darwin/release/`.
pub const MICROPHONE_LIBRARY: &str = "libwsf_microphone.dylib";

/// `Info.plist` of the virtual microphone's plug-in bundle (D56): a CFPlugIn whose factory
/// makes the AudioServerPlugIn type, which `coreaudiod` loads from `/Library/Audio/Plug-Ins/HAL`.
/// The app compares its `CFBundleVersion` with the installed one's.
pub fn microphone_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>{executable}</string>
	<key>CFBundleIdentifier</key>
	<string>{identifier}</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>{name}</string>
	<key>CFBundlePackageType</key>
	<string>BNDL</string>
	<key>CFBundleShortVersionString</key>
	<string>{version}</string>
	<key>CFBundleVersion</key>
	<string>{version}</string>
	<key>CFPlugInFactories</key>
	<dict>
		<key>{factory}</key>
		<string>{function}</string>
	</dict>
	<key>CFPlugInTypes</key>
	<dict>
		<key>{plugin_type}</key>
		<array>
			<string>{factory}</string>
		</array>
	</dict>
	<key>LSMinimumSystemVersion</key>
	<string>11.0</string>
</dict>
</plist>
"#,
        executable = mic::EXECUTABLE,
        identifier = mic::BUNDLE_ID,
        name = mic::DEVICE_NAME,
        factory = mic::FACTORY_UUID,
        function = mic::FACTORY_FUNCTION,
        plugin_type = mic::PLUGIN_TYPE_UUID,
    )
}

/// The files of the plug-in bundle as `microphone_bundle` writes them, relative to its folder;
/// signing adds `Contents/_CodeSignature/CodeResources`.
pub fn microphone_files() -> [String; 2] {
    [
        "Contents/Info.plist".to_string(),
        format!("Contents/MacOS/{}", mic::EXECUTABLE),
    ]
}

/// Writes the plug-in bundle into `parent` from the library in `release`, replacing one that is
/// there, and returns its folder.
pub fn microphone_bundle(release: &Path, parent: &Path, version: &str) -> Result<PathBuf> {
    let fail = |what: &Path, error: std::io::Error| format!("{}: {error}", what.display());
    let bundle = parent.join(mic::BUNDLE);
    if bundle.exists() {
        fs::remove_dir_all(&bundle).map_err(|error| fail(&bundle, error))?;
    }
    let [plist, executable] = microphone_files().map(|file| bundle.join(file));
    let folder = executable.parent().unwrap_or(&bundle);
    fs::create_dir_all(folder).map_err(|error| fail(folder, error))?;
    let library = release.join(MICROPHONE_LIBRARY);
    fs::copy(&library, &executable).map_err(|error| fail(&library, error))?;
    fs::write(&plist, microphone_plist(version)).map_err(|error| fail(&plist, error))?;
    Ok(bundle)
}

/// The archive's marker for the app in its bundle.
const APP_MARKER: &str = "Workstation Fabric.app/Contents/Resources/install-kind";
const APP_PLIST: &str = "Workstation Fabric.app/Contents/Info.plist";
/// Where the archive's app bundle holds the plug-in.
const APP_RESOURCES: &str = "Workstation Fabric.app/Contents/Resources";

/// The documents every archive carries from the repository root.
const DOCUMENTS: [&str; 6] = [
    "README.md",
    "CHANGELOG.md",
    "LICENSE-MIT",
    "LICENSE-APACHE",
    "THIRD_PARTY_LICENSES.md",
    "THIRD_PARTY_NOTICES.md",
];

/// The files `stage` puts in the archive, sorted, with `/` separators.
pub fn archive_files(version: &str, target: &Target) -> Vec<String> {
    let top = package_name(version, target);
    let mut files: Vec<String> = target
        .binaries
        .iter()
        .map(|(_, path)| *path)
        .chain(DOCUMENTS)
        .chain([MARKER])
        .chain(target.app.then_some(APP_PLIST))
        .chain(target.app.then_some(APP_MARKER))
        .map(|path| format!("{top}/{path}"))
        .collect();
    if target.app {
        files.extend(
            microphone_files().map(|file| format!("{top}/{APP_RESOURCES}/{}/{file}", mic::BUNDLE)),
        );
        files.extend(languages::usage_files().map(|f| format!("{top}/{APP_RESOURCES}/{f}")));
    }
    files.sort();
    files
}

/// Every file under `dir`, relative to it, sorted, with `/` separators. A link to a folder (the
/// `Applications` link in a disk image) counts as a file and is not followed.
pub fn list_files(dir: &Path) -> Result<Vec<String>> {
    fn walk(dir: &Path, prefix: &str, files: &mut Vec<String>) -> Result<()> {
        let entries =
            fs::read_dir(dir).map_err(|error| format!("Cannot list {}: {error}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("Cannot list {}: {error}", dir.display()))?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if folder {
                walk(&entry.path(), &format!("{name}/"), files)?;
            } else {
                files.push(name);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, "", &mut files)?;
    files.sort();
    Ok(files)
}

/// Copies the release binaries of `target` from `root/target/{triple}/release` and the
/// documents (README.md, CHANGELOG.md, the licenses and the third-party notices) into a fresh
/// `out/workstation-fabric-{version}-{triple}/`, with the app bundle on macOS, and writes the
/// `install-kind` marker `archive` beside the CLI and in the app's `Resources`, with the
/// virtual microphone's plug-in bundle (`microphone_bundle`) and the questions of macOS in every
/// language there too, before `package` signs the app.
pub fn stage(root: &Path, out: &Path, target: &Target, version: &str) -> Result<PathBuf> {
    let dir = out.join(package_name(version, target));
    let fail = |what: &Path, error: std::io::Error| format!("{}: {error}", what.display());
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|error| fail(&dir, error))?;
    }
    let release = root.join("target").join(target.triple).join("release");
    let copies = target
        .binaries
        .iter()
        .map(|(from, to)| (release.join(from), dir.join(to)))
        .chain(
            DOCUMENTS
                .into_iter()
                .map(|name| (root.join(name), dir.join(name))),
        );
    for (from, to) in copies {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|error| fail(parent, error))?;
        }
        fs::copy(&from, &to).map_err(|error| fail(&from, error))?;
    }
    let mut written = vec![(dir.join(MARKER), "archive\n".to_string())];
    if target.app {
        written.push((dir.join(APP_MARKER), "archive\n".to_string()));
        written.push((dir.join(APP_PLIST), info_plist(version)));
    }
    for (path, text) in written {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| fail(parent, error))?;
        }
        fs::write(&path, text).map_err(|error| fail(&path, error))?;
    }
    if target.app {
        microphone_bundle(&release, &dir.join(APP_RESOURCES), version)?;
        languages::write_usages(&dir.join(APP_RESOURCES))?;
    }
    Ok(dir)
}
