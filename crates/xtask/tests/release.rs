//! The release tool's rules, checked through its public functions. Expected values come from the
//! rules in docs/RELEASING.md, not from the code.

#![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use xtask::{
    AUDIO_CAPTURE_USAGE, CAMERA_USAGE, DMG_SYSTEM_ENTRIES, FEED, Facts, MAC_CERTIFICATE,
    MICROPHONE_USAGE, Plan, Release, RemoteTag, TARGETS, archive_files, archive_name, asset_names,
    bump_version, check_assets, check_marker, check_no_apple_double, check_owners,
    check_requirement, check_same_contents, codesign_args, current_version, dmg_attach_args,
    dmg_create_args, downloads, feed_json, find_file, find_marker, icns, ico, info_plist,
    list_files, mac_assets, mac_sign_targets, mac_tar_args, marker_places, microphone_files,
    microphone_plist, missing_files, next_version, packager_config, parse_releases, parse_version,
    plan_notes, png_size, release_changelog, release_files, release_notes, release_plan,
    release_version, remote_tag, set_version, sign_args, stage, target, usage_plist, utc_day,
    utc_time, version_line,
};

/// A fresh directory, removed when dropped.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "xtask-test-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .to_path_buf()
}

#[test]
fn versions_are_plain_numbers_and_only_go_up() {
    assert_eq!(parse_version("0.10.2"), Some([0, 10, 2]));
    for bad in [
        "1.2",
        "01.2.3",
        "1.02.3",
        "1.2.03",
        "1.2.3-beta",
        "v1.2.3",
        "1.2.3.4",
        "1..3",
        "1.2.+3",
        "+1.2.3",
        "",
        "beta",
    ] {
        assert_eq!(parse_version(bad), None, "{bad}");
    }
    assert_eq!(next_version("0.2.9", "patch").unwrap(), "0.2.10");
    assert_eq!(next_version("0.2.9", "minor").unwrap(), "0.3.0");
    assert_eq!(next_version("0.2.9", "major").unwrap(), "1.0.0");
    assert_eq!(next_version("0.2.9", "0.10.0").unwrap(), "0.10.0");
    for (request, error) in [
        ("0.2.9", "greater"),
        ("0.2.1", "greater"),
        ("0.1.10", "greater"),
        ("0.02.10", "x.y.z"),
        ("beta", "x.y.z"),
        ("0.3", "x.y.z"),
    ] {
        let message = next_version("0.2.9", request).unwrap_err();
        assert!(message.contains(error), "{request}: {message}");
    }
}

const CHANGELOG: &str = "# Changelog

Intro.

## [Unreleased]

### Added

- A new thing.

## [0.2.1] - 2026-12-10

### Fixed

- A fix.

## [0.2.0] - 2026-12-01

### Added

- Feature two.

## [0.1.0] - 2026-11-20

### Added

- First.
";

/// A changelog before the first release: Unreleased and nothing else.
const FIRST: &str = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- Everything.\n";

/// The real Cargo.toml and Cargo.lock, with a synthetic changelog.
fn workspace_copy(changelog: &str) -> Temp {
    let temp = Temp::new();
    for name in ["Cargo.toml", "Cargo.lock"] {
        fs::copy(repository().join(name), temp.0.join(name)).unwrap();
    }
    fs::write(temp.0.join("CHANGELOG.md"), changelog).unwrap();
    temp
}

const RELEASED: &str = "# Changelog\n\n## [Unreleased]\n\n### Added\n\n- A new thing.\n\n## [0.0.1] - 2026-01-01\n\n### Added\n\n- First.\n";

fn read(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap()
}

fn changed_lines(before: &str, after: &str) -> Vec<String> {
    assert_eq!(before.lines().count(), after.lines().count());
    before
        .lines()
        .zip(after.lines())
        .filter(|(a, b)| a != b)
        .map(|(_, b)| b.to_string())
        .collect()
}

#[test]
fn a_bump_sets_every_workspace_version_and_nothing_else() {
    let temp = workspace_copy(RELEASED);
    let dir = &temp.0;
    let (toml, lock) = (read(dir, "Cargo.toml"), read(dir, "Cargo.lock"));
    let before = current_version(&toml, &lock).unwrap();
    let next = next_version(&before, "minor").unwrap();
    assert_eq!(bump_version(dir, "minor", "2026-12-17").unwrap(), next);

    let (new_toml, new_lock) = (read(dir, "Cargo.toml"), read(dir, "Cargo.lock"));
    assert_eq!(current_version(&new_toml, &new_lock).unwrap(), next);
    assert_eq!(
        changed_lines(&toml, &new_toml),
        [format!("version = \"{next}\"")]
    );
    // One version line per workspace crate, each a folder under crates/.
    let crates = fs::read_dir(repository().join("crates"))
        .unwrap()
        .filter(|entry| entry.as_ref().unwrap().path().join("Cargo.toml").exists())
        .count();
    assert_eq!(
        changed_lines(&lock, &new_lock),
        vec![format!("version = \"{next}\""); crates]
    );
    assert!(read(dir, "CHANGELOG.md").contains(&format!(
        "## [Unreleased]\n\n## [{next}] - 2026-12-17\n\n### Added"
    )));
}

#[test]
fn the_first_release_keeps_the_version_the_workspace_has() {
    // Naming the current version releases it as it is while no section has it.
    assert_eq!(release_version("0.1.0", "0.1.0", FIRST).unwrap(), "0.1.0");
    assert_eq!(release_version("0.1.0", "patch", FIRST).unwrap(), "0.1.1");
    assert_eq!(release_version("0.1.0", "0.2.0", FIRST).unwrap(), "0.2.0");
    // Once released, the same version is refused like any version not greater.
    let message = release_version("0.2.1", "0.2.1", CHANGELOG).unwrap_err();
    assert!(message.contains("greater"), "{message}");
    assert!(release_version("0.1.0", "0.0.9", FIRST).is_err());

    let temp = workspace_copy(FIRST);
    let dir = &temp.0;
    let (toml, lock) = (read(dir, "Cargo.toml"), read(dir, "Cargo.lock"));
    let current = current_version(&toml, &lock).unwrap();
    assert_eq!(bump_version(dir, &current, "2026-12-18").unwrap(), current);
    // Only the changelog changes.
    assert_eq!(read(dir, "Cargo.toml"), toml);
    assert_eq!(read(dir, "Cargo.lock"), lock);
    assert_eq!(
        read(dir, "CHANGELOG.md"),
        format!(
            "# Changelog\n\n## [Unreleased]\n\n## [{current}] - 2026-12-18\n\n### Added\n\n- Everything.\n"
        )
    );
    // A second time it is released already.
    assert!(bump_version(dir, &current, "2026-12-19").is_err());
}

#[test]
fn a_failed_bump_writes_nothing() {
    let temp = workspace_copy(RELEASED);
    let dir = &temp.0;
    let files =
        |dir: &Path| ["Cargo.toml", "Cargo.lock", "CHANGELOG.md"].map(|name| read(dir, name));
    let original = files(dir);
    let version = current_version(&original[0], &original[1]).unwrap();

    // Not greater.
    assert!(bump_version(dir, "0.0.1", "2026-12-17").is_err());
    assert_eq!(files(dir), original);

    // Nothing listed under Unreleased.
    fs::write(
        dir.join("CHANGELOG.md"),
        original[2].replace("- A new thing.\n", ""),
    )
    .unwrap();
    let message = bump_version(dir, "patch", "2026-12-17").unwrap_err();
    assert!(message.contains("Nothing is listed"), "{message}");
    assert_eq!(read(dir, "Cargo.toml"), original[0]);
    assert_eq!(read(dir, "Cargo.lock"), original[1]);

    // The next version's section exists already.
    let next = next_version(&version, "patch").unwrap();
    let existing = original[2].replace("## [0.0.1]", &format!("## [{next}]"));
    fs::write(dir.join("CHANGELOG.md"), &existing).unwrap();
    let message = bump_version(dir, "patch", "2026-12-17").unwrap_err();
    assert!(message.contains("already has a section"), "{message}");
    assert_eq!(read(dir, "Cargo.toml"), original[0]);
    assert_eq!(read(dir, "CHANGELOG.md"), existing);

    // Cargo.lock disagrees with Cargo.toml: a partial bump is reported, not guessed.
    fs::write(dir.join("CHANGELOG.md"), &original[2]).unwrap();
    let lock = original[1].replacen(
        &format!("name = \"wsf-cli\"\nversion = \"{version}\""),
        "name = \"wsf-cli\"\nversion = \"9.9.9\"",
        1,
    );
    assert_ne!(lock, original[1]);
    fs::write(dir.join("Cargo.lock"), &lock).unwrap();
    let message = current_version(&original[0], &lock).unwrap_err();
    assert!(message.contains("wsf-cli 9.9.9"), "{message}");
    assert!(bump_version(dir, "patch", "2026-12-17").is_err());
    assert_eq!(read(dir, "Cargo.toml"), original[0]);
    assert_eq!(read(dir, "Cargo.lock"), lock);
    assert_eq!(read(dir, "CHANGELOG.md"), original[2]);
}

