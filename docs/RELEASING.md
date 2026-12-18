# Releasing

How Workstation Fabric versions are released. The pipeline follows the one of
the steward project, which published its first releases with it on 2026-12-18
(D40); this repository's differences are listed under "What differs from
steward". Nothing of it has run on GitHub's runners yet: see
[PROGRESS.md](PROGRESS.md), "Release pipeline (R1)".

## Branches

- `development`: all work. Pushes to it start nothing on GitHub.
- `main`: releases only. `git push origin development:main`, a fast-forward,
  publishes the version in `Cargo.toml` as the latest GitHub release `vX.Y.Z`.

Every move is a plain push, never a force push. Versions are plain x.y.z and
only go up. A published release is never replaced: a fix gets the next patch
number. A push to `main` happens only on an explicit approval that names the
version.

## The workflow

`.github/workflows/release.yml` runs on pushes to `main` and on nothing else:
no `development`, feature branches, pull requests, tags, schedules or manual
runs ([AGENTS.md](../AGENTS.md), "CI"). It has three jobs.

- **plan** (`ubuntu-24.04`, 10 min, only on `main`):
  `cargo run -p xtask --locked -- plan` reads the version, the repository's
  releases (`gh api`) and the tag `vX.Y.Z` (`git ls-remote`), and decides:

  | Case | Plan |
  |---|---|
  | A branch other than `main` | none |
  | Version not plain x.y.z | none |
  | A draft release of the version | none: "delete the draft on GitHub, then run the workflow again" |
  | A release of the version exists | none |
  | A lightweight tag `vX.Y.Z` | none (the workflow makes only annotated tags) |
  | An annotated tag `vX.Y.Z` at another commit | none |
  | Version not newer than the newest release that is not a draft | none |
  | An annotated tag at this commit without a release | publish, skip tagging: an earlier run stopped after tagging |
  | No `CHANGELOG.md` section for the version, or one listing no change | the plan fails, before anything is built |
  | Otherwise | publish |

  "None" ends the run with the reason as a warning. This job's token cannot
  see draft releases; the release job's second plan stops on one.
- **build** (only for publish): one job per target, each testing before it
  builds:

  | Job | Runner | Steps |
  |---|---|---|
  | Linux | `ubuntu-24.04` | GPUI's apt libraries, fmt, `cargo deny check`, `THIRD_PARTY_LICENSES.md` against `Cargo.lock`, clippy, `cargo test --release`, release build, the archive, the `.deb` and the AppImage |
  | Linux ARM | `ubuntu-24.04-arm` | clippy, `cargo test --release` and the release build without `wsf-app`, the archive with `wsf` only |
  | Windows | `windows-latest` | clippy, `cargo test --release`, release build, the zip and the NSIS setup |
  | macOS | `macos-latest` (Apple silicon) | the Metal toolchain if missing, clippy, `cargo test --release`, release build, the archive with the app bundle, the `.dmg` and the `.app.tar.gz` |

  Linux is built on `ubuntu-24.04`, the oldest Ubuntu supported, so the
  programs need glibc 2.39 or newer; a later runner would raise that.
  `cargo test --release` compiles most of what the release build reuses. The
  installers come from cargo-packager 0.11.8 (`xtask installers`), installed
  with `cargo install --locked` and kept by the job's cache. Every archive and
  installer is unpacked again and checked before upload ("The release tool").
  Each job uploads its files, kept 7 days, as the artifact
  `workstation-fabric-<target>-<commit>`.
