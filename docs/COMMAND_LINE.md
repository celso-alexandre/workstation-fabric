# Command line

`wsf` does most of what the app does, from a terminal. It is also the only program
in the ARM Linux download. The app and `wsf` use the same pairings and settings.

| System | Where `wsf` is |
|---|---|
| Windows setup | On your `PATH`; open a new terminal after installing |
| `.deb` | `/usr/bin/wsf` |
| macOS app | `/Applications/Workstation Fabric.app/Contents/MacOS/wsf` |
| Archives | In the unpacked folder, beside `wsf-app` where there is one |

`wsf --help` lists the commands and `help` in the console lists the console's.

## Start it

One node runs per computer, either in the foreground with a console:

```bash
wsf run
```

or in the background, which is also what the app starts:

```bash
wsf service                 # the node, without a console
wsf console status          # one command, printed by the running service
wsf console                 # an interactive console; `quit` leaves it
wsf console shutdown        # stops the service
```

`wsf console` also works with a running `wsf run`. If the app is open, its
service is already running, so use `wsf console`.

`wsf service` takes the options of `wsf run` and also reads `service.json` in the
node's home. `settings kvm off`, `settings inject off` and `settings discovery
off` in the console change that file, and apply at the next start. Without the
file, the service captures the keyboard and mouse on Windows and macOS, so that
the pointer can move to a connected device. `wsf run` ignores the file and
captures only with `--kvm`.

`settings notices off` stops the notifications about images and files copied here. There is
one only when a copy takes more than two seconds to reach the other devices, or fails.

`settings shared-control on` lets several devices with the `control` permission control this
one at the same time, up to eight. Without it a second one is told that this device is busy.
They share one pointer and one keyboard: the last one to move decides where the pointer is, also
while another drags, and a key that one holds counts for the others. `peers` names all of them,
and `release` ends the control of all.

| Option | Effect |
|---|---|
| `--home <dir>` | Another home for the identity, pairings and settings; `WSF_HOME` does the same |
| `--port <n>` | Another UDP port than 47800 |
| `--name <name>` | The name other devices see |
| `--kvm` | Capture this keyboard and mouse to control other devices |
| `--no-inject` | Never let other devices control this one |
| `--no-discovery` | Do not announce this device or look for others |
| `--test-display`, `--test-audio` | Send generated pictures or tones, to test a connection. Use it on both devices |

The commands below are typed in the console, or after `wsf console`. An
`<id-prefix>` is the start of a device's ID, as `peers` and `discovered` print
it.

## Pair

On one device type `accept`. On the other type `pair <id-prefix>`, with a prefix
from `discovered`, or `pair <host:port>`. Compare the codes and answer `y` on
both. `peers` lists the paired devices, `ping <id-prefix>` measures the round
trip and `unpair <id-prefix>` removes a device.

## Permissions

Pairing allows nothing. `allow <id-prefix> <what>` gives a device a permission on
this one, and `deny` takes it back at once:

| Permission | The other device may |
|---|---|
| `control` | Control this keyboard and mouse |
| `view` | View this device's screens |
| `extend` | Add virtual displays and view them |
| `clipboard` | Share the clipboard, while it allows this device too |
| `audio`, `microphone` | Hear this device's sound or its microphone |
| `camera` | Turn this device's camera on and see through it |
| `files` | Send files here |
| `contexts` | Switch contexts here |
| `awake` | Keep this device from locking by inactivity while it is in use, and know when this one is, while it allows this device too |

## Keyboard and mouse

On the device to be controlled, `allow <id-prefix> control`. On the controlling
one, `place <id-prefix> right` (or `left`, `above`, `below`) and move the pointer
across that edge, or type `control <id-prefix>`. Ctrl+Alt+Shift+F12
(Control+Option+Shift+F12 on a Mac) always gives the keyboard and mouse back.

Keys arrive as the same physical keys. A key map on the controlling device
changes that for one device: `keymap presets` lists the ready-made ones, `keymap
<id-prefix> use ctrl-is-command` makes Ctrl copy and paste on a Mac, and `keymap
<id-prefix> fkeys mac` turns F1 to F12 into the Mac's top-row functions.

## Staying awake together

`allow <id-prefix> awake` on both devices. While somebody uses one of them, the other
does not lock or turn its display off from inactivity. Locking by hand still works,
and a locked screen stays locked and may go dark.

`wake <id-prefix>` turns the device's display on. It needs the `awake` or `control`
permission there and version 0.5.0 or later on it, and says nothing back. Taking
control of a device turns its display on too.

If the device is not connected, `wake` starts its computer with wake-on-LAN, which must be on
in its firmware and network settings. `wol <id-prefix> on` makes `view` and `listen` do that by
themselves. The magic packet goes to UDP port 9 of the shared network's broadcast address,
every 5 seconds for at most 3 minutes. The computer's hardware address is learned while it is
connected; `wol <id-prefix> 30:de:4b:00:00:01` gives it by hand.

## The lock screen of a Windows PC

`wsf lock-screen install`, in a terminal of an administrator, lets devices with the
`control` permission type the password when this PC is locked. `wsf lock-screen remove`
takes it away. **Settings > Type on this PC's lock screen** does the same and asks for
the administrator itself. What it can and cannot do is in [SECURITY.md](SECURITY.md).

## Displays

`view <id-prefix> on 1` shows a new virtual display of the device on monitor 1
here and needs its `extend` permission. `view <id-prefix> on 1 screen 2` shows
its existing screen 2 and needs `view`. `displays` lists what is shown and
`unview 1` ends it.

On Wayland, `bar <id-prefix> on` gives the pictures of that device a bar at the top, behind a
thin tab, to minimize, restore and close them, from the next one on. Closing one with the bar is
the same as `unview`. `bar <id-prefix> 200%` makes the bar larger (50% to 400%) and `off` removes
it. The bar stays on a restored picture where the desktop gives it no title bar, as on GNOME.
A picture that the desktop closes, from its title bar for example or when you log out, stays
closed until the service starts again or `view` shows it.

A Windows PC can only create virtual displays with the driver in
[drivers/windows-display](../drivers/windows-display/README.md).

## Clipboard

`allow <id-prefix> clipboard` on both devices. The console says `clipboard shared
with` and `clipboard no longer shared with`. Text goes with its formatting, and
images and files go too; files need `allow <id-prefix> files` on the receiving
device as well, and may be 200 MB together. Content that a password manager
marks as private is not sent.

`clipboard` lists what was copied here and came from the others since the
service started: what kind it is and where it went, not what it says.
`clipboard copy <n>` puts one on the clipboard again, `clipboard cancel <n>`
stops one on its way and `clipboard clear` forgets them.

## Sound

After `allow <id-prefix> audio` or `microphone` on the device to be heard, type
`listen <id-prefix>` or `listen <id-prefix> microphone` on the other. `audio`
lists the sounds, and `volume <id-prefix> 50`, `mute <id-prefix>` and `unlisten
<id-prefix>` change them. `listen <id-prefix> microphone virtual-mic` plays it on
a virtual microphone that other apps can pick, on Linux and macOS. On a Mac,
install that microphone from the app's "Sound and camera" page first.

## Camera

After `allow <id-prefix> camera` on the device with the camera, type `camera
<id-prefix>` on the other. The camera turns on, and its picture goes to the OBS
Virtual Camera, which call apps can pick. That one comes with OBS Studio: install it,
open it, click Start Virtual Camera and then Stop Virtual Camera, and close it. On a
Mac also allow its camera extension in System Settings.

`camera off` turns the camera off. A restart does too: it is not stored. One camera is
used at a time, and a device gives its camera to one other device at a time. `displays`
says whether it runs, or why it waits. Linux can do neither yet.

## Files

After `allow <id-prefix> files` on the receiving device:

```text
file send <id-prefix> "D:\Docs\report.pdf"
```

Files land in the receiver's Downloads folder unless `file folder "<path>"` names
another. They never replace a file and are never opened. `files` lists the
transfers, the last 100 finished ones also after a restart until `file clear`, `file cancel <n>` stops one from either end and `file limit 16` raises
the largest file accepted to 16 GB.

## Contexts

On each device that should follow, `allow <id-prefix> contexts` for the device
that switches. On that one, set things up and type `context save Work`. Every
connected device saves its own setup under the same context, and `context switch
Work` puts each one back into it. `contexts` lists them, and `context show`,
`update`, `rename` and `delete` manage one. `context Work clipboard <id-prefix>
off` pauses the clipboard with a device while the context is active.

A context can also run actions on a device after its setup. Set them up on that
device:

```text
context Work launch "C:\Program Files\App\app.exe"
context Work place "C:\Program Files\App\app.exe" on 2 left
context Work input 1 hdmi1
context Work quiet on
```

They open a program, move its windows to the left half of monitor 2, switch the
input of monitor 1 as `monitors` numbers it, and hold notifications while another
device controls this one (GNOME and KDE Plasma only). `context show Work` numbers
the actions and `context Work remove 2` removes one.

## Update and reset

```bash
wsf update                  # asks GitHub for a newer release and offers to install it
wsf update --check          # only reports
wsf identity reset --yes    # deletes this device's identity and all its pairings
```

Close the app before `wsf update`. It stops the background service while it
replaces the files. [SECURITY.md](SECURITY.md) describes how updates are checked.

## Start the app from a terminal

```bash
wsf-app                     # tray icon (menu bar on macOS) and its window
wsf-app --tray              # tray icon only, as at sign-in
```

`--home <dir>` picks another home, `--display <n>` the monitor for the window,
counted from 0, and `--no-focus` opens it without taking the focus.