#[test]
fn versions_are_read_from_the_workspace_and_the_lock_members_only() {
    let toml = "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.package]\nversion = \"0.4.0\"\nedition = \"2024\"\n\n[workspace.dependencies]\ntokio = { version = \"1.0.0\" }\n";
    let lock = "version = 4\n\n[[package]]\nname = \"tokio\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"wsf-cli\"\nversion = \"0.4.0\"\ndependencies = [\n \"tokio\",\n]\n\n[[package]]\nname = \"zzz\"\nversion = \"0.4.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n";
    assert_eq!(current_version(toml, lock).unwrap(), "0.4.0");
    let (toml, lock) = set_version(toml, lock, "0.5.0").unwrap();
    assert!(toml.contains("[workspace.package]\nversion = \"0.5.0\""));
    assert!(toml.contains("tokio = { version = \"1.0.0\" }"));
    assert!(lock.contains("name = \"wsf-cli\"\nversion = \"0.5.0\""));
    // A registry crate that happens to share the version keeps it.
    assert!(lock.contains("name = \"zzz\"\nversion = \"0.4.0\""));
    assert!(lock.starts_with("version = 4\n"));
    // Only the version in [workspace.package] counts.
    assert!(current_version("[package]\nversion = \"0.5.0\"\n", &lock).is_err());
    assert!(current_version(&toml, "version = 4\n").is_err());
    // Only x.y.z is written.
    for bad in ["0.5", "0.5.0-rc.1", "v0.5.0"] {
        assert!(set_version(&toml, &lock, bad).is_err(), "{bad}");
    }
}

#[test]
fn a_release_renames_unreleased_under_a_new_empty_one() {
    let renamed = release_changelog(CHANGELOG, "0.3.0", "2026-12-17").unwrap();
    assert_eq!(
        renamed,
        CHANGELOG.replace(
            "## [Unreleased]\n",
            "## [Unreleased]\n\n## [0.3.0] - 2026-12-17\n"
        )
    );
    let crlf = CHANGELOG.replace('\n', "\r\n");
    assert_eq!(
        release_changelog(&crlf, "0.3.0", "2026-12-17").unwrap(),
        renamed.replace('\n', "\r\n")
    );
    let message = release_changelog(CHANGELOG, "0.2.0", "2026-12-17").unwrap_err();
    assert!(message.contains("already has a section"), "{message}");
    let message = release_changelog(
        &CHANGELOG.replace("## [Unreleased]", "## Unreleased"),
        "0.3.0",
        "2026-12-17",
    )
    .unwrap_err();
    assert!(message.contains("no `## [Unreleased]`"), "{message}");
    // Group headings alone are not changes.
    let empty = CHANGELOG.replace("- A new thing.\n", "");
    let message = release_changelog(&empty, "0.3.0", "2026-12-17").unwrap_err();
    assert!(message.contains("Nothing is listed"), "{message}");
}

/// A section with a summary and wrapped items in two groups.
const WRAPPED: &str = "## [Unreleased]

## [0.3.0] - 2026-12-18

A summary that
wraps.

### Added

- A first change that
  wraps onto two lines.
- A second change.

### Fixed

- A fix that wraps
  over three
  lines.

## [0.2.0] - 2026-12-01

### Added

- Older.
";

#[test]
fn notes_are_the_versions_section_as_plain_text() {
    // Summary, then each group's bare title and its items, one line each; no version heading.
    let expected = "A summary that wraps.\n\nAdded\n- A first change that wraps onto two lines.\n- A second change.\n\nFixed\n- A fix that wraps over three lines.";
    assert_eq!(release_notes(WRAPPED, "0.3.0").unwrap(), expected);
    assert_eq!(
        release_notes(&WRAPPED.replace('\n', "\r\n"), "0.3.0").unwrap(),
        expected
    );
    assert_eq!(release_notes(WRAPPED, "0.2.0").unwrap(), "Added\n- Older.");
    let message = release_notes(WRAPPED, "0.4.0").unwrap_err();
    assert!(message.contains("no section for 0.4.0"), "{message}");
    // Group headings alone are not changes.
    let empty = WRAPPED.replace("- Older.\n", "");
    let message = release_notes(&empty, "0.2.0").unwrap_err();
    assert!(message.contains("lists no changes"), "{message}");
    let stray = WRAPPED.replace("- A second change.", "A second change.");
    let message = release_notes(&stray, "0.3.0").unwrap_err();
    assert!(message.contains("`- ` items"), "{message}");
}

fn release(tag: &str, draft: bool) -> Release {
    Release {
        tag: tag.to_string(),
        draft,
    }
}

const HEAD: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";

/// The plan with an annotated tag `v{version}` at `tag_at`, if given.
fn plan(branch: &str, version: &str, releases: &[Release], tag_at: Option<&str>) -> Plan {
    let tag = tag_at.map(|commit| RemoteTag::Annotated(commit.to_string()));
    release_plan(&Facts {
        branch,
        version,
        releases,
        remote_tag: tag.as_ref(),
        head: HEAD,
    })
}

fn is_none(plan: &Plan, words: &str) -> bool {
    matches!(plan, Plan::None(reason) if reason.contains(words))
}

fn publish(tagged: bool) -> Plan {
    Plan::Publish { tagged }
}

#[test]
fn only_main_publishes_plain_versions_and_a_draft_stops_it() {
    for branch in ["development", "beta", "feature", "Main"] {
        let p = plan(branch, "0.2.0", &[], None);
        assert!(is_none(&p, "Only main"), "{branch}: {p:?}");
    }
    for version in ["0.2.0-rc.1", "0.2", "v0.2.0", "02.0.0"] {
        let p = plan("main", version, &[], None);
        assert!(is_none(&p, "not plain x.y.z"), "{version}: {p:?}");
    }
    // A stopped `gh release create` leaves a draft: the reason says what to do.
    let draft = [release("v0.2.0", true)];
    for tag_at in [None, Some(HEAD)] {
        let p = plan("main", "0.2.0", &draft, tag_at);
        assert!(
            is_none(
                &p,
                "delete the draft on GitHub, then run the workflow again"
            ),
            "{p:?}"
        );
    }
}

#[test]
fn a_tag_without_a_release_is_finished_at_this_commit_or_refused_elsewhere() {
    // A run stopped between pushing the tag and creating the release: the retry publishes.
    assert_eq!(plan("main", "0.2.0", &[], Some(HEAD)), publish(true));
    let older = [release("v0.1.0", false)];
    assert_eq!(plan("main", "0.2.0", &older, Some(HEAD)), publish(true));
    let p = plan("main", "0.2.0", &older, Some(OTHER));
    assert!(is_none(&p, "already tags another commit"), "{p:?}");
    // The workflow only makes annotated tags; a lightweight one is never published on.
    for releases in [vec![], older.to_vec()] {
        let p = release_plan(&Facts {
            branch: "main",
            version: "0.2.0",
            releases: &releases,
            remote_tag: Some(&RemoteTag::Lightweight),
            head: HEAD,
        });
        assert!(
            is_none(&p, "v0.2.0 is a lightweight tag; delete it on GitHub"),
            "{p:?}"
        );
    }
}

#[test]
fn main_publishes_only_a_version_newer_than_every_release() {
    // The first release: nothing published yet.
    assert_eq!(plan("main", "0.1.0", &[], None), publish(false));
    let releases = [
        release("v0.1.0", false),
        release("v0.2.0", false),
        release("v0.9.0", true),
        release("nightly", false),
    ];
    // A draft does not count as released.
    assert_eq!(plan("main", "0.2.1", &releases, None), publish(false));
    assert_eq!(plan("main", "0.3.0", &releases, None), publish(false));
    for tag_at in [None, Some(HEAD), Some(OTHER)] {
        let p = plan("main", "0.2.0", &releases, tag_at);
        assert!(is_none(&p, "v0.2.0 is already released"), "{p:?}");
    }
    let p = plan("main", "0.1.5", &releases, None);
    assert!(is_none(&p, "not newer than 0.2.0"), "{p:?}");
}

#[test]
fn github_and_git_answers_are_read_exactly() {
    assert_eq!(
        parse_releases("v0.2.0\tfalse\nv0.1.0\tfalse\r\n\nv0.3.0\ttrue\r\n"),
        [
            release("v0.2.0", false),
            release("v0.1.0", false),
            release("v0.3.0", true),
        ]
    );
    assert_eq!(parse_releases(""), []);
    let annotated = format!("{OTHER}\trefs/tags/v0.2.0\n{HEAD}\trefs/tags/v0.2.0^{{}}\n");
    assert_eq!(
        remote_tag(&annotated, "v0.2.0"),
        Some(RemoteTag::Annotated(HEAD.to_string()))
    );
    let lightweight = format!("{HEAD}\trefs/tags/v0.2.0\n");
    assert_eq!(
        remote_tag(&lightweight, "v0.2.0"),
        Some(RemoteTag::Lightweight)
    );
    let others = format!(
        "{HEAD}\trefs/tags/v0.2.0.1\n{HEAD}\trefs/tags/x/v0.2.0\n{HEAD}\trefs/tags/v0.2.0.1^{{}}\n"
    );
    assert_eq!(remote_tag(&others, "v0.2.0"), None);
    assert_eq!(remote_tag("", "v0.2.0"), None);
}

