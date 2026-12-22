# Workstation Fabric

Combines several computers into one workstation over the local network.

Active development happens on the `development` branch. `main` holds release versions only.

## Status

Phase 1 (network foundation): device identity, mDNS discovery, pairing by
six-digit code comparison, encrypted QUIC sessions with automatic
reconnection, and an interactive test console.

Phase 2a (software KVM core): control a paired device's keyboard and mouse
with edge crossing, per-peer permission and release guarantees. The core is
tested in simulation. Phase 2b adds the macOS adapter. A Windows PC has
controlled a MacBook; the other direction has not been tried. Phase 2c lets a Linux machine be controlled (GNOME and KDE on Wayland,
X11), compiled and unit-tested but not yet run on a desktop; Linux as the
controller comes later.

Phase 3a and 3b (display streaming): packets, loss recovery, adaptive bitrate
and codec negotiation; streams between paired devices with their own
permissions, automatic reconnection, and control of the other device through
its picture. Phase 3c adds the Windows viewer: hardware decoding and a fullscreen
window. Phase 3d adds the Mac as the source (virtual displays, ScreenCaptureKit,
VideoToolbox; macOS 12.3 or later). In a first short test a MacBook's virtual
display ran on the Windows PC over Wi-Fi and was controlled from there. Phase 3e adds a Windows PC as the source: the encoders are tested
on one PC with generated pictures, the capture has never run. Phase 3f adds
Linux as the source (GNOME and KDE on Wayland; NVIDIA, AMD or Intel GPU),
compiled and tested in parts, not yet run on a desktop. A Linux PC with an
NVIDIA GPU can show displays of peers on Wayland (NVDEC); its decoder and
drawing are tested in WSL, its window has never run. AMD and Intel GPUs can
try it through VA-API with `WSF_VAAPI_DECODE=1`, which has never run on a GPU.
A Mac can show them too
(VideoToolbox), type-checked only. See
[docs/ROADMAP.md](docs/ROADMAP.md) and
[docs/PROGRESS.md](docs/PROGRESS.md).

Phase 4 (sound) has started: the system audio or the microphone of one device
plays on another, in Opus, with a buffer that follows the network and the two
clocks kept in step, volume and mute per sound, and a permission for each.
Tested in simulation on one Windows PC. Each OS has an adapter that captures
and plays real sound: Windows 11 (compiled) and macOS 14.2 or later
(type-checked) send what they play without `wsf`'s own sound, and their
microphones; Linux (run against a private PipeWire without devices) plays
sound and sends its microphone and what each application plays, without
`wsf`'s own sound. None of them has made a
sound on a real machine yet. The app has a Sound page (what plays here, who
hears this device, volume, mute, where it plays). A device never plays a
peer's microphone while that peer hears its own, so two microphones cannot
make an echo loop. Sounds can also play on a virtual microphone for other
apps: a PipeWire source on Linux (tested against a private daemon), and on
macOS a plug-in that the app installs (type-checked, never loaded on a Mac).

Phase 5a (background service): `wsf service` runs the node without a console,
and `wsf console` talks to it over a local control channel that only the same
OS user can open. Tested by automated tests on one Windows PC and on Linux in
WSL. Phase 5b (the app): `wsf-app`, a tray or menu bar app with a main window
for devices and pairing, where each device sits, the displays shown here and
viewed by peers, key maps, diagnostics and settings, a client of the service.
Compiled for Windows and Linux and type-checked for macOS; the first part ran
once on the Windows PC against services on 127.0.0.1.

Phase 6 (workstation contexts) has started: a named setup across devices,
saved and switched from the console or the app's Contexts page and tray. Each
device keeps and applies only its own part (placements, key maps, displays
shown, sounds played) and decides with its own permission. Tested between
nodes on one Windows PC only; the app's page was never clicked.

Phase 7 (production readiness) has started: the identity key moves into the
OS credential store (Windows data protection, the macOS keychain, the Linux
Secret Service, or its file where none is available), files can be sent
to a paired device from the app, the tray or the console, sway, Hyprland and
other wlroots desktops can be controlled, windows can be placed on sway,
Hyprland and KDE Plasma 6, and media keys can act on the controlled device
(the `media-keys` key map preset). Tested on one
Windows PC and in WSL; nothing of it has run between two real machines.

## Install

