# Changelog

All notable changes are listed here. Versions follow
[Semantic Versioning](https://semver.org). The release workflow refuses to
publish a version without a section in this file.

## [Unreleased]

### Added

- File transfer between paired devices: "Send a file…" on a device in the
  app and in the tray (several files go one after another), or `file send
  <device> "<path>"`. The receiving device saves a file only while it allows
  the sender with the new permission `allow <device> files` ("Send files
  here"), off by default; then without a question, in its receiving folder
  (Downloads unless changed in Settings or with `file folder`), under a name
  it makes itself, never over another file, never executable, marked as
  downloaded on Windows and macOS, and never opened. Files up to 4 GB by
  default (`file limit 1|4|16|64`), never closer than 2 GB to a full disk.
  Shortcut and folder-setting files that Windows reads when it shows a
  folder (`.url`, `.lnk`, `desktop.ini` and the like) arrive with `.txt`
  added; partial files a crash left are removed at the next start; files
  queued for a device that goes offline wait for it.
  Both ends show the progress on the device's Files card and can cancel;
  the tray icon carries a dot while a file moves. `files` lists them, `file
  cancel <n>` and `file clear`. Protocol minor version 3. Never run between
  two machines.
- Linux: a PC with an NVIDIA GPU shows displays of peers on Wayland, decoded
  on the GPU (NVDEC). X11 sessions cannot show them yet. Never tried on a
  Linux desktop.
- Linux: AMD and Intel GPUs can try showing displays of peers with
  `WSF_VAAPI_DECODE=1`, decoded through VA-API; `wsf` reads the stream's
  headers and keeps the reference frames itself. Never run on a GPU; the
  header parsing agreed with NVIDIA's on NVENC's streams.
- macOS: a Mac shows displays of peers in a panel per monitor that takes no
  focus, decoded by VideoToolbox. Never run on a Mac yet.
- Sound between devices: `listen <device>` plays a device's sound or, with
  `microphone`, its microphone here whenever it is connected, `unlisten`
  stops, `volume` and `mute` set how it plays, and `audio` lists what plays
  with its counters. The device being heard decides with two new
  permissions, `allow <device> audio` and `allow <device> microphone`, both
  off. The app has the matching switches and tray checks, and "Play its
  sound here" per device. Opus, a buffer of 20 to 200 ms that follows the
  network's jitter, and the two clocks kept in step. `wsf run --test-audio`
  sends generated tones instead.
- Windows, macOS and Linux capture and play real sound: Windows sends what
  it plays except `wsf`'s own sound (Windows 11), macOS the same from 14.2
  on, and both their microphones; Linux plays sound and sends its
  microphone (and, see below, its system sound). The macOS app explains why it asks for
  the microphone and for recording system audio. Not yet tried on a real
  machine; Linux ran against a private PipeWire without devices.
- The app has a Sound page: for each paired device its sound and its
  microphone with a "Play here" switch, the state in plain words, volume,
  mute and where it plays; who hears this device; and what this device can do
  with sound. The tray can play a device's microphone and set the volume and
  mute of what plays.
- Sounds can play on a virtual microphone that other apps pick as an input:
  `listen <device> microphone virtual-mic`. Linux and macOS offer one
  (below); Windows does not (it would need a signed audio driver), and the
  app shows why.
- macOS: the virtual microphone is a plug-in, "Workstation Fabric Microphone",
  that the app carries and installs, updates or removes from its Sound page
  after macOS asks for an administrator. `wsf`'s microphone refuses to record
  it. The installed plug-in belongs to root. Sound played into it, or into a
  headset, never starts recording on the Mac, and a restart of the audio
  service reopens what played. Never loaded on a Mac yet: whether macOS
  accepts the project's own signature on it is not known.
- An echo guard: a device does not play a peer's microphone while that peer
  hears its own microphone, and refuses to send its microphone to a peer
  whose microphone it plays. Whichever came first wins; of two that ask at
  once, the one with the lower device ID plays, also after the two
  reconnect.
- Linux sends its system sound: what each application plays, without
  `wsf`'s own sound, loopbacks, filters, or anything `wsf`'s sound reaches.
  Only the front left, front right, mono and center channels.
- Linux has the virtual microphone, "Workstation Fabric microphone", which
  other applications can pick without installing anything. A microphone
  capture stops with an explanation when the default microphone is that
  virtual microphone. Both ran only against a private PipeWire without
  devices.
- Workstation contexts in the console: `context save <name>` saves this
  device's setup (placements, key maps, displays shown, sounds played) as a
  named context with every connected device, and each device saves its own
  part. `context switch` puts every device back into its part, removing what
  the part lacks and leaving the rest running; `context update`, `rename`,
  `delete` and `show` and `contexts` do the rest. Each device decides with a
  new permission, `allow <device> contexts`, off by default, and a device
  only ever applies its own part. The report lists per device and per item
  what changed and what failed; nothing is undone. A context can pause the
  clipboard with a device while it is active, without changing the
  permission. Tested between two devices on one PC only.
- The app has a Contexts page: save the current setup under a name, and per
  context switch, update from the current setup, rename and delete (asked in
  place). The active context shows each item with the live state of its
  display or sound, a clipboard switch per device and the devices it names;
  the last operation's report lists each device and what failed. The Devices
  page has the "May switch contexts here" switch, and the tray a Contexts
  submenu that switches and opens the name field. Never clicked: unit tests
  and offscreen renders only.
- Local actions of a context, run on this device after its setup: `context
  <ctx> launch <program> [args]` opens a program (no shell; skipped while it
  runs), `context <ctx> place <program> on <n> [full|left|right]` moves its
  windows to a local screen (Windows and macOS; after a launch it waits for a
  window up to 10 s after the switch's first launch), and `context <ctx> input
  <monitor> <input>` switches a
  monitor to another input over DDC/CI, from the monitors `monitors` finds
  (Windows, Linux, Apple silicon Macs). `context <ctx> quiet on` holds this
  device's notifications while the context is active and a peer controls it
  (GNOME and KDE Plasma; Windows and macOS have no public way). A switch from
  a peer runs them only with its `contexts` permission, and nothing about
  them crosses the network. The console now takes "double quotes" around
  paths with spaces. Never run against a real program, window, monitor or
  notification service: the OS code is compiled (Windows, Linux) or
  type-checked (macOS).
- The app's Contexts page opens any context's card, not only the active
  one's, and an open card lists its actions with Remove and adds one with
  "Open an app…" (the system's file chooser), "Place an app's windows…" or
  "Switch a monitor's input…" (after "Find monitors"), and has the switch
  "Quiet while another device controls this PC"; what this system cannot do
  is locked with the reason. The page now also shows when an operation
  started from the console waits for devices, and the console prints a line
  when one starts waiting. Never clicked: unit tests and offscreen renders
  only.
- The app takes a program's arguments after "Open an app…" (on macOS, for
  example a Shortcut run through `/usr/bin/shortcuts`), and "Switch a
  monitor's input…" also offers the standard inputs a monitor does not list,
  USB-C among them. Never clicked: unit tests and offscreen renders only.
- `wsf identity reset --yes` deletes this device's identity and every
  pairing while no node runs; the next start makes a new identity, and
  paired devices must be paired again. Without `--yes` it only says what it
  would delete.
- When the identity key is lost or cannot be read, `wsf service` and `wsf
  run` stop with exit code 3 and one line, and the app shows that line with
  "Try again" and "Make a new identity…". The Diagnostics page and `wsf id`
  say where the key is. Never clicked: unit tests only.
- Linux: peers can control sway, Hyprland and other wlroots desktops, which
  have no remote desktop portal, through their virtual pointer and keyboard.
  Nothing asks the user there; the control permission is the gate. Tested
  against a headless sway, never on a desktop.
- Linux: "Place an app's windows" works on sway, Hyprland and KDE Plasma 6
  through their own interfaces. Tested against a headless sway and KWin;
  never on Hyprland or a desktop.
- Media keys (Play/Pause, Next, Previous, Stop, Mute, the volume keys) act on
  the controlled device with the new key map preset `media-keys` (Key maps
  page, or `keymap <device> use media-keys`); without it they stay on this
  device, as before. Captured on Windows and macOS, performed on all three.
  Never tried with real keys.

### Changed

- The identity key moves into the OS credential store at the next starts,
  keeping the device ID and every pairing: Windows data protection (DPAPI),
  the macOS login keychain, or the Secret Service of a Linux desktop. Where
  none can be used, it stays in `identity.key`. On Linux the move finishes
  only after a restart of the computer, and a default keyring that is not
  saved to disk is not used. Tested on Windows and against gnome-keyring on
  a private bus; the keychain never ran on a Mac.
- Once the key moved, an older release (0.1.1 and earlier) cannot start on
  that home, and nothing exports the key back to a file: going back needs
  `wsf identity reset --yes` first and pairing every device again.
- The app waits up to 180 s for a background service it started while that
  service still runs, since a keychain or keyring prompt can hold its start
  (quitting or an update ends that wait at once), and shows the identity
  key card also when the service stopped after an earlier attempt gave up
  waiting.

- The Windows display driver and a Windows virtual microphone are out of
  scope for now: both need Microsoft's driver signing, and the app works
  without them (D57).
- A new app icon: two screens leaning toward each other, joined by one
  ribbon that turns over between them, on a dark rounded square. The tray,
  the macOS menu bar, the installers and the Linux packages all use it; the
  tray's icon now has smoothed edges.
- Sound is mixed on a thread of `wsf` and the sound device only copies it,
  so a slow decode can no longer hold up the device; `audio` shows the gaps
  of each output. Captures hand their samples off without waking a thread
  from the device's, and the Windows capture no longer encodes on its audio
  thread. Volume and mute take up to about 30 ms longer to apply.
- macOS: removing an audio device's listeners waits for one that already
  started, so it can no longer read a stream that is gone.
- The protocol's minor version is 1. Devices on 0.1.1 keep working with this
  one; they are never asked for sound, which they cannot send.
- Showing a peer on a monitor without naming a size now asks for a virtual
  display of the monitor's size in pixels, so a scaled monitor on Linux or a
  Retina display shows it one to one.
- macOS: `wsf run` and `wsf service` run as an app without a Dock icon, which
  a window needs, and keep macOS from slowing them down while nothing of them
  shows.
- Linux with an NVIDIA GPU as the source: after a lost frame the picture
  recovers from a frame the viewer has instead of a new keyframe, which is
  smaller and sharper.
- Linux: while a display stream runs or a device is controlled, the screen
  saver, the display timeout and suspend are held off through the desktop
  portal, as on Windows and macOS. Never tried on a Linux desktop.

### Fixed

- Windows: `wsf` and the app end at once. Once, a finished `wsf console
  shutdown` kept running inside Windows' own cleanup and held `wsf.exe`, which
  would have blocked an install or an update.
- Windows: when the PC was busy, the first picture of a shown display could
  be lost, which cost a new keyframe; it now comes with the next frame.
- Windows: a damaged frame that brought back an earlier picture showed it as
  its own; it now counts as damage and the viewer waits for a keyframe.
- `view` without a size no longer waits while another display's window
  opens, and on Linux a slow compositor no longer holds up new windows.
- Linux: a viewer window can be closed before its first picture arrives.
- Contexts, after a review: a peer that switches a context learns of this
  device's actions only their kind and whether they failed, never their
  programs, arguments, monitors or errors; a peer's save no longer changes
  which devices an existing context names; a request waiting while its
  permission is withdrawn, or after its sender gave up, is refused; a reply
  is capped in bytes as well as characters; a switch that cannot store the
  active context says so; the system calls behind actions are bounded in
  time; `.bat` and `.cmd` programs are refused. Contexts now need protocol
  minor version 2, so development builds that only had audio are reported as
  older instead of dropping the connection. Linux asks only the buses of
  connected monitors over DDC/CI.
- Contexts, after a third review: a call to the system that hangs no longer
  keeps `wsf` from stopping, and later actions fail at once instead of
  running late once it returns; a switch from a peer is refused when it could
  no longer finish in time; `.bat.` and `.cmd ` tricks are refused too; the
  counts of a long report stay exact; Linux scripts get no running check;
  the clipboard pause and key maps keep their limits when set; a failed
  release of the notification hold on KDE is reported, and the next control
  holds them again.

## [0.1.1] - 2026-12-19

The first version that updates itself. Install it by hand once; later
versions install from the app's Settings page or with `wsf update`.

### Added

- Updates: `wsf update` and Check for updates on the app's Settings page say
  whether a newer release exists and install it after you agree, checking
  that the release signed the file. They contact GitHub only when asked. A
  `.deb` install shows the apt command instead. An archive updates itself
  only in the folder it was unpacked into.

### Changed

- The Mac app is signed with the project's own certificate, so that macOS
  can keep its Screen Recording, Accessibility and Input Monitoring
  permissions across later updates. Because the signature changes, allow
  these permissions once more after installing this version.

## [0.1.0] - 2026-12-18

The first release of Workstation Fabric: pair computers on the same network,
control one with another's keyboard and mouse, show a computer's screens on
another's monitors and share the clipboard, from a tray app or the command
line. Much of it has run only in tests or on one PC and one Mac; the
repository's progress document lists what was seen working. Nothing is signed
by a publisher yet, so Windows and macOS ask before the first start.

### Added

- Pairing over the local network by comparing a six-digit code, with
  encrypted, mutually authenticated connections that reconnect on their own.
- Keyboard and mouse control of a paired computer placed beside a monitor
  edge, with its own permission per computer, an emergency hotkey
  (Ctrl+Alt+Shift+F12, on a Mac Control+Option+Shift+F12), and held keys
  always released when control ends.
- Key maps for controlling a Mac from a PC: swapped modifiers and the Mac's
  F-key functions, off by default.
- Remote displays: a paired computer's screen, or a new virtual display it
  creates, shown on a local monitor and controlled through the picture.
  Sources on macOS, Windows and Linux (Wayland); the viewer on Windows.
- A shared clipboard for plain text, off by default, that never sends text
  apps mark as private.
- The app: a tray or menu bar icon and a window to pair devices, set
  permissions, arrange monitors, show displays, edit key maps, read
  diagnostics and change settings, among them Start when I sign in.
- A background service that keeps connections running after the window
  closes, and the `wsf` command-line tool.
- Installers: a per-user setup for Windows, a `.deb` and an AppImage for
  Linux, a disk image for Macs with Apple silicon, and the command-line tool
  alone for ARM Linux.
