<p align="center">
  <img src="crates/wsf-app/icons/png/workstation-fabric-128.png" width="96" alt="">
</p>

<h1 align="center">Workstation Fabric</h1>

<p align="center">
  Use several computers as one: one keyboard and mouse, shared monitors, sound,<br>
  clipboard and files, over your own network.
</p>

<p align="center">
  <a href="https://github.com/gabaeba/workstation-fabric/releases/latest"><b>Download</b></a> ·
  <a href="#install">Install</a> ·
  <a href="#get-started">Get started</a> ·
  <a href="#features-by-system">Systems</a> ·
  <a href="docs/COMMAND_LINE.md">Command line</a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/arrangement-dark.png">
  <img src="docs/images/arrangement-light.png" alt="The Arrangement page: a MacBook placed to the left of a PC with two monitors, the second of which shows a display of the MacBook">
</picture>

If you have a PC and a laptop on the same desk, install the app on both and pair
them. Then you can:

- **Move the mouse from one computer to the other.** Push the pointer past the
  edge of the screen and the keyboard follows it.
- **Use a monitor of one computer as a monitor of the other**, or show a screen
  the other already has.
- **Copy on one, paste on the other**: text, images and files.
- **Hear one computer on the other's speakers**, or use its microphone.
- **Use the webcam of one computer in a call on the other.**
- **Send files** between them.
- **Keep one from locking while you work on the other**, turn its display on from
  here, or start it over the network when it is off.
- **Save setups as contexts**, such as Work and Gaming, and switch all the
  computers at once.

The app speaks English, Portuguese, Spanish, German, French, Russian, Chinese,
Korean and Japanese. It starts in the language of the system, and **Settings >
Language** picks another one.

It works between Windows, macOS and Linux. The computers talk directly to each
other over an encrypted connection. There is no account, no cloud service and no
telemetry.

## Install

