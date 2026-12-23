# Changelog

All notable changes are listed here. Versions follow
[Semantic Versioning](https://semver.org). The release workflow refuses to
publish a version without a section in this file.

## [Unreleased]

Use the webcam of one computer in a call on another. Install this version on both.
It ran on one Windows PC, not yet between two computers, in a call app or on a Mac.

### Added

- **Camera** on the page that is now called **Sound and camera**, and in the tray: turns
  on the webcam of another computer and feeds it to the OBS Virtual Camera of this one,
  which call apps such as Slack and Zoom can pick. It needs OBS Studio, a free program,
  on the computer with the call; the page says how to set it up once. Windows and macOS.
- A permission for it, "Use this PC's camera", off until you allow it. The webcam is on
  only while the switch on the other computer is on, and the switch goes back to off when
  the program restarts.
- A Guide topic for a webcam in a call on the other computer.
- The app in nine languages: English, Portuguese (Brazil), Spanish (Latin America), German,
  French, Russian, Simplified Chinese, Korean and Japanese. It starts in the system's
  language; **Settings > Language** picks another one. The Windows setup and the questions
  macOS asks for the app follow the system. The notifications about copied files follow the app. The command line and the logs stay in English.
- When an image or files take more than two seconds to reach the shared clipboard, the
  computer where they were copied shows a notification, and another when they can be pasted
  on the other one. It also says why a copy did not get there. On Linux it counts up.
  **Settings > Notify me about copied files** and `settings notices off` turn it off.
- For those who build it themselves: the `lan-only` feature drops every packet to and from
  addresses that are not loopback, private or link-local, and without the default feature
  `updates` the programs hold no HTTP client.
- `bar <id-prefix> on` gives the pictures of a device a bar on Wayland, at the top behind a
  thin tab, to minimize, restore and close them. Restored, a picture is a normal window;
  maximizing it covers the monitor again. Closing it there ends the display, as `unview`
  does. `bar <id-prefix> 200%` makes the bar larger. It is off at first.
- With `WSF_LOCAL_SHORTCUTS=1` in the environment of the service, shortcuts of a Wayland
  desktop, such as Alt+Tab, stay on this computer while a peer is controlled through its
  picture.
- Wake-on-LAN: `wake`, and **Wake** in the app, start the computer of a peer that is not
  connected, and with `wol <id-prefix> on` so do `view` and `listen`. Its hardware address
  is learned while it is connected, or given with `wol <id-prefix> <address>`.
- **Settings > Let several devices control this PC at once**, and `settings shared-control on`:
  a second computer with the Control permission is let in while another controls this one,
  instead of being told that it is busy. Off at first.
- On the command line, what only the app could do: `wsf start-at-sign-in on`,
  `wsf virtual-microphone install` on a Mac, `wsf console diagnostics` for the report, and
  `wsf restart`, which also starts the service in the background.
- `wsf console help <command>` explains a command with an example, also without a running
  service, and [Command line](docs/COMMAND_LINE.md) explains all of them.

### Changed

- `wsf console <command>` waits for how the command ends, prints it and exits with 1 if it
  failed: `ping` prints its times, a refused `control` or `view` is an error, `file send`
  returns when the file is there, and `pair` and `accept` show the code and ask. Ctrl+C
  stops only the waiting.
- `wsf console` keeps a path with spaces together that was in quotes in the terminal.
- The app connects again by itself when the service comes back, as after `wsf restart`.

### Fixed

- Pointer positions on a picture with another shape than its monitor were off by the black
  bars, on Wayland.
- On Wayland, a picture that you close with the desktop's own means stays closed until the
  next start, instead of opening again after a moment.

### Changed

- The window uses its whole width: on a wide screen the parts of a page stand side by side
  instead of ending at 960 pixels.
- The window can be made much smaller, down to 460x420. Rows and buttons fold instead of
  being cut off, and the sidebar shows only its icons.

## [0.5.0] - 2026-12-22

Wake another computer's display from here, and keep it from locking while you work.
Install this version on each computer, because both need it on both ends. They ran
between a Windows and a Linux virtual machine, not yet on a Mac or between two real
computers.

### Added

- **Wake** on the Devices page and in the tray turns on the display of another
  computer. That computer must let this one control it or stay awake together with it.
  Taking control turns the display on too.
- "Stay awake together", off until both computers allow it: while you use one, the
  other does not lock or go dark from inactivity. Locking by hand and company policies
  still apply.
- "Type on this PC's lock screen" in the Settings of a Windows PC: computers that may
  control it can type its password. Turning it on takes an administrator's yes. It never
  answers when Windows asks for an administrator.
- A Guide in the sidebar: short topics with pictures for common tasks and problems,
  such as using this computer's microphone in a call on the other one.

### Changed

- Settings no longer says that another device never types into the lock screen. On KDE
  Plasma, Hyprland, sway and Xfce it could.

### Fixed

- The app did not start on a PC without Microsoft's Visual C++ runtime, such as a
  freshly installed Windows.
- Pages, dialogs, menus and the sidebar show a scroll bar when not everything fits.
- A Windows screen saver that asks for the password kept other computers out. Taking
  control or **Wake** now ends it, and the lock screen comes.
- On sway, Hyprland and similar desktops the display could go dark during a stream or
  while the computer was controlled.
- The pointer could not cross to a Mac whose displays sleep, if macOS then lists no
  screen. Not tested on a Mac.
- A Mac's lock screen could refuse a password typed from another computer. Not tested
  on a Mac.

## [0.4.0] - 2026-12-22

Linux gets most of what Windows and macOS have. It was tried on GNOME, KDE Plasma,
Hyprland, sway and Xfce in virtual machines, not yet on a real Linux computer.
Showing screens to or from Linux has not run between two computers yet.

### Added

- Linux computers can control the others, over the edge of the screen or a
  picture of the other computer, on GNOME 45, KDE Plasma 6.1 or later, Hyprland,
  sway and similar desktops, and in X11 sessions. GNOME and KDE ask for
  permission when you choose the side.
- The shared clipboard on Linux: text, formatted text, images and files.
- X11 sessions show screens of other computers, let others view theirs, and place
  app windows for contexts. Tried on Xfce only.
- Hyprland and sway 1.12 or later can use another computer's monitor as an extra
  one.
- Packages for Fedora and openSUSE (`.rpm`) and for Arch (`.pkg.tar.zst`).
- Quit at the end of Settings, for desktops without a tray.

### Changed

- "Control other devices from this keyboard and mouse" is on by default on Linux
  too.
- Linux computers with an AMD or Intel GPU offer to show screens of other
  computers. This has not run on such a GPU yet.

### Fixed

- Hyprland could not be controlled where its desktop portal was installed.
- After GNOME locked its screen, that computer could not be controlled until the
  app was started again.
- On a controlled KDE Plasma, Shift sometimes stayed held after the emergency
  hotkey.

## [0.3.0] - 2026-12-22

The app has a new window with themes, and the clipboard now carries images,
formatted text and files. Install this version on each computer: the new
clipboard and several fixes need it on both ends. The new window has been
tested only with drawn pictures and simulated input, not yet on a real
desktop, and the new clipboard not yet between two computers.

### Added

- Settings > Appearance: dark, light or following the system, with 19 themes,
  colors of your own, import and export, and settings for fonts, text size,
  spacing, corners, zoom and animations.
- The shared clipboard carries formatted text, images such as screenshots, and
  files, in both directions on Windows and macOS. Copied files may be 200 MB
  together and need "Send files here" allowed on the receiving computer.
  Folders are not shared.
- A Clipboard page: files on their way with progress and Cancel, the last 100
  files sent and received, and the last 50 copies, to copy again. The copies
  are kept in memory only and never include what a password manager marks as
  private.
- Undo after placing a device on the Arrangement page, and Revoke access on
  the Displays page for a screen of this computer that another one sees.
- The app follows the system's settings for reduced motion and high contrast.

### Changed

- The window has a new design. Devices shows what runs with a device now and,
  separately, what it may do here. The sidebar always shows the emergency
  release keys.
- A switch for access or sound stays dimmed until the change is confirmed, and
  messages about things that went well no longer move the page.
- "Control other devices from this keyboard and mouse" is on by default on
  Windows and macOS, except where a setting was changed before while it was
  off. A Mac asks for Input Monitoring and Accessibility at the next start.
- Opening the app opens its window. "Start when I sign in" still starts it only
  in the tray. After going back to 0.2.0, turn that switch off and on again, or
  the app does not start at sign-in.
- A Mac no longer plays its sound on its own speakers while another computer
  plays it. Needs this version on the Mac.

### Fixed

- Choppy sound from another computer. Needs this version on the computer that
  plays the sound.
- "Send a file…" ends with "Sent" or the reason it failed, instead of a message
  that never went away.
- A file waiting for a lost connection is sent again instead of being shown as
  not sent. Needs this version on both computers.
- Windows: the right Shift key works on the computer being controlled. Needs
  this version on the Windows computer.
- After an update the app's window comes back instead of only the tray icon.
- Windows: the taskbar, the title bar and the shortcuts show the app's icon.
- Windows and Linux: the tray icon is simpler and sharp at any scaling.
- macOS: opening the app again shows its window and no longer adds a second
  Dock icon, and the app's icon is no longer noise at small sizes.
- Every page opens at its top and has the same width.

## [0.2.0] - 2026-12-22

Paired computers can now play each other's sound, send each other files, and
save and switch whole setups together. Install this version on each of them:
the new features need it on both ends. Most of what is new has run only in
tests so far, not between two real computers. Going back to 0.1.1 afterwards
needs a new identity and pairing every device again (see Changed).

### Added

- Sound: play another computer's sound or its microphone here, from the new
  Sound page or the tray, with a volume and mute for each. The computer being
  heard must allow it first. Sending a computer's own sound needs Windows 11
  or macOS 14.2 or newer.
- A virtual microphone on macOS and Linux that other apps can pick as their
  input. On a Mac, install it from the Sound page; macOS asks for an
  administrator. Windows does not offer one.
- File transfer: "Send a file…" on a device in the app or in the tray. The
  receiving computer must allow it first with "Send files here". It saves
  into Downloads and takes files up to 4 GB, both changeable in Settings, and
  never opens or overwrites a file.
- Contexts: save the current setup of the connected devices under a name and
  switch between setups from the Contexts page or the tray. Each device must
  allow the others to switch it. A context can also open apps, place their
  windows, switch a monitor's input and hold notifications, where the system
  allows it.
- Macs, and Linux PCs with an NVIDIA GPU on Wayland, can show the screens of
  paired devices.
- Linux: sway, Hyprland and other wlroots desktops can be controlled, and
  contexts can place app windows on sway, Hyprland and KDE Plasma 6.
- Media keys can act on the controlled device: turn on "Media keys" on
  the Key maps page.
- When a device's identity key is lost or cannot be read, the app says so and
  offers to make a new identity. `wsf identity reset` does the same in a
  terminal.

### Changed

- The identity key moves into the system's protected storage: Windows data
  protection, the macOS login keychain or the Linux desktop's keyring.
  Pairings stay. Version 0.1.1 and older cannot start after the move; to go
  back, run `wsf identity reset --yes` with this version first, then pair
  every device again.
- A new app icon.
- Showing a device on a monitor now asks for the monitor's full size in
  pixels, which is sharper on scaled and Retina displays.
- Linux: the computer stays awake while it shows or sends a display or is
  controlled, as on Windows and macOS, and with an NVIDIA GPU the picture it
  sends recovers better from lost data.

### Fixed

- Windows: the programs close at once. In a rare case one could stay stuck
  while closing and block an update.
- Windows: the first picture of a display could be lost when the PC was busy,
  and a damaged picture could show an older one.
- Opening a display no longer waits while another display's window opens.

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