#[test]
fn a_release_carries_notes_or_the_plan_fails() {
    assert_eq!(
        plan_notes(WRAPPED, "0.3.0", &publish(false)).unwrap(),
        Some(release_notes(WRAPPED, "0.3.0").unwrap())
    );
    assert_eq!(
        plan_notes(WRAPPED, "0.4.0", &Plan::None("x".to_string())).unwrap(),
        None
    );
    // The version was not bumped, or its section is empty: no build, no tag.
    for tagged in [false, true] {
        assert!(plan_notes(WRAPPED, "0.4.0", &publish(tagged)).is_err());
        let empty = WRAPPED.replace("- Older.\n", "");
        assert!(plan_notes(&empty, "0.2.0", &publish(tagged)).is_err());
    }
}

#[test]
fn the_changelog_day_is_the_utc_day() {
    for (seconds, day) in [
        (0, "1970-01-01"),
        (-1, "1969-12-31"),
        (951_782_400, "2000-02-29"),
        (951_868_799, "2000-02-29"),
        (951_868_800, "2000-03-01"),
        (1_709_164_800, "2024-02-29"),
        (1_798_761_599, "2026-12-31"),
        (1_798_761_600, "2027-01-01"),
        (4_107_542_400, "2100-03-01"),
    ] {
        assert_eq!(utc_day(seconds), day, "{seconds}");
    }
}

#[test]
fn a_release_holds_the_archives_and_the_installers() {
    let mut names = asset_names("1.2.3");
    names.sort();
    let mut expected = [
        // The archives, one per target.
        "workstation-fabric-1.2.3-x86_64-pc-windows-msvc.zip",
        "workstation-fabric-1.2.3-x86_64-unknown-linux-gnu.tar.gz",
        "workstation-fabric-1.2.3-aarch64-unknown-linux-gnu.tar.gz",
        "workstation-fabric-1.2.3-aarch64-apple-darwin.tar.gz",
        // The installers: Windows x64 (no MSI), Linux x86_64, macOS arm64; none for Linux arm64.
        "workstation-fabric_1.2.3_x64-setup.exe",
        "workstation-fabric_1.2.3_amd64.deb",
        "workstation-fabric-1.2.3-1.x86_64.rpm",
        "workstation-fabric-1.2.3-1-x86_64.pkg.tar.zst",
        "workstation-fabric_1.2.3_amd64.AppImage",
        "workstation-fabric_1.2.3_aarch64.dmg",
        "workstation-fabric_1.2.3_aarch64.app.tar.gz",
    ];
    expected.sort();
    assert_eq!(names, expected);
    assert!(
        target("aarch64-unknown-linux-gnu")
            .unwrap()
            .installers
            .is_empty()
    );
    // No Intel Mac (D40).
    let message = target("x86_64-apple-darwin").err().unwrap();
    assert!(message.contains("Unknown target"), "{message}");
    assert_eq!(
        archive_name("1.2.3", target("x86_64-pc-windows-msvc").unwrap()),
        "workstation-fabric-1.2.3-x86_64-pc-windows-msvc.zip"
    );
    // A release publishes the 11 assets, a minisign signature for each and the feed: 23 files.
    let all: Vec<String> = expected
        .iter()
        .map(|name| name.to_string())
        .chain(expected.iter().map(|name| format!("{name}.minisig")))
        .chain(["latest.json".to_string()])
        .collect();
    assert_eq!(all.len(), 23);
    assert_eq!(FEED, "latest.json");
    let mut files = release_files("1.2.3");
    files.sort();
    let mut sorted = all.clone();
    sorted.sort();
    assert_eq!(files, sorted);
    assert!(check_assets(&all, "1.2.3").is_ok());
    for gone in [
        "workstation-fabric-1.2.3-x86_64-pc-windows-msvc.zip",
        "workstation-fabric-1.2.3-aarch64-unknown-linux-gnu.tar.gz",
        "workstation-fabric_1.2.3_x64-setup.exe",
        "workstation-fabric_1.2.3_amd64.AppImage",
        "workstation-fabric_1.2.3_aarch64.dmg",
        "workstation-fabric_1.2.3_aarch64.dmg.minisig",
        "workstation-fabric-1.2.3-x86_64-pc-windows-msvc.zip.minisig",
        "latest.json",
    ] {
        let fewer: Vec<String> = all.iter().filter(|n| *n != gone).cloned().collect();
        let message = check_assets(&fewer, "1.2.3").unwrap_err();
        assert!(message.contains(gone), "{message}");
    }
    for stray in [
        "workstation-fabric-1.2.3-x86_64-apple-darwin.tar.gz",
        "workstation-fabric_1.2.3_x64_en-US.msi",
        "workstation-fabric_1.2.3_amd64.deb.sig",
        "wsf-1.2.3-x86_64-pc-windows-msvc.zip",
        "SHA256SUMS",
        "latest.json.minisig",
        "workstation-fabric_1.2.3_amd64.deb.minisig.minisig",
        "workstation-fabric_1.2.4_amd64.deb.minisig",
    ] {
        let mut extra = all.clone();
        extra.push(stray.to_string());
        let message = check_assets(&extra, "1.2.3").unwrap_err();
        assert!(message.contains(stray), "{message}");
    }
    // The assets alone are not a release any more, and another version's files are not this one.
    assert!(check_assets(&asset_names("1.2.3"), "1.2.3").is_err());
    assert!(check_assets(&release_files("1.2.4"), "1.2.3").is_err());
}

#[test]
fn the_feed_date_is_the_utc_time_to_the_second() {
    assert_eq!(utc_time(0), "1970-01-01T00:00:00Z");
    assert_eq!(utc_time(-1), "1969-12-31T23:59:59Z");
    assert_eq!(utc_time(951_868_799), "2000-02-29T23:59:59Z");
    assert_eq!(utc_time(1_798_761_599), "2026-12-31T23:59:59Z");
    assert_eq!(utc_time(1_798_794_301), "2027-01-01T09:05:01Z");
}

/// minisign signs one asset into `<asset>.minisig` with the comment the updater requires.
#[test]
fn each_asset_is_signed_with_its_own_name_as_the_trusted_comment() {
    let dir = Path::new("release");
    let key = Path::new("keys/wsf.key");
    let asset = "workstation-fabric_1.2.3_x64-setup.exe";
    let file = dir.join(asset).to_string_lossy().into_owned();
    assert_eq!(
        sign_args(dir, key, asset),
        [
            "-S".to_string(),
            "-s".to_string(),
            key.to_string_lossy().into_owned(),
            "-m".to_string(),
            file.clone(),
            "-t".to_string(),
            "file:workstation-fabric_1.2.3_x64-setup.exe".to_string(),
            "-x".to_string(),
            format!("{file}.minisig"),
        ]
    );
}

/// The workspace version, as the release tool reads it.
fn workspace_version() -> String {
    let root = repository();
    current_version(&read(&root, "Cargo.toml"), &read(&root, "Cargo.lock")).unwrap()
}

/// Runs the release tool with `args`, `password` as WSF_SIGNING_KEY_PASSWORD and `path` as
/// PATH; returns whether it succeeded and what it said on standard error.
fn xtask(args: &[&Path], password: Option<&str>, path: &Path) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command
        .args(args)
        .env("PATH", path)
        .env_remove("WSF_SIGNING_KEY_PASSWORD");
    if let Some(password) = password {
        command.env("WSF_SIGNING_KEY_PASSWORD", password);
    }
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn signing_needs_the_password_every_asset_the_key_and_minisign() {
    let version = workspace_version();
    let release = Temp::new();
    let elsewhere = Temp::new();
    let key = elsewhere.0.join("wsf.key");
    // A PATH without minisign.
    let path = &elsewhere.0;
    let sign = [
        Path::new("sign"),
        Path::new("--dir"),
        &release.0,
        Path::new("--key"),
        &key,
    ];
    for password in [None, Some("")] {
        let (ok, said) = xtask(&sign, password, path);
        assert!(!ok && said.contains("WSF_SIGNING_KEY_PASSWORD"), "{said}");
    }
    // Every missing asset is named, and nothing is signed.
    let assets = asset_names(&version);
    for asset in &assets[1..] {
        fs::write(release.0.join(asset), "package").unwrap();
    }
    let (ok, said) = xtask(&sign, Some("pw"), path);
    assert!(
        !ok && said.contains(&assets[0]) && said.contains("nothing was signed"),
        "{said}"
    );
    fs::write(release.0.join(&assets[0]), "package").unwrap();
    let (ok, said) = xtask(&sign, Some("pw"), path);
    assert!(!ok && said.contains("No signing key"), "{said}");
    fs::write(&key, "key").unwrap();
    let (ok, said) = xtask(&sign, Some("pw"), path);
    assert!(!ok && said.contains("Cannot run minisign"), "{said}");
    assert_eq!(
        list_files(&release.0).unwrap().len(),
        11,
        "no signature written"
    );
}