Install it on every computer you want to connect. All downloads are on the
[latest release](https://github.com/gabaeba/workstation-fabric/releases/latest)
page.

### Windows

1. Download `workstation-fabric_<version>_x64-setup.exe` and run it. It does not
   need administrator rights.
2. The app is not signed by a publisher, so Windows may show a SmartScreen
   warning. Choose **More info**, then **Run anyway**.
3. If the firewall asks, allow access on private networks.

### macOS

Needs a Mac with Apple silicon and macOS 12.3 or later.

1. Download `workstation-fabric_<version>_aarch64.dmg`, open it and drag
   **Workstation Fabric** to Applications.
2. Open the app. macOS blocks the first start because the app is not notarized
   by Apple. Go to **System Settings > Privacy & Security** and choose
   **Open Anyway**.
3. Allow the permissions macOS asks for: Accessibility and Input Monitoring for
   the keyboard and mouse, and Screen & System Audio Recording to show this Mac's
   screens elsewhere. macOS 27 lists some of them under other names.

The app is in the menu bar.

### Linux

Needs an x86_64 computer with Ubuntu 24.04, Debian 13 or another distribution
with glibc 2.39 or later.

On Debian and Ubuntu, download the `.deb` and install it:

```bash
sudo apt install ./workstation-fabric_*_amd64.deb
```

On Fedora and other RPM distributions, download the `.rpm`:

```bash
sudo dnf install ./workstation-fabric-*.x86_64.rpm
```

On openSUSE it is
`sudo zypper install --allow-unsigned-rpm ./workstation-fabric-*.x86_64.rpm`.

On Arch, Manjaro and others based on Arch, download the `.pkg.tar.zst`:

```bash
sudo pacman -U ./workstation-fabric-*-x86_64.pkg.tar.zst
```

On other distributions, download the `.AppImage`. It needs the Vulkan loader
(`libvulkan1` or `vulkan-icd-loader`):

```bash
chmod +x workstation-fabric_*_amd64.AppImage
./workstation-fabric_*_amd64.AppImage
```

On GNOME, the tray icon needs the AppIndicator extension, which Ubuntu already
has; Fedora and Arch package it as `gnome-shell-extension-appindicator`. Without
it, open the app again to see its window, and quit it at the end of **Settings**. If a firewall is on, open UDP ports 47800 and 5353.

For ARM Linux there is a `.tar.gz` with the
[command-line tool](docs/COMMAND_LINE.md) only.

## Get started

### 1. Pair the computers

Open Workstation Fabric on both, connected to the same network.

1. On one computer, open **Devices**, choose **Pair device** and then **Accept
   requests for 2 min**.
2. On the other, choose **Pair device** too, and **Pair** beside the first one.
3. Check that both show the same six-digit code, then confirm on both.

### 2. Allow what the other computer may do

Pairing alone allows nothing. On the computer that will be used from the other
one, open **Devices**, select the other computer and turn on what you want.
**All permissions** there lists every one with what it means.

### 3. Share the keyboard and mouse

1. On the computer you want to control, turn on **Keyboard & mouse** for the
   other one.
2. On the computer whose keyboard and mouse you use, open **Arrangement** and
   choose where the other one sits: left, right, above or below.
3. Push the pointer past that edge of the screen. Come back the same way.

On Linux with Wayland, the desktop asks for permission when you choose the side,
and control starts only at the edge of the screen or on a picture of the other
computer, not with the **Control** button.

To take the keyboard and mouse back at any time, press **Ctrl+Alt+Shift+F12**
(**Control+Option+Shift+F12** on a Mac).

### Everything else

| To do this | Turn this on, on the other computer | Then, on this one |
|---|---|---|
| Use a monitor here as an extra monitor of the other computer | Add virtual displays | **Devices > Show display > A new virtual display** |
| See a screen the other computer already has | View this PC's screens | **Devices > Show display**, then pick the screen |
| Share the clipboard | Share the clipboard, on both computers. For files also Send files here | Copy text, an image or files (up to 200 MB) on one, paste on the other. **Clipboard** lists the last copies, and a notification says when a large one can be pasted |
| Hear the other computer | Hear this PC's sound | **Sound and camera > System sound**, with its volume and mute |
| Use the other computer's microphone in a call | Hear this PC's microphone | Under **Sound and camera**, on a Mac first **Install** the virtual microphone. Turn on **Microphone**, change **Speakers** to **Virtual microphone**, then pick **Workstation Fabric Microphone** in the call app. Not on Windows |
| Use the other computer's webcam in a call | Use this PC's camera | Once: install [OBS Studio](https://obsproject.com), open it, click **Start Virtual Camera** and **Stop Virtual Camera**, and close it. Then turn on **Sound and camera > Camera** and pick **OBS Virtual Camera** in the call app. Not on Linux. The webcam stays on until you turn the switch off |
| Send a file | Send files here | **Clipboard > Send a file…**; it lands in Downloads. The page shows the progress and what became of each file |
| Keep both awake while you use one | Stay awake together, on both computers | Nothing: neither locks from inactivity while the other is in use |
| Turn its display on | Keyboard & mouse, or Stay awake together | **Devices > Wake**, or push the pointer across |
| Start it when it is off or asleep | Wake-on-LAN, in its firmware and network settings. Also **Settings > Start when I sign in**, so that it connects after you sign in there | **Devices > Wake**, once the two have been connected |
| Control one computer from several at the same time | Keyboard & mouse for each of them, and **Settings > Let several devices control this PC at once** | Push the pointer across from each. They share one pointer |
| Type the password when a Windows PC is locked | Keyboard & mouse, and **Settings > Type on this PC's lock screen** on that PC | Push the pointer across and type |
| Switch whole setups | May switch contexts here | **Contexts > Save current setup**, then switch there or from the tray |

When you control a Mac from a PC, open **Key maps** and turn on **Ctrl is
Command** so that Ctrl+C and Ctrl+V copy and paste.

While another computer plays a Mac's sound, the Mac's own speakers are silent.

On Linux with Wayland, a screen of another computer covers the whole monitor.
`wsf console bar <device> on` gives it a bar at the top to minimize, restore and
close it, from the next time you show it.

**Settings > Appearance** has the themes, the text size and the zoom of the app.

Closing the window keeps the connections running. The tray or menu bar icon
opens it again, and **Quit** there stops everything. To start the app with the
computer, turn on **Settings > Start when I sign in**.

### From a terminal

`wsf` does the same without the app:

```bash
wsf restart                 # starts the service in the background
wsf console help            # lists the commands
wsf console help view       # explains one of them, with an example
wsf console peers           # runs one
```

[Command line](docs/COMMAND_LINE.md) has the first steps and explains every command.

## Features by system

| | Windows | macOS | Linux |
|---|---|---|---|
| Control other computers | Yes | Yes | GNOME, KDE Plasma, sway, Hyprland, X11 |
| Be controlled | Yes | Yes | GNOME, KDE Plasma, sway, Hyprland, X11 |
| Show another computer's screens | Yes | Yes | Yes |
| Show its own screens on another | Yes | Yes | Yes |
| Use another computer's monitor as an extra one | No | Yes | GNOME, KDE Plasma, Hyprland, sway 1.12; not on X11 |
| Shared clipboard: text, images, files | Yes | Yes | Yes |
| Play another computer's sound | Yes | Yes | PipeWire |
| Send its own sound | Windows 11 | macOS 14.2 or later | PipeWire |
| Virtual microphone for other apps | No | Yes | PipeWire |
| Share its webcam, use another computer's in calls | Yes | Yes, not tried yet | No |
| Send and receive files | Yes | Yes | Yes |
| Start another computer over the network | Yes, not tried yet | Yes, not tried yet | Yes |
| Contexts | Yes | Yes | Yes |

The results from real Linux computers so far are from Fedora with KDE Plasma, between
Linux computers. The other desktops were tried in virtual machines. On Linux, extra
monitors have not run between two computers yet.
[Platform support](docs/PLATFORM_SUPPORT.md) has the details and the limits of
each system.

## Update

Open **Settings > Updates** and choose **Check for updates**. The app contacts
GitHub only when you do this. If you installed a `.deb`, an `.rpm` or the
Arch package, it shows the command to run instead.

## Uninstall

Turn off **Start when I sign in** and quit the app from its icon first.

- **Windows:** remove Workstation Fabric in Settings > Apps.
- **macOS:** if you installed the virtual microphone, remove it on the **Sound and
  camera** page before you quit. Then move the app from Applications to the Trash.
- **Debian and Ubuntu:** run `sudo apt remove workstation-fabric`.
- **Fedora:** run `sudo dnf remove workstation-fabric`. On openSUSE it is
  `sudo zypper remove workstation-fabric`.
- **Arch:** run `sudo pacman -R workstation-fabric`.
- **AppImage:** delete the file.

## Troubleshooting

**Guide** in the app shows the common tasks and problems step by step, with
pictures.

- **The other computer does not appear.** Check that both are on the same
  network, that the app runs on both, and that **Settings > Find devices on this
  network** is on. A firewall must let UDP ports 47800 and 5353 through. Guest
  Wi-Fi networks often keep devices apart.
- **The pointer does not cross.** Check the permission on the other computer, the
  side on **Arrangement**, and that **Settings > Control other devices from this
  keyboard and mouse** is on. On a Mac, also check the permissions in System
  Settings.
- **Clicks do nothing in one window on a controlled Windows PC.** Windows does
  not let other programs control apps that run as administrator.
- **Something else.** **Diagnostics** shows what runs and what is missing, and
  **Copy report** collects it for an
  [issue](https://github.com/gabaeba/workstation-fabric/issues).

## Build from source

You need [Rust](https://rustup.rs), which picks the right version from
`rust-toolchain.toml`. On Debian and Ubuntu, install these packages first:

```bash
sudo apt install build-essential pkg-config libfontconfig-dev libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev
```

Then, on any system:

```bash
git clone https://github.com/gabaeba/workstation-fabric.git
cd workstation-fabric
cargo build --release
```

The app is `target/release/wsf-app` and the command-line tool is
`target/release/wsf`. Keep them in the same folder.

Two build options limit what the programs may reach. `--features lan-only` drops
all traffic to and from addresses outside private networks, and
`--no-default-features` leaves out the updater's connection to GitHub:

```bash
cargo build --release --no-default-features --features lan-only
```

## Contributing

Pull requests go to the `development` branch. [AGENTS.md](AGENTS.md) has the
rules and the checks to run. To learn how it works, start with the
[architecture](docs/ARCHITECTURE.md), the [protocol](docs/PROTOCOL.md) and the
[security model](docs/SECURITY.md).

## License

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your option.
Contributions are licensed the same way, without additional terms. Third-party
code keeps its own licenses: see [the notices](THIRD_PARTY_NOTICES.md) and
[the license texts](THIRD_PARTY_LICENSES.md).
