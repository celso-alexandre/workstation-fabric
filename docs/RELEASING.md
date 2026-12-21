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
runs ([AGENTS.md](../AGENTS.md), "CI"). It has six jobs: plan, build, sign-macos,
sign, verify and release. sign-macos, sign and verify, and the release job's
need for them, were added on 2026-12-18 and first run on GitHub with the next
release.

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
  `workstation-fabric-<target>-<commit>`, except the macOS job, whose files
  are signed again first: it uploads `unsigned-aarch64-apple-darwin-<commit>`,
  which no `workstation-fabric-*` download pattern picks.
- **sign-macos** (`macos-latest`, 20 min, `contents: read`, environment
  `release`), only when the plan said publish and every build succeeded:
  checks out without keeping the token, builds the release tool before any
  secret is read and downloads the unsigned macOS files. A step that sees only
  whether each secret is empty fails, naming `WSF_MAC_CERTIFICATE`,
  `WSF_MAC_CERTIFICATE_PASSWORD` and this document, when either is. The next
  step alone sees both and runs only Apple's tools by absolute path
  (`/usr/bin/security`, `/usr/bin/openssl`, `/usr/bin/base64`, `/usr/bin/tr`;
  the runner puts Homebrew first in `PATH`): under `umask 077` it decodes the certificate into
  `$RUNNER_TEMP`, creates `signing.keychain-db` there with a random password
  (`openssl rand -hex 32`), locks it after 20 minutes, imports the
  certificate for `/usr/bin/codesign` only, sets the key's partition list,
  puts the keychain first in the user's search list, deletes the `.p12` and
  prints the identity. `xtask mac-sign` then signs in a step without secrets;
  a step that always runs removes the keychain from the search list and
  deletes it, and fails if the keychain file or its search-list entry is
  still there; `xtask mac-check`, which runs the packaged programs'
  `--version`, checks the files only after that;
  the job uploads them as `workstation-fabric-aarch64-apple-darwin-<commit>`,
  where the other jobs find them.
- **sign** (`ubuntu-24.04`, 15 min, `contents: read`, environment `release`),
  only when the plan said publish, every build succeeded and sign-macos
  succeeded: checks out
  without keeping the token, builds the release tool before any secret is
  read, installs Ubuntu's `minisign` and prints its version, and downloads
  only the build artifacts (`workstation-fabric-*-<commit>`). A step that sees
  only whether each secret is empty fails, naming `WSF_SIGNING_KEY`,
  `WSF_SIGNING_KEY_PASSWORD` and this document, when either is. The next step
  alone sees the key and writes it to `$RUNNER_TEMP` under `umask 077`; the
  next alone sees the password and runs `xtask sign`; a step that always runs
  deletes the key. Then `xtask feed` writes `latest.json`, and the job uploads
  the 9 `.minisig` files and `latest.json` as `signatures-<commit>`, a name
  the other jobs' download pattern never matches.
- **verify** (`ubuntu-24.04`, 30 min, `contents: read`, no secrets and no
  environment), after sign: downloads the build artifacts and the signatures
  into one folder and runs
  `cargo test -p wsf-update --locked --test release_assets -- --include-ignored --exact every_release_file_passes_the_updaters_checks --nocapture`
  with `WSF_RELEASE_DIR` naming it ("The updater's signing key"), its output
  kept in a file; the job fails unless that output says
  `test result: ok. 1 passed`, so a filter that matches no test cannot pass
  it.