Version 0.2.0 (2026-12-22) is on the
[Releases page](https://github.com/gabaeba/workstation-fabric/releases). Each
release carries, for the app (`wsf-app`) with the command-line tool (`wsf`)
beside it:

| System | Download |
|---|---|
| Windows x64 | `workstation-fabric_X.Y.Z_x64-setup.exe`: installs for the current user without administrator rights and puts `wsf` on the user's `PATH` |
| Debian, Ubuntu x86_64 | `workstation-fabric_X.Y.Z_amd64.deb` (`sudo apt install ./workstation-fabric_X.Y.Z_amd64.deb`), or the `.AppImage`, which runs without installing and needs the system's Vulkan loader (`libvulkan1`) |
| macOS, Apple silicon | `workstation-fabric_X.Y.Z_aarch64.dmg`, or the same app as `.app.tar.gz` |
| Linux ARM64 | `workstation-fabric-X.Y.Z-aarch64-unknown-linux-gnu.tar.gz`, the command-line tool only |

Every system also gets a plain archive,
`workstation-fabric-X.Y.Z-<target>.zip` or `.tar.gz`. Nothing is signed by a
publisher yet, so Windows and macOS ask before the first start. Linux packages
need glibc 2.39 or newer (Ubuntu 24.04 or later). See
[docs/RELEASING.md](docs/RELEASING.md).

The app starts with the system only after "Start when I sign in" is turned
on in its Settings. The Windows uninstaller removes that entry; on macOS and
Linux removing the app leaves it behind, so turn the switch off first, or
delete `~/Library/LaunchAgents/workstation-fabric.app.plist` (macOS) or
`~/.config/autostart/wsf-app.desktop` (Linux).

## Build and check

Requires the Rust toolchain pinned in `rust-toolchain.toml`,
[cargo-deny](https://github.com/EmbarkStudios/cargo-deny) and
[cargo-about](https://github.com/EmbarkStudios/cargo-about).

```bash
cargo build --release
scripts/check.sh            # fmt, clippy, tests, release build, cargo deny, cargo about
```

Releases are built by the release workflow from a push to `main`, with the
release tool in `crates/xtask` (`cargo run -p xtask -- version`, `notes`,
`plan`, `package`, `installers`, `check-assets`). The same packages can be
made locally without installing anything; see "Local rehearsal" in
[docs/RELEASING.md](docs/RELEASING.md).

## Try it

On two computers on the same network (or twice on one computer with
different `--home` directories and ports):

```bash
wsf run                     # starts the node and a console
```

In the console of one node type `accept`, in the other `pair <id-prefix>`
(from `discovered`) or `pair <host:port>`. Compare the codes and answer `y`
on both. Then `peers`, `ping <id-prefix>` and `unpair <id-prefix>`. Type
`help` for all commands.

The node can also run in the background:

```bash
wsf service                 # the node, without a console
wsf console status          # one command, printed by the running service
wsf console                 # an interactive console; `quit` leaves it
wsf console shutdown        # stops the service
```

Or start the app, which starts `wsf service` from its own directory if none
runs (both binaries come from the same build):

```bash
wsf-app                     # tray icon (menu bar on macOS); opens its window
                            # at once only while nothing is paired
wsf-app --show              # open the window at start anyway
```

Its tray menu lists the paired devices with their actions; Open shows the
window (Devices, pairing, Settings), and Quit stops the app and the service.
Closing the window keeps both running. Starting it again brings the window up.
`--home <dir>` picks another node home, `--display <n>` the monitor for the
window (counted from 0) and `--no-focus` opens it without taking the focus.

`wsf service` takes the same options as `wsf run` and also reads
`service.json` in the home (`settings kvm off`, `settings inject off` and
`settings discovery off` change it; they apply at its next start). Without that
file it captures the keyboard and mouse on Windows and macOS, so that the
pointer can move to a connected device. `wsf run`
ignores that file and serves the same channel, so `wsf console` works with it
too.

Software KVM (Windows and macOS for now): on the device to be controlled,
`allow <id-prefix>` of the controlling device. On the controlling device run
`wsf run --kvm`, then `place <id-prefix> right` (or left, above, below) and
move the pointer across that screen edge, or type `control <id-prefix>`.
Ctrl+Alt+Shift+F12 (Control+Option+Shift+F12 on a Mac) always gives the
local keyboard and mouse back. Keys arrive as the same physical keys. To change
that, the controlling device keeps a key map for each peer: `keymap presets`
lists ready-made ones, `keymap <id-prefix> use ctrl-is-command` makes Ctrl
copy and paste on a Mac, and `keymap <id-prefix> fkeys mac` turns F1 to F12
into the Mac's top-row functions. On macOS, `wsf run` lists the permissions it
still needs (Input Monitoring, Post Event). What works and what does not yet is in
[docs/PROGRESS.md](docs/PROGRESS.md). `wsf update` asks GitHub whether a newer release
exists and, after a yes (or with `--yes`), installs it while the app is
closed; it stops the background service for that. `--check` only reports.
The app has the same under Settings, Updates. Both contact GitHub only when
asked; see [docs/SECURITY.md](docs/SECURITY.md), "Updates". `wsf --help` lists the other
commands (`id`, `discover`, `peers`, `unpair`).

Displays: the connection can be tried with `wsf run --test-display` on both
devices. Without that option `wsf` streams real displays from Windows and macOS
and shows them on Windows. From a Mac to Windows that works; a Windows source has
not been tried. On the one whose display
is wanted `allow <id-prefix> extend` (a virtual display) or `view` (an existing
screen). On the other `view <id-prefix> on 1`, then `displays` for what arrives,
and `unview 1`. Virtual displays on Windows need the driver in
[drivers/windows-display](drivers/windows-display/README.md).

Clipboard (plain text, Windows and macOS): `allow <id-prefix> clipboard` on
both devices. While both allow each other, a copy on one can be pasted on the
other; the console prints `clipboard shared with` and `clipboard no longer
shared with`, and `deny <id-prefix> clipboard` on either side stops it at once.
Content that a password manager marks as private is not sent. It has not been
tried on hardware yet.

Sound: `wsf run` on both devices (`wsf run --test-audio` sends generated
tones instead of real sound and plays nothing; a Mac should ask for its
permissions the first time it records). On the one to be heard
`allow <id-prefix> audio` (its sound) or `microphone`;
on the other `listen <id-prefix>` or `listen <id-prefix> microphone`, then
`audio` for what arrives, `volume <id-prefix> 50`, `mute <id-prefix>` and
`unlisten <id-prefix>`. `listen <id-prefix> microphone virtual-mic` plays it
on a virtual microphone where this device has one (on a Mac, install it
first from the app's Sound page). Devices on 0.1.1 are never asked.

Contexts: on each device that should follow, `allow <id-prefix> contexts` for
the device that switches. On that one, set things up and `context save Work`;
every connected device saves its own setup under the same context. Later
`context switch Work` puts each device back into its part, and `contexts`,
`context show Work`, `context update Work`, `context rename Work Office` and
`context delete Work` do the rest. `context Work clipboard <id-prefix> off`
pauses the clipboard with that device while the context is active. The app's
Contexts page and the tray's Contexts menu do the same, and the Devices page
has the "May switch contexts here" switch.

Files: on the receiving device, `allow <id-prefix> files` for the sender
(the Devices page's "Send files here"). Then `file send <id-prefix>
"D:\Docs\report.pdf"` on the sender, or "Send a file…" on the device's
card or in the tray. Files land in the receiver's Downloads folder unless
`file folder "<path>"` or Settings names another, never replace a file and
are never opened; `files` lists them, `file cancel <n>` stops one on either
end, `file limit 16` raises the largest file taken to 16 GB.

A context can also run local actions on each device after its setup, set
up on that device: `context Work launch "C:\Program Files\App\app.exe"`,
`context Work place "C:\Program Files\App\app.exe" on 2 left`, and after
`monitors`, `context Work input 1 hdmi1`; `context show Work` numbers them
and `context Work remove 2` removes one. `context Work quiet on` holds the
notifications while a peer controls the device (GNOME and KDE Plasma only).

## Documentation

[Roadmap](docs/ROADMAP.md), [progress](docs/PROGRESS.md),
[feasibility](docs/FEASIBILITY.md), [platform support](docs/PLATFORM_SUPPORT.md),
[performance](docs/PERFORMANCE.md), [architecture](docs/ARCHITECTURE.md), [protocol](docs/PROTOCOL.md),
[security](docs/SECURITY.md), [decisions](docs/DECISIONS.md),
[releasing](docs/RELEASING.md), [third-party notices](THIRD_PARTY_NOTICES.md),
[third-party licenses](THIRD_PARTY_LICENSES.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option. Unless you state otherwise, any
contribution you submit for inclusion in this work, as defined in the
Apache-2.0 license, is licensed as above, without any additional terms or
conditions. Third-party material keeps its own license; see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and, for the Rust crates the
programs are built from, [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md).