- **release** (`ubuntu-24.04`, 20 min, `contents: write`, one at a time), only
  when the plan said publish and every build succeeded: plans again, since
  another run may have published meanwhile, and stops on a draft of the
  version. It writes the notes before anything else, downloads every archive
  and installer, requires exactly the release's 9 assets (`xtask
  check-assets`), creates the annotated tag
  `git tag -a vX.Y.Z -m "Workstation Fabric X.Y.Z"` at the built commit as
  `github-actions[bot]`, pushes it, and publishes with
  `gh release create vX.Y.Z release/* --verify-tag --title "Workstation Fabric X.Y.Z" --notes-file notes.md --latest`.
  With assets, gh publishes only after every upload finished.

Actions are pinned by commit SHA with the tag in a comment. Only the release
job may write. The release tool has no third-party dependencies
(`cargo tree -p xtask -e normal` lists only `xtask`), so nothing but its own
code, git and gh runs next to the write token. Keep it that way: its tests may
use other crates as dev-dependencies, which `cargo run` never compiles. The
toolchain is the one `rust-toolchain.toml` pins, installed with
`rustup toolchain install --no-self-update`. `cargo deny` is the release
binary of version 0.22.3 and `cargo about` that of version 0.9.3, each
checked against its published SHA-256.

## When a run fails

- **A build or test fails:** nothing is tagged or published. Fix it on
  `development` and push to `main` again with the same version, since none was
  published. Or, when the failure was GitHub's and not the code's, use
  GitHub's "Re-run jobs" on the same run: no other trigger exists.
- **A run stopped during the uploads** (cancelled or timed out) leaves a draft
  release, and every later run stops on it with "delete the draft on GitHub,
  then run the workflow again". Delete the draft, then re-run the workflow
  with GitHub's "Re-run all jobs": the tag at the built commit stays, and the
  plan publishes without tagging again. Nothing deletes a draft by itself.
- **The plan says none** with a reason: read the warning. A version already
  released needs a bump (`xtask version patch`).

## Release notes

A release's notes are its version's `CHANGELOG.md` section as plain text: the
summary paragraph if the section has one, then each group as its bare title
line (`Added`, `Changed`, ...) followed by its items as `- item`, each item on
one line with its wrapped lines joined. A blank line separates the parts;
there is no version heading.

Keep them brief: one or two sentences per change, about what the user sees,
without internal names, decision numbers or file paths. Shorten the renamed
section at the bump, before the release commit.

## The release tool

`crates/xtask`, run as `cargo run -p xtask --locked -- <command>`:

| Command | Does |
|---|---|
| `version` | Prints the version; fails when `Cargo.toml` and the workspace crates in `Cargo.lock` differ. |
| `version <x.y.z\|patch\|minor\|major>` | Sets the version in `Cargo.toml` and `Cargo.lock` and renames `Unreleased` in `CHANGELOG.md` to `[X.Y.Z] - YYYY-MM-DD` (UTC) under a new empty `Unreleased`. The new version must be greater, except that naming the current version releases it as it is while `CHANGELOG.md` has no section for it (the first release). `Unreleased` must list a change. Every file is prepared before any is written. |
| `notes` | Prints the version's release notes. |
| `plan --repo <owner/name> --branch <name>` | The plan above, which also requires the release's notes; writes `action`, `version` and `tagged` to `$GITHUB_OUTPUT` when set. |
| `package --target <triple> --out <dir>` | Stages and archives one target with its `install-kind` markers, then unpacks the archive into a fresh folder and checks its exact file list, that every marker holds `archive`, that each program finds a marker, and runs each program's `--version` when the target is the machine's own; on macOS it signs the app ad hoc and verifies the signature. |
| `installers --target <triple> --out <dir>` | Makes the target's installers with cargo-packager from the release build, one run per format with that format's `install-kind` marker as a resource, fails if cargo-packager's `-v` log shows a download ("Tools downloaded during the build"), names them as published, and checks each without installing it: unpacks it (`7z` for the setup, `dpkg-deb -x` plus its `Package`, `Depends` and `Recommends` for the `.deb`, `--appimage-extract` for the AppImage, `hdiutil attach` read-only for the `.dmg`, `tar` for the `.app.tar.gz`), requires its files, requires that `wsf` and `wsf-app` each find the marker with the format's word, runs both programs' `--version` when the target is the machine's own, and on macOS verifies the app's signature. |
| `check-assets --dir <dir>` | Requires exactly the version's 9 assets in `<dir>`. |
| `icons --dir <dir>` | Packs the icon PNGs into `workstation-fabric.ico` and `workstation-fabric.icns` ([crates/wsf-app/icons/README.md](../crates/wsf-app/icons/README.md)). |

Every rule is a function with unit tests in `crates/xtask/tests/release.rs`,
with expected values from this document; each rule was broken once on purpose
to see a test fail ([PROGRESS.md](PROGRESS.md)).

## What a release holds

Nine assets. The installers hold the app (`wsf-app`, the main program) and the
CLI (`wsf`) side by side, because the app starts `wsf service` from its own
folder:

| Asset | What it is |
|---|---|
| `workstation-fabric_X.Y.Z_x64-setup.exe` | Windows x64 NSIS setup; installs for the current user, without administrator rights, in `%LOCALAPPDATA%\Workstation Fabric`, and adds that folder to the user's `PATH` |
| `workstation-fabric_X.Y.Z_amd64.deb` | Debian and Ubuntu x86_64: both programs in `/usr/bin`, a desktop entry and the icon |
| `workstation-fabric_X.Y.Z_amd64.AppImage` | Linux x86_64, one file that runs without installing |
| `workstation-fabric_X.Y.Z_aarch64.dmg` | macOS on Apple silicon: `Workstation Fabric.app` to drag to Applications |
| `workstation-fabric_X.Y.Z_aarch64.app.tar.gz` | the same app bundle, archived |

The archives, for a manual setup or the command line alone. Each has one
folder, `workstation-fabric-X.Y.Z-<target>/`, with the programs, `README.md`,
`CHANGELOG.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `THIRD_PARTY_LICENSES.md`,
`THIRD_PARTY_NOTICES.md` and the marker:

| Asset | Programs |
|---|---|
| `workstation-fabric-X.Y.Z-x86_64-pc-windows-msvc.zip` | `wsf.exe`, `wsf-app.exe` |
| `workstation-fabric-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz` | `wsf`, `wsf-app` |
| `workstation-fabric-X.Y.Z-aarch64-unknown-linux-gnu.tar.gz` | `wsf` only: the app has never been opened on ARM Linux (D40) |
| `workstation-fabric-X.Y.Z-aarch64-apple-darwin.tar.gz` | `wsf`, and `Workstation Fabric.app` holding `wsf-app` and `wsf` |

The archive's app bundle is minimal: `Contents/Info.plist` (identifier
`workstation-fabric.app`, macOS 11 or later), both programs in
`Contents/MacOS` and the marker, signed ad hoc, `wsf` first. The installers'
bundle has the same identifier and minimum, the icon and the licenses. No
Intel Mac build and no MSI (D40). No `SHA256SUMS`: GitHub shows the SHA-256
of every asset on the release page and in its API.

Every installer carries `LICENSE-MIT`, `LICENSE-APACHE`,
`THIRD_PARTY_LICENSES.md` and `THIRD_PARTY_NOTICES.md` as cargo-packager
resources: beside the programs in
the setup, in `/usr/lib/wsf-app/` in the `.deb` and the AppImage, in
`Contents/Resources` in the app. The icon is the tray's drawing
([crates/wsf-app/icons](../crates/wsf-app/icons/README.md)); `wsf-app.exe`
does not embed it yet.

`THIRD_PARTY_LICENSES.md` holds the license text of every Rust crate compiled
into `wsf` and `wsf-app` for the four targets, as their MIT, Apache-2.0, BSD
and other licenses ask of every copy handed out. cargo-about makes it from
`Cargo.lock` with [about.toml](../about.toml) and [about.hbs](../about.hbs),
offline after `cargo fetch --locked`, so the same lock gives the same file on
every OS (checked on Windows and in Linux on 2026-12-18). It is committed;
`scripts/check.sh` and the Linux build job make it again and fail when it
differs, so a change to `Cargo.lock` needs the regenerated file in the same
commit:

```bash
cargo fetch --locked && cargo about generate --frozen about.hbs -o THIRD_PARTY_LICENSES.md
```

The `.deb` depends on what the two programs link (`libc6 (>= 2.39)`,
`libgcc-s1`, `libxcb1`, `libxkbcommon0`, `libxkbcommon-x11-0`) and on the
Vulkan loader `libvulkan1`, through which the app draws. It recommends
`mesa-vulkan-drivers`, the software fallback for a GPU without a Vulkan
driver, and the libraries `wsf` opens at run time to stream a Linux desktop
(D34): `libpipewire-0.3-0t64`, `libva2` and `libva-drm2`, by their Ubuntu
24.04 names. NVENC's libraries come with NVIDIA's driver. cargo-packager
0.11.8 has no `Recommends` field, so the line rides on the `Priority` value,
and `xtask installers` reads both fields back from the built package. The
AppImage carries the X libraries it links, not the Vulkan loader, so the
system needs `libvulkan1`.

### The service and the Windows setup

A running `wsf.exe` cannot be replaced or deleted, and cargo-packager's NSIS
script closes only the app. So the setup, before it copies files, and its
uninstaller, before it deletes them, run `"<install folder>\wsf.exe" console
shutdown` hidden when that file exists: the user's own service stops through
its control channel (D37), and a failure because none runs is ignored. That
command returns once the service has the request, not when it has exited, so
the script then waits up to 10 s until `wsf.exe` can be opened for writing,
which Windows refuses while a program runs from that file. Then the app check
of cargo-packager's script closes a running app, and the files are copied.
A `wsf` still running after 10 s (a `wsf run` in a terminal, for one) makes
the copy fail with NSIS's Retry and Cancel. The app starts the service again
when it starts (D38).

The code is NSIS that cargo-packager puts before its install section
(`preinstallSection`), as two sections, `-StopService` and
`un.StopService`, which run before the template's `Install` and `Uninstall`
sections. The same text adds the install folder to the current user's `Path`
(`HKCU\Environment`, no administrator rights) unless it is there, and removes
it in the uninstaller's `un.onUninstSuccess`; a `Path` longer than NSIS's 1023
characters is left alone with a message. Both parts are copied from steward;
the stop is new here.

### Start when I sign in and uninstalling

The app's "Start when I sign in" switch writes a per-user entry only when the
user turns it on ([SECURITY.md](SECURITY.md), "Start when I sign in"). The
setup's uninstaller removes it on Windows, the value `Workstation Fabric`
under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, in a section
`un.RemoveSignIn` of the same NSIS text. It keeps the value when it runs with
`/P`, which is how the setup runs the old uninstaller before it installs
another version, so an upgrade keeps the user's choice. No package on macOS
or Linux can reach the user's home when it is removed: deleting the app or
`apt remove` leaves `~/Library/LaunchAgents/workstation-fabric.app.plist` or
`~/.config/autostart/wsf-app.desktop` behind. Turn the switch off first, or
delete that file.

### Install kind markers

Each package carries a one-line file `install-kind` that says how the copy was
installed. Nothing reads it yet: the updater (R2 in [ROADMAP.md](ROADMAP.md))
will, to choose which asset replaces a copy, and a copy without one, a
development build for one, will never update itself. From the folder D of the
running program it will look, first match wins, in `D/install-kind`,
`D/../lib/wsf-app/install-kind` and `D/../Resources/install-kind`; the release
tool requires that both `wsf` and `wsf-app` find their package's marker that
way.

| Package | Word | Where, relative to the unpacked package |
|---|---|---|
| NSIS setup | `nsis` | beside `wsf.exe` in the install folder |
| `.deb` | `deb` | `usr/lib/wsf-app/install-kind` |
| AppImage | `appimage` | `usr/lib/wsf-app/install-kind` inside the image |
| `.dmg` and `.app.tar.gz` | `app` | `Workstation Fabric.app/Contents/Resources/install-kind` |
| Archives | `archive` | in the top folder, and in the macOS archive also in the app's `Contents/Resources` |

On macOS the marker goes into the bundle before it is signed, or
`codesign --verify --strict` fails.

### Tools downloaded during the build

cargo-packager 0.11.8 downloads its packaging tools when they are missing from
its cache folder (`.cargo-packager` in `%LOCALAPPDATA%` on Windows,
`$XDG_CACHE_HOME` or `~/.cache` on Linux, `~/Library/Caches` on macOS), and
uses a complete folder it finds there as it is. It checks some downloads and
not others, and appimagetool, run by the AppImage plugin, downloads the
AppImage runtime by itself. So each build job first puts fixed releases into
that folder, each checked against a SHA-256 sum written in the workflow ("Pin
the AppImage tools", "Pin NSIS", "Pin create-dmg"); a wrong sum stops the job.
`xtask installers` then runs cargo-packager with `-v` and fails when its log
shows any download, cargo-packager's or appimagetool's. The `.deb` and the
`.app` need no tool. The pins and their sums are steward's, checked there on
2026-12-18:

| Tool | Downloaded from | cargo-packager checks it | SHA-256 (start), and where it comes from |
|---|---|---|---|
| NSIS 3.09 | `tauri-apps/binary-releases`, `nsis-3.9/nsis-3.09.zip` | SHA-1 | `f5dc52ee…`, of the file whose SHA-1 equals cargo-packager's |
| ApplicationID plugin | `tauri-apps/binary-releases`, `nsis-plugins-v0/NSIS-ApplicationID.zip` | no | `1c2772b0…`, first download; its DLLs equal those of the plugin's own release 1.1 |
| nsis_tauri_utils 0.2.1 | `tauri-apps/nsis-tauri-utils`, release `nsis_tauri_utils-v0.2.1` | SHA-1 | `0eed4831…`, of the file whose SHA-1 equals cargo-packager's |
| AppRun | `tauri-apps/binary-releases`, `apprun-old/AppRun-x86_64` | no | `f30140a4…`, the digest GitHub shows for the asset |
| linuxdeploy | `tauri-apps/binary-releases`, `linuxdeploy/linuxdeploy-x86_64.AppImage` | no | `e762bea8…`, first download; GitHub shows no digest |
| linuxdeploy's AppImage plugin, with appimagetool | `linuxdeploy/linuxdeploy-plugin-appimage`, release `1-alpha-20250213-1` (cargo-packager takes `continuous`) | no | `992d502a…`, first download; GitHub shows no digest |
| AppImage runtime | `AppImage/type2-runtime`, release `20251108` (appimagetool takes `continuous`), passed as `LDAI_RUNTIME_FILE` | not cargo-packager's | `2fca8b44…`, the digest GitHub shows for the asset |
| create-dmg | `create-dmg/create-dmg` at commit `28867ba`, from `raw.githubusercontent.com` | no | `d4be6253…`, first download; its git blob is the file in that commit |

The full sums are in the workflow. cargo-packager saves AppRun without read
and execute permission for others, which the plugin refuses, so the job sets
mode 755 on the Linux tools. cargo-packager also rewrites three bytes of its
cached linuxdeploy after use, so a cached copy fails its sum on the next local
run: run the pin step again.

## Getting a release

The repository stays private until the first release, which makes it public
(D39). From then on the assets download from the Releases page without a
sign-in, or with `gh`:

```sh
gh release download vX.Y.Z --repo gabaeba/workstation-fabric --pattern '*_x64-setup.exe'
```

The release page shows each asset's SHA-256 to compare with `Get-FileHash` or
`sha256sum`.

## Signing and notarization

Nothing is signed by a publisher yet: macOS builds are signed ad hoc, Windows
programs not at all, so Windows SmartScreen and macOS Gatekeeper ask before
the first start of a browser download. `Unblock-File` on Windows and
`xattr -dr com.apple.quarantine "Workstation Fabric.app"` on macOS clear the
mark. OS code signing and notarization are planned for Phase 7. SignPath
Foundation signs Windows programs of open-source projects for free, but only
for a public repository; decide once it is public ([ROADMAP.md](ROADMAP.md)).

## Cost and coverage

The workflow runs only on release promotion, so GitHub Actions usage stays at
a few runs a month. GitHub's standard hosted runners are free for public
repositories, macOS included. While the repository is private, a Free personal
account has a monthly compute allowance billed per minute (researched in
December 2026: $12 included, Linux x64 $0.006/min, Linux arm64 $0.005/min,
Windows $0.010/min, macOS $0.062/min); each job rounds up to whole minutes.
steward's first two runs took 13 to 23 Linux, 21 to 32 Windows and 4 to 15
macOS minutes; this workspace is larger, so expect more. Check current terms
before relying on either.

The cost of this policy: a failure that only shows on macOS, Linux or ARM is
found at release time, not when it was introduced. Reduce that risk by running
`scripts/check.sh` on each available machine before a release. Do not add CI
triggers to `development` to compensate.

## Branch protection

GitHub rulesets and branch protection are not available for private
repositories on the Free plan (the API returns 403 and asks for GitHub Pro).
Protection of `main` is procedural until the repository is public or the
account is upgraded: no direct commits, no force-pushes, fast-forward
promotion only. Enable a ruleset that blocks force-pushes and deletion of
`main` when it becomes available.

## Release checklist

On `development`, on an explicit approval that names the version:

1. `cargo update` as its own commit, after reading what changed, with
   `THIRD_PARTY_LICENSES.md` regenerated in the same commit.
2. `cargo run -p xtask --locked -- version <x.y.z>`; shorten the renamed
   section of `CHANGELOG.md` to brief notes, update
   [PROGRESS.md](PROGRESS.md), and commit.
3. `scripts/check.sh` on Windows and in Linux, and
   `scripts/macos-typecheck/run.sh` for the Mac.
4. `git push origin development`, then `git push origin development:main` (a
   fast-forward). The workflow publishes the release.
5. A fix goes to `development` with the next patch number, and back to step 2.

The first release is 0.1.0, the version the workspace has had from the start:
`xtask version 0.1.0` renames `Unreleased` to `[0.1.0]` without changing
`Cargo.toml`, because no section has that version yet (steward renamed its
0.1.0 section by hand). The repository becomes public just before that push
(D39).

## Local rehearsal

Everything but the hosted run can be rehearsed on the test PC without
installing anything:

- `cargo run -p xtask --locked -- plan --repo gabaeba/workstation-fabric --branch main`:
  only reads GitHub and the remote's tags.
- `cargo run -p xtask --locked -- notes` after a bump, in a throwaway clone.
- Each build job's commands with `--target`: `cargo build --workspace
  --locked --release --target <triple>`, then `xtask package --out dist` and
  `xtask installers --out dist`, on Windows and in WSL. Run the job's pin step
  first ("Pin NSIS", or "Pin the AppImage tools" and then export the
  `LDAI_RUNTIME_FILE` it names), and set `APPIMAGE_EXTRACT_AND_RUN=1` in WSL:
  `xtask installers` refuses a build that downloads a tool. The ARM Linux and
  macOS packages are built and checked only on their runners.
- `xtask check-assets --dir <dir>` on the collected files, with empty stand-ins
  named as the missing assets.
- The tag step in a throwaway clone, never pushed.
- `actionlint .github/workflows/release.yml`.

## What differs from steward

- No `workflow_dispatch`: a failed run is re-run on GitHub instead.
- No MSI, no Intel Mac; a native ARM Linux job instead of a cross build.
- The Windows setup stops the user's service before replacing or deleting
  files.
- Every package carries the licenses and the third-party notices, and the
  checks run `--version` of both programs, not only the CLI.
- The release tool checks that each program finds its marker where the
  updater will look, since no updater code exists yet to ask.
- No `sign` and `verify` jobs, no `latest.json` and no minisign signatures:
  that is R2, after the repository is public.