- **release** (`ubuntu-24.04`, 20 min, `contents: write`, one at a time), only
  when the plan said publish and the build, sign-macos, sign and verify jobs
  each succeeded (its condition names all four results): plans again, since
  another run may have published meanwhile, and stops on a draft of the
  version. It writes the notes before anything else, downloads every archive
  and installer and the signatures, requires exactly the release's 19 files
  (`xtask check-assets`), creates the annotated tag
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
| `package --target <triple> --out <dir>` | Stages and archives one target with its `install-kind` markers, then unpacks the archive into a fresh folder and checks its exact file list, that every marker holds `archive`, that each program finds a marker, and runs each program's `--version` when the target is the machine's own; on macOS it puts the virtual microphone's plug-in bundle in the app's `Contents/Resources`, signs the plug-in, the CLI and the app ad hoc in that order and verifies the signature. |
| `installers --target <triple> --out <dir>` | Makes the target's installers with cargo-packager from the release build, one run per format with that format's `install-kind` marker as a resource (on macOS also the virtual microphone's plug-in bundle, signed ad hoc first), fails if cargo-packager's `-v` log shows a download ("Tools downloaded during the build"), names them as published, and checks each without installing it: unpacks it (`7z` for the setup, `dpkg-deb -x` plus its `Package`, `Depends` and `Recommends` for the `.deb`, `--appimage-extract` for the AppImage, `hdiutil attach` read-only for the `.dmg`, `tar` for the `.app.tar.gz`), requires its files, requires that `wsf` and `wsf-app` each find the marker with the format's word, runs both programs' `--version` when the target is the machine's own, and on macOS verifies the app's signature. |
| `sign --dir <dir> --key <file>` | Signs each of the version's 9 assets in `<dir>` with `minisign -S -s <key> -m <asset> -t file:<asset> -x <asset>.minisig`, writing the password from `WSF_SIGNING_KEY_PASSWORD` to minisign's standard input. Signs nothing unless the password is set, every asset is there and the key file exists; stops at the first failure with minisign's message. |
| `feed --dir <dir>` | Writes `<dir>/latest.json`: `version`, `pub_date` (UTC, `YYYY-MM-DDTHH:MM:SSZ`), `notes` (the release notes) and `signatures`, each asset's name with the text of its `.minisig`. Fails, writing nothing, when a signature file is missing. |
| `mac-sign --dir <dir> --keychain <file>` | macOS only. Requires the version's three macOS assets in `<dir>` and refuses while `MAC_CERTIFICATE` is empty. Signs each again with the project certificate from the keychain `<file>`: `codesign --force --sign <MAC_CERTIFICATE> --keychain <file> --timestamp=none`, inside out (the virtual microphone's plug-in `Contents/Resources/WorkstationFabricMicrophone.driver` with `--identifier workstation-fabric.microphone` and the bundle's `Contents/MacOS/wsf` with `--identifier wsf`, then the bundle, whose identifier `workstation-fabric.app` comes from `Info.plist`, and in the archive also the `wsf` beside it with `--identifier wsf`). The `.tar.gz` files are unpacked into a work folder, signed and packed again with every entry owned by 0 and no AppleDouble `._` entries (`--no-mac-metadata`); the `.dmg` is attached read-only, its volume copied out with `ditto`, the app signed there and a new image made with `hdiutil create -volname "Workstation Fabric" -format UDZO`. Each new file must hold exactly what the old one held, hidden files and links included (listed unpacked, the images as attached read-only); a disk image may only gain `.fseventsd`, `.Trashes` and `.Spotlight-V100` at the top of its volume. Runs only Apple's tools and `tar`, never a program from the packages. |
| `mac-check --dir <dir>` | On the three signed macOS files: the checks of `package` and `installers` (file lists, markers, both programs' `--version`, `codesign --verify --strict`), plus `codesign --verify --strict` of every signed program, a designated requirement (`codesign -d -r-`) that is exactly `identifier "<id>" and certificate root = H"<sha1>"` (or `certificate leaf`, and the identifier unquoted when it is a bare word, as codesign prints `wsf`), with `wsf` for both CLIs, `workstation-fabric.microphone` for the plug-in and `workstation-fabric.app` for the bundle, every entry of both `.tar.gz` files owned by 0 (`tar --numeric-owner -tvzf`) and none an AppleDouble `._` entry (`tar -tzf`). |
| `check-assets --dir <dir>` | Requires exactly the version's 19 files in `<dir>`: the 9 assets, a `.minisig` for each and `latest.json`. |
| `icons --dir <dir>` | Packs the icon PNGs into `workstation-fabric.ico` and `workstation-fabric.icns` ([crates/wsf-app/icons/README.md](../crates/wsf-app/icons/README.md)). |

Every rule is a function with unit tests in `crates/xtask/tests/release.rs`,
with expected values from this document; each rule was broken once on purpose
to see a test fail ([PROGRESS.md](PROGRESS.md)).

## What a release holds

Nineteen files: nine assets, a minisign signature `<asset>.minisig` for each,
and `latest.json`, the updater's feed (version, publication time, release
notes and every signature; [SECURITY.md](SECURITY.md), "Updates"). The
installers hold the app (`wsf-app`, the main program) and the CLI (`wsf`) side
by side, because the app starts `wsf service` from its own folder:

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
`Contents/MacOS`, the marker and the virtual microphone's plug-in, signed ad
hoc by `package`, the plug-in and `wsf` first. The
installers' bundle has the same identifier and minimum, the icon and the
licenses. In a release, `sign-macos` signs all three macOS files again with
the project certificate ("The macOS signing certificate"). No
Intel Mac build and no MSI (D40). No `SHA256SUMS`: GitHub shows the SHA-256
of every asset on the release page and in its API.

Every macOS app bundle carries the virtual microphone's plug-in (D56) in
`Contents/Resources/WorkstationFabricMicrophone.driver`: `Contents/Info.plist`
(identifier `workstation-fabric.microphone`, `CFBundleVersion` the release's
version, the CFPlugIn factory and type) and `Contents/MacOS/WorkstationFabricMicrophone`,
which is `target/aarch64-apple-darwin/release/libwsf_microphone.dylib` from the
release build; the release workflow builds it with the rest of the workspace.
The app installs it from there when the user asks.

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
(D34), `libpipewire-0.3-0t64`, `libva2` and `libva-drm2`, and the Wayland
client `libwayland-client0`, which `wsf` opens to show displays of peers
(D43), by their Ubuntu
24.04 names. NVENC's and NVDEC's libraries come with NVIDIA's driver. cargo-packager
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

For an update, the updater starts the setup detached with `/P /NS`, plus `/R`
when the app asked and was started without arguments, which `/R` cannot pass: passive (a progress bar, no questions; the template closes
a running `wsf-app.exe` without asking and skips the old uninstaller), no
shortcut the user removed comes back (`/NS`), and `/R` starts
`$INSTDIR\wsf-app.exe` again after a passive install. Read in cargo-packager
0.11.8's `installer.nsi`; not yet run as an update. `wsf update` and the app
stop the service before they start the setup, so the stop above finds none.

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
installed. The updater (`crates/wsf-update`, R2 in [ROADMAP.md](ROADMAP.md)) reads it
to choose which asset replaces a copy and how it installs it (the setup, the
AppImage file, the app bundle or the archive folder; [SECURITY.md](SECURITY.md),
"Installing"), and a copy without one, a development build for one, never
updates itself. From the folder D of the
running program it looks, first match wins, in `D/install-kind`,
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

The repository became public on 2026-12-18, just before the first release,
0.1.0 (D39). The assets download from the Releases page without a sign-in, or
with `gh`:

```sh
gh release download vX.Y.Z --repo gabaeba/workstation-fabric --pattern '*_x64-setup.exe'
```

The release page shows each asset's SHA-256 to compare with `Get-FileHash` or
`sha256sum`.

Going back to an older release is not always possible without a new
identity. Since the identity key moves into the OS credential store (D64),
a release from before that (0.1.1 and earlier) refuses to start on a home
whose key moved, and nothing exports the key back into a file. A downgrade
then needs `wsf identity reset --yes` of the newer release first and pairing
every device again ([SECURITY.md](SECURITY.md#older-releases)). Release notes
of the first release with the move say so.

## The updater's signing key

The sign job signs with a minisign (Ed25519) key whose secret half is
protected by a password (D41). Its public half is built into the updater as
`wsf_update::PUBLIC_KEY`, the second line of minisign's `.pub` file. An empty
`PUBLIC_KEY` would make the verify job fail, so no release publishes without
the key.

- **Made once, by hand,** on 2026-12-19 in WSL with Ubuntu's `minisign` 0.12,
  the tool the sign job uses: `minisign -G -p workstation-fabric.pub -s
  workstation-fabric.key`, key id D422220B8C9CB51D, in `~/wsf-release-keys`
  outside the repository, its password typed at minisign's prompt and never
  written anywhere. A first key of 2026-12-18 with a random password was
  replaced by it before any release used it.
- **Backed up:** `workstation-fabric.key` and its password in a password
  manager, never in the repository or a file in it.
- **Built in:** the second line of `workstation-fabric.pub` is `PUBLIC_KEY` in
  `crates/wsf-update/src/lib.rs`, in its own commit; a unit test checks that
  it parses as a minisign public key.
- **Two secrets of the GitHub environment `release`,** each added only with an
  explicit approval: `WSF_SIGNING_KEY`, the whole text of
  `workstation-fabric.key`, added from the file through `gh secret set`, and
  `WSF_SIGNING_KEY_PASSWORD`, its password, typed into `gh secret set`'s
  prompt by hand (both on 2026-12-19). The environment was created on
  2026-12-18 with `main` as its only deployment branch and no required
  reviewer, so a workflow edited on another branch cannot read them; plain
  repository secrets would be readable from any branch. The environment must
  exist with that rule before the first run that signs:
  GitHub creates a missing environment on its first use, without any rule.
  Only the sign job names the environment today (a macOS signing job will
  too, with its own secrets), each secret reaches only the step that needs
  it, and the build, verify and release jobs never see them. A push to `main`
  can still get a build signed.
- **Changing the key** needs a code change first: `PUBLIC_KEY` holds one key,
  so the updater and the verify job must first accept a signature by either
  of two built-in keys. One release that trusts both, signed with the old key,
  teaches every installed copy the new one; then the secrets switch to the
  new key, and later releases trust only it.
- **A lost key or password** cannot be recovered: copies that trust only that
  key never accept another release, and each must be reinstalled by hand.

What the verify job proves: with the code an installed copy runs
(`wsf_update::feed` and `wsf_update::verify`) and the built-in key, never a key
from the environment, `latest.json` parses and names the workspace version;
it signs exactly the files present besides the `.minisig` files and itself,
each entry equal to that file's `.minisig`; every file verifies over its
complete bytes with the trusted comment `file:<name>`; and every file the
updater would ask for (each install kind on each target, download or notice)
is in the release. It also requires exactly the release's 19 files
(`xtask::check_assets`, as the release job does), so a missing `.dmg`, which
no updater asks for, stops the run there too. It cannot tell whether the code
in a file is good: anyone who can push to `main` gets anything signed
([SECURITY.md](SECURITY.md), "Updates").

## The macOS signing certificate

`sign-macos` signs the macOS release files with the project's free
self-signed certificate instead of ad hoc, so that macOS can keep the app's
permissions across updates (D41, decision 8). Its SHA-1 fingerprint is the
constant `MAC_CERTIFICATE` in `crates/xtask`; nothing else of it is in the
repository.

- **Made once,** on 2026-12-18 in WSL with OpenSSL 3.5: common name
  "Workstation Fabric", RSA 3072, valid until 2046-12-13, fingerprint
  `772947B9FDB77C8E20A691A7D133128DC1052D44`, exported as a PKCS#12 file
  encrypted with PBE-SHA1-3DES and a SHA-1 MAC, the form macOS's
  `security import` reads. Its first password was random; on 2026-12-19 the
  `.p12` was exported again with a password typed by hand at OpenSSL's
  prompt, the same certificate and key. The private key exists only in the
  `.p12`.
- **Backed up:** the `.p12` and its password in a password manager, never in
  the repository.
- **Two secrets of the environment `release`:** `WSF_MAC_CERTIFICATE`, the
  base64 of the `.p12`, added through `gh secret set`, and
  `WSF_MAC_CERTIFICATE_PASSWORD`, typed into `gh secret set`'s prompt by hand
  (both on 2026-12-19). Only the import
  step of `sign-macos` sees them; the certificate lives only in a temporary
  keychain that a step that always runs deletes.
- **Replacing it** needs `MAC_CERTIFICATE` changed in the same release, and
  costs every Mac one new allow of Screen Recording, Accessibility and Input
  Monitoring: the designated requirement names the certificate.
- **A stolen certificate and password** let a program that can already run on
  a Mac be signed under this project's identifiers and keep the grants given
  to Workstation Fabric. Replace it then.
- **Empty `MAC_CERTIFICATE`:** `mac-sign` refuses, so the release fails closed
  instead of shipping ad hoc files.
- **Exact contents:** `mac-sign` requires that each re-signed file holds
  exactly what the unsigned one held, hidden files and links included, and
  `mac-check` that every requirement is exactly the identifier and the
  certificate.

The commands were tried on a Mac (macOS 27.2.1) on 2026-12-20 with a throwaway
certificate ([PROGRESS.md](PROGRESS.md), "Release 0.1.1"); the job itself first
runs on GitHub with the next release, and only the first update between two
releases shows whether macOS keeps the grants and what the first open of a
downloaded copy shows. If the grants are lost, the fallback is allowing the app
again after each update. Packages made locally with `xtask package` and
`xtask installers` stay signed ad hoc.

## Signing and notarization

Nothing is signed by a publisher Apple or Microsoft knows yet: macOS release
builds carry the project's self-signed certificate ("The macOS signing
certificate"), which Gatekeeper does not trust, packages made locally are
signed ad hoc, and Windows programs are not signed at all, so Windows
SmartScreen and macOS Gatekeeper ask before the first start of a browser
download. On Windows, "More info" then "Run anyway", or `Unblock-File`
before the start. On macOS 15 and later, System Settings > Privacy &
Security > "Open Anyway" (offered for about an hour after the first try,
with the login password), or `xattr -dr com.apple.quarantine "Workstation
Fabric.app"`.

Decided on 2026-12-21 (D70): Windows gets SignPath Foundation's free
signing once the project is accepted, and macOS keeps the self-signed
certificate. Nothing in the workflow changes until SignPath accepts the
project; the research is in
[research/production.md](research/production.md), section 5.

### SignPath Foundation: what must be set up, in order

SignPath asks for public reputation and declined small projects in 2026,
so apply once the project has mentions outside its own repository (links
from other projects, articles, downloads).

1. Turn on two-factor authentication on the GitHub account that owns the
   repository, and on every account that will hold a SignPath role.
2. Decide who holds SignPath's three roles: authors (who may commit),
   reviewers (who review changes by others) and approvers (who approve each
   signing request, one per release).
3. Add a section titled "Code signing policy" to `README.md` and link it
   from the release notes, with the text below and the people in each role.
   It names people, which the project's files otherwise avoid, so it is added
   only when applying.

   ```text
   ## Code signing policy

   Free code signing provided by SignPath.io, certificate by SignPath
   Foundation.

   - Authors: <GitHub accounts>
   - Reviewers: <GitHub accounts>
   - Approvers: <GitHub accounts>

   Privacy: this program will not transfer any information to other
   networked systems unless specifically requested by the user or the
   person installing or operating it.
   ```

4. Apply for the open-source program at signpath.org with the repository's
   address. Expect weeks and possibly a refusal.
5. On acceptance, in SignPath: connect the repository as a GitHub trusted
   build system, create the project `workstation-fabric`, a signing policy
   for releases with manual approval, and an artifact configuration that
   signs the PE files (`wsf.exe`, `wsf-app.exe` and the setup `.exe`) with
   the product name "Workstation Fabric" and the release version.
6. Create an API token for a CI user with the submitter role, and add it as
   the secret `SIGNPATH_API_TOKEN` of the GitHub environment `release`, with
   the organization ID and the project and policy slugs as variables of the
   same environment.
7. A session then adds the signing jobs to the release workflow and rehearses
   what it can: the Windows programs are signed before the setup and the
   archive are built from them, the setup is signed after, and only then do
   the minisign signatures and `latest.json` (R2) cover the final files, so
   the updater still checks every byte it installs.

### Apple Developer ID, if ever wanted

It costs 99 USD a year (no fee waiver for individuals), which D40's rule
excludes for now. It would bring the normal first-open dialog, the data
protection keychain for the identity key (D64) and Camera Extensions. The
switch would cost every Mac one new grant of Screen Recording,
Accessibility and Input Monitoring, because the designated requirement
would name the team instead of the self-signed certificate. What it needs:
the Developer Program membership, a Developer ID Application certificate in
the `release` environment as the self-signed one is today, an App Store
Connect API key for `notarytool`, the hardened runtime on every program,
and notarizing and stapling the `.dmg` and the app before it is packed into
`.app.tar.gz`.

## Cost and coverage

The workflow runs only on release promotion, so GitHub Actions usage stays at
a few runs a month. GitHub's standard hosted runners are free for public
repositories, macOS included, and this one is public since 2026-12-18. The run
that published 0.1.0 (its second attempt, with caches from the first) took 36 s
to plan, 8 min 32 s on Linux, 2 min 58 s on ARM Linux, 10 min 19 s on Windows,
7 min 30 s on macOS and 31 s to publish: about 11 minutes in all. The first
attempt, with empty caches, had spent 20 minutes on Windows before it failed.

The cost of this policy: a failure that only shows on macOS, Linux or ARM is
found at release time, not when it was introduced. Reduce that risk by running
`scripts/check.sh` on each available machine before a release. Do not add CI
triggers to `development` to compensate.

## Branch protection

GitHub rulesets became available when the repository became public on
2026-12-18; none is set yet. Until one is, protection of `main` is
procedural: no direct commits, no force-pushes, fast-forward promotion only.
A ruleset that blocks force-pushes and deletion of `main` is a repository
setting, added only with an explicit approval.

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
- `xtask sign` and `xtask feed` in WSL on stand-in files named as the assets,
  with a throwaway minisign key, then the verify job's test with that key's
  public half put into `PUBLIC_KEY` of a scratch copy only, never committed
  ([PROGRESS.md](PROGRESS.md), "Updater (R2)").
- `xtask mac-sign` and `xtask mac-check` need a Mac with the certificate in a
  keychain; off a Mac only their argument lists and checks are unit-tested.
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
  updater looks, and the updater's tests check that every file it asks for
  is one the release tool publishes.
- The sign job checks the secrets in a step that sees only whether each is
  empty, so the key and the password each reach exactly one step, and it runs
  the release tool it built (`target/debug/xtask`) instead of `cargo run`
  while a secret is present.
- macOS release files are signed again with a self-signed certificate in a
  job of their own, `sign-macos`, instead of ad hoc (D41, decision 8).
