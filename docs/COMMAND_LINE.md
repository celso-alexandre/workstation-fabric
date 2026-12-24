# Command line

`wsf` does what the app does, from a terminal; only the looks of the app are set in the
app alone. It is also the only program in the ARM Linux download. The app and `wsf` use
the same pairings and settings.

To look something up:

```bash
wsf --help                  # the program's commands
wsf console help            # the console's commands, in groups
wsf console help view       # one of them explained, with an example
```

This page has the first steps by topic, then [the commands of `wsf`](#the-commands-of-wsf)
and [every console command](#every-console-command).

| System | Where `wsf` is |
|---|---|
| Windows setup | On your `PATH`; open a new terminal after installing |
| `.deb` | `/usr/bin/wsf` |
| macOS app | `/Applications/Workstation Fabric.app/Contents/MacOS/wsf` |
| Archives | In the unpacked folder, beside `wsf-app` where there is one |

## Start it

One node runs per computer, either in the foreground with a console:

```bash
wsf run
```

or in the background, which is also what the app starts:

```bash
wsf restart                 # starts the service in the background, or starts it again
wsf console status          # one command, printed by the running service
wsf console                 # an interactive console; `quit` leaves it
wsf console shutdown        # stops the service
```

`wsf console` also works with a running `wsf run`. If the app is open, its
service is already running, so use `wsf console`.

One command waits for how it ends and says so: `wsf console ping <device>` prints the
times, `wsf console file send <device> "<path>"` returns once the file is there, and
`wsf console pair <device>` shows the code and asks. It ends with 1 if something failed or
was refused, for scripts. Ctrl+C stops the waiting, not what was started.

`wsf restart` returns at once and keeps the service running when the terminal closes.
`wsf service` is the same service in the foreground, for a service manager. Both take the
options below and read `service.json` in the node's home, which `settings` in the console
changes: `wsf console settings kvm off`, then `wsf restart`. Without the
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

`settings clipboard-viewing on` shares the clipboard with a device only while one of the two
shows the other's screen. It is enough if one of them has it on.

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
`<device>` is the start of a device's ID, 6 characters or more, as `peers` and `discovered`
print it.

## Pair

On one device type `accept`. On the other type `pair <device>`, with a prefix
from `discovered`, or `pair <host:port>`. Compare the codes and answer `y` on
both. `peers` lists the paired devices, `ping <device>` measures the round
trip and `unpair <device>` removes a device.

## Permissions

Pairing allows nothing. `allow <device> <what>` gives a device a permission on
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

On the device to be controlled, `allow <device> control`. On the controlling
one, `place <device> right` (or `left`, `above`, `below`) and move the pointer
across that edge, or type `control <device>`. Ctrl+Alt+Shift+F12
(Control+Option+Shift+F12 on a Mac) always gives the keyboard and mouse back.

Keys arrive as the same physical keys. A key map on the controlling device
changes that for one device: `keymap presets` lists the ready-made ones, `keymap
<device> use ctrl-is-command` makes Ctrl copy and paste on a Mac, and `keymap
<device> fkeys mac` turns F1 to F12 into the Mac's top-row functions.

## Staying awake together

`allow <device> awake` on both devices. While somebody uses one of them, the other
does not lock or turn its display off from inactivity. Locking by hand still works,
and a locked screen stays locked and may go dark.

`wake <device>` turns the device's display on. It needs the `awake` or `control`
permission there and version 0.5.0 or later on it, and says nothing back. Taking
control of a device turns its display on too.

If the device is not connected, `wake` starts its computer with wake-on-LAN, which must be on
in its firmware and network settings. `wol <device> on` makes `view` and `listen` do that by
themselves. The magic packet goes to UDP port 9 of the shared network's broadcast address,
every 5 seconds for at most 3 minutes. The computer's hardware address is learned while it is
connected; `wol <device> 30:de:4b:00:00:01` gives it by hand.

## The lock screen of a Windows PC

`wsf lock-screen install`, in a terminal of an administrator, lets devices with the
`control` permission type the password when this PC is locked. `wsf lock-screen remove`
takes it away. **Settings > Type on this PC's lock screen** does the same and asks for
the administrator itself. What it can and cannot do is in [SECURITY.md](SECURITY.md).

## Displays

`view <device> on 1` shows a new virtual display of the device on monitor 1
here and needs its `extend` permission. `view <device> on 1 screen 2` shows
its existing screen 2 and needs `view`. `displays` lists what is shown and
`unview 1` ends it.

On Wayland, `bar <device> on` gives the pictures of that device a bar at the top, behind a
thin tab, to minimize, restore and close them, from the next one on. Closing one with the bar is
the same as `unview`. `bar <device> 200%` makes the bar larger (50% to 400%) and `off` removes
it. The bar stays on a restored picture where the desktop gives it no title bar, as on GNOME.
A picture that the desktop closes, from its title bar for example or when you log out, stays
closed until the service starts again or `view` shows it.

A Windows PC can only create virtual displays with the driver in
[drivers/windows-display](../drivers/windows-display/README.md).

## Clipboard

`allow <device> clipboard` on both devices. The console says `clipboard shared
with` and `clipboard no longer shared with`. Text goes with its formatting, and
images and files go too; files need `allow <device> files` on the receiving
device as well, and may be 200 MB together. Content that a password manager
marks as private is not sent.

`clipboard` lists what was copied here and came from the others since the
service started: what kind it is and where it went, not what it says.
`clipboard copy <n>` puts one on the clipboard again, `clipboard cancel <n>`
stops one on its way and `clipboard clear` forgets them.

## Sound

After `allow <device> audio` or `microphone` on the device to be heard, type
`listen <device>` or `listen <device> microphone` on the other. `audio`
lists the sounds, and `volume <device> 50`, `mute <device>` and `unlisten
<device>` change them. `listen <device> microphone virtual-mic` plays it on
a virtual microphone that other apps can pick, on Linux and macOS. On a Mac,
`wsf virtual-microphone install` installs it first, as the app's "Sound and camera" page
does; macOS asks for an administrator.

## Camera

After `allow <device> camera` on the device with the camera, type `camera
<device>` on the other. The camera turns on, and its picture goes to the OBS
Virtual Camera, which call apps can pick. That one comes with OBS Studio: install it,
open it, click Start Virtual Camera and then Stop Virtual Camera, and close it. On a
Mac also allow its camera extension in System Settings.

`camera off` turns the camera off. A restart does too: it is not stored. One camera is
used at a time, and a device gives its camera to one other device at a time. `displays`
says whether it runs, or why it waits. Linux can do neither yet.

## Files

After `allow <device> files` on the receiving device:

```text
file send <device> "D:\Docs\report.pdf"
```

Files land in the receiver's Downloads folder unless `file folder "<path>"` names
another. They never replace a file and are never opened. `files` lists the
transfers, the last 100 finished ones also after a restart until `file clear`,
`file cancel <n>` stops one from either end and `file limit 16` raises the largest file
accepted to 16 GB.

## Contexts

On each device that should follow, `allow <device> contexts` for the device
that switches. On that one, set things up and type `context save Work`. Every
connected device saves its own setup under the same context, and `context switch
Work` puts each one back into it. `contexts` lists them, and `context show`,
`update`, `rename` and `delete` manage one. `context Work clipboard <device>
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

## Find a problem

`wsf console diagnostics` prints what the app's Diagnostics page copies: versions, settings,
what runs, the permissions that the system has not given, and the last events. It holds
device names and addresses, but no pairing codes and nothing from the clipboard.

## Start the app from a terminal

```bash
wsf-app                     # tray icon (menu bar on macOS) and its window
wsf-app --tray              # tray icon only, as at sign-in
```

`--home <dir>` picks another home, `--display <n>` the monitor for the window,
counted from 0, and `--no-focus` opens it without taking the focus.

`wsf start-at-sign-in on` makes the app start in the tray when you sign in, like **Settings >
Start when I sign in**.

## The commands of `wsf`

| Command | What it does |
|---|---|
| `wsf run` | Runs the node with a console in this terminal. Takes its settings from its options only |
| `wsf service` | Runs the node in this terminal without a console, with the saved settings |
| `wsf restart` | Stops the service if it runs, and starts it in the background |
| `wsf console [command]` | Runs one console command, or opens the console |
| `wsf console help [command]` | Lists the console's commands, or explains one |
| `wsf start-at-sign-in [on\|off]` | Whether the app starts when you sign in |
| `wsf virtual-microphone [install\|remove]` | The virtual microphone on a Mac |
| `wsf lock-screen install\|remove` | Typing on the lock screen of a Windows PC. Needs a terminal of an administrator |
| `wsf update [--check] [--yes]` | Looks for a newer release and offers to install it |
| `wsf id` | This device's ID, name and home, and where its key is |
| `wsf discover [--secs <n>]` | Looks for devices on the network, without the service |
| `wsf peers` | The paired devices, without the service |
| `wsf unpair <device>` | Removes a paired device while no service runs |
| `wsf identity reset [--yes]` | Deletes this device's identity and all its pairings |

`--home <dir>` works with each of them, and `-v`, `-vv` or `-vvv` prints more of what happens.

## Every console command

`wsf console help` prints this list from the same source. A `<device>` is the start of its
ID, 6 characters or more, as `peers` prints it.

<!-- commands: from crates/wsf-cli/src/help.rs -->

### See what is there

#### status

This device: its ID, name and address.

- `status`: Prints this device's ID, name, address and system.

#### peers

Paired devices, and who controls whom.

- `peers`: Lists the paired devices, whether they are connected, how fast, and what each may do here. The last line says who controls whom.

The first word of a line is the device's ID. Its first 6 characters are enough wherever a command takes a `<device>`.

#### discovered

Devices seen on the network.

- `discovered`: Lists the devices on this network that run Workstation Fabric, paired or not.

#### screens

This device's screens and those of the others.

- `screens`: Lists the screens with their numbers, as `view` takes them.

#### diagnostics

A report for finding a problem.

- `diagnostics`: Prints versions, settings, what runs, permissions that the system has not given, and the last events.

The same as Copy report in the app. It holds device names and addresses, but no pairing codes and nothing from the clipboard.

### Pair devices

#### accept

Let another device pair with this one.

- `accept [secs]`: Opens the pairing window, for 2 minutes unless you say how long.

Then type `pair` on the other device. Both show a code: answer `y` only if they are the same.

Example: `accept`

#### pair

Pair with a device that accepts.

- `pair <device>`: Pairs with a device that `discovered` lists.
- `pair <host:port>`: Pairs with a device at an address, if it is not found by itself.

The other device has to `accept` first. Pairing allows nothing yet: see `allow`.

Example: `pair 192.168.1.20:47800`

#### unpair

Remove a paired device.

- `unpair <device>`: Removes the pairing on both devices and ends everything between them.

Example: `unpair k7f2qa`

#### ping

Measure how fast a device answers.

- `ping <device> [count]`: Sends 4 messages, or as many as you say, and prints how long each took.

Example: `ping k7f2qa 10`

### Permissions

#### allow

Let a device do something here.

- `allow <device> control`: It may control this keyboard and mouse. Meant too if you name no permission.
- `allow <device> view`: It may see this device's screens.
- `allow <device> extend`: It may add virtual displays to this device and see those.
- `allow <device> clipboard`: Share the clipboard with it. Both devices have to allow it.
- `allow <device> files`: It may send files here. They are saved without a question.
- `allow <device> audio`: It may hear the sound of this device.
- `allow <device> microphone`: It may hear this device's microphone.
- `allow <device> camera`: It may turn this device's camera on and see through it.
- `allow <device> contexts`: It may save and switch this device's part of contexts, which also runs the programs you saved in them here.
- `allow <device> awake`: Neither device locks by itself while somebody uses the other. Both have to allow it.

Pairing allows nothing. `peers` shows what each device may do.

Example: `allow k7f2qa view`

#### deny

Take a permission back.

- `deny <device> <permission>`: Takes it back. What runs because of it ends at once.

The permissions are those of `allow`.

Example: `deny k7f2qa microphone`

### Keyboard and mouse

#### control

Use this keyboard and mouse on a device.

- `control <device>`: Sends this keyboard and mouse to the device. It has to allow `control`.

Ctrl+Alt+Shift+F12 (Control+Option+Shift+F12 on a Mac) always takes them back.

Example: `control k7f2qa`

#### stop

Stop controlling a device.

- `stop`: Takes this keyboard and mouse back.

#### release

End the control of this device.

- `release`: Ends the control of every device that controls this one.

They may start again. `deny <device> control` keeps one out.

#### place

Say where a device sits, to cross with the pointer.

- `place <device> left|right|above|below`: From now on, moving the pointer over that edge of the screen controls the device.

Example: `place k7f2qa right`

#### unplace

Forget where a device sits.

- `unplace <device>`: The pointer no longer crosses to the device.

Example: `unplace k7f2qa`

#### keymap

Change what keys do on a device.

- `keymap`: Lists the devices that have a key map.
- `keymap presets`: Lists the ready-made maps.
- `keymap <device>`: Shows the map for the keys sent to the device.
- `keymap <device> use <preset> [preset...]`: Replaces the map with ready-made ones.
- `keymap <device> set <key> <key>`: Sends the second key when you press the first.
- `keymap <device> unset <key>`: Sends that key unchanged again.
- `keymap <device> fkeys plain|mac`: F1 to F12 arrive as such, or as the top row of a Mac.
- `keymap <device> clear`: Removes the map.

Keys have names such as KeyA, F4, left-ctrl, right-cmd and mission-control. A change counts from the next time you take control.

Example: `keymap k7f2qa use ctrl-is-command`

### Displays

#### view

Show a display of a device here.

- `view <device> on <n>`: Adds a virtual display to the device and shows it on screen n here, in the size of that screen. It has to allow `extend`.
- `view <device> on <n> <width>x<height>[@<Hz>][x2]`: The same in another size. `x2` makes everything twice as large (HiDPI).
- `view <device> on <n> screen <k>`: Shows a screen that the device has. It has to allow `view`.

`screens` numbers the screens. It stays until `unview`, also after a restart.

Example: `view k7f2qa on 2 2560x1440@60`

#### unview

Stop showing a display.

- `unview <n>`: Shows nothing on screen n any more.

Example: `unview 2`

#### displays

Displays and cameras in use.

- `displays`: Lists what is shown here and what others see of this device, with how well it runs or why it waits.

#### bar

A bar to close and minimize a picture (Linux, Wayland).

- `bar <device>`: Says whether pictures of the device have a bar.
- `bar <device> on|off`: Gives them one, or takes it away, from the next picture on.
- `bar <device> <50-400>%`: Sets its size.

Example: `bar k7f2qa on`

#### wake

Turn a device's display on, or start it.

- `wake <device>`: Turns the display on. If the device is off or asleep, starts it over the network (wake-on-LAN).

A connected device has to allow `control` or `awake`. One that is off needs wake-on-LAN in its firmware, and must have been connected before.

Example: `wake k7f2qa`

#### wol

Start a device by itself when it is needed.

- `wol <device>`: Shows its hardware address and whether it is started by itself.
- `wol <device> on|off`: Whether `view` and `listen` start it when it is not connected.
- `wol <device> <address>`: Gives its hardware address, if it was not learned while it was connected.

Example: `wol k7f2qa 30:de:4b:00:00:01`

### Sound and camera

#### listen

Play a device's sound or microphone here.

- `listen <device> [audio|microphone]`: Plays it on the speakers whenever the device is connected. The device has to allow it.
- `listen <device> [audio|microphone] virtual-mic`: Plays it on a virtual microphone that call apps can pick (Linux and macOS).
- `listen <device> [audio|microphone] speakers`: Moves it back to the speakers.

Without a word it is the device's sound, `audio`. A Mac needs `wsf virtual-microphone install` first.

Example: `listen k7f2qa microphone virtual-mic`

#### unlisten

Stop playing it.

- `unlisten <device> [audio|microphone]`: Stops playing it here.

Without a word it is the device's sound, `audio`.

Example: `unlisten k7f2qa`

#### volume

How loud it plays here.

- `volume <device> [audio|microphone] <0-100>`: Sets the volume.

Without a word it is the device's sound, `audio`.

Example: `volume k7f2qa 40`

#### mute

Silence it.

- `mute <device> [audio|microphone]`: Silences it and keeps the volume.

Without a word it is the device's sound, `audio`.

Example: `mute k7f2qa`

#### unmute

Let it be heard again.

- `unmute <device> [audio|microphone]`: Plays it again.

Without a word it is the device's sound, `audio`.

Example: `unmute k7f2qa`

#### audio

Sounds in use.

- `audio`: Lists what plays here, what others hear of this device, and the virtual microphone.

#### camera

Use a device's camera in calls here.

- `camera <device>`: Turns its camera on and feeds the OBS Virtual Camera of this computer. The device has to allow `camera`.
- `camera off`: Stops using it, which turns it off.

Needs OBS Studio on this computer. Windows and macOS. It is off again after a restart.

Example: `camera k7f2qa`

### Files and clipboard

#### file

Send files, and where received ones go.

- `file send <device> "<path>"`: Sends a file. The device has to allow `files`.
- `file cancel <n>`: Cancels transfer n, on both ends.
- `file folder "<path>"`: Saves received files in this folder.
- `file limit 1|4|16|64`: The largest file a device may send here, in GB.
- `file clear`: Forgets the finished transfers.

Give the full path, in quotes if it has spaces.

Example: `file send k7f2qa "D:\Docs\report.pdf"`

#### files

File transfers.

- `files`: Lists the running and the last 100 finished transfers, the folder for received files and the limit.

#### clipboard

What was copied and where it went.

- `clipboard`: Lists what was copied here and what came from others, without what it says.
- `clipboard copy <n>`: Puts copy n on the clipboard again.
- `clipboard cancel <n>`: Stops copy n on its way.
- `clipboard clear`: Forgets all of them.

It is shared while both devices `allow` each other `clipboard`; files need `files` too.

Example: `clipboard copy 3`

### Contexts

#### contexts

Saved setups.

- `contexts`: Lists the contexts: setups of displays, sound and keyboard that you can switch between, on all devices at once.

#### context

Save and switch setups.

- `context save <name>`: Saves how everything is set up now. Every connected device that allows `contexts` saves its own part.
- `context switch <context>`: Puts every device back into it.
- `context update <context>`: Saves the setup of now into it.
- `context rename <context> <name>`: Gives it another name.
- `context delete <context>`: Deletes it on all its devices.
- `context show <context>`: Shows what switching to it does here.
- `context <context> clipboard <device> on|off`: `off`: no shared clipboard with the device while the context is active.
- `context <context> forget <device>`: Leaves the device out of it.
- `context <context> launch "<program>" [arguments]`: Switching to it here also opens the program, unless it runs.
- `context <context> place "<program>" on <n> [full|left|right]`: Switching to it here also moves the program's windows to screen n, or to a half of it.
- `context <context> input <monitor> <input>`: Switching to it here also switches a monitor to an input, such as hdmi1 or dp2.
- `context <context> quiet on|off`: `on`: no notifications here while it is active and a device controls this one.
- `context <context> remove <n>`: Removes action n, as `context show` numbers them.

A context is named by its name, or its ID as `contexts` prints it.

Example: `context switch Work`

#### monitors

Monitors whose input can be switched.

- `monitors`: Asks the monitors for their inputs. Takes a few seconds.

### The service

#### settings

What the service may do.

- `settings`: Shows what is saved and what is in effect.
- `settings kvm on|off`: Whether this keyboard and mouse can control other devices.
- `settings inject on|off`: `off`: no device ever controls this one, whatever is allowed.
- `settings discovery on|off`: Whether to find devices on the network, and be found.
- `settings notices on|off`: Whether to tell you when a large copy can be pasted.
- `settings shared-control on|off`: Whether several devices may control this one at once.
- `settings clipboard-viewing on|off`: Whether to share the clipboard only while a screen is shown.

A change counts after `wsf restart`.

Example: `settings shared-control on`

#### shutdown

Stop the service.

- `shutdown`: Stops it, and everything with other devices.

`wsf restart` starts it again.

#### quit

Leave the console.

- `quit`: Leaves it; the service goes on. In `wsf run` it stops the node.

#### help

This list, or one command explained.

- `help`: Lists the commands.
- `help <command>`: Explains one.
- `help all`: Explains all of them.

It works without a running service.

Example: `help view`

<!-- end of commands -->
