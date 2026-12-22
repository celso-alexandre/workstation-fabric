# Changelog

All notable changes are listed here. Versions follow
[Semantic Versioning](https://semver.org). The release workflow refuses to
publish a version without a section in this file.

## [Unreleased]

### Added

- **Settings > Appearance.** Dark, light, or following the system, with a theme
  of its own for each. 19 themes, among them Catppuccin, Dracula, Nord, Tokyo
  Night, Gruvbox and Solarized. Changing a color makes a copy of your own, which
  can be renamed, exported and imported. Also the fonts, the text size, the line
  spacing, the density, the corners, the zoom and the animations. Each change
  shows at once. A color that would make the text unreadable is not applied.
- The app follows the system's settings for reduced motion and high contrast.
- Undo after a device was placed beside another edge on **Arrangement**.
- **Revoke access** on **Displays**, for a screen of this computer that another
  one sees.
- A Clipboard page in the app. It shows files on their way with a progress
  bar, the speed and the time left, and the last 100 files sent and received,
  also after a restart. "Clear finished" empties that list. It replaces the
  "Files with" card on the Devices page.
- The shared clipboard carries more than plain text: formatted text, images
  such as screenshots, and files. Copy on one computer and paste on the other,
  both ways, on Windows and macOS. Both need this version; an older one still
  gets the text.
- Copied files may be 200 MB together, and go only to a computer that also
  allows "Send files here". Larger ones go with "Send a file…". Folders are not
  shared.
- "Copied" on the Clipboard page lists the last 50 copies, from here and from
  the other computers, with where each went or why it did not, and copies one
  again. The list is in memory only and gone when the background service
  stops. Content that a password manager marks as private is never in it.
- Console: `clipboard`, `clipboard copy <n>`, `clipboard cancel <n>` and
  `clipboard clear`.

### Changed

- The app's window has a new design. **Devices** shows who controls whom, what
  runs with a device now, and separately what it may do here. Pairing, all
  permissions and the connection's details open as dialogs. The sidebar always
  shows the emergency release keys.
- **Sound** has a section for each direction, a slider for the volume and an
  explanation when the echo guard holds a microphone back.
- A switch for access or sound is dimmed until the background service confirms
  the change.
- Messages about things that went well appear at the bottom of the window and
  no longer move the page.
- "Control other devices from this keyboard and mouse" is on by default on
  Windows and macOS, so the pointer moves to a connected device without a
  visit to Settings. It stays off where a setting was changed before with
  this one off. A Mac asks for Input Monitoring and Accessibility at the next
  start.
- Opening the app opens its window. "Start when I sign in" still starts it only
  in the tray, also when an older version turned it on. After going back to
  0.2.0, turn that switch off and on again, or the app does not start at
  sign-in.
- A Mac no longer plays its sound on its own speakers while another computer
  plays it. It plays there again as soon as the other computer stops. Needs
  this version on the Mac.

### Fixed

- After "Send a file…" the message "queued for" stayed on the screen although
  the file had arrived. One message now follows the files to their end: the
  percent sent, then "Sent", which goes away by itself, or why a file was not
  sent, which stays until it is dismissed. Other messages that are not errors
  go away by themselves too.

- A file that waited for a lost connection could be shown as "was not sent", or
  arrive with "(1)" in its name, when both computers connected again at the same
  moment. It is now sent again. Needs this version on both computers.

- Choppy sound from another computer: up to a third of it arrived too late to
  be played, even on a good network. Needs this version on the computer that
  plays the sound.

- Windows: the right Shift key works on the computer being controlled. It
  stayed on the Windows computer, so right Shift with `/` typed `/` there.
  Needs this version on the Windows computer.
- After an update the app's window comes back instead of only the tray icon.
- Windows: the taskbar, the window's title bar and the shortcuts show the app's
  icon instead of a generic one.
- Windows and Linux: the tray icon is a simpler drawing that fills its place
  and is sharp at any display scaling. The window's title bar on Windows shows
  it too. The dot during a file transfer is green.
- Every page of the app opens at its top instead of where the last one was
  scrolled to.
- macOS: opening the app again while it runs shows its window, and no longer
  adds a second Dock icon for the background service.
- macOS: the app's icon no longer shows as colored noise at small sizes, for
  example in System Settings.
- Every page of the app has the same width. In a wide window, Devices,
  Arrangement and Diagnostics no longer stretch across all of it.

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