/// Signing through a stand-in `minisign` script that records its arguments and standard input
/// and exits with `FAKE_EXIT`.
#[cfg(unix)]
#[test]
fn signing_runs_minisign_per_asset_with_the_password_and_stops_when_it_fails() {
    use std::os::unix::fs::PermissionsExt as _;
    let version = workspace_version();
    let release = Temp::new();
    let bin = Temp::new();
    let record = Temp::new();
    let key = bin.0.join("wsf.key");
    fs::write(&key, "key").unwrap();
    let assets = asset_names(&version);
    for asset in &assets {
        fs::write(release.0.join(asset), "package").unwrap();
    }
    let script = bin.0.join("minisign");
    fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$FAKE_RECORD/args\"\ncat >> \"$FAKE_RECORD/stdin\"\necho 'Wrong password for that key' >&2\nexit \"$FAKE_EXIT\"\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let sign = |exit: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .args([
                Path::new("sign"),
                Path::new("--dir"),
                &release.0,
                Path::new("--key"),
                &key,
            ])
            // The stand-in first, the system's tools for the script after it.
            .env("PATH", format!("{}:/usr/bin:/bin", bin.0.display()))
            .env("WSF_SIGNING_KEY_PASSWORD", "pass word")
            .env("FAKE_RECORD", &record.0)
            .env("FAKE_EXIT", exit)
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (ok, said) = sign("0");
    assert!(ok, "{said}");
    let expected: Vec<String> = assets
        .iter()
        .flat_map(|asset| sign_args(&release.0, &key, asset))
        .collect();
    assert_eq!(
        read(&record.0, "args").lines().collect::<Vec<_>>(),
        expected
    );
    assert_eq!(read(&record.0, "stdin"), "pass word\n".repeat(assets.len()));
    // A refusal stops at the first asset, with minisign's message.
    fs::remove_file(record.0.join("args")).unwrap();
    let (ok, said) = sign("2");
    assert!(
        !ok && said.contains(&format!("could not sign {}", assets[0]))
            && said.contains("Wrong password for that key"),
        "{said}"
    );
    assert_eq!(read(&record.0, "args").lines().count(), 9, "one call");
}

#[test]
fn the_feed_carries_the_versions_notes_and_every_signature() {
    let version = workspace_version();
    let release = Temp::new();
    let empty = Temp::new();
    let assets = asset_names(&version);
    let mut signatures = Vec::new();
    for (index, asset) in assets.iter().enumerate() {
        let text = format!(
            "untrusted comment: x\nRUQ{index}\ntrusted comment: file:{asset}\nsig{index}\n"
        );
        fs::write(release.0.join(format!("{asset}.minisig")), &text).unwrap();
        signatures.push((asset.clone(), text));
    }
    let feed = [Path::new("feed"), Path::new("--dir"), &release.0];
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let (ok, said) = xtask(&feed, None, &empty.0);
    assert!(ok, "{said}");
    let written = read(&release.0, "latest.json");
    // The date is when it was written, to the second.
    let before = i64::try_from(before).unwrap();
    let pub_date = (before..before + 60)
        .map(utc_time)
        .find(|date| written.contains(&format!("\"pub_date\": \"{date}\"")))
        .unwrap_or_else(|| panic!("no pub_date of this minute in {written}"));
    let notes = release_notes(&read(&repository(), "CHANGELOG.md"), &version).unwrap();
    assert_eq!(written, feed_json(&version, &pub_date, &notes, &signatures));
    // A missing signature: no feed.
    fs::remove_file(release.0.join("latest.json")).unwrap();
    fs::remove_file(release.0.join(format!("{}.minisig", assets[3]))).unwrap();
    let (ok, said) = xtask(&feed, None, &empty.0);
    assert!(!ok && said.contains(&assets[3]), "{said}");
    assert!(!release.0.join("latest.json").exists());
}

#[test]
fn the_feed_is_json_with_escaped_text() {
    let signatures = [
        ("a.zip".to_string(), "line\n\"quoted\"\\".to_string()),
        ("b.deb".to_string(), "tab\there".to_string()),
    ];
    assert_eq!(
        feed_json("1.2.3", "2026-12-18T10:00:00Z", "Added\n- é", &signatures),
        "{\n  \"version\": \"1.2.3\",\n  \"pub_date\": \"2026-12-18T10:00:00Z\",\n  \"notes\": \"Added\\u000a- é\",\n  \"signatures\": {\n    \"a.zip\": \"line\\u000a\\\"quoted\\\"\\\\\",\n    \"b.deb\": \"tab\\u0009here\"\n  }\n}\n"
    );
}

#[test]
fn each_installer_must_hold_the_app_the_cli_and_the_licenses() {
    let windows = target("x86_64-pc-windows-msvc").unwrap();
    let linux = target("x86_64-unknown-linux-gnu").unwrap();
    let mac = target("aarch64-apple-darwin").unwrap();
    let formats = |t: &xtask::Target| t.installers.iter().map(|i| i.format).collect::<Vec<_>>();
    assert_eq!(formats(windows), ["nsis"]);
    assert_eq!(formats(linux), ["deb", "rpm", "pacman", "appimage"]);
    assert_eq!(formats(mac), ["dmg", "app"]);
    let files = |list: &[&str]| list.iter().map(|f| f.to_string()).collect::<Vec<_>>();
    // Unpacked NSIS: both programs, the licenses and the marker at the top, beside NSIS's own
    // files.
    let nsis = &windows.installers[0];
    let setup = [
        "$PLUGINSDIR/System.dll",
        "LICENSE-APACHE",
        "LICENSE-MIT",
        "THIRD_PARTY_LICENSES.md",
        "THIRD_PARTY_NOTICES.md",
        "install-kind",
        "uninstall.exe",
        "wsf-app.exe",
        "wsf.exe",
    ];
    assert!(missing_files(nsis, &files(&setup)).is_empty());
    assert_eq!(
        missing_files(nsis, &files(&["wsf-app.exe", "my-wsf.exe", "LICENSE-MIT"])),
        [
            "wsf.exe",
            "LICENSE-APACHE",
            "THIRD_PARTY_LICENSES.md",
            "THIRD_PARTY_NOTICES.md",
            "install-kind"
        ]
    );
    // The .deb: both programs in /usr/bin, a desktop entry, the icon, the licenses and the
    // marker.
    let deb = &linux.installers[0];
    let unpacked = [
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
    assert!(missing_files(deb, &files(&unpacked)).is_empty());
    assert_eq!(missing_files(deb, &files(&unpacked[1..])), ["usr/bin/wsf"]);
    assert_eq!(missing_files(deb, &files(&unpacked[..2])), unpacked[2..]);
    // Whole path components only, anywhere a required path is matched.
    let mut other = unpacked.map(String::from).to_vec();
    other[0] = "xusr/bin/wsf".to_string();
    assert_eq!(missing_files(deb, &other), ["usr/bin/wsf"]);
    // The AppImage: the same programs and resources inside the image, with its entry points.
    let appimage = linux.installers.last().unwrap();
    let mut image: Vec<String> = unpacked
        .iter()
        .filter(|f| !f.starts_with("usr/share"))
        .map(|f| format!("squashfs-root/{f}"))
        .collect();
    assert_eq!(
        missing_files(appimage, &image),
        ["squashfs-root/wsf-app.desktop", "squashfs-root/AppRun"]
    );
    image.extend(["squashfs-root/wsf-app.desktop", "squashfs-root/AppRun"].map(String::from));
    assert!(missing_files(appimage, &image).is_empty());
    // The macOS app: both programs (the app starts the service from its own folder), its
    // Info.plist, its icon, the licenses, its ad-hoc signature, the marker and the virtual
    // microphone's signed plug-in bundle (D56).
    let driver = "Workstation Fabric.app/Contents/Resources/WorkstationFabricMicrophone.driver";
    let bundle: Vec<String> = mac.installers[0]
        .required
        .iter()
        .filter(|file| file.ends_with(".lproj/InfoPlist.strings"))
        .map(|file| file.to_string())
        .collect();
    assert_eq!(
        bundle.len(),
        9,
        "the questions of macOS in each language (D91)"
    );
    let app = [
        "Applications",
        "Workstation Fabric.app/Contents/Info.plist",
        "Workstation Fabric.app/Contents/MacOS/wsf",
        "Workstation Fabric.app/Contents/MacOS/wsf-app",
        "Workstation Fabric.app/Contents/Resources/workstation-fabric.icns",
        "Workstation Fabric.app/Contents/Resources/LICENSE-MIT",
        "Workstation Fabric.app/Contents/Resources/LICENSE-APACHE",
        "Workstation Fabric.app/Contents/Resources/THIRD_PARTY_LICENSES.md",
        "Workstation Fabric.app/Contents/Resources/THIRD_PARTY_NOTICES.md",
        "Workstation Fabric.app/Contents/Resources/install-kind",
        "Workstation Fabric.app/Contents/_CodeSignature/CodeResources",
        &format!("{driver}/Contents/Info.plist"),
        &format!("{driver}/Contents/MacOS/WorkstationFabricMicrophone"),
        &format!("{driver}/Contents/_CodeSignature/CodeResources"),
    ];
    let files = |list: &[&str]| [files(list), bundle.clone()].concat();
    for installer in mac.installers {
        assert!(missing_files(installer, &files(&app)).is_empty());
        assert_eq!(
            missing_files(installer, &files(&app[..9])),
            [
                "Workstation Fabric.app/Contents/_CodeSignature/CodeResources",
                app[11],
                app[12],
                app[13],
                "Workstation Fabric.app/Contents/Resources/install-kind"
            ]
        );
        // Without its signature the plug-in is missing.
        assert_eq!(missing_files(installer, &files(&app[..13])), [app[13]]);
        // Another bundle whose name ends the same does not hold the CLI.
        let mut other = files(&app);
        other[2] = "Not Workstation Fabric.app/Contents/MacOS/wsf".to_string();
        assert_eq!(
            missing_files(installer, &other),
            ["Workstation Fabric.app/Contents/MacOS/wsf"]
        );
        assert_eq!(
            find_file(&other, "Workstation Fabric.app/Contents/MacOS/wsf-app"),
            Some(&other[3])
        );
    }
    // The CLI first, the app second: the checks run both, and every installer carries the
    // licenses and the third-party notices.
    for t in [windows, linux, mac] {
        for installer in t.installers {
            let name = |i: usize| Path::new(installer.required[i]).file_name().unwrap();
            assert!(name(0) == "wsf" || name(0) == "wsf.exe", "{installer:?}");
            assert!(
                name(1) == "wsf-app" || name(1) == "wsf-app.exe",
                "{installer:?}"
            );
            for license in [
                "LICENSE-MIT",
                "LICENSE-APACHE",
                "THIRD_PARTY_LICENSES.md",
                "THIRD_PARTY_NOTICES.md",
            ] {
                assert!(
                    installer
                        .required
                        .iter()
                        .any(|path| Path::new(path).file_name().unwrap() == license),
                    "{license} in {installer:?}"
                );
            }
        }
    }
}

#[test]
fn a_marker_holds_exactly_its_word() {
    assert!(check_marker("nsis\n", "nsis").is_ok());
    for wrong in ["msi\n", "nsis", "nsis\r\n", " nsis\n", "nsis\n\n", ""] {
        assert!(check_marker(wrong, "nsis").is_err(), "{wrong:?}");
    }
}

#[test]
fn each_program_finds_its_install_kind_where_the_updater_will_look() {
    // Beside the program, in ../lib/wsf-app and in ../Resources, first match wins.
    assert_eq!(
        marker_places("usr/bin/wsf"),
        [
            "usr/bin/install-kind",
            "usr/lib/wsf-app/install-kind",
            "usr/Resources/install-kind"
        ]
    );
    assert_eq!(
        marker_places("A.app/Contents/MacOS/wsf-app"),
        [
            "A.app/Contents/MacOS/install-kind",
            "A.app/Contents/lib/wsf-app/install-kind",
            "A.app/Contents/Resources/install-kind"
        ]
    );
    assert_eq!(
        marker_places("top/wsf.exe"),
        [
            "top/install-kind",
            "lib/wsf-app/install-kind",
            "Resources/install-kind"
        ]
    );
    // Nothing above the package's top.
    assert_eq!(marker_places("wsf.exe"), ["install-kind"]);
    let both = ["x/bin/install-kind", "x/lib/wsf-app/install-kind"].map(String::from);
    assert_eq!(find_marker("x/bin/wsf", &both), Some(&both[0]));
    // Only those exact places: not a marker deeper in another folder.
    let deeper = ["pkg/usr/lib/wsf-app/install-kind".to_string()];
    assert_eq!(find_marker("usr/bin/wsf", &deeper), None);

    let kinds: Vec<(&str, &str)> = TARGETS
        .iter()
        .flat_map(|t| t.installers)
        .map(|i| (i.format, i.kind))
        .collect();
    // Both macOS formats carry the same bundle.
    assert_eq!(
        kinds,
        [
            ("nsis", "nsis"),
            ("deb", "deb"),
            ("rpm", "rpm"),
            ("pacman", "pacman"),
            ("appimage", "appimage"),
            ("dmg", "app"),
            ("app", "app"),
        ]
    );
    for installer in TARGETS.iter().flat_map(|t| t.installers) {
        let marker = installer.required.last().unwrap();
        assert!(marker.ends_with("install-kind"), "{installer:?}");
        // The unpacked files, under a folder as 7z or hdiutil put them.
        let files: Vec<String> = installer
            .required
            .iter()
            .map(|path| format!("root/{path}"))
            .collect();
        // The CLI and the app both find the marker.
        for program in &files[..2] {
            assert_eq!(
                find_marker(program, &files),
                Some(&format!("root/{marker}")),
                "{program}"
            );
        }
        // A marker under another folder than the programs' is not the one they find.
        for moved in [marker.to_string(), format!("root/x/{marker}")] {
            let elsewhere: Vec<String> = files
                .iter()
                .map(|f| f.replace(&format!("root/{marker}"), &moved))
                .collect();
            assert_eq!(find_marker(&files[0], &elsewhere), None, "{installer:?}");
        }
    }
}

#[test]
fn programs_print_their_name_and_version() {
    assert_eq!(version_line("top/wsf.exe", "1.2.3"), "wsf 1.2.3");
    assert_eq!(version_line("usr/bin/wsf-app", "1.2.3"), "wsf-app 1.2.3");
    assert_eq!(
        version_line("Workstation Fabric.app/Contents/MacOS/wsf", "0.1.0"),
        "wsf 0.1.0"
    );
}

#[test]
fn a_release_build_downloads_no_tool() {
    // Lines recorded from `cargo packager -v` 0.11.8 on Windows and Ubuntu 26.04: a tool it
    // fetched itself, and the runtime appimagetool fetches when LDAI_RUNTIME_FILE is unset.
    let fetched = "DEBUG cargo_packager::util: Downloading https://github.com/tauri-apps/binary-releases/releases/download/nsis-plugins-v0/NSIS-ApplicationID.zip";
    let runtime = "[appimage/stderr] Downloading runtime file from https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64";
    let log = [
        "WARN cargo_packager::package::nsis: NSIS directory is missing some files. Recreating it...",
        fetched,
        "+ dd if=/dev/zero bs=1 count=3 seek=8 conv=notrunc of=/home/user/.cache/.cargo-packager/AppImage/linuxdeploy-x86_64.AppImage",
        "linuxdeploy version 1-alpha (git commit ID 659c9db), GitHub actions build 10 built on 2024-07-26 15:40:22 UTC",
        &format!("  {runtime}\r"),
    ]
    .join("\n");
    assert_eq!(downloads(&log), [fetched, runtime]);
    assert!(downloads(&log.replace(fetched, "").replace(runtime, "")).is_empty());
}

#[test]
fn cargo_packager_gets_the_app_as_main_binary_the_cli_licenses_and_icons() {
    let mac = target("aarch64-apple-darwin").unwrap();
    let root = Path::new("/r");
    let config = packager_config(
        mac,
        &mac.installers[0],
        "1.2.3",
        root,
        Path::new("C:\\b\\release"),
        Path::new("/o\"x"),
        Path::new("/i"),
        Path::new("/m/install-kind"),
        Path::new("/u/usage.plist"),
        Some(Path::new("/w/WorkstationFabricMicrophone.driver")),
        &["/w/de.lproj".into()],
    );
    let quoted = |path: &Path| format!("\"{}\"", path.to_string_lossy().replace('\\', "\\\\"));
    for expected in [
        r#""name": "workstation-fabric""#,
        r#""productName": "Workstation Fabric""#,
        r#""version": "1.2.3""#,
        r#""identifier": "workstation-fabric.app""#,
        r#""targetTriple": "aarch64-apple-darwin""#,
        r#""binariesDir": "C:\\b\\release""#,
        r#""outDir": "/o\"x""#,
        // One format per run, each with its own install-kind marker.
        r#""formats": ["dmg"]"#,
        r#"{ "src": "/m/install-kind", "target": "install-kind" }"#,
        r#"[{ "path": "wsf-app", "main": true }, { "path": "wsf" }]"#,
        r#""packageName": "workstation-fabric""#,
        // What wsf and wsf-app link to, glibc from the Ubuntu 24.04 build, and the Vulkan
        // loader GPUI draws through.
        r#""depends": ["libc6 (>= 2.39)", "libgcc-s1", "libxcb1", "libxkbcommon0", "libxkbcommon-x11-0", "libvulkan1"]"#,
        // Mesa's drivers as the fallback, the libraries a Linux source opens (D34) and the
        // Wayland client library that the viewer opens.
        r#""priority": "optional\u000aRecommends: mesa-vulkan-drivers, libpipewire-0.3-0t64, libva2, libva-drm2, libwayland-client0""#,
        r#""signingIdentity": "-""#,
        r#""minimumSystemVersion": "11.0""#,
        // The keys macOS needs to ask for the microphone and for system audio.
        r#""infoPlistPath": "/u/usage.plist""#,
        // The virtual microphone's plug-in bundle, a folder, into the app's Resources (D56).
        r#"{ "src": "/w/WorkstationFabricMicrophone.driver", "target": "WorkstationFabricMicrophone.driver" }"#,
        // What macOS asks for the app in another language (D91).
        r#"{ "src": "/w/de.lproj", "target": "de.lproj" }"#,
    ] {
        assert!(config.contains(expected), "{expected} in {config}");
    }
    // Every package carries the licenses and the third-party notices.
    for license in [
        "LICENSE-MIT",
        "LICENSE-APACHE",
        "THIRD_PARTY_LICENSES.md",
        "THIRD_PARTY_NOTICES.md",
    ] {
        let entry = format!(
            "{{ \"src\": {}, \"target\": \"{license}\" }}",
            quoted(&root.join(license))
        );
        assert!(config.contains(&entry), "{entry} in {config}");
    }
    let icons = Path::new("/i");
    // The PNGs the .deb installs as hicolor icons, 32 to 512 pixels, and the packed icons.
    let pngs = [32, 64, 128, 256, 512].map(|side| {
        icons
            .join("png")
            .join(format!("workstation-fabric-{side}.png"))
    });
    for icon in [
        icons.join("workstation-fabric.ico"),
        icons.join("workstation-fabric.icns"),
    ]
    .iter()
    .chain(&pngs)
    {
        assert!(config.contains(&quoted(icon)), "{icon:?} in {config}");
    }

    // The setup: before its files are copied or deleted it stops the user's own service with
    // `wsf console shutdown`, hidden, and waits at most 10 s for wsf.exe to be free; then it
    // appends the install folder to the current user's PATH (decided on 2026-12-18). The NSIS
    // code is a JSON string, so its quotes read \".
    let windows = target("x86_64-pc-windows-msvc").unwrap();
    let config = packager_config(
        windows,
        &windows.installers[0],
        "1.2.3",
        root,
        Path::new("b"),
        Path::new("o"),
        icons,
        Path::new("m"),
        Path::new("u"),
        None,
        &[],
    );
    assert!(config.contains(r#""formats": ["nsis"]"#), "{config}");
    assert!(!config.contains("WorkstationFabricMicrophone"), "{config}");
    for expected in [
        // The setup in the language of Windows; cargo-packager has no German and no Russian.
        r#""languages": ["English", "PortugueseBR", "Spanish", "German", "French", "Russian", "SimpChinese", "Korean", "Japanese"]"#,
        "crates/xtask/nsis/German.nsh",
        "crates/xtask/nsis/Russian.nsh",
        r#""preinstallSection": "#,
        // The service, in the installer and in the uninstaller, before the file sections.
        r#"IfFileExists \"$INSTDIR\\wsf.exe\" 0 service_stopped"#,
        r#"nsExec::Exec /TIMEOUT=10000 '\"$INSTDIR\\wsf.exe\" console shutdown'"#,
        r#"FileOpen $0 \"$INSTDIR\\wsf.exe\" a"#,
        "IntCmp $1 40 service_stopped",
        "Sleep 250",
        "Section -StopService\n  !insertmacro StopService\nSectionEnd",
        "Section un.StopService\n  !insertmacro StopService\nSectionEnd",
        // The uninstaller removes "Start when I sign in", except when the setup runs it
        // with /P before installing another version.
        "Section un.RemoveSignIn",
        r#"${GetOptions} $CMDLINE \"/P\" $0
  IfErrors 0 sign_in_kept
  DeleteRegValue HKCU \"Software\\Microsoft\\Windows\\CurrentVersion\\Run\" \"Workstation Fabric\""#,
        // And the lock screen service, which takes an administrator, with the same exception.
        "Section un.RemoveLockScreen",
        r#"IfErrors 0 lock_screen_kept"#,
        r#"ExecShellWait \"runas\" \"$INSTDIR\\wsf.exe\" \"lock-screen remove\" SW_HIDE"#,
        // The user's Path, the folder appended after a ";".
        r#"ReadRegStr $0 HKCU \"Environment\" \"Path\""#,
        r#"StrCpy $0 \"$0;$INSTDIR\""#,
        r#"WriteRegExpandStr HKCU \"Environment\" \"Path\" $0"#,
        // Only after a successful uninstall: the folder taken out, the rest written back.
        "Function un.onUninstSuccess",
        r#"WriteRegExpandStr HKCU \"Environment\" \"Path\" $1"#,
    ] {
        let expected = expected.replace('\n', "\\u000a");
        assert!(config.contains(&expected), "{expected} in {config}");
    }
    assert!(!config.contains("HKLM"), "{config}");
    assert!(!config.contains("wix"), "{config}");
}

#[test]
fn the_mac_app_bundle_names_the_app_and_the_version() {
    let plist = info_plist("1.2.3");
    for pair in [
        ("CFBundleExecutable", "wsf-app"),
        ("CFBundleIdentifier", "workstation-fabric.app"),
        ("CFBundleName", "Workstation Fabric"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleShortVersionString", "1.2.3"),
        ("CFBundleVersion", "1.2.3"),
        ("LSMinimumSystemVersion", "11.0"),
    ] {
        let entry = format!("<key>{}</key>\n\t<string>{}</string>", pair.0, pair.1);
        assert!(plist.contains(&entry), "{entry}");
    }
    assert!(plist.contains("<key>NSHighResolutionCapable</key>\n\t<true/>"));
    // macOS asks with these the first time a peer listens to the Mac or uses its camera, in the
    // archive's bundle and in the one cargo-packager makes for the .dmg.
    for usage in [info_plist("1.2.3"), usage_plist()] {
        for (key, text) in [
            ("NSMicrophoneUsageDescription", MICROPHONE_USAGE),
            ("NSAudioCaptureUsageDescription", AUDIO_CAPTURE_USAGE),
            ("NSCameraUsageDescription", CAMERA_USAGE),
        ] {
            let entry = format!("<key>{key}</key>\n\t<string>{text}</string>");
            assert!(usage.contains(&entry), "{entry} in {usage}");
        }
        assert!(usage.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(usage.trim_end().ends_with("</dict>\n</plist>"));
    }
    assert!(MICROPHONE_USAGE.contains("microphone") && AUDIO_CAPTURE_USAGE.contains("plays"));
    assert!(CAMERA_USAGE.contains("camera"));
    assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
    assert!(plist.trim_end().ends_with("</plist>"));
}

/// The plug-in bundle as `coreaudiod` loads it (D56): a CFPlugIn bundle whose factory, the
/// plug-in's exported function, makes the AudioServerPlugIn type.
#[test]
fn the_microphone_plug_in_bundle_names_its_factory_and_the_version() {
    let plist = microphone_plist("1.2.3");
    for (key, value) in [
        ("CFBundleExecutable", "WorkstationFabricMicrophone"),
        ("CFBundleIdentifier", "workstation-fabric.microphone"),
        ("CFBundlePackageType", "BNDL"),
        ("CFBundleShortVersionString", "1.2.3"),
        ("CFBundleVersion", "1.2.3"),
    ] {
        let entry = format!("<key>{key}</key>\n\t<string>{value}</string>");
        assert!(plist.contains(&entry), "{entry} in {plist}");
    }
    let factory = "81DD8F12-E682-4E6E-8D3D-9E0AD3A82257";
    let factories = format!(
        "<key>CFPlugInFactories</key>\n\t<dict>\n\t\t<key>{factory}</key>\n\t\t<string>wsf_microphone_create</string>\n\t</dict>"
    );
    assert!(plist.contains(&factories), "{plist}");
    // kAudioServerPlugInTypeUUID, from AudioServerPlugIn.h.
    let types = format!(
        "<key>CFPlugInTypes</key>\n\t<dict>\n\t\t<key>443ABAB8-E7B3-491A-B985-BEB9187030DB</key>\n\t\t<array>\n\t\t\t<string>{factory}</string>\n\t\t</array>\n\t</dict>"
    );
    assert!(plist.contains(&types), "{plist}");
    assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
    assert!(plist.trim_end().ends_with("</dict>\n</plist>"));
    assert_eq!(
        microphone_files(),
        [
            "Contents/Info.plist",
            "Contents/MacOS/WorkstationFabricMicrophone"
        ]
    );
}

#[test]
fn each_archive_holds_its_programs_and_documents() {
    let documents = [
        "CHANGELOG.md",
        "LICENSE-APACHE",
        "LICENSE-MIT",
        "README.md",
        "THIRD_PARTY_LICENSES.md",
        "THIRD_PARTY_NOTICES.md",
        "install-kind",
    ];
    let expected: [(&str, &[&str]); 4] = [
        ("x86_64-pc-windows-msvc", &["wsf-app.exe", "wsf.exe"]),
        ("x86_64-unknown-linux-gnu", &["wsf", "wsf-app"]),
        ("aarch64-unknown-linux-gnu", &["wsf"]),
        (
            "aarch64-apple-darwin",
            &[
                "Workstation Fabric.app/Contents/Info.plist",
                "Workstation Fabric.app/Contents/MacOS/wsf",
                "Workstation Fabric.app/Contents/MacOS/wsf-app",
                "Workstation Fabric.app/Contents/Resources/install-kind",
                // The virtual microphone's plug-in bundle (D56).
                "Workstation Fabric.app/Contents/Resources/WorkstationFabricMicrophone.driver/Contents/Info.plist",
                "Workstation Fabric.app/Contents/Resources/WorkstationFabricMicrophone.driver/Contents/MacOS/WorkstationFabricMicrophone",
                // The questions of macOS in each language (D91).
                "Workstation Fabric.app/Contents/Resources/en.lproj/InfoPlist.strings",
                "Workstation Fabric.app/Contents/Resources/pt-BR.lproj/InfoPlist.strings",
                "Workstation Fabric.app/Contents/Resources/es-419.lproj/InfoPlist.strings",
                "Workstation Fabric.app/Contents/Resources/de.lproj/InfoPlist.strings",
                "Workstation Fabric.app/Contents/Resources/fr.lproj/InfoPlist.strings",
                "Workstation Fabric.app/Contents/Resources/ru.lproj/InfoPlist.strings",
                "Workstation Fabric.app/Contents/Resources/zh-Hans.lproj/InfoPlist.strings",
                "Workstation Fabric.app/Contents/Resources/ko.lproj/InfoPlist.strings",
                "Workstation Fabric.app/Contents/Resources/ja.lproj/InfoPlist.strings",
                "wsf",
            ],
        ),
    ];
    assert_eq!(TARGETS.len(), expected.len());
    for (triple, files) in expected {
        let root = Temp::new();
        let out = Temp::new();
        let release = root.0.join("target").join(triple).join("release");
        fs::create_dir_all(&release).unwrap();
        // Every binary a build makes, including ones the archive leaves out.
        for name in [
            "wsf",
            "wsf-app",
            "wsf.exe",
            "wsf-app.exe",
            "xtask",
            "libwsf_microphone.dylib",
        ] {
            fs::write(release.join(name), name).unwrap();
        }
        for name in [
            "README.md",
            "CHANGELOG.md",
            "LICENSE-MIT",
            "LICENSE-APACHE",
            "THIRD_PARTY_LICENSES.md",
            "THIRD_PARTY_NOTICES.md",
        ] {
            fs::write(root.0.join(name), name).unwrap();
        }
        let target = target(triple).unwrap();
        let staged = stage(&root.0, &out.0, target, "1.2.3").unwrap();
        let top = format!("workstation-fabric-1.2.3-{triple}");
        assert_eq!(staged, out.0.join(&top), "{triple}");
        let mut wanted: Vec<String> = files
            .iter()
            .chain(&documents)
            .map(|file| format!("{top}/{file}"))
            .collect();
        wanted.sort();
        let listed = list_files(&out.0).unwrap();
        assert_eq!(listed, wanted, "{triple}");
        assert_eq!(archive_files("1.2.3", target), wanted, "{triple}");
        if triple.contains("apple") {
            let plist = staged.join("Workstation Fabric.app/Contents/Info.plist");
            assert_eq!(fs::read_to_string(plist).unwrap(), info_plist("1.2.3"));
            // Both programs in the bundle, side by side.
            for name in ["wsf", "wsf-app"] {
                let program = staged
                    .join("Workstation Fabric.app/Contents/MacOS")
                    .join(name);
                assert_eq!(fs::read_to_string(program).unwrap(), name);
            }
            // The plug-in: the built library under the bundle's executable name, its plist.
            let driver = staged
                .join("Workstation Fabric.app/Contents/Resources/WorkstationFabricMicrophone.driver/Contents");
            assert_eq!(
                fs::read_to_string(driver.join("MacOS/WorkstationFabricMicrophone")).unwrap(),
                "libwsf_microphone.dylib"
            );
            assert_eq!(
                fs::read_to_string(driver.join("Info.plist")).unwrap(),
                microphone_plist("1.2.3")
            );
        }
        // Every program in the archive finds the marker `archive`.
        for (_, path) in target.binaries {
            let program = format!("{top}/{path}");
            let marker = find_marker(&program, &listed).unwrap();
            assert_eq!(read(&out.0, marker), "archive\n", "{triple} {path}");
        }
        assert_eq!(
            fs::read_to_string(staged.join("install-kind")).unwrap(),
            "archive\n"
        );
        // Staging again starts from an empty folder.
        fs::write(staged.join("left-over"), "").unwrap();
        stage(&root.0, &out.0, target, "1.2.3").unwrap();
        assert_eq!(list_files(&out.0).unwrap(), wanted, "{triple}");
    }
}

/// The start of a PNG whose header says `side` by `side`, and `fill` after it.
fn png(side: u32, fill: u8) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    bytes.extend(side.to_be_bytes());
    bytes.extend(side.to_be_bytes());
    bytes.extend([fill; 9]);
    bytes
}

#[test]
fn the_windows_icon_holds_each_png_smallest_first() {
    assert_eq!(png_size(&png(48, 0)).unwrap(), (48, 48));
    assert!(png_size(b"GIF89a").is_err());
    let mut jpeg_named_png = png(48, 0);
    jpeg_named_png[1] = b'J';
    assert!(png_size(&jpeg_named_png).is_err());
    let (small, large) = (png(16, 1), png(256, 2));
    let file = ico(&[large.clone(), small.clone()]).unwrap();
    // ICONDIR: reserved 0, type 1 (icon), 2 images.
    assert_eq!(file[..6], [0, 0, 1, 0, 2, 0]);
    // Each entry: width, height (0 means 256), no palette, 1 plane, 32 bits, size, offset.
    let entry = |side: u8, size: usize, offset: usize| {
        let mut e = vec![side, side, 0, 0, 1, 0, 32, 0];
        e.extend(u32::try_from(size).unwrap().to_le_bytes());
        e.extend(u32::try_from(offset).unwrap().to_le_bytes());
        e
    };
    assert_eq!(file[6..22], entry(16, small.len(), 38));
    assert_eq!(file[22..38], entry(0, large.len(), 38 + small.len()));
    assert_eq!(file[38..], [small, large].concat());
    for wrong in [png(512, 0), {
        let mut p = png(32, 0);
        p[23] = 16;
        p
    }] {
        assert!(ico(&[wrong]).is_err());
    }
}

#[test]
fn the_mac_icon_holds_each_png_under_apples_types() {
    let (p32, p64, p256) = (png(32, 1), png(64, 2), png(256, 3));
    let file = icns(&[p256.clone(), p64.clone(), p32.clone()]).unwrap();
    let mut expected = Vec::new();
    // Entries by type name. Never icp4, icp5 or icp6: macOS draws a PNG in them as noise.
    for (kind, data) in [
        (b"ic08", &p256),
        (b"ic11", &p32),
        (b"ic12", &p64),
        (b"ic13", &p256),
    ] {
        expected.extend(kind);
        expected.extend(u32::try_from(data.len() + 8).unwrap().to_be_bytes());
        expected.extend(data);
    }
    assert_eq!(file[..4], *b"icns");
    assert_eq!(
        file[4..8],
        u32::try_from(expected.len() + 8).unwrap().to_be_bytes()
    );
    assert_eq!(file[8..], expected);
    assert!(icns(&[png(48, 0)]).is_err());
}

#[test]
fn the_committed_icons_are_the_ones_cargo_packager_gets() {
    // The PNGs cargo-packager is given, the .ico with the Windows sizes and the .icns with the
    // macOS ones, as `xtask icons` packs them (crates/wsf-app/icons/README.md).
    let icons = repository().join("crates/wsf-app/icons");
    let read_png =
        |path: PathBuf| fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let side = |png: &[u8]| png_size(png).unwrap();
    for size in [16, 24, 32, 48, 64, 128, 256, 512] {
        let png = read_png(icons.join(format!("png/workstation-fabric-{size}.png")));
        assert_eq!(side(&png), (size, size));
    }
    let windows: Vec<Vec<u8>> = [16, 24, 32, 48, 64, 128, 256]
        .map(|size| read_png(icons.join(format!("png/workstation-fabric-{size}.png"))))
        .to_vec();
    assert_eq!(
        fs::read(icons.join("workstation-fabric.ico")).unwrap(),
        ico(&windows).unwrap()
    );
    let mac: Vec<Vec<u8>> = [32, 64, 128, 256, 512, 1024]
        .map(|size| read_png(icons.join(format!("png/macos/workstation-fabric-{size}.png"))))
        .to_vec();
    assert_eq!(
        fs::read(icons.join("workstation-fabric.icns")).unwrap(),
        icns(&mac).unwrap()
    );
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

/// The project certificate is the one recorded in DECISIONS.md D41; empty, `mac-sign` refuses.
#[test]
fn the_mac_release_files_are_signed_inside_out_with_the_project_certificate() {
    assert_eq!(MAC_CERTIFICATE, "772947B9FDB77C8E20A691A7D133128DC1052D44");
    assert_eq!(
        // In this order, which mac-sign and mac-check destructure: the archive, the
        // .app.tar.gz, the .dmg (the 0.1.1 run took the .dmg for the .app.tar.gz).
        mac_assets("1.2.3").unwrap(),
        [
            "workstation-fabric-1.2.3-aarch64-apple-darwin.tar.gz",
            "workstation-fabric_1.2.3_aarch64.app.tar.gz",
            "workstation-fabric_1.2.3_aarch64.dmg",
        ]
    );

    let dir = Path::new("work");
    let app = dir.join("Workstation Fabric.app");
    let cli = app.join("Contents").join("MacOS").join("wsf");
    let driver = app
        .join("Contents")
        .join("Resources")
        .join("WorkstationFabricMicrophone.driver");
    let plug_in = (driver, Some("workstation-fabric.microphone"));
    // The plug-in bundle with its own identifier (D56) and the CLI in the bundle before the
    // bundle, which seals them; the archive's CLI beside it too.
    assert_eq!(
        mac_sign_targets(dir, false),
        [
            plug_in.clone(),
            (cli.clone(), Some("wsf")),
            (app.clone(), None)
        ]
    );
    assert_eq!(
        mac_sign_targets(dir, true),
        [
            plug_in,
            (cli.clone(), Some("wsf")),
            (app.clone(), None),
            (dir.join("wsf"), Some("wsf"))
        ]
    );

    let keychain = Path::new("/tmp/signing.keychain-db");
    let path = |p: &Path| p.to_string_lossy().into_owned();
    let mut with_id = strings(&[
        "--force",
        "--sign",
        "772947B9FDB77C8E20A691A7D133128DC1052D44",
        "--keychain",
        "/tmp/signing.keychain-db",
        // Never online: no timestamp from Apple's server.
        "--timestamp=none",
        "--identifier",
        "wsf",
    ]);
    with_id.push(path(&cli));
    assert_eq!(codesign_args(&cli, keychain, Some("wsf")), with_id);
    // The bundle takes its identifier from Info.plist.
    let mut bundle = strings(&[
        "--force",
        "--sign",
        "772947B9FDB77C8E20A691A7D133128DC1052D44",
        "--keychain",
        "/tmp/signing.keychain-db",
        "--timestamp=none",
    ]);
    bundle.push(path(&app));
    assert_eq!(codesign_args(&app, keychain, None), bundle);

    // bsdtar's spelling of owner 0.
    let archive = Path::new("out/a.tar.gz");
    assert_eq!(
        mac_tar_args(archive, dir, "top"),
        [
            "--uid".to_string(),
            "0".into(),
            "--gid".into(),
            "0".into(),
            "--no-mac-metadata".into(),
            "-czf".into(),
            path(archive),
            "-C".into(),
            path(dir),
            "top".into()
        ]
    );
    let dmg = Path::new("out/a.dmg");
    let mount = Path::new("work/mounted");
    assert_eq!(
        dmg_attach_args(dmg, mount),
        [
            "attach".to_string(),
            "-nobrowse".into(),
            "-readonly".into(),
            "-noautoopen".into(),
            "-mountpoint".into(),
            path(mount),
            path(dmg)
        ]
    );
    // The volume name cargo-packager 0.11.8 gives its image: the product name.
    assert_eq!(
        dmg_create_args(dir, dmg),
        [
            "create".to_string(),
            "-volname".into(),
            "Workstation Fabric".into(),
            "-srcfolder".into(),
            path(dir),
            "-format".into(),
            "UDZO".into(),
            "-ov".into(),
            path(dmg)
        ]
    );
}

#[test]
fn a_signature_counts_only_with_the_exact_requirement_codesign_derives() {
    let sha1 = "772947B9FDB77C8E20A691A7D133128DC1052D44";
    let ours = "772947b9fdb77c8e20a691a7d133128dc1052d44";
    let other = "0000000000000000000000000000000000000000";
    for (identifier, good) in [
        (
            "wsf",
            format!(
                "Executable=/x/wsf\ndesignated => identifier \"wsf\" and certificate root = H\"{ours}\"\n"
            ),
        ),
        (
            "workstation-fabric.app",
            format!(
                "designated => identifier \"workstation-fabric.app\" and certificate leaf = H\"{}\"",
                ours.to_uppercase()
            ),
        ),
        (
            "wsf",
            format!("# designated => identifier \"wsf\" and certificate root = H\"{ours}\""),
        ),
        // What codesign printed for a nested `wsf` signed with a self-signed certificate on
        // macOS 27.2.1 (2026-12-20): a bare word is not quoted.
        (
            "wsf",
            format!(
                "Executable=/tmp/x/Workstation Fabric.app/Contents/MacOS/wsf\n\
                 designated => identifier wsf and certificate leaf = H\"{ours}\"\n"
            ),
        ),
    ] {
        assert_eq!(check_requirement(&good, identifier, sha1), Ok(()), "{good}");
    }
    for bad in [
        // Ad hoc: the hash of this one build.
        "designated => cdhash H\"0123456789abcdef0123456789abcdef01234567\"".to_string(),
        format!("designated => identifier \"wsf\" and certificate root = H\"{ours}\" or cdhash H\"0123456789abcdef0123456789abcdef01234567\""),
        format!("designated => identifier \"wsf\" and certificate root = H\"{ours}\" or identifier \"y\""),
        format!("designated => identifier \"wsf\" and certificate root = H\"{ours}\" or anchor apple"),
        format!("designated => identifier \"wsf\" and certificate root = H\"{ours}\" and info [x] = \"y\""),
        format!("designated => identifier \"wsf-app\" and certificate root = H\"{ours}\""),
        format!("designated => identifier wsfx and certificate leaf = H\"{ours}\""),
        format!("designated => identifier wsf and certificate leaf = H\"{ours}\" or anchor apple"),
        format!("designated => identifier \"wsf\" and certificate root = H\"{other}\""),
        format!("designated => certificate leaf = H\"{ours}\""),
        "designated => identifier \"wsf\" and certificate leaf[subject.CN] = \"Workstation Fabric\"".to_string(),
        "designated => anchor apple generic".to_string(),
        format!("identifier \"wsf\" and certificate root = H\"{ours}\""),
        String::new(),
    ] {
        assert!(check_requirement(&bad, "wsf", sha1).is_err(), "{bad}");
    }
}

#[test]
fn signing_again_keeps_exactly_the_contents() {
    let files = |list: &[&str]| -> Vec<String> { list.iter().map(|f| f.to_string()).collect() };
    let volume = files(&[
        ".DS_Store",
        ".VolumeIcon.icns",
        ".background/background.png",
        "Applications",
        "Workstation Fabric.app/Contents/MacOS/wsf",
    ]);
    // The system may add these at a volume's top.
    let mut attached = volume.clone();
    attached.extend(files(&[
        ".fseventsd/fseventsd-uuid",
        ".Trashes",
        ".Spotlight-V100/Store-V2/x",
    ]));
    assert_eq!(
        check_same_contents(&volume, &attached, &DMG_SYSTEM_ENTRIES),
        Ok(())
    );
    for (before, after, allowed) in [
        // The `Applications` link lost.
        (
            volume.clone(),
            volume[..3]
                .iter()
                .chain(&volume[4..])
                .cloned()
                .collect::<Vec<_>>(),
            &DMG_SYSTEM_ENTRIES[..],
        ),
        // Something gained.
        (
            volume.clone(),
            [volume.clone(), files(&["extra"])].concat(),
            &DMG_SYSTEM_ENTRIES[..],
        ),
        // In an archive nothing may be added.
        (volume.clone(), attached.clone(), &[][..]),
        // Only at the top.
        (
            volume.clone(),
            [volume.clone(), files(&["Workstation Fabric.app/.Trashes"])].concat(),
            &DMG_SYSTEM_ENTRIES[..],
        ),
    ] {
        assert!(
            check_same_contents(&before, &after, allowed).is_err(),
            "{after:?}"
        );
    }
}

#[test]
fn a_mac_archive_has_no_apple_double_entries() {
    assert_eq!(
        check_no_apple_double("top/\ntop/wsf\ntop/Workstation Fabric.app/Contents/Info.plist\n"),
        Ok(())
    );
    for bad in [
        "top/._wsf\n",
        "._top\n",
        "top/Workstation Fabric.app/._Contents/\n",
    ] {
        assert!(check_no_apple_double(bad).is_err(), "{bad}");
    }
}

#[test]
fn every_entry_of_a_mac_archive_is_owned_by_0() {
    // bsdtar on macOS, then GNU tar.
    let bsd = "\
drwxr-xr-x  0 0      0           0 Dec 18 10:00 workstation-fabric-1.2.3-aarch64-apple-darwin/
-rwxr-xr-x  0 0      0     1234567 Dec 18 10:00 workstation-fabric-1.2.3-aarch64-apple-darwin/wsf
";
    assert_eq!(check_owners(bsd), Ok(()));
    let gnu = "-rwxr-xr-x 0/0     1234567 2026-12-18 10:00 top/wsf\n";
    assert_eq!(check_owners(gnu), Ok(()));
    for bad in [
        "-rwxr-xr-x  0 501    20    1234567 Dec 18 10:00 top/wsf\n",
        "-rwxr-xr-x  0 0      20    1234567 Dec 18 10:00 top/wsf\n",
        "-rwxr-xr-x 1001/0     1234567 2026-12-18 10:00 top/wsf\n",
        &format!("{bsd}-rw-r--r--  0 501    0          12 Dec 18 10:00 top/install-kind\n"),
        "",
        "\n",
    ] {
        assert!(check_owners(bad).is_err(), "{bad:?}");
    }
}
