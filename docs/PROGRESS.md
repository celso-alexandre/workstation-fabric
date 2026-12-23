# Progress

Current phase: 3 (display streaming), with its main goal reached once: a MacBook's
virtual display, shown on the Windows PC over Wi-Fi and controlled from there.
That was the first hardware session, below; the second one tried the key map
and the fixes made after the first. The sources on Windows (3e) and
Linux (3f), the Windows display driver (3g) and everything about Linux desktops
have not met real hardware. A Linux viewer for NVIDIA GPUs exists since
2026-12-20 (its decoder and drawing tested in WSL2, its window never run); the
macOS viewer is type-checked only. By the
priorities of 2026-12-17 the interface (Phase 5) came first: the
background service, the tray and menu bar and the main window are built, tested
on the Windows PC with simulated peers and compiled for Linux and macOS (Phase 5
status below); nothing of it has met a second machine. Releases 0.1.0, 0.1.1,
0.2.0, 0.3.0, 0.4.0, 0.5.0 and 0.6.0 followed; since 2026-12-20 the work is Phase 3 again ([ROADMAP.md](ROADMAP.md),
D36), and Phase 4 (audio) started the same day: its core tested in
simulation, an adapter per OS, of which macOS's system sound and Windows'
output have run on real machines (Phase 4 status below). Phase 6 (workstation contexts) was built on 2026-12-21 as far as it
goes without hardware: the core, the protocol, the console, the app's
Contexts page and the local actions with an adapter per OS, none of which
has run against a real program, window, monitor or notification service
(Phase 6 status below). Phase 7 (production readiness) was built on
2026-12-21 as far as it goes without hardware: identity keys in the OS
credential stores, file transfer between paired devices, input and window
placement on wlroots compositors and KWin, and media keys, each reviewed
twice with fresh eyes and fixed (Phase 7 status and the review below); the
signing decision changed nothing in the release workflow. Criteria are
from [ROADMAP.md](ROADMAP.md); levels from
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md). Where a status table further down
says "simulation" or "type-checked", a hardware session may have gone further.

## Never run on real hardware (2026-12-21)

Built and tested as the status sections below say, but never run on the
machine it is for. Testing happens by using installed releases; this is a
list, not a plan. What did run on real machines is in the two hardware
sessions further down: a Mac as the source shown and controlled on the
Windows PC, key maps, locking, pairing and reconnection.

- Windows as a source: Desktop Duplication, Media Foundation and NVENC
  encoding (3e).
- The Windows display driver (3g): out of scope for now ([ROADMAP.md](ROADMAP.md)).
- Linux on a real computer: anything but what three Fedora 45 computers with KDE
  Plasma ran among themselves on 2026-12-22, which the rows of
  [PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md) name. In virtual machines since
  2026-12-22 (next section): input both ways, the clipboard, the app, the tray, the
  packages. Not even there, for want of a GPU: the viewer with NVDEC (D43) or
  VA-API (D47, D80), and Linux as a source (3f). Not looked at: keeping the display
  awake (D46).
- Waking a display and staying awake together (D84), on any OS and between any two
  machines: see "Waking and staying awake together" below.
- The Mac as a viewer: VideoToolbox decoding and the panel per monitor (D45).
- The app on Linux (tray, window), and its menu bar menu on macOS; its window
  ran on both a Mac and a PC, paired with each other.
- Formatted text, images and files on the shared clipboard, on any OS (D75).
  Plain text was shared between a PC and a Mac on 2026-12-22.
- Installing 0.1.1 on the Mac, and updates from one release to the next with
  the AppImage or the app bundle swap, with the macOS grants kept. The Windows
  setup updated the PC to 0.2.0.
- Sound on every OS (D50), except a Mac's sound played on Windows, which
  works since D73, and the PC's microphone in a call on the Mac, which worked on
  2026-12-22: WASAPI process loopback on Windows; the microphone and the
  speakers as output on macOS, and its own speakers staying silent while it is
  heard (D73); PipeWire output, microphone and per-application system sound on
  Linux (D54).
- Sound between two machines: how long the delay is, drift over hours, the
  echo guard (D53) in practice, the permission prompts macOS shows.
- The Linux virtual microphone: the PipeWire source on a desktop with call apps
  (D55). The macOS one (D56) worked in a Slack huddle on 2026-12-22; its Update
  and Remove, other call apps and long calls have not been tried.
- The tray's sound entries: never clicked. The Sound page (now "Sound and camera") was used on both the
  PC and the Mac on 2026-12-22.
- Contexts between two machines (D58 to D60): save, switch, rename and
  delete across devices, the clipboard pause.
- The app's Contexts page and the tray's Contexts menu (D61) on any OS,
  including typing a name with dead keys or an input method. Its action
  screens: the file chooser (the portal on Linux, an app bundle on macOS),
  a launch's Arguments field, "Find monitors" and the input chooser with its
  other inputs, the quiet switch.
- The local actions of contexts (D62, D63) on every OS: opening a program
  (Windows, Linux, macOS), placing its windows (Windows, macOS), switching a
  monitor's input over DDC/CI (Windows, Linux, macOS on Apple silicon), and
  holding notifications while controlled (KDE Plasma and GNOME, with GNOME's
  restore file after a crash).
- Identity keys in the OS stores (D64): the macOS login keychain and its
  prompts, a Secret Service on a real Linux desktop (gnome-keyring, KWallet,
  a locked keyring's unlock prompt), DPAPI under a real install's home, the
  move of a real install's key across two starts, and the app's card for a
  lost key with its buttons clicked.
- File transfer (D65, D66) between two real machines; the OS file chooser of
  "Send a file…" and of the receiving folder; the tray dot and tooltip; the
  quarantine attribute on a Mac and the permission prompt macOS may show to
  `wsf` for the Downloads folder; the Mark of the Web on a real install,
  opened from Explorer.
- Linux compositors (D67, D68): a real sway or Hyprland desktop, the wlroots
  injector there with a seat's own keymap, Hyprland at all (its placement
  never ran, nor 0.57's Lua dispatch), placement on a real KDE Plasma.
- Media keys (D69) on every OS: captured on Windows and macOS, performed on
  Windows, macOS and Linux.

- Cameras (D87): in any call app, with another webcam than the C920 of the test PC, the
  camera of a Mac, and a picture read from the virtual camera of a Mac: see "Cameras" below.

## Linux in virtual machines (2026-12-22)

Two virtual machines on the Windows PC, joined by a private network: Fedora 45
(GNOME 51.2, KDE Plasma 6.8.4) and Arch (Xfce on X11, Hyprland 0.57.2,
sway). One monitor each, 1280x720 at 100 %, no GPU, so no video between them. The
mouse and keyboard were the machine's virtual ones, driven from outside, which the
desktops take for real ones. A debug build of `wsf`, and the release packages with
the app.

| Item | Status | Evidence |
|---|---|---|
| Control from GNOME and KDE Plasma (InputCapture portal) | Done in simulation | Crossed to the other machine at the right height, moved, clicked, typed text that appeared there, came back, crossed again; the emergency hotkey ended control. GNOME and KDE asked once a device was placed; GNOME did not ask again after a restart of `wsf` and a new login |
| Control from Xfce (X11), Hyprland and sway (edge strips) | Done in simulation | The same. The sway part also in `wlroots_sway_gives_its_input_away` on a private sway |
| A round of ten steps | Done in simulation | Crossing, typing there, a key held for a second, the way back, typing here, the hotkey, crossing after a drag, a peer stopped with SIGSTOP (control ended within 1.5 s), crossing again, `wsf` killed while controlling (input back at once). KDE Plasma and sway, GNOME and Xfce, GNOME and Hyprland, each in both directions |
| The lock screen | Done in simulation | Locked while controlling, on KDE Plasma and GNOME: control ended, what was typed then did not reach the peer, the edge stayed closed, and worked again after the unlock. GNOME: being controlled worked again after the unlock too, without a question; after the Stop button in its top bar it stayed off, also over a lock and an unlock |
| Control of each of the five | Done in simulation | Pointer, click, typed text: the RemoteDesktop portal on GNOME and KDE Plasma, XTest on Xfce, the wlroots devices on Hyprland and sway |
| Control in turns | Done in simulation | GNOME and Xfce controlled each other alternately, twice |
| Control through a picture | Done in simulation | Only on the private sway, with a made-up picture: no machine here decodes video |
| Clipboard | Done in simulation | Text both ways, a PNG with the same checksum and a file with its content, Xfce with GNOME and with KDE Plasma. A copy with the password managers' mark stayed on its machine. `two_programs_share_the_clipboard` passed on GNOME, sway, and private sway, KWin and X servers |
| The app | Done in simulation | Opened from its desktop entry on KDE Plasma and started on sway: the pages drew, both showed the other as connected. KDE named it "Workstation Fabric" when it asked. Quit in Settings ended the app and the service. Its tray icon showed on KDE. On Xfce the packaged app drew the same, with its tray icon, and its Control button started control |
| Screens in X11 sessions (D83) | Done in simulation | `x11_shows_a_picture`: a generated picture over the whole monitor, read back from the screen, the focus unchanged. `x11_captures_the_screen`: colours and place of a window, the pointer, nothing while nothing changes. Both on a private X server and on Xfce, drawn on the CPU. No encoder or decoder took part, and no picture went to another machine |
| Window placement on X11 (D83) | Done in simulation | `x11_places_windows`: a window that starts maximized, to both halves and the whole work area, frame included, on Xfce and on Openbox |
| Extra outputs on sway and Hyprland (D83) | Done in simulation | `wlroots_sway_makes_an_output`: made at 1600x900 and scale 2, in its place, its pictures, gone at the end, and one left behind by a crash removed at the next start. On sway 1.12 and Hyprland 0.57.2 in the virtual machine. It had passed on the private sway 1.11 several times before that sway hung in a gate run; made and removed again and again, 1.11 crashed within 3 to 130 rounds, so it is not asked any more (D83) |
| Packages | Done in simulation | The `.rpm` installed with `dnf` on Fedora 45 and with `zypper` on openSUSE Tumbleweed and Leap 16 (unpacked images, both programs started), the Arch package with `pacman`; the updater named both kinds. The release files were built in an unpacked Ubuntu 24.04, as the release run does |

Found there and fixed: Hyprland could not be controlled while its portal was
installed (since D67); GNOME refused new barriers of an enabled session, so no edge
was left after a change of side or after being controlled; an X server shows raw
events to every client but the grabbing one; sway ignored a pointer lock asked for
before the strip had the keyboard; `rpm -U` refuses an unsigned package on Fedora
45; KDE Plasma left the input with the peer when it locked; GNOME ended being
controlled with its lock until `wsf` was started again (since Phase 2c), and forgot
the permission when it was asked during the lock; Hyprland lost all keys of a
crossing after another keyboard was used; X11 told of a held key once; KDE Plasma
kept Shift down after 7 of 300 emergency hotkeys, whose three releases came within
half a millisecond, and after none of 300 with 3 ms between them.

Two reviews with a fresh context read the code. Fixed after the first: the desktop
waited for the node's lock, buttons stuck after a drag, a strip that took a pointer
at rest, a peer picked by a made-up position, a late accept, the program could not
be stopped while a question was open, questions that repeated, no key repeat,
pictures side by side, and limits on what other programs send through the clipboard.
After the second, on the lock screen, X11 and extra outputs: a start while the screen
was locked asked GNOME at once, a session the user stopped came back if the screen
was locked a few seconds later, a peer kept the input for a second after an EI
connection broke, a name from a file in the home reached sway unchecked, a moved
extra output was not reported, outputs could outlive `wsf` in three ways, and the
viewer's window needed RandR.

Not tried: any video from or to these machines, several monitors, fractional
scaling, a touchpad, layouts other than US, suspend, lockers of sway, Hyprland and
X11, Cinnamon, MATE, GNOME without the AppIndicator
extension, GNOME before 51, KDE Plasma before 6.8, niri, labwc, river, Wayfire,
COSMIC, sound, sending files from the app, contexts' actions, a Windows PC or a Mac
at the other end.

## Waking and staying awake together (2026-12-22)

Built: `wake`, the permission `awake`, protocol minor version 5, the adapters of the
three OSes, the app's row, button and tray entries (D84). Tested without a second
machine: the rules on loopback, the adapters for wlroots compositors and X11 on a
private sway and X server, reading the lock and the idle time on Windows. Type-checked
for macOS. [PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md) has the levels.

Then between two virtual machines, Fedora 45 with KDE Plasma 6.8.4 or GNOME 51.2 and
Windows 11 (26100.1742), with debug builds:

| Check | Observed |
|---|---|
| `wake` from Fedora, the Windows display off | On within a second; stayed off without a permission |
| `wake` while Windows showed a screen saver that asks for the password | The lock screen came, and the password was asked for. Within Windows' own five seconds of grace the desktop came, as with a key press. Before, neither `wake` nor control ended such a screen saver |
| Both allow `awake`; Windows locks after 10 s and goes dark after 5 s; only Fedora is used | Neither in 64 s; `powercfg /requests` listed the request |
| Then nobody uses either | Windows went dark and locked 5 min 50 s after the last input on Fedora |
| `wake` from Windows, KDE's display off | On |
| GNOME 51.2 locks after 20 s; both allow `awake`; only Windows is used | Not in 82 s. Locked 77 s after the permission was withdrawn |
| `wake` from Windows, GNOME locked and dark | The display came on, still locked |
| KDE Plasma 6.8.4 locks after 1 min; both allow `awake`; only Windows is used | Not in 112 s. Without the permission it locked after 65 s |

What the desktops do was looked at first, in the virtual machines of the section above
with the 0.3.0 build, and in one with Windows 11 (26100.1742) with a probe that is not
part of `wsf`:

| Question | Observed |
|---|---|
| Does a password typed from a peer unlock the screen? | Yes on KDE Plasma 6.8.4, Hyprland 0.57.2 (hyprlock), sway 1.12 (swaylock) and Xfce (xfce4-screensaver). GNOME 51.2 ends the control session when it locks |
| Does injected input turn a dark display on? | On KDE Plasma yes. On sway, Hyprland and Xfce no |
| What turns it on? | GNOME: `PowerSaveMode` 0 on Mutter's `DisplayConfig`, also while locked. KDE Plasma: `kscreen-doctor --dpms on`, not `SimulateUserActivity`. sway and Hyprland: their own power commands. Xfce: DPMS on. Windows: `SetThreadExecutionState` from the user's process, also at the lock screen |
| The Windows password page | `SendInput` of a user's process reports success and does nothing. The lock picture before it still belongs to the user's desktop, and input dismisses it. `WTSSessionInfoEx` said locked and unlocked right in every state |

Not known: whether macOS lists no screen while its displays sleep, and how macOS 27
treats typed passwords.

## Cameras (2026-12-22)

Built: `camera`, the permission `camera`, protocol minor version 6, the adapters of
Windows and macOS, the app's rows, tray entries and Guide topic (D87).

Two `wsf` programs on the test PC, both on 127.0.0.1: the webcam (Logitech C920) of one
fed the OBS Virtual Camera (OBS Studio 33.0.3) of the other, which a hidden Chromium
read. The state of the webcam is the power state of its USB device, read by a separate
program.

| Check | Observed |
|---|---|
| What the browser got | 1920x1080, upright, not mirrored, natural colors in the one still that was looked at; 22 to 29 new pictures a second over several runs, of about 30 that were fed: the camera of OBS reads at a rhythm of its own and misses some |
| Without the permission | The webcam stayed off |
| After `allow` | On 0.6 s later |
| `camera off`, `deny` | Off 0.4 s later |
| The receiving program killed | Off 8.4 s later, when the connection timed out; still off after the program was started again |
| The cameras that Media Foundation lists | Only the webcam, not the one of OBS |
| Encoded pictures from a camera of 30 a second | 42 a second at first: late ones were filled with repeats. Since the capture waits for the next picture, 30.3 and 30.5 |

The interface of OBS, looked at with programs of its own before that:

| Fed with | Chromium read | A red block |
|---|---|---|
| Nothing, OBS's own camera never started on this PC | An error: it could not start the camera | - |
| 1920x1080 | 1920x1080, 29.0 new pictures a second | 181,0,0, right for BT.709 |
| 1280x720 | 1280x720, 29.8 new pictures a second | 163,0,0: read as BT.601 |

So the virtual camera always gets 1920x1080.

| Item | Status | Evidence |
|---|---|---|
| Permission, teardown, one peer at a time, one camera at a time, retries, older peers, nothing stored | Done in simulation | Loopback tests in `tests/display.rs`, with the capture counted as gone at each end |
| Choice of the format | Unit-tested | The largest of at least 24 pictures a second, then nearest 30 |
| The shared memory on Windows | Unit-tested, and read by a browser | Read back in the test at the offsets of the interface; a full range 4:3 picture becomes limited range between black bars |
| macOS: camera and virtual camera | Virtual camera: fed on a Mac, not read back. Camera: compiled | On 2026-12-23 the released 0.6.0 on a Mac (macOS 27.2.1, Apple silicon, OBS Studio 33.0.3) used the webcam of a Windows PC over the network: 1920x1080 HEVC at 30 Hz, more than 1200 pictures handed to the sink of OBS, also after OBS was closed. No program was seen reading them. Two gated tests are written (`live_camera_gives_pictures_and_goes_off`, `live_obs_camera_gives_back_what_it_gets`; `WSF_LIVE_CAMERA_TESTS=1`) and have not run |
| macOS: OBS allowed while the service runs | Tested in simulation | 0.6.0 said "not installed" until it was restarted, while a new process saw the camera. The first look at the cameras took a test program 34 ms, later ones 12 µs: a process keeps the list of its first look. The service now looks only once `system_profiler` lists the camera. A debug service on the Mac that was told at first that it is not listed asked once, then found the real camera without a restart: 8.3 ms for the first look, 0.04 ms after it. Not tried by allowing the extension itself while it runs |
| The app | Unit-tested | The rows, their words, the setup text, the tray and the live activity. The pages were drawn offscreen in WSL2, light, dark, narrow and with large text; no window was opened |

## Languages, and pages as wide as the window (2026-12-23)

The app speaks nine languages (D91) and its pages use the whole window (D90).

| Item | Status | Evidence |
|---|---|---|
| Pages in one to four columns, rows and buttons that fold, a sidebar of icons in a compact window, 460x420 as the smallest | Tested in simulation | A GPUI test: a page ends at the window's margin at 2560, 900 and 460 px, and at 460 px with 125 % zoom; it fails with the old limit of 960 px. Every page and dialog drawn offscreen in WSL2 (lavapipe) at 2560x1400, 1100x720 and 480x900, and at 460x900 with the largest text. The program itself was opened in Windows 11 in a virtual machine, resized to 520 and 1024 px, and on sway in a private 2560x1440 desktop in WSL2, where the page fills the window. Not opened on a computer with a graphics card yet |
| Every text of the app through `wsf-text`, also for screen readers | Tested in simulation | Unit test: the files hold every text of the source, no other, with the same places, the right forms for numbers and the same marks. Renders with every translated text in brackets show none without; the rows only macOS has, the key card and the tray were never drawn, their texts are unit-tested in English |
| Decisions that do not depend on the shown words | Unit-tested | The same snapshot in English and with marked texts gives the same commands, switches and warnings; the test fails when a shown text is compared |
| The service's texts in the app | Unit-tested | A list of about 320 texts; a test looks up each in the sources. Errors of systems, drivers and codecs stay English |
| The language of the system, the menu in Settings, kept over a restart | Tested in simulation | Unit test of 11 lists of system locales; a GPUI test picks a language in the menu, reads the file again and restores the appearance. In the release program in Windows 11 in a virtual machine, Portuguese and then Japanese were picked in the menu; the page changed at once, and Portuguese was still there after a restart. The system's list has not been read on macOS |
| The tray in a new language at once | Tested in simulation | In the same virtual machine the tray menu was in Portuguese after the pick, without a restart. Compiled for Linux, type-checked for macOS |
| The notifications about copied files in the app's language | Unit-tested | Their texts in English and Portuguese; never seen on a desktop in the other languages |
| Translations | Drawn offscreen | Written without native speakers. Every page drawn in each language at 2560x1400, 1100x720 and 480x900; nothing runs past the page's edge |
| The Windows setup in nine languages | Built, not run | `xtask installers` with cargo-packager 0.11.8 on the test PC. The project's own German, Russian and Portuguese messages were read back from a small NSIS program |
| The questions of macOS in nine languages | Unit-tested | The files in the archive's bundle and in cargo-packager's configuration; no Mac has shown one |

## The Windows programs without the Visual C++ runtime (2026-12-22)

On Windows 11 (26100.1742) in a virtual machine without `VCRUNTIME140.dll`, `wsf.exe`
ended with 0xC0000135 (a library was not found). With the runtime linked in (D86), the
setup from `xtask installers` installed there without an administrator, and the app
and its service started. `xtask package` refuses the earlier programs.

## The Windows lock screen service (2026-12-22)

Built: `wsf lock-screen install` and `remove`, the service and its helper, the hand-over
in the injector, the row in Settings, the step in the uninstaller (D85). Tried with a
debug build in a virtual machine with Windows 11 (26100.1742), controlled from Fedora
45 with KDE Plasma 6.8.4 in another one, over a private network. The keys came from the
Fedora machine's virtual keyboard.

| Check | Observed |
|---|---|
| Install from an elevated terminal | A LocalSystem service with three privileges, one helper in the user's session, the copy in Program Files writable by administrators only |
| Install again over a running one | Replaced and running |
| Remove | Service, processes and folder gone |
| The same from Settings in the app (release build) | After No in Windows' question the row says so; after Yes it was installed, and Remove took it away |
| The setup's uninstaller with the service installed | Asked for an administrator; after Yes the service, both folders and every process were gone |
| Lock, cross over from Fedora, a key for the picture, the password, Enter | Unlocked; control went on; no key left down |
| What programs on the unlocked desktop see of it (a low-level keyboard hook) | The key that dismissed the picture, nothing of the password |
| A question for an administrator while unlocked: Left and Enter, Alt+Y, a click on Yes through the pipe | Nothing arrived, not approved. The same two keys from a system process without the check approved it |
| Such a question asked for while locked | Nothing typed, not approved; the password has to be typed at the PC |
| The pipe from another session of the same user; from another user | Disconnected at once; access denied |
| A pipe of that name made by a program of the user | Refused (unit test) |

The rows about questions ran again with the last build and a program that writes to the
pipe itself; those about its callers and the approving process ran with a test program
around an earlier state of the same code. Not tried: a PIN or a fingerprint reader, two users signed in at once, a real PC.

## The installed 0.2.0 in use on Windows (2026-12-21)

Bugs seen in the installed app on the Windows PC, with devices paired. The
update to 0.2.0 through the app itself had worked there. The fixes are not
installed yet, and no window of them has been opened.

| Bug | Cause and fix | Evidence |
|---|---|---|
| The app started only in the tray, also after an update | With a device paired, the window opened only with `--show`, and the setup's `/R` restarts the app without arguments. Now a start opens the window at once; sign-in entries pass `--tray`, and at start the app adds it to an entry of 0.2.0 or older for the same program. An update leaves `--tray` out, or the setup would not start the app again | Unit tests: the arguments of a sign-in entry against no arguments; older entries rewritten and others left alone (a scratch registry key, temporary folders); the arguments after an update. If the first start of the new version is the sign-in itself, the window opens that once |
| A generic icon on the taskbar and in the title bar | The program held no icon (`ExtractIconEx`: 0). `build.rs` now embeds the `.ico` as icon 1 | A test finds the 16 and 32 pixel images in the built program. Release build: `ExtractIconEx` returns 1, the DPI manifest is still there, and a window class made like GPUI's, on a window never shown, gets the 32 pixel image and, for the title bar, exactly the 16 pixel one |
| The tray icon was blurred and too small to read | The app icon was drawn at 32 pixels and Windows shrank it to 16, where its screens are 7 pixels tall and its dark square vanishes on a dark taskbar. The tray now has a simpler drawing without the square, drawn at the size Windows shows; the 16 and 24 pixel images of the app icon, which title bars use, are the same drawing | Drawn at 16 to 40 pixels and looked at on both taskbar colours; a unit test requires that it fills at least three quarters of its height on both. Not seen in a taskbar yet |
| A page opened scrolled down | The pages share one scrolling element. Opening a page now puts it back at the top | A test in a GPUI test window scrolls, refreshes the page and clicks another tab; it fails without the fix |
| Pages of different widths in a wide window | Each page set its own limit: 860 px on four, 760 px in Settings, none on Devices, Arrangement and Diagnostics. The element around every page and its banners now sets one limit, `PAGE_WIDTH` in `ui.rs`. Replaced on 2026-12-22: pages use the whole width (D90) | All eight pages drawn offscreen in WSL in a 2560 px wide window. A test checks that the drawing of the monitors, which computes its own width, ends where the page ends; it fails without the limit |
| Right Shift did nothing on the Mac controlled from the PC | Windows' keyboard layouts mark right Shift as an extended key, so the capture hook looked for scan code E0 36, which the key table does not have, and left the key on the PC. The hook now ignores that mark for right Shift | Reported from real use; left Shift worked. The scan code tables of six Windows layouts, read on the PC, mark 0x36 as extended. A unit test sends the hook's event for right Shift through the capture and fails without the fix. Not pressed on the PC with this fix yet |

## The installed 0.2.0 in use on a Mac (2026-12-21)

On a MacBook (Apple M5, macOS 27.2.1), paired with the Windows PC. The PC
connected, controlled the Mac and showed a virtual display of it at 60 Hz. The
fixes are not in an installed release yet.

| Bug | Cause and fix | Evidence |
|---|---|---|
| The app's icon was colored noise in System Settings | The `.icns` held PNGs as `icp4`, `icp5` and `icp6`, which macOS misreads in an app's icon. Now only the types it reads right | Drawn by macOS from a test bundle at 16 to 128 pixels: noise up to 32 before, right at every size after |
| Opening the app again did not show its window, and could add a second Dock icon | The app started the service before it had registered with macOS, which then took the service for the app. Now it registers first and opens its window when opened again; a service that macOS opens instead hands over to the app | 0.2.0 opened twice in a test bundle: two icons in 3 of 6 runs, no window in any. Merged release build with GPUI's `runtime_shaders`, scratch homes and synthetic adapters: one icon and the window in 6 of 6, and also after the service was started from a terminal and after the app alone was killed. No automated test: only macOS's own handling of a bundle shows it |

## Phase 7 status (2026-12-21)

D64 to D70 ([DECISIONS.md](DECISIONS.md)), research in
[research/production.md](research/production.md).

### Key storage

D64. The identity key moves from `identity.key` into the OS credential
store over two node starts and keeps the device ID; a lost or unreadable key
stops the service with exit code 3, and the app offers "Try again" and "Make
a new identity…" (`wsf identity reset --yes`). Details in
[SECURITY.md](SECURITY.md#key-storage). The tests below ran on Windows and
in WSL (Ubuntu 26.04) on 2026-12-21, in temporary homes; no real home was
moved and nothing was written to this PC's Credential Manager.

| Item | Status | Evidence |
|---|---|---|
| The move over two starts, the marker, the fallback, lost and unreadable keys, the leftover file, `wsf id` and reset | Unit-tested | Unit tests with a store in memory: a new identity goes pending then moved across starts with one device ID; a store that accepts items without keeping them keeps the file pending and gets the key at each start; an unusable store leaves the file; a lost item and an unreadable store give their own errors and no new identity; a leftover file goes once it matches and is given again when the store lost the key; a leftover that does not parse or belongs to another identity gives way to the store's key and goes, and stays while the store lacks the key; a move pending since the same epoch (boot ID), or since one that cannot be compared now, keeps the file, a new epoch completes it, a pending marker without an epoch completes as before; a store that needs an epoch starts no move without one; loading without migrating moves and deletes nothing; reset removes the identity, the marker and `peers.json`; an unknown store word is refused |
| `wsf service` exit code 3, `wsf identity reset` | Done in simulation | CLI test: a home whose marker names a store the process does not use stops `wsf service` with code 3 and the one line; reset without `--yes` deletes nothing, with it the next `wsf id` has a new ID |
| Windows data protection (DPAPI) | Unit-tested | On the Windows PC in a temporary home: a round trip through `identity.key.dpapi`, which holds no plain key bytes; a changed blob and other entropy do not decrypt; an empty output (null pointer, length 0) and an empty key give an empty key |
| Linux Secret Service | Done in simulation | `scripts/linux-secret-service-test.sh` in WSL with gnome-keyring 50 on a private bus: no provider, no default keyring and the session collection made the default are unavailable; put, replace, get and delete in a keyring started by bus activation; the item read back after a restart of the daemon; a locked keyring with no prompter fails at once (gnome-keyring dismisses the prompt). Unit tests: a call that never answers gives up at its limit; the epoch is the boot ID |
| macOS login keychain | Type-checked | `scripts/macos-typecheck/run.sh`; the gated keychain test never ran |
| App: the Identity key row on Diagnostics, the card for a lost or unreadable key | Unit-tested | Model tests of the row's text and state, an older service without the field, the card's title from the log's last line. Bridge tests: exit code 3 gives the log's last line, another code the status; a service this app started gets 180 s while it runs; an earlier service that stopped cleanly (a Restart's old one) is replaced, not reported; Quit and StopForUpdate end the wait at once (with a node holding a temporary home), other commands are kept in order. Never rendered or clicked |

### File transfer

D65 and D66. A paired device sends files from the app's device card or the
tray ("Send a file…", the OS's file chooser, several files one after
another) or with `file send`; the receiver saves them in its receiving folder
only while it allows the sender `files`, under a name it makes itself, never
over an existing file, never executable, marked as downloaded on Windows and
macOS, never opened. Protocol minor 3. Progress, cancel on both ends, the
device's Files card (since 2026-12-22 the Clipboard page, D74), "Send files here", the Settings rows for the folder and
the largest file, a dot on the tray icon and the tooltip. The tests below ran
on Windows and in WSL (Ubuntu 26.04) on 2026-12-21, between nodes on
127.0.0.1 and with temporary receiving folders only; nothing was clicked and
no file chooser was opened.

| Item | Status | Evidence |
|---|---|---|
| Leaf names from a peer's name (D66) | Unit-tested | `files.rs` unit tests: `../../x`, `..\..\x`, `/etc/passwd`, `C:\x`, `\\server\share`, `a:stream`, `CON`, `con.txt`, `COM¹`, `CONIN$`, `CONOUT$.log`, `.bashrc`, `. .`, `...`, `name. . `, an RTL override, NUL, C1 controls and zero-width characters, 1000-byte, three-byte and emoji names cut on a character, a long extension, a cut ending on a dot; the numbered forms. Review repairs: names Explorer parses (`.url`, `.scf`, `.lnk`, `.library-ms`, `.searchConnector-ms`, `desktop.ini`, `autorun.inf`) get `.txt`, within the cap; soft hyphen, Hangul fillers, line separators, tags and the other invisible characters dropped, in device names too. Second review: the rules apply again after the 200-byte cut (`"x"*196 + ".url." + "y"*20` and the `.lnk`, `.scf` forms end in `.txt`; a cut that leaves `NUL` or `CON` as the stem gets `_`); every `Default_Ignorable_Code_Point` range dropped, at both ends of each range |
| A file sent and saved | Done in simulation | `tests/files.rs`: the file arrives byte for byte under its name, the sender reports it sent, the receiver's start event names the reserved file, the mark is asked for the part file, no exec bit (Unix); the same name twice more gets " (1)" and " (2)" and the first file stays |
| Permission, size and free space | Done in simulation | `tests/files.rs`: without `files` refused on both ends and nothing written; the stand-in disk's free space refuses a file that would leave less than 2 GB and takes one that leaves exactly that; with two raw peers, a second file that fits alone but not beside the bytes the first still has to write is refused, and a smaller one is taken; a raw peer's offer above the limit is refused before anything is created |
| Cancel on either end, deny, lost connection, unpairing | Done in simulation | `tests/files.rs` through the impairment proxy, slowed so the file is still running: each end's cancel reported on both ends with who cancelled; a deny, a blackholed link and an unpairing abort it; nothing left in the folder each time |
| A sender that lies | Done in simulation | `tests/files.rs` with a raw peer writing its own offers: names from the list above land only as their leaf inside the folder and nothing appears above it; more or fewer bytes than offered fail with nothing left; an offer over 1024 bytes of name refused; an empty file saved; a second file while one runs refused as busy; a reset midway leaves nothing |
| Sender queue and checks | Done in simulation | `tests/files.rs`: three files queued run one after another and all arrive; queued files wait while the connection is down (blackholed proxy) and all arrive once it is back; a relative path, a folder, a missing file and an unpaired device refused at once; a peer of minor version 2 is never offered a file |
| Review repairs: no replacing, leftovers, flood, names shown whole | Done in simulation | `tests/files.rs`: a file the user put in a running transfer's placeholder stays and the received one lands as " (1)"; the home lists a running transfer's files and the next start removes listed leftovers (an empty placeholder and a part), keeping a placeholder someone wrote into and a pair that is not one; the part is marked when it is created; a peer without `files` leaves no entry on the receiver; a name padded to hide `.exe` is shown whole; `desktop.ini` arrives as `desktop.ini.txt`. Model test: the tray and tooltip shorten names in the middle and keep the extension. A cancel or deny during the flush and sync is checked under the lock before the name is given; that window is not reproduced in a test |
| Control beside a transfer under loss | Done in simulation | `tests/files.rs`: a 2 MB file through the impairment proxy at 2 % loss and paced to about 1.2 MB/s (so it runs a second or more on any machine) while the sender controls the receiver; a pointer move lands at the receiver while its transfer is running there, control does not end |
| Determinism under load (second review) | Done in simulation | The proxy no longer sleeps per packet: large packets wait in a paced queue (or are held) while small ones pass, so the session lives and the other direction is not delayed; the tests that stop a transfer midway hold its data in the proxy instead of racing a slow link; test files are built with copies; the leftovers record is written without a sync on the async runtime. A file whose session lost to another (both devices dialed after a reconnect) goes again on the winner, and the receiver no longer counts a transfer on a closed or older connection for its peer. The whole `tests/files.rs` binary passed 48 of 48 runs in a row on Windows while a clean release build of the workspace ran in parallel (log `raw/files-runs-under-load-windows.log` of the job), and 3 of 3 in WSL (Ubuntu 26.04); before these repairs 5 to 6 of its tests timed out under such load |
| Mark of the Web, free space, Downloads (wsf-platform) | Tested on Windows | `files.rs` unit test on Windows: the `Zone.Identifier` stream written on a new part file is there after the hard link and a rename; free space read with `GetDiskFreeSpaceExW`. The `user-dirs.dirs` parser unit-tested everywhere. macOS `com.apple.quarantine` and `statvfs`: type-checked only |
| Console (`file send`, `cancel`, `folder`, `limit`, `clear`, `files`, `allow … files`) and event lines | Compiled | Lines built from the node's state; not run in a console test |
| App: "Send a file…" on the card and in the tray, the Files card, "Send files here", Settings (folder, largest file), the tray's transfer lines, tooltip and dot | Unit-tested | Model tests on Windows: every row of the Files mockup and its Cancel or Show in folder, sizes in units of 1000, why "Send a file…" is off, the quoted `file send` line and a path with a double quote refused, the permission row's text, the limit choices, the tray's transfer lines with Cancel unchanged while only the byte count changes, the tooltip within 127 characters. The dot drawn on the icon (unit test). Rendered offscreen in WSL (lavapipe, no window) light and dark: the Devices page with the Files card and the Settings page. Never clicked |
| History over a restart, numbers that go on (D74) | Done in simulation | `tests/files.rs`: after a restart both ends' finished transfers are there and a new one gets a higher number; cleared ones stay away; a file cut off, one that is not a list, one still running and a number at the end of the range are ignored, and the next save replaces the file |
| App: the Clipboard page, the message that follows sent files (D74) | Unit-tested | Tests on Windows: speed and time left, times of today and dates, one file and several from waiting to sent, refused, failed and cancelled, a second choice that joins, a file that fails at once, a service that was killed, the 8 s, the Dismiss button in a window without a screen. Rendered offscreen in WSL at 1100 and 900 px. Never clicked |

One file sent from the PC to the Mac on 2026-12-22 with builds based on 0.2.0
arrived. The app's "queued for" message stayed on the screen afterwards, which
is why D74 exists.

### Linux compositors

D67 and D68. Input on wlroots compositors through their virtual pointer and
keyboard protocols when no RemoteDesktop portal answers, and window placement
through the interfaces of sway, Hyprland and KWin. Tested on 2026-12-21 in WSL
(Ubuntu 26.04) against private headless compositors from unpacked packages
(`scripts/linux-wlroots-test.sh`): sway 1.11 (wlroots 0.19, headless backend,
pixman, no input devices) and KWin 6.6.7 (`kwin_wayland --virtual`, QPainter,
a private session bus), each with a runtime folder of its own. Hyprland 0.53.3
did not start here: it needs a DRM device for its renderer, and this user has
none (its backend failed even nested in the private sway).

| Item | Status | Evidence |
|---|---|---|
| wlroots injector: the portal first, then both wlroots protocols, else an error naming both ways (D67) | Tested on a private headless sway | Gated test `wlroots_sway_injects_and_places` (`WSF_WLROOTS_TESTS=1`): `injector()` with no session bus and no portal returns the wlroots injector; a test window of its own receives pointer motion at the expected surface position, a left click, a notch up and one to the right (`axis` -15 and 15), `a`, Shift+`a` with Shift in `wl_keyboard.modifiers` between the key events, Ctrl+`c` with Control, Caps Lock locked, Play/Pause as `KEY_PLAYPAUSE`, and the release of a key still down when the injector is dropped. Then sway's only output is disabled and enabled again: motion fails while there is none and resumes after its return with no other event in between (the test fails without that fix); removed outputs are released. Whether the window then sees the motion could not be tested, because after the output's return the headless sway delivers pointer events to no client, a fresh injector's included. Last, sway is stopped (SIGSTOP): an injection returns at once; a new injector, the availability check and `screens()` fail within their 2 s bound instead of hanging; dropping the injector takes at most that bound. Every wait of the injector and of the outputs read for `screens()` is bounded, and the injector follows the outputs on its own connection. The viewer's window (`wayland::Window`) still connects without a bound. Ran three times in a row |
| Keymap: the seat's own, taken once, or a keymap of includes; AltGr on Mod5 only when the keymap says so and Caps Lock and Num Lock as the seat reports them | Unit-tested; the fallback ran | Unit tests of the right Alt's block (a US and a German compiled keymap, the fallback) and of the modifier state machine (Shift, Control, Alt, Super, AltGr, Caps Lock and Num Lock with repeats). The headless sway has no keyboard, so the test ran with the fallback keymap; a seat's own keymap was never taken. Caps Lock and Num Lock start from the seat keyboard's `modifiers` event (unit test: a seat with both locked); compositors send it only to the client with the keyboard focus, which `wsf` never has, so in practice they start off |
| Pointer: absolute motion over the outputs' bounding box, buttons, wheel steps | Unit-tested and on sway | Unit tests of the box, the clamping and the steps; the gated test above |
| Placement on sway: `GET_TREE`, `RUN_COMMAND` per window (D68) | Tested on a private headless sway | Unit tests of the framing, the command, the tree's windows by process ID and the replies (recorded JSON). The gated test places its own window at the left half, the right half and the whole output and reads each rectangle back from `GET_TREE` |
| Placement on KDE Plasma 6 (KWin): a script of numbers loaded, run and unloaded over D-Bus | Tested on a private headless KWin | Unit test of the script (numbers only, the reply name checked). Its folder is under `$XDG_RUNTIME_DIR` with a random name, only KWin's own connection may answer, and a call that timed out unloads the script with a second, 2 s call (not tested: the headless KWin never timed out). Plasma 5 is not offered placement (its scripts have no `windowList`, and it never ran here). Gated test `kwin_places_windows` (`WSF_KWIN_TESTS=1`): left half, right half and whole output, read back with a second script |
| Placement on Hyprland: `j/version`, `j/clients`, batched dispatches in the syntax of the version, the other once | Unit-tested only | Unit tests of the version decision (before 0.55 classic, 0.57 Lua, 0.55 and 0.56 Lua then classic), the requests (addresses only as `0x` and hex digits) and the replies. Never ran: Hyprland does not start here |
| The app unlocks "Place an app's windows…" where placement works | Unit-tested | The app follows `abilities().place`, which is now none on sway, Hyprland and KDE Plasma 6 on Wayland; unchanged model tests |

Open limit, older than this phase: the node makes its injector once at start and never makes a new one, so a wlroots connection that died (the compositor restarted, or a freeze long enough for it to drop the client) leaves control without input until `wsf` restarts; injections then fail with "the Wayland connection ended".

Fixed on the way: the D-Bus helper of the Linux desktop adapter made its
timer outside its runtime and panicked on every call (KDE's `Inhibit` too);
found by the KWin test.

Out of proportion for Phase 7 and not built: input capture on
Linux (D67 point 5). Linux has no capture on any desktop; the InputCapture
portal needs a second capture model in the core (barriers held by the
compositor, then relative motion), and no compositor that offers it can run
here (Ubuntu 26.04 has Hyprland 0.53.3; InputCapture needs 0.56). uinput
stays deferred (D67 point 6).

### Media keys

D69. Play/Pause, Next, Previous, Stop, Mute, Volume Up and Volume Down go to
the controlled device only with the key map preset `media-keys` for that peer;
without it they stay on the controlling device, also while it controls.

| Item | Status | Evidence |
|---|---|---|
| The preset, its storage and the decision in the capture filter | Done in simulation | Unit tests: the preset merges and is listed, `layout.json` keeps files without it unchanged, the capture filter passes media keys while suppressing unless the lease forwards them. Loopback test `the_key_map_of_the_controller_applies_per_episode`: Play/Pause stays local without the preset and reaches the peer with it. Run on Windows and in WSL |
| Capture on Windows by virtual key, injection with `SendInput` and the virtual key | Compiled | Unit test of the table against Microsoft's virtual-key codes. No key was captured or injected |
| Capture on macOS from system-defined events (subtype 8) | Type-checked | Unit test of the decoding, also of what the injector posts. The tap never ran with it |
| Injection on Linux as evdev codes through EI, XTest and the wlroots keyboard | Unit-tested; wlroots on sway | Unit test of the codes; Play/Pause reached a window through the wlroots keyboard on the private sway. EI and XTest never ran |
| The app's Key maps page lists the preset; `keymap <id> use media-keys` | Unit-tested | Model test of the preset rows and their console lines |

Out of scope, with the reasons in D69: virtual gamepads, pen and touch,
USB over IP. Webcams were, until D87.

### Code signing

None planned (D70): no feature needs it. Nothing in the release workflow
changed.

## Review of the Phase 7 code (2026-12-21)

Fresh-context reviews, as for Phase 6, of everything that parses data from
peers (file names, sizes and contents included), stores or reads identity
keys, or injects input on Linux. Each area had a review, its fixes, a second
review of the fixes and a second round of fixes; every fix with a test that
fails without it where one could be made deterministic.

| Round | Scope | Main findings | Fixed in |
|---|---|---|---|
| 1 | File transfer (d34d97f) | No path escape, link overwrite or size bypass. Partial files left unmarked after a crash; refused offers from a peer without the permission filled the list; the shown name could differ from the saved one; names Windows Explorer reads by itself (`.url`, `.lnk`, `desktop.ini` and others) could leak the sign-in hash; a rename could replace a file saved meanwhile; queued files failed on a disconnect | c40684c |
| 1 | Key storage and Linux input (e25d933, 4620d16) | No silent new identity and no deleted key file before a read-back in a later start. A Secret Service default kept only in memory could pass the read-back and lose the key at logout; the app's key card did not show while a store waited on a prompt; Wayland waits without a bound; KWin scripts left loaded after a timeout | 91b2f89, 959daf3 |
| 2 | File transfer fixes (c40684c) | The length cut could drop the `.txt` of a `.url` name; a test that depended on timing, and file tests that timed out under load (the test proxy slept between packets); the record of partial files synced on the async runtime | 17a1319 |
| 2 | Key and input fixes (959daf3, 91b2f89) | Pointer motion stayed dead after the last output came back (a regression of the first round); listing the screens on wlroots without a bound; a move that could complete without a boot ID; the app's Restart and Quit while it waited for a starting service | 9adce86, 86a39d7 |

After round 2 the file transfer tests passed 48 of 48 runs on Windows while a
release build loaded the machine, and 3 of 3 in WSL.

Open, recorded where they apply: the viewer's Wayland window still connects
without a time limit; the node never rebuilds an injector whose connection
died (control then has no input until `wsf` restarts); lock seeding of the
wlroots keyboard never happens in practice (no focus); on FAT and exFAT the
final rename checks the name first, a known race; a power loss may lose the
last change of the partial-file record; a file can arrive twice (the second
as " (1)") when a simultaneous reconnect replaces the session exactly as the
receiver saves it, since the sender then sends it again.

On 2026-12-22 a cause of failures of `queued_files_wait_for_the_connection`
(about 2 in 100 runs) was fixed: a file on the losing one of two sessions was
reported as failed. After that it ran 2,184 times on Windows, up to 24 at a
time. One of them timed out after 15 s; the cause of that one is not known, and
the 1,872 runs that would have recorded it all passed, each within 15 s.

Seen once, on 2026-12-21, and closed by D71: a `wsf console shutdown` that the
CLI demo test started did not end. It had done its work and left `main`; a
memory dump shows its last thread in Windows' process exit, in the cleanup of
`d3d11.dll`, looping in the heap's allocator
(`RtlpLowFragHeapAllocFromContext`). It kept one core busy and `wsf.exe`
locked, and Windows could not end it; a reboot did. Released builds end the
same way, so it was not only a test problem.

- Not reproduced: 5,700 runs of the debug and release programs without a
  service and 1,349 full service and shutdown sequences ended normally.
- No damage by `wsf` found: 580 more sequences under Windows' checked heap
  (which caught a program broken on purpose) reported nothing.
- Killing a thread in the middle of an allocation does make this allocator
  loop (after about 25 kills with `TerminateThread`), but Windows guards its
  normal exit against that: 0 of about 15,000 exits with a thread allocating.
  Why the guard failed that once is not known; the test PC runs a preview
  build of Windows (26300), and a process that only loops in that phase can
  be ended, so a fault in Windows is likely.

The programs no longer enter that phase. 0.1.0 and 0.1.1 still do: if their
setup or an update from them ever finds `wsf.exe` in use, a restart of the PC
clears it.

## Phase 6 status (2026-12-21)

D58 to D60. Pass 1 builds workstation contexts in the core, the protocol and
the console: `contexts.json` with this device's parts, the difference between
two setups, switching through the per-item functions with a report per
device and per item, `StreamOpen::Context` with save, switch, rename and
delete, the `contexts` permission, the clipboard pause, the removal of an
unpaired device from every context, the console commands and the snapshot.
Pass 2 (D61) builds the app's side: the Contexts page with its name field,
the "May switch contexts here" switch on the Devices page and the tray's
Contexts submenu, each action one console line with full IDs. Actions come in
pass 3. The tests below ran on Windows and in WSL (Ubuntu 26.04) on
2026-12-21, between nodes on 127.0.0.1; the app's rows were unit-tested on
Windows and rendered offscreen in WSL, and nothing of them was clicked.

| Item | Status | Evidence |
|---|---|---|
| Context ID, `contexts.json` and its bounds, lookup by ID, prefix or name | Unit-tested | Unit tests: the hex form, a file edited by hand (repeated IDs, control characters in names, more than 32 contexts and 16 devices, an active context that is gone), ambiguous names and prefixes |
| The difference between two setups | Unit-tested | Unit tests: none for equal setups whose slots differ, removals before additions, sounds by device and source with volume and mute, the item texts |
| A peer's reply made safe | Unit-tested | Unit test: 100 items with escape sequences and bidi controls kept as 64, capped at 160 and 200 characters |
| Save, switch, rename and delete across two nodes | Done in simulation | `tests/contexts.rs`: both nodes keep the same ID and name with their own setups, both go back on a switch, the other node reports its event; a node that does not allow `contexts` is left alone; a failing item is reported and the rest stays applied, permissions unchanged; a view the source refuses shows as refused in the context; rename and delete reach the other node, which keeps a part with its own clipboard pause |
| Requests from a device the context does not name | Done in simulation | `tests/contexts.rs`: a third device allowed `contexts` gets `Unknown` for switch, rename and delete and `NotAllowed` for a save, and the context stays as it was |
| Clipboard pause | Done in simulation | `tests/contexts.rs` with fake clipboards: sharing stops on both nodes when the context is switched to and resumes with another, `peers.json` unchanged on both; after a restart the active context and its pause hold |
| Crossed switches | Done in simulation | `tests/contexts.rs`: two nodes switch to different contexts at once and both finish well within the 5 s test timeout |
| Unpairing | Done in simulation | `tests/contexts.rs`: the device leaves the contexts and every item about it, on both nodes |
| Console (`contexts`, `context save`, `show`) | Done in simulation | The console test with two `wsf run` processes saves a context with a device that does not allow it and shows it before and after unpairing |
| App: Contexts page, its name field, the contexts permission switch, the tray's Contexts submenu (D61) | Unit-tested | Model tests on Windows: the active context first, "Active, changed since", devices connected or offline, each item's live state in words, clipboard switches locked without the permission, the report rows per device with failed items and how to allow a device, the line while an operation waits, the typed name's checks, the tray's checks and its save item, and the console line of each. Text field tests: UTF-16 offsets past characters outside the basic plane, composing and committing, the 40-character cut, control characters dropped. Rendered offscreen in WSL (lavapipe, no window) light and dark, with the name field open. Never clicked; typing with an input method never tried |

### Pass 3: local actions

D60 point 2, D62 and D63. A context's part holds local actions (open a
program, place its windows, switch a monitor's input over DDC/CI) and a
notification policy (hold notifications while a peer controls this device),
run by the node through a desktop adapter per OS, with console commands and
snapshot fields. Pass 3b adds the app's part (D61 amended): any card opens, and an open card lists the actions with Remove, adds one with "Open an app…" (the OS's file chooser), "Place an app's windows…" or "Switch a monitor's input…" (with "Find monitors"), and has the quiet switch, each locked with the reason where the OS cannot. The OS code never ran: on
Windows it is compiled, in WSL (Ubuntu 26.04) compiled and linted, on macOS
type-checked. The tests below ran on Windows and in WSL on 2026-12-21; no
program was started, no window moved, no monitor asked and no notification
setting changed.

| Item | Status | Evidence |
|---|---|---|
| Actions in a context's part, their checks, kinds from a later version | Unit-tested | Unit test: a full path, control characters, too many arguments, an invalid screen, inputs 0 and 256 refused; a file with an unknown kind, an invalid action and 23 actions keeps the 16 valid known ones |
| Running them in a switch | Done in simulation | `tests/contexts.rs` with a fake desktop adapter: after the setup, in order, each an item; a placement after a launch tries again until the fake gives a window, and reports an error after the short wait when it never does; one try without a launch |
| From a peer | Done in simulation | `tests/contexts.rs`: a peer not allowed `contexts` runs nothing; allowed, each device runs only its own actions; a peer's save keeps them and `quiet`, its delete keeps the part |
| Notifications held while controlled (the node's policy) | Done in simulation | `tests/contexts.rs` with a recording injector: no call while not controlled, held when control starts, shown again when it ends and when the policy is turned off during control; only changes call the adapter |
| DDC/CI and EDID parsing | Unit-tested | The specification's checksum vectors as ddcutil quotes them, byte for byte, requests, replies, capability fragments, capabilities strings with real quirks, input names, the EDID and the key, 5000 random and every truncated input |
| Running-process check | Tested on the OS (read only) | Windows and WSL: the test's own executable counts as running, a missing path does not |
| Linux sysfs discovery | Unit-tested | A folder tree in WSL: a connected connector's `ddc` and AUX buses and an NVIDIA bus found; a disconnected connector's bus, another bus of the GPU and an SMBus skipped; a connected connector's EDID read |
| GNOME restore rule | Unit-tested | Turned off only when shown, left alone when already off, turned on only with the restore file |
| Console | Unit-tested | Double quotes make one word for paths with spaces; existing commands unchanged |
| App: the actions, the quiet switch, cards that open, the busy line for any operation (pass 3b) | Unit-tested | Model tests on Windows: the actions numbered with the line that removes each, why this OS cannot run one, the programs offered for placing, the quiet switch locked with the reason, paths and monitor keys in double quotes and one with a double quote refused, the monitors with their inputs named and what the chooser says before, while and after finding; an item's live state by its kind. `tests/contexts.rs`: a switch says that it waits for devices as an event. Rendered offscreen in WSL light and dark, with the input chooser open and another card opened. The file chooser was never opened and nothing was clicked |

Limits of pass 3:

- Placements wait for windows until 10 s after the first program a switch
  started, all of them together, so a switch stays within the 20 s a peer's
  request waits; a program whose window comes later is reported as having
  none.
- Windows: "the whole screen" maximizes, which activates the window.
- macOS: "the whole screen" is the display's bounds, not its visible frame.
- Linux places no windows (D62). Where the DRM driver lists connectors, a
  monitor found on a bus counts only if a connected connector has its EDID.
- Windows skips a display monitor with several physical monitors (clone
  mode).
- The running check cannot see every program: a Linux link to a file of
  another name (snaps) and a Windows path that cannot be resolved (app
  execution aliases) are started each time, with a note, and so is a Linux
  script (`#!`), which runs as its interpreter.
- On KDE Plasma a release of the notification hold that fails may leave
  Plasma's hold in place until `wsf` exits; `wsf` reports it and counts
  notifications as shown, so the next control episode holds them again.
- Identical monitors without a serial number share a key; an action switches
  the first one found.
- A call to the system that does not answer in time is given up by the node,
  but its thread and the adapter stay busy until it returns; later actions
  then wait for it, each within its own bound.

### Limits (Phase 6, passes 1 and 2)

- The Contexts page names the operation that waits for devices only when the
  app or its tray sent it; one started from the console reads "Waiting for
  devices…" (its event line names it).

- Two devices that switch at the same moment may end up crossed: each applies
  the request that reached it last. Neither waits for the other.
- A display or a sound in a part is a request: the report says what was set,
  not whether its source accepted. The snapshot shows the live state of each
  in the active context.
- A device that was not connected during an operation is reported as such and
  is not caught up later.
- A peer's save or rename may give two contexts the same name here (names
  are unique only for what is saved or renamed on this device). The app
  shows both, and `<ctx>` by ID or ID prefix tells them apart.

## Review of the contexts code (2026-12-21)

Two reviews with fresh eyes of d705a7e: one of peer data and context
operations (A), one of the actions, DDC/CI, windows and notifications (B).
Neither found a way for a peer to create or edit an action, a lock held
across a wait, or an unchecked length in the DDC/CI and EDID parsers. Fixed
after them, each with a test that failed before the fix where one can run
here; OS code that cannot run here is compiled (Windows, Linux) or
type-checked (macOS):

- A1. A peer's reply could grow the snapshot and the event lines past the
  control channel's 1 MiB line (64 items of 4-byte characters per device).
  Items and errors are now capped in bytes too (320 and 400), a reply at
  8 KiB of text with one item saying how many more there were, the console
  lists at most 5 failures per device and an event line is cut at 2 KiB.
  Test: `a_peers_reply_is_trimmed` with 64 items of 4-byte characters.
- A2. The `contexts` permission was checked before a request waited for the
  context lock, not after. It is checked again, with the pairing, once the
  lock is taken. Test: `a_permission_withdrawn_while_a_request_waits_is_honoured`
  (a switch on the receiver holds the lock while the permission goes).
- A3. A switch that could not store the active context only logged it. It now
  reports a failed item `make it the active context`. Test:
  `a_switch_that_cannot_store_the_active_context_says_so`.
- A4 and B (cross-scope). A peer's save replaced the devices of an existing
  part, so a peer could add another peer that could then switch a part with
  actions, and could drop itself. Only a new part takes the request's list,
  the requester first. Test: `a_peers_save_never_changes_the_devices_of_a_part`.
- A5. A receiver applied a request after its requester had given up, and did
  not cap its own reply. A request that waited `context_reply` (20 s) or more
  for the lock is refused, applying nothing, and the receiver sanitizes its
  reply as the requester does. Test:
  `a_request_its_requester_gave_up_on_is_not_applied`.
- A6. A peer's save or rename may bring a name a context here already has.
  Left as it is; listed under the limits above.
- A7. `contexts.json` did not bound the clipboard pause or the setup. Now the
  pause loses this device and repeats and keeps 16, and a setup keeps 4
  placements, 16 displays and 64 key maps (`layout.json` too). Test: the load
  test `actions_are_checked_and_read_from_later_versions`.
- A8. Development builds with audio but without contexts also said protocol
  minor 1 and would have closed the session on a context request. Contexts
  moved to minor 2 (`PROTOCOL_MINOR` 2). Test:
  `audio_is_asked_only_of_peers_that_know_it`.
- B1. A peer that switched got this device's action texts (program paths,
  arguments, errors) in the reply. It now gets `action N: <kind>` and, on a
  failure, `failed; the details are on this device`; the full texts are in
  this device's event line. Test:
  `a_peer_runs_only_this_devices_actions_and_cannot_change_them`.
- B2. The running check was wrong for Linux links to a file of another name
  (snaps: never started while `snap` ran) and could not resolve Windows app
  execution aliases. Such programs are now started without a check, with a
  note. Test on Linux: `links_to_a_file_of_another_name_cannot_be_checked`;
  the Windows rule is compiled only.
- B3. macOS cast another app's `AXWindows` value to an array of elements
  without checking. It is now checked as an array and each element as an
  element. Type-checked only.
- B4. Windows set a pool thread's DPI awareness and left it. It is put back
  when the placement returns. Compiled only.
- B5. macOS counted a window only when both its position and size were set. A
  moved window now counts, and a size it refused is noted. Type-checked
  only.
- B6. On KDE a failed `UnInhibit` left the node believing notifications were
  held, so the next episode never held them. The adapter closes the
  connection, which ends the hold, and reports success. Compiled only (it
  needs a Plasma session bus).
- B7. Linux wrote the EDID offset to every bus under a graphics card. Only
  connected connectors' buses (their `ddc` link and `i2c-N` folders) and
  NVIDIA's named buses are probed now. Test:
  `buses_of_connected_monitors_and_connector_edids`.
- B8. Docs: identical monitors share a key, `monitors` asks every monitor
  that answers, and `.bat` and `.cmd` programs are refused (Windows runs them
  through `cmd.exe`). Test for the refusal:
  `actions_are_checked_and_read_from_later_versions`.
- B9 and A (cross-scope). An adapter call could hang and hold the context
  lock for good. Every call is bounded (`Timeouts::desktop_call`, 15 s, twice
  that for the monitors), and inside the Linux adapter `gsettings` and the
  D-Bus calls get 5 s. Test: `a_hung_adapter_call_is_given_up`.

A third review with fresh eyes (C) of cdb80bd and 86762b3 found seven more,
fixed the same way:

- C1. `Node::shutdown` waited without a bound for the notification policy,
  whose call needs the adapter that a hung call still holds: the service
  could not stop. The wait is bounded by `Timeouts::desktop_call` and logged
  when it gives up. Test: `a_hung_adapter_call_is_given_up` (its last part).
- C2. After a call timed out, later calls each waited for the adapter and
  then ran late, after their reports said they failed. While a call that
  timed out has not returned, a new call now fails at once ("an earlier call
  to the system has not returned yet"), and a call already waiting gives up
  without calling the adapter once its own deadline has passed. Test:
  `a_hung_adapter_call_is_given_up`.
- C3. The age check covered only the wait for the lock, not the switch's own
  time. A switch is refused when its wait plus `window_wait` reaches
  `context_reply`. Test: `a_request_its_requester_gave_up_on_is_not_applied`,
  with times where the wait alone is below `context_reply`.
- C4. A trailing dot or space got a `.bat` or `.cmd` program past the
  refusal; Windows ignores them. They are trimmed before the comparison.
  Test: `actions_are_checked_and_read_from_later_versions`.
- C5. The note for dropped items counted as a change, and failures among the
  dropped items vanished from the counts. The note now says how many of them
  failed, and `counts` takes its numbers instead of the note itself. Test:
  `a_peers_reply_is_trimmed`.
- C6. A Linux script (`#!`) was started again on every switch without the
  note. It gets no running check and the note. Test:
  `links_to_a_file_of_another_name_cannot_be_checked`.
- C7. The bounds of a file edited by hand were not kept when set: a 17th
  paused peer and a 65th key map are now refused. Tests:
  `the_clipboard_pause_keeps_its_bound_when_set`, `layout_keeps_key_maps_by_name`.
- B6, again. Dropping the D-Bus connection may not end Plasma's hold, so the
  KDE adapter reports a failed `UnInhibit` again, and the node counts
  notifications as shown after any failed release, so the next episode holds
  them again (limits above). Test:
  `a_failed_release_does_not_keep_the_next_episode_from_holding`.
- Docs: the DDC/CI test vectors are the specification's as ddcutil quotes
  them; the specification itself was not read.
- Found while closing the app's gaps: the console took `<ctx> clipboard`
  and `<ctx> forget` before an action, so a launch whose arguments ended in
  those words was refused. A context line now splits at its first setting
  word, and arguments after `launch` may hold any word. Test:
  `the_first_setting_word_splits_a_context_line`.

## Phase 4 status (2026-12-20)

D48 to D56. The core, the node, the console, the app with its Sound page,
the audio threads, destinations, the echo guard, an adapter per OS and the
virtual microphones of Linux and macOS. When the tests below were written,
nothing had played or recorded a sound on a real machine; what has since is in
the last row, "Two real machines". The Linux adapter ran only against a private
PipeWire daemon without devices. The tests ran on
Windows and in WSL2 (Ubuntu 26.04) on 2026-12-20; macOS is type-checked only.
The rows of D51 to D53 ran on Windows; in WSL2 that code was compiled and the
Sound page rendered offscreen, and the Linux gate runs the rest.
Linux system sound (D54) and the Linux virtual microphone (D55) ran against
private PipeWire daemons in WSL2 on 2026-12-20, never on a desktop. The pure
parts of the macOS virtual microphone (D56) are tested on every OS. "Never run
on real hardware" above lists what real use has to show.

| Item | Status | Evidence |
|---|---|---|
| Opus (`opus-pure` 0.2.6): CELT, 10 ms, constant bitrate | Done in simulation | Unit test: every packet CELT, 10 ms, the same size; a 1 kHz tone comes back at 43 dB SNR at 128 kbit/s stereo and 64 kbit/s mono |
| TOC check and bounded output for packets from peers | Done in simulation | Unit tests: the TOC table for every configuration and frame count; 3000 seeded damaged packets (random bytes, flipped bits, truncations, wrong TOCs): no panic, every sample finite and within ±2. Without the clamp the test fails: damaged packets decode beyond ±2 |
| Datagrams and their limits | Done in simulation | Unit test: round trip, empty and oversized packets, unknown tags, truncation, trailing bytes, a claimed length beyond the datagram |
| Jitter buffer: order, duplicates, late frames, the 2 s bound, trimming, target, starting again | Done in simulation | Unit tests; the target is 29 ms at 0 to 20 ms of jitter, 67 ms at 0 to 60 ms, and stays within 20 to 200 ms; one frame far ahead changes nothing. In the simulated minute, a capture that pauses 500 ms and numbers that jump by ±1000 are back within a frame of the target in 330 ms (see the review below) |
| Drift controller | Done in simulation | Unit test: settles at ±200 and 1000 ppm with no error left, holds at the ±0.5 % clamp |
| Resampler | Done in simulation | Unit tests: 103 to 109 dB SNR for 1 and 15 kHz from 48 to 44.1 and 96 kHz, to 48 kHz × (1 + 200 ppm) and × 0.995, and from 44.1 to 48 kHz; gain within 0.01 dB; 91 dB down at 22.5 and 95 dB at 23.5 kHz towards 44.1 kHz; no step beyond the sine's slope when the ratio jumps between its bounds every 10 ms; finite output for any input |
| Mixer: channels, volume, mute, clamp | Done in simulation | Unit tests through Opus: stereo kept apart, mono to both, stereo to mono averaged, volume 50 a quarter, a muted track silent, the sum clamped |
| The whole path over a simulated link | Done in simulation | `audio/sim.rs`, 60 s in virtual time, stereo at 128 kbit/s, the source's clock 200 ppm fast or slow, 1 ms plus 0 to 20 ms of delay and 2 % loss each way, the output at 44.1 kHz through the playback ring (since D73; before, the simulation left it out and missed that 30 % of the frames came late). From 10 s on (the loop settles in about 5 s): the delay within 1.6 ms of its target of about 29 ms, no late or dropped frame, concealments at most one more than the frames whose two datagrams were both lost, the mean correction within 18 ppm of the drift, a median SNR of 43 dB (Opus alone: 43 dB), and the tone at the source's 1000 Hz × (1 ± 200 ppm) within 0.25 Hz. Measured over six seeds. Without the correction the delay runs 11 ms away from its target in the same minute; a third test checks that |
| Streams between nodes | Done in simulation | `tests/audio.rs` on loopback with the synthetic host: a tone heard after `listen` until `unlisten`, one output for two streams, each permission on its own and granted while the listener keeps asking, withdrawal ending only its stream, unpairing on either side, mute and volume 0 silent, a stored listen with its volume and mute after a restart, a peer of minor 0 never asked while the same device on minor 1 is, a source that refuses without permission, replaces a repeated request and says `Unsupported` without an audio host, and an output that fails (a pulled headset) ending its stream, which then plays on a new output |
| Console (`listen` with a destination, `unlisten`, `volume`, `mute`, `unmute`, `audio`, `allow` and `deny` with `audio` and `microphone`, `--test-audio`) | Done in simulation | Console test with two `wsf run --test-audio` processes: refused, allowed, playing, counters, muted, the open destination and the virtual microphone's status, moved to the virtual microphone still muted, withdrawn |
| App: permission rows, tray checks, "Play its sound here" | Unit-tested | Model tests of the rows, the checks, the locks without a capture or an audio host and the console lines they send; the window was not opened |
| A capture that gives nothing turns into silence (`audio::Gaps`, the capture thread of Linux and macOS) | Done in simulation | Unit tests: silence at the device's rate once it gives nothing for longer than 20 ms or two of its packets, then at every check; a minute of 20 ms steps is exactly a minute of frames, also at 44.1 kHz; frames a device reports as skipped filled once, less what was made up; none made up for packets every 21.3 ms with 5 ms of jitter (a first version made up 3.8 s a minute there); the watch thread passes samples through and fills a quiet device |
| Windows adapter: process loopback without `wsf`'s own sound, microphone, output (WASAPI) | Compiled | Unit tests of the build rule (20348), the wave format and samples from unaligned bytes. The test that plays and records (`live_audio_endpoints`, `WSF_LIVE_AUDIO_TESTS=1`) has not run |
| macOS adapter: process tap without `wsf`'s process, microphone, output (Core Audio); the bundle's usage texts | Type-checked | Unit tests of the version rule (14.2) and of interleaving buffer lists, on every OS; xtask tests that the bundle's `Info.plist` and the `.dmg`'s extra plist carry `NSAudioCaptureUsageDescription` and `NSMicrophoneUsageDescription` |
| Linux adapter: output and microphone through PipeWire | Done in simulation | WSL2, a private PipeWire 1.6.2 daemon with only a dummy driver and a null sink, no route to a device or to WSLg's sound (`scripts/linux-pipewire-test.sh`): a 1 kHz tone played into the sink came back from its monitor at amplitude 0.25 with the right channel order; a microphone stream without a source delivered silence at 48 kHz; 20 outputs opened and closed left no file or thread behind. Unit tests of the format's POD words (pinned against gcc) and of which bytes of a buffer are read |
| Linux system sound through links to each application's stream (D54) | Done in simulation | Unit tests of the rule over a snapshot of the graph: an application with its channels in place, mono and front center to both, LFE left out; `wsf`'s own streams (two connections); another process with `wsf`'s names captured; an application into a filter; a chain downstream of `wsf` without link groups; an application that records the virtual microphone and plays it on through its link group; a cycle; a node before its properties arrive. Private daemon: another process's 440 Hz (0.3 left, −0.15 right) came back at 0.3000 and 0.1500 with right −0.5 times left, while this process's 1 kHz, 0.25 in the sink's monitor, stayed below 0.00001; the same with that 1 kHz through a `pw-loopback` filter. The registry's structs pinned against gcc |
| Linux virtual microphone and the microphone loop check (D55) | Done in simulation | Private daemon: the node `wsf-virtual-microphone` appears as `Audio/Source` with `priority.session` −1; no frame filled in 1 s while nobody recorded, then a separate client that recorded it got its 1 kHz at 0.2000 (0.2 fed); 20 opened and closed left no file or thread behind; with the default source set to it, the microphone capture ended with "the default microphone is this device's virtual microphone" |
| Sound page in the app, tray volume and microphone entries (D51) | Unit-tested | Model tests of the rows (online first, sound and microphone), their states in plain words, volume steps of 10, mute, "Play on" shown and locked by the virtual microphone's status, who hears this device, what it can do, the tray's checks and volume submenu, and the console lines each sends. Rendered offscreen in WSL2, light and dark, with a sound playing, a microphone held by the echo guard, a stream heard by a peer and a ready virtual microphone (`render_pages`); the window was not opened |
| Playback thread and ring (D52) | Done in simulation | Unit tests in virtual time: through the ring the tone starts 20 to 25 ms later than when the callback mixed itself, which is what the ring holds (D73); no gap at the start or while the thread keeps up, 7 or 8 gaps for ten calls while it stalls; after a change of format 30 ms of silence, then the tone at the new rate at over 30 dB. Every loopback test plays through it |
| Capture hand-offs by polling, the Windows passthrough (D52) | Unit-tested | The hand-off thread's tests (every sample through, silence for a quiet device, a panic is a failure) and a passthrough that makes up nothing. The Windows capture path carried a microphone on 2026-12-22 ("Two real machines" below) |
| macOS device listeners as blocks on a serial queue, drained at teardown (D50 point 3 as amended) | Type-checked | `scripts/macos-typecheck/run.sh` |
| Destinations and the virtual microphone in the core (D51) | Done in simulation | Loopback tests with the synthetic host: a sound on the virtual microphone and none on the speakers; moved to the speakers with its volume and mute; the virtual microphone kept open while its listen is refused, closed with the unlisten; asking for it where it is not ready fails with the reason and stores nothing. A `layout.json` without destinations loads as speakers |
| Echo guard (D53) | Done in simulation | Unit test of the rule; loopback tests: a listen of a peer's microphone waits ("would make a loop") while that peer hears this microphone, the peer captures nothing for it, and it plays once the other listen ends; listens of each other's microphone stored before connecting: exactly one plays and the other waits; after a reconnection one direction plays again; a sound and a microphone in opposite directions both play |
| macOS virtual microphone: the plug-in `crates/wsf-microphone`, a loopback device (D56) | Works on the test Mac | Unit tests on every OS of its `model`: the ring by sample time (reads back across its end and before 0, silence for unwritten frames, frames of another lap and after a clear, writes far ahead and behind, more frames than it holds refused), the clock (500 host ticks per frame on Apple silicon's timebase, one zero time stamp per ring, a day later still on whole rings), the factory's type and the interfaces it answers, the IO operations it does, and the property table (which object answers which selector in each scope, the object tree, owned objects by class, input a default device and output never, 48 kHz only, sizes, lists cut to whole items, short buffers refused, nothing settable). Its codes and hand-written structs are checked at compile time against `objc2-core-audio` (macOS type-check). `coreaudiod` loaded it on 2026-12-22 ("Two real machines" below) |
| macOS virtual microphone: `wsf`'s side (D56) | Works on the test Mac | `virtual_microphone()` is ready while the HAL has the device's UID; the virtual microphone plays into the device's output through the output path; the microphone refuses a default input that is the device; that refusal has not been seen |
| macOS virtual microphone: Install, Update and Remove on the Sound page; packaging and signing (D56) | Install works on the test Mac | Tests on every OS of the command and its quoting for AppleScript and the shell (a path with quotes, a backslash, `$` and backticks), relative paths and control characters refused, the offers by version, the prompt's messages, where the bundles are, and the Sound page's row. xtask tests of the bundle's `Info.plist`, its files in the archive and both installers, the plug-in signed first with its own identifier. A release build was installed on the test Mac by 2026-12-22. Update and Remove have not been tried there |
| Virtual microphone on a real OS | macOS works in a Slack huddle (D56), Linux done in simulation (D55), Windows not offered | Windows: unsupported, it needs a signed audio driver. Linux: a PipeWire source node, macOS: a plug-in (rows above) |
| Two real machines | A Mac's sound on the Windows PC and the PC's microphone in a call on the Mac work | 2026-12-21, a MacBook on Wi-Fi and the wired PC, music. 0.2.0 on both: choppy, 547 of 1829 frames late in 18 s. The fix of D73 on the PC, 0.2.0 on the Mac: 0 of 25,990 late (music and pauses), no gap, and it sounded clean. 2026-12-22, the same two machines, 0.3.0 on the PC (the Mac's version was not noted): the PC's microphone played on the Mac's virtual microphone, a Slack huddle on the Mac offered "Workstation Fabric Microphone" and heard it well, while the Mac's sound was set to play on the PC. No delay, gap or drift was measured. The rest is in "Never run on real hardware" above |

Each test above except the console test was seen to fail with its logic
broken (a check removed, a sign flipped, a gain or a bound changed) on
2026-12-20, then put back. For the adapters: the silence rule waiting one
packet instead of two or not filling at every check, the watch thread
silent, the Windows build rule at 19041, the wave format's block size, silent
packets not zeroed, the macOS version rule at 14.0, a plist key renamed, the
audio format's positions swapped, and on Linux a capture read beyond its
mapping, an output written beyond its buffer and the output's channels
swapped (the private-daemon test). Swapping the positions of the format
offer alone passes that test, as the monitor reads with the same offer. The
tests added after the reviews below failed before their fixes, as listed
there.
The tests of D51 to D53 were seen to fail on 2026-12-20 with each new rule
broken once: the mixer rendering for the refill's time (the rule until D73), a new format keeping
or merely dropping the ring, a shortfall not counted, the target without its
second poll, the ring's reader ignoring a discard, the loop rule on any
microphone, either side of the echo guard removed, an ended outgoing stream
that wakes no listen, the virtual microphone closing with its last stream or
not on unlisten, a new destination that does not restart the stream,
`virtual-mic` accepted when not ready, `layout.json` without a default
destination, a passthrough that makes up silence, volume steps off the grid
and the loop state not in plain words.
The tests of D54 and D55 were seen to fail on 2026-12-20 with each rule
broken once: each of the three exclusions removed, the pid check inverted,
the channel map swapped, mono to one side only, no crossing to link-group
siblings, cycles not ended, a node captured before its properties, the loop
rule reading links the wrong way, the loop check not acted on, link groups
never read from the node's info, the system capture autoconnecting and the
virtual microphone without its class. Removing the downstream rule alone,
crossing to siblings and mono fail only the unit tests: in the private
daemon every filter has a link group.
The tests of D56 (the macOS virtual microphone) were seen to fail on
2026-12-20 with each rule broken once, 45 in all: the ring's stamps, bounds,
slot arithmetic and clear, the clock's floor and timebase, the device as a
default output, streams by scope, owned objects by class, short buffers,
the interfaces and IO operations, a property that can be set, the quoting
for AppleScript and the shell, refused paths, the offers by version, the
prompt's Cancel, the Sound page's row, and in xtask the signing order, the
plug-in's identifier, its plist, its place in the archive and the installers.
Four codes or sizes changed by hand failed the macOS type-check against
`objc2-core-audio`.

### Limits and open problems (Phase 4)

- Latency of the ring (D52): the playback thread keeps two of the device's
  requests and two polls, at least 20 ms: 30 ms for a device that asks 10 ms
  at once, 53 ms for PipeWire's default quantum of 1024 frames. It comes on
  top of the jitter buffer's delay (D73). Volume and
  mute apply after it. Whether 5 ms polls keep up on a loaded machine, and
  what the gap counters say, is for real use.
- A change of the output's format (rate or channels) plays as much silence
  as the ring held, then the new format. No adapter changes format while it
  runs today (macOS ends the stream instead), so this path ran in unit tests
  only.
- Windows capture: the hand-off ring holds 2.5 s, so the up to 2 s of
  silence that a held-up capture thread makes up at once fit (a unit test;
  half a second dropped them). A thread that encodes 2.5 s behind drops
  chunks (logged at debug level), and the listener starts again from the
  frames that follow.
- Echo guard (D53): loops through three or more devices are not detected,
  nor one through a default input that is a loopback device. Of two stored
  listens of each other's microphone, which one plays after a reconnection
  depends on which asks first; only a true tie goes to the lower ID.
- Virtual microphone: Windows needs a signed audio driver. On Linux (D55) it has run only against a private daemon: which
  applications list it, and how they react when it appears and goes, is
  untested. It is the default source only where there is no other source or
  sink; the microphone then ends with a clear error. A filter between the
  virtual microphone and the microphone capture is not detected.
- Linux system sound (D54): only front left, front right, mono and front
  center are linked, so a surround stream loses its other channels. Not left
  out: an application that records `wsf`'s sound (a monitor, the virtual
  microphone) and plays it back itself without a link group, and a chain
  linked by hand through clients without one. A stream that becomes
  downstream of `wsf` keeps its links for one turn of PipeWire's loop; a
  link that fails after it was made is not retried. Sandboxed packages, and
  desktop session managers other than WirePlumber 0.5, are untested.
- macOS virtual microphone (D56): on the test Mac `coreaudiod` loads the plug-in
  signed with the project's certificate, and Slack lists and records the device
  (2026-12-22). Open: other macOS versions (a report says `amfid` rejects ad hoc
  signed HAL plug-ins on macOS 15), other call apps, Update and Remove, and
  whether its clock and ring stay free of gaps in a long call. Any local
  application can read and write the device, as with any virtual cable.
- Asked by the review of the adapters, open until real use shows it: which
  program macOS names in its prompts when the app starts `wsf service`
  through launchd; the units of WASAPI's device position under process loopback;
  whether PipeWire can still run a call queued on its loop while a stream is
  torn down.
- macOS: whether the HAL dispatches a listener block after
  `AudioObjectRemovePropertyListenerBlock` has returned is not documented;
  the teardown drains the queue after removing them, and each block holds
  the stream's state, so a late one is harmless. Type-checked only.

## Review of the audio code (2026-12-20)

Two reviews with fresh eyes: one of the core (87eb612), one of the adapters
(12d1fce). Neither found a memory-safety defect or a way for the adapters to
record `wsf`'s own sound. Fixed after them, each with a test that failed
before the fix where a pure part exists; the macOS code is type-checked
only:

- A capture that paused, or a jump of the frame numbers, kept every frame late
  for minutes (until the drift correction's 0.5 % closed the distance), and a
  single frame far ahead dropped everything held. The jitter buffer now
  starts again from a run of 30 frames out of line (D49, point 4). Simulated
  minute: a capture that stops 500 ms and numbers on, and numbers that jump
  back or ahead by 1000: within a frame of the target 320 to 330 ms after,
  within 3 ms from 3 s after, no late or dropped frame from then on. The old
  buffer was 30 ms off 3 s after the pause and the jump back, 5 ms after the
  jump ahead, and
  dropped 99,979 frames for one frame far ahead in a unit test.
- An output that failed between opening and the stream's subscription to
  failures went unnoticed, and the stream played into a dead output. The
  failure count when the output opened is now compared. Test: an output that
  fails while it opens ends its stream, and the next plays (timed out
  before).
- A peer that floods held the shared mixer lock (each datagram sorted 400
  values under it). Now at most 200 datagrams a second of a stream pass, 100
  at once, before the lock, and the target is computed at most every 100 ms
  without allocating. Test: a source at its rate with a 500 ms stall loses
  nothing; 10,000 at once give 100; a datagram every millisecond for 10 s
  gives about 2000.
- Opus: only CELT 10 ms configurations pass the TOC check (D48), and the
  damaged-packet test puts random bytes behind each of them. A panic in the
  decoder is caught on the output's thread; the frame is concealed and the
  track gets a new decoder. Test: a decoder that panics mid-stream; the tone
  plays on (the test's panic ended it before).
- Counters saturate instead of wrapping or overflowing (jitter buffer,
  sender, the device position in the silence arithmetic, where a test
  overflowed before).
- Two requests for the same peer and source that arrive at once could both
  pass the check for an existing stream; the check is repeated under the
  lock that inserts. No test: the race cannot be forced without a hook in the
  node.
- The resampler's table (16,448 taps) was built on the output's thread under
  the mixer's lock when a stream started. Tables are now built once per pair
  of rates and kept, the output's callback asks for its table before it takes
  the lock, and the window's Bessel term is computed once per table.
- `layout.json` listens edited by hand are bounded on load: the first of
  each peer and source, at most 16, volume at most 100. Test with a
  hand-written file; each of the three bounds removed failed it.
- `TooMany` is now tested: four peers ask for both sources while their
  captures wait, and a fifth is refused (with the limit off by one, it got no
  answer).
- Panics in the audio callbacks: PipeWire's `process` and `state_changed`
  (a panic there ended the service at the C boundary), the Windows stream's
  thread (it died, and a dead output stayed) and the thread that hands on a
  capture now catch it and end the stream as a failure, as macOS did. Tests
  for the Windows thread and the hand-off thread failed before.
- macOS: a change of the device's nominal rate or stream format (a Bluetooth
  profile switch, Audio MIDI Setup) ends the stream, which reopens at the new
  rate; it played at the wrong speed before.
- macOS: the capture's IOProc allocated a list per cycle and waited for a
  lock that the encoding thread held. It now copies the first stream's
  samples into a ring without a lock or an allocation (`steady.rs`, also on
  Linux), and the output's IOProc fills the HAL's buffer directly. Tests of
  the ring: every sample through in order; silence while nothing comes.
- macOS: only the first stream of a device is used, an output silences the
  others, and more than 32 channels are refused when the stream opens; other
  layouts gave silence or stalled.
- macOS: a tap is refused when Core Audio gives no process object for `wsf`,
  which would have left out nobody.
- macOS: the device listener catches panics. Its teardown is the open problem
  above.
- Linux: a chunk marked empty is silence of its length, and a chunk's offset
  counts modulo the buffer. Test: both cases; each fix removed failed it.
- Docs: one capture per stream (SECURITY.md said one per source); macOS does
  not follow a change of the default device either (D50); a default input
  that is a loopback device records what `wsf` plays (SECURITY.md).
- `scripts/linux-pipewire-test.sh` runs the sound test only with exactly the
  config's two nodes and no module that reaches beyond the daemon, not only
  without devices; what makes no object in the daemon stays unseen.

A third review with fresh eyes (2026-12-20) of passes 1 to 3 found no
memory-safety defect. Fixed after it; the macOS code is type-checked only:

- The echo guard's source side refused whenever a listen of the peer's
  microphone was stored, so once both devices stored one (B played A's
  microphone, A added a listen that waited, the stream dropped), each
  refused the other for good. Now it refuses only for a listen that plays,
  or one that asks at that moment from the lower device ID; a waiting one
  gives way (D53). Tests: the rule's table; two stored listens of which
  exactly one plays; one direction playing again after the listener
  restarts. Both loopback tests timed out with the old rule.
- Unpairing a device whose sound waited for the virtual microphone left the
  virtual microphone open until the node stopped; unpairing now releases it
  as `unlisten` does. Test: it closes after the unpair (timed out before).
- A peer that flooded feedback took the encoder's lock for each datagram;
  the source now lets one report per 50 ms through before the lock. Test:
  10,000 at once give one, one a millisecond gives about 20 a second.
- macOS: an output's IOProc also ran the device's input streams, so playing
  into the virtual microphone or a headset started recording (a prompt, the
  orange dot); each IOProc now runs only its own scope's streams. A restart
  of `coreaudiod` (which Install, Update and Remove cause) went unnoticed;
  it now fails the stream, which opens again. After a first failure an
  IOProc formats and locks nothing, and the output's fill takes no lock.
- Linux: an output could allocate on PipeWire's real-time thread; samples
  are reserved for 8192 frames when a stream opens and an output gives at
  most that many. Test: a larger request gets 8192 (it got all before).
- macOS plug-in: the installed bundle kept the owner of the app's copy; the
  install now makes it `root:wheel` and writable by no one else. Test: the
  command. The clock's seed was constant; it grows with each new time line.
  Test: the model's start of IO.
- Each fix was broken once after its tests passed and a test failed
  (`evidence/repairs-mutations.txt` in the job folder).

## Updater (R2) status (2026-12-18)

Passes 1, 2a, 3 and 2b of R2 ([ROADMAP.md](ROADMAP.md), D41): the trust core and the
report, minisign signing, `latest.json` and the sign and verify jobs, then the
install steps, `wsf update` installing and the app's Updates card, and the
macOS certificate signing job. Nothing is signed or installed yet.

| Item | Status |
|---|---|
| Trust core (`crates/wsf-update`: feed, version decision, install kind, release file per kind and target, redirects, caps, signature checks, download) | Implemented; compiled and tested on Windows. 13 unit tests, without network: plain versions and file names, the version decision, the feed's shapes and each cap (64 KiB, 1 KiB per signature, 8 KiB of notes, the day), every refusal of the signature check against fixtures made with minisign 0.12 and throwaway keys (another key, another version's and another format's name, minisign's default comment, a comment with control and bidi characters, the legacy form, changed bytes, a changed comment), a download that returns only checked bytes and asks nothing without a key or a signature entry, the redirect chain GitHub answered on 2026-12-18 and each refused host and form, the marker lookup order and unknown words, the file of every kind on every target, and that each file the updater asks for is one the release tool publishes. The HTTPS client's 3 tests run against a plain HTTP server on 127.0.0.1 (a body at the cap and one byte over, a redirect returned unfollowed) and check that plain HTTP is refused before connecting. Until 2026-12-18 the built-in key was empty, so every file was refused; the release key is built in since. Not compiled for Linux or macOS in this pass |
| `wsf update [--check] [--json]` | Implemented; tested on Windows. Run once from a debug build on the test PC on 2026-12-18 against GitHub: it followed the redirect for 0.1.0's missing `latest.json` and printed "No update information yet" and "not installed from a release", with exit code 0, as text and as JSON. In pass 1 it installed nothing (pass 3 below) |
| Signing and the feed (pass 2a: `xtask sign`, `xtask feed`, `check-assets` with 19 files) | Implemented; tested on Windows and in WSL (Ubuntu 26.04), where the updater's 17 unit tests pass too. 7 new or changed release-tool tests: the 19 files and each missing or stray one, the feed's UTC time, minisign's arguments with `file:<asset>`, signing refused without the password, with an asset missing, without the key and without minisign on `PATH` (nothing written), signing through a stand-in minisign that records each call and the password on its standard input and stops at its first failure (unix only, run in WSL), and the feed written as `feed_json` with the notes and every signature, or not at all when one is missing; one more updater test reads the release tool's feed back. 12 rules broken one at a time in a scratch copy, each made a test fail. Rehearsed in WSL with minisign 0.12 and a throwaway key on 9 stand-in files named as 0.1.0's assets: `sign`, `feed` and `check-assets` passed (19 files, `minisign -V` accepted a signature); `sign` without the password, with a wrong one (minisign's "Wrong password for that key", no signature written), with an asset missing and with no minisign on `PATH` each refused |
| Sign and verify jobs, the release job's conditions | Implemented in `.github/workflows/release.yml`; actionlint 1.7.12 passes (without shellcheck). Never run on GitHub. The macOS signing job is not built (D41, decision 8) |
| The verify job's test (`crates/wsf-update/tests/release_assets.rs`) | Implemented. With the empty built-in key it fails ("no signing key is built into this copy"). With the throwaway key put into `PUBLIC_KEY` of a scratch copy only, it passed on the rehearsed release and failed on each break: a changed byte and swapped `.minisig` files ("does not match its signature"), another key ("signed by another key"), another file's name and another version's name in the comment ("the signature is for ..."), another version in `latest.json`, a missing and an extra file ("signatures and the release files differ"), and a legacy signature. It also requires the 19 files as `check-assets` does: a release without the `.dmg` and its signature, which no copy updates from, fails it with "missing" (checked on 2026-12-18 with stand-ins) |
| The release key, the macOS certificate and their four secrets | The key made by hand on 2026-12-19 in WSL with a password typed at minisign's prompt (key id D422220B8C9CB51D) and built into `PUBLIC_KEY`; it replaced a first key of 2026-12-18 with a random password before any release used it. The macOS certificate's `.p12` exported again the same day with a password typed by hand. Environment `release` created on 2026-12-18 with `main` only; `WSF_SIGNING_KEY` and `WSF_MAC_CERTIFICATE` added from the files, both passwords typed into `gh secret set` by hand; all four secrets are in `release` and none at repository level. A rehearsal in WSL on 2026-12-18 signed 9 stand-in files with the first key and passed the verify job's test; the current key has signed nothing yet, since its password is known only to whoever typed it. Never used by a release run yet |
| Reviews with fresh eyes (2026-12-18) | Three, of everything that signs, downloads or replaces files: passes 1 to 3, the macOS signing, then the fixes. None found a way to install an unsigned, older or foreign file. Fixed after them: the relaunched app keeps its options and gets its home as an absolute `--home`; tar runs with `PATH=/usr/bin:/bin`; only an archive's own folder (`workstation-fabric-<version>-<target>`) is updated; download and unpack folders are made new; the AppImage is synced before its rename; the verify job fails unless its test ran; each re-signed macOS asset must hold what it held before; Apple's tools by absolute path while the certificate is present; the designated requirement must be exactly the identifier and the certificate; the keychain must be gone before the packaged programs run; no AppleDouble entries in Mac tarballs. Known limit: a new app that does not start leaves the old app with the new service |
| Release 0.1.1, the first with the updater | Prepared on 2026-12-19 on `development`: `cargo update` (async-io, block-buffer, cc, mdns-sd, zbus), the version bumped with `xtask version 0.1.1`, `scripts/check.sh` on Windows, the Linux gate in WSL, the macOS type-check. The macOS signing steps were checked on the Mac (macOS 27.2.1) on 2026-12-20 with a throwaway certificate and no clicks: OpenSSL 3's `.p12` imports, codesign signs with the untrusted certificate, `codesign --verify --strict` passes once the certificate is in no keychain, `tar --no-mac-metadata` writes no AppleDouble entries with owner 0, and `hdiutil create`, `attach` and `detach` work (macOS 27 calls them deprecated). codesign printed the nested CLI's requirement as `identifier wsf and certificate leaf = H"..."`, without quotes, which the check refused; fixed before the release |
| Release 0.1.1 published (2026-12-20) | Run 50585306371 on commit `1bbbfbe`, started by `git push origin development:main`, published `v0.1.1` as the latest release with 19 files: every job passed (plan 15 s, builds macOS 6:19, Linux ARM 3:02, Linux 9:16, Windows 10:35, sign for macOS 0:48, sign 0:49, verify 1:00, release 0:26). Two runs before it published nothing: run 50583194714 failed first on the known flaky Windows video test and, re-run, in `sign-macos`, which took the `.dmg` for the `.app.tar.gz` (fixed in `1bbbfbe`, which also copies a disk image without its system entries). Checked afterwards on the test PC: `latest.json` names 0.1.1 and holds ten signatures; the setup and the `.app.tar.gz` verify with Ubuntu's `minisign -V` and the release key, each with the trusted comment `file:<its name>`; every entry of the `.app.tar.gz` is owned by 0, none an AppleDouble entry; a 0.1.1 development build ran `wsf update --check` against the real feed: up to date, and "not installed from a release". No install step has run on a real install yet; the first can update 0.1.1 to the next release |
| 0.1.1 installed on the test PC (2026-12-20) | The published setup (SHA-256 `58834610…`) installed silently (`/S`) for the current user into `%LOCALAPPDATA%\Workstation Fabric`: both programs print 0.1.1, the marker holds `nsis`, the folder was added once to the user's `Path` with the old value kept, Start-menu and desktop shortcuts and the uninstall entry exist, no sign-in entry. The installed `wsf update --check` and `--json` report "Windows setup", up to date, nothing unavailable. The setup run again (`/S /NS`, as the updater runs it but silent) while the installed `wsf service` ran on a scratch home bound to 127.0.0.1: `wsf.exe` could not be opened for writing before, the setup's own stop shut the service down through its control channel, and the setup ended with code 0 in 2 s. The installed app, started against that service on the second monitor, opened, held its app lock, showed "Installed as Windows setup" on the Settings page, and its Check for updates said "Up to date: this is the latest release" (clicks sent as window messages, the real mouse untouched). Not tried: an update itself (needs a newer release) and the setup's `/R` |
| Release 0.2.0 | Prepared on 2026-12-21 on `development`: `cargo update` without tokio 1.55.0 and cipher 0.5.3 (both days or hours old, no advisory asks for them), the version bumped with `xtask version 0.2.0`, the notes shortened, `scripts/check.sh` on Windows, the Linux gate in WSL and the macOS type-check. The macOS code added since 0.1.1 has only been type-checked; the release run is its first real build |
| Release 0.2.0 published (2026-12-22 UTC) | Run 50938154755 on commit `febabcd` published `v0.2.0` as the latest release with 19 files. Tests on the macOS runner: 585 passed, 8 ignored, the first real build of the macOS code added since 0.1.1. The first attempt built everything (Linux ARM 7:27, Linux 16:39, macOS 17:44, Windows 20:35), then `sign-macos` got no runner for 15 minutes ("The job was not acquired by Runner of type hosted", a capacity limit at GitHub) and was cancelled; `gh run rerun --failed` ran it and the rest in about 3 minutes. Checked afterwards on the test PC: the setup, the `.dmg` and the `.app.tar.gz` verify with `minisign -V` and the release key, each with the trusted comment `file:<its name>`; the bundle says 0.2.0; the installed 0.1.1 ran `wsf update --check --json` and reported 0.2.0 as newer with the setup to download. Neither the update nor a fresh install has run yet |
| Release 0.3.0 | Prepared on 2026-12-22 on `development`: no `cargo update`, since the three newer crates were hours to two days old and no advisory asks for them (tokio 1.55.0, rustix 1.1.7, cipher 0.5.3); the version bumped with `xtask version 0.3.0`, the notes shortened, `scripts/check.sh` on Windows, the Linux gate in WSL and the macOS type-check. The macOS code of the clipboard (D75) and of the new window (D78, D79) has only been type-checked; the release run is its first real build. The new window has not been opened on a desktop. The first run, 50985593379 on `f7f2842`, published nothing: its Linux job failed in nine window tests of `wsf-app`, which look for elements by the bounds GPUI records only in debug builds, while the workflow tests with `--release`. `scripts/check.sh` tests a debug build and had passed. Those nine are now ignored in release builds and run in `scripts/check.sh`. The second run, 50989749214 on `b479eed`, passed on Linux, Linux ARM and Windows and got no macOS runner for its first two attempts. On the third, `the_pointer_controls_the_peer_through_the_picture` timed out waiting for control; it passed on the fourth, and 1,343 runs crowded onto two processors in WSL did not repeat it, so its cause is open. The fourth failed in the pasteboard test of D75, on its first run on a Mac: most likely because a file URL spells the é of a path as two characters. The test now compares the files that the paths open |
| Release 0.3.0 published (2026-12-22) | Run 51003148332 on commit `072e083` published `v0.3.0` as the latest release with 19 files, every job on its first attempt (plan 0:20, Linux ARM 6:06, macOS 17:44, Linux 18:42, Windows 22:19, sign for macOS 1:01, sign 1:12, verify 0:44, release 0:28). Tests on the macOS runner: 634 passed, 17 ignored, the first real build of the macOS code of D75, D78 and D79; the pasteboard test passed. Checked afterwards on the test PC: the setup, the `.dmg` and the `.app.tar.gz` verify with `minisign -V` and the release key, each with the trusted comment `file:<its name>`; the bundle says 0.3.0; the installed 0.2.0 ran `wsf update --check --json` and reported 0.3.0 as newer with the setup to download. Neither the update nor a fresh install has run yet |
| Release 0.4.0 | Prepared on 2026-12-22 on `development`: no `cargo update`, for the reason given for 0.3.0 the same day (tokio 1.55.0, rustix 1.1.7 and cipher 0.5.3 are out for hours to two days, no advisory); the version bumped with `xtask version 0.4.0`, the notes shortened, `scripts/check.sh` on Windows, the Linux gate and the private compositor and PipeWire tests in WSL, the tests in release mode on both, the macOS type-check and a clippy run for ARM Linux. The first release with 11 packages and 23 files |
| Release 0.4.0 published (2026-12-22) | Run 51086271529 on commit `f0fcbc4` published `v0.4.0` as the latest release with 23 files. Builds on the first attempt (plan 0:19, Linux ARM 7:38, Linux 17:05, Windows 18:08, macOS 18:21), tests passed: Linux 695, Windows 694, macOS 654, Linux ARM 632. The macOS signing job got no runner four times, each cancelled by GitHub after 15 minutes ("not acquired by Runner"); the fifth attempt, about 1 h 20 min later, signed (0:57), then sign 0:58, verify 0:33, release 0:38. Checked afterwards: the published Arch package, installed with `pacman -U` on Arch with Hyprland in a virtual machine, opened its window, and its `wsf update --check` said it is the latest; an installed copy on Windows reported 0.4.0 as newer. No update was run, and nothing else was installed |
| Release 0.5.0 | Prepared on 2026-12-22 on `development`: no `cargo update`, for the reason given for 0.3.0 the same day (tokio 1.55.0, rustix 1.1.7 and cipher 0.5.3, no advisory); the version bumped with `xtask version 0.5.0`, the notes shortened, `scripts/check.sh` on Windows, the Linux gate and the private compositor and PipeWire tests in WSL, the tests in release mode on both, the macOS type-check and a clippy run for ARM Linux. The macOS code of waking and staying awake has only been type-checked; the release run is its first real build |
| Release 0.5.0 published (2026-12-22) | Run 51167947554 on commit `12af407` published `v0.5.0` as the latest release with 23 files. Linux ARM (6:58), Linux (21:12) and Windows (32:24) built on the first attempt; the macOS build got no runner for 15 minutes and built on the second (21:41), where `sign-macos` got none; the third attempt signed (1:05), then sign 0:50, verify 0:45, release 0:31. Tests passed: Windows 707, Linux 706, macOS 665, Linux ARM 639. It was the first real build of the macOS code of waking and staying awake (D84), which has still not been used on a Mac. Checked afterwards on the test PC: all 11 packages verify with `minisign -V` and the release key, each with the trusted comment `file:<its name>`; the bundle says 0.5.0; both programs of the Windows zip print 0.5.0; the installed 0.3.0 ran `wsf update --check --json` and reported 0.5.0 as newer with the setup to download. No update was run and nothing was installed |
| Release 0.6.0 | Prepared on 2026-12-23 on `development`: the README brought up to date and its two pictures drawn again; no `cargo update`, for the reason given for 0.3.0 (tokio 1.55.0, rustix 1.1.7, cipher 0.5.3, thiserror 2.0.22 and uuid 1.30.0 are new, no advisory); the version bumped with `xtask version 0.6.0`, the notes shortened, `scripts/check.sh` on Windows, the Linux gate and the private compositor and PipeWire tests in WSL, the tests in release mode on both, the macOS type-check and a clippy run for ARM Linux. The macOS code of the camera (D87), of wake-on-LAN and of the notifications has only been type-checked; the release run is its first real build |
| Release 0.6.0 published (2026-12-23) | Run 51262855303 on commit `08621b3` published `v0.6.0` as the latest release with 23 files. Two runs before it published nothing, each for a fault in a test. Run 51253059717 on `725452c`: `two_displays_of_one_peer_on_two_monitors` timed out on Linux. Its two fake captures shared a lock that each held while it waited for its next picture; in 4 s the slower display showed 96 to 219 pictures, and 238 to 240 since that is fixed. The complete starvation of that run was not reproduced on the test PC. Run 51258944349 on `7cc7271`: a demo test on Windows waited for "pairing succeeded" before "connected", which are printed in any order; with the first printed late on purpose three tests failed, and none since the fix. In the third run Linux ARM (8:12), Linux (17:02), macOS (20:05) and Windows (25:36) built; GitHub had no macOS runner three times, so the fourth attempt signed (0:57), then sign 0:57, verify 0:33, release 0:25. Tests passed: Linux 756, Windows 754, macOS 710, Linux ARM 686. It was the first real build of the macOS code of the camera, wake-on-LAN and the notifications, none of which has been used on a Mac. Checked afterwards on the test PC: all 11 packages verify with `minisign -V` and the release key, each with the trusted comment `file:<its name>`; the bundle says 0.6.0; both programs of the Windows zip print 0.6.0; the installed 0.5.0 ran `wsf update --check --json` and reported 0.6.0 as newer with the setup to download. No update was run and nothing was installed |
| macOS certificate signing (pass 2b: `xtask mac-sign`, `xtask mac-check`, the `sign-macos` job) | Implemented; type-checked for macOS (`scripts/macos-typecheck/run.sh`), which is not compiled, and its pure parts tested on Windows and in WSL: the three macOS assets, the inside-out signing order (the bundle's `wsf`, the bundle, the archive's `wsf`), each `codesign` argument list (`--keychain`, `--timestamp=none`, the certificate, `--identifier wsf`), `tar` with owner 0, `hdiutil attach` and `create` (volume "Workstation Fabric", as cargo-packager names it), the requirement check (the certificate as leaf or root in either case; a `cdhash`, another or a second hash, a subject name alone and no requirement refused) and the owner check on bsdtar and GNU tar listings. 17 rules broken one at a time in a scratch copy, each made a test fail. The job passes actionlint 1.7.12 (without shellcheck). Nothing of it has run: `codesign`, `hdiutil`, `ditto` and `security` exist only on a Mac, so the job first runs on GitHub with the next release; whether grants survive an update and what the first open of a downloaded copy shows are unverified until the first update between two releases |
| Install steps (pass 3: `wsf_update::install`, `prepare` and `apply`) | Implemented; compiled and tested in simulation on Windows and in WSL (Ubuntu 26.04), where the unix-only parts ran (a planted link at the AppImage's temporary name, permissions kept, the 0700 download folder). 12 tests on temporary folders, without network and without running an installer: each program's arguments (`/P /NS`, `/R` only from the app, absolute `tar` with `--no-same-owner`, the relaunch of each kind and target, none on ARM Linux), relative programs refused by `run` and `start`, the swap with each of its five renames failing and every file put back (on Windows also a `.old` still in use), the AppImage rules, the bundle and archive folders found from the program, each archive's required files against the release tool's lists, the downloads folder, nothing asked before the place is found or without a key or signature, nothing written when the download fails its check, an archive unpacked by the system's `tar` (also on Windows with `System32\tar.exe`) and a failed unpack leaving no folder, the archive and bundle replacements, and dropping a prepared file removing its folder. 34 rules of the install steps, the CLI's consent, the app lock and the card broken one at a time in a scratch copy in WSL, each made a test fail; one of them (an unchecked bundle place) at first only on a Mac, until the test checked each kind with its own target. No install step has run on a real install, and the setup has never run as an update |
| `wsf update [--check] [--yes] [--json]` installing | Implemented; compiled and its consent rules unit-tested (only `--yes` or a clear yes on a terminal; `--json` and no terminal never ask). The refusal while the app is open, the service stop and the install itself have not run: the only release has no feed |
| The app's Updates card, the service stop for an update | Implemented; compiled on Windows and in WSL, type-checked for macOS. The card's texts are unit-tested (before a check, checking, each answer, installable, installing with the buttons disabled, a failure, the `.deb` notice, a copy without the key). Rendered offscreen in WSL in three states (installable, `.deb`, no update information), light and dark. The app was not started: the buttons, the bridge's `StopForUpdate`, the refused Quit and the relaunch have never run |

## Release pipeline (R1) status (2026-12-18)

Passes A and B of R1 ([ROADMAP.md](ROADMAP.md), D40): the pipeline after
steward's, then "Start when I sign in". 0.1.0 was published with it on
2026-12-18; the rows below were written before that run, the last one after.
Logs of the local runs were kept outside the repository.

| Item | Status |
|---|---|
| Release tool (`crates/xtask`: version, notes, plan, package, installers, check-assets, icons) | Implemented, std-only (`cargo tree -p xtask -e normal` lists only `xtask`). 25 tests of its rules pass on Windows and in WSL (Ubuntu 26.04). Mutation pass in a throwaway copy: 109 rules broken one at a time, 107 made a test fail; the 2 others cannot change a result (a draft flag ending in a carriage return, which `lines()` already strips, and a version equal to the newest release, which the existing-release rule stops first). Four of the 107 were caught only after tests were added for them: a `+` in a version, `set_version` given a non-x.y.z, a marker deeper than where the programs look, and the 512-pixel icon |
| Release workflow (plan, build per target, release) | Implemented; actionlint 1.7.12 passes (without shellcheck, which is not installed on the test PC). Never run on GitHub |
| Plan against the repository | Run read-only on the test PC at `ec35386` with this change: it stopped with "CHANGELOG.md has no section for 0.1.0", as it must before the bump; `--branch development` gave "Only main publishes releases". In a throwaway clone after `xtask version 0.1.0` (only `CHANGELOG.md` changed; a second `version 0.1.0` was refused): publish 0.1.0, `tagged=false`; then the workflow's tag step made an annotated tag by `github-actions[bot]`, never pushed, and with the clone as its own remote the plan said publish with `tagged=true`; the tag at another commit and a lightweight tag each gave none with their reason |
| Windows packages (`x86_64-pc-windows-msvc`) | Rehearsed on the test PC, unpack-only, with the NSIS cache checked equal to the pinned files: release build 8 min 47 s; `package` made the zip (8.7 MB) and `installers` the setup (7.7 MB) in 20 s, no tool downloaded. The unpacked zip and setup each held both programs, the licenses, the notices and their marker (`archive`, `nsis`); `wsf --version` and `wsf-app --version` printed `wsf 0.1.0` and `wsf-app 0.1.0` from both. The setup's uninstaller carries the stop code (its `nsExec` plugin is in it). Never installed |
| Service stop in the setup | The NSIS macro, compiled with the pinned NSIS against a stand-in `wsf.exe` in a scratch folder (nothing installed, no registry change): no `wsf.exe` 0 ms; no service 0.2 s; a service that exits 3 s after the request 3.2 s, then the file was free; a service that does not stop gave up after 9.9 s with the file still in use. Not run with the real `wsf service`, the real setup or its uninstaller |
| Linux packages (`x86_64-unknown-linux-gnu`) | Rehearsed in WSL (Ubuntu 26.04), unpack-only, after the pin step (all four sums matched): release build 2 min 26 s (warm cache); the archive (16.0 MB), the `.deb` (16.0 MB) and the AppImage (15.8 MB) in 15 s, no tool downloaded. Each held both programs, the licenses, the notices and its marker (`archive`, `deb`, `appimage`) where both programs find it; both `--version` lines were right from each. The `.deb`'s fields read back as written. `wsf-app` links libxcb, libxkbcommon, libxkbcommon-x11, libgcc_s, libm and libc; `wsf` only libgcc_s, libm and libc. Built on 26.04, `wsf-app` needs glibc 2.43 and `wsf` 2.34; the 2.39 of the `.deb` assumes the `ubuntu-24.04` build, which has not run. Never installed |
| Linux ARM and macOS packages | Not built: only their runners can. The macOS archive's signing order (`wsf` in the bundle first) and the `.dmg` and `.app.tar.gz` checks are untested |
| `check-assets` | On the 5 real files above and 4 empty stand-ins for the ARM and macOS assets: accepted; a stray `SHA256SUMS` and a missing `.dmg` each refused |
| Icons | `crates/wsf-app/icons`, the tray's drawing at 16 to 1024 pixels: two leaning screens joined by a ribbon that turns over, on a dark rounded square (2026-12-20). The macOS menu bar gets a template of it at 32 pixels; the tray has a simpler drawing of its own since 2026-12-21, which is also the 16 and 24 pixel image in `png/` and the `.ico`. The `.deb` installs them as hicolor icons; the setup and the macOS app use the `.ico` and `.icns`. Checked as images at every size; the new icon has not been seen in a tray, the menu bar, an installer or a Linux desktop yet |
| Start when I sign in (pass B) | Implemented: the Settings switch "Start when I sign in", "Runs in the tray.", off until the user turns it on, read from the OS at app start and after each change, a failure shown under the switch; `wsf_platform::autostart` writes the per-user entry (the Run value on Windows, a LaunchAgent on macOS, an autostart desktop entry on Linux, the AppImage file when the app runs from one), since 2026-12-21 with `--tray`. The switch has never been clicked: the app was not started for this pass. Windows: `scripts/check.sh` passed (a first run failed once in a Windows video test this change does not touch, which then passed three times alone and in the full rerun); the round-trip test wrote, read and removed the value under a scratch subkey of `HKCU\Software` and deleted the subkey; afterwards no scratch key was left and the real Run key had no `Workstation Fabric` value. The texts are tested against the specifications (the quoted Run value, the plist with its XML escapes, the `Exec` quoting of the Desktop Entry specification, the AppImage rule, the XDG folder). Linux (WSL, Ubuntu 26.04): clippy, these tests and the app's model tests passed, the release build too; the desktop entry and LaunchAgent round trips ran in temporary folders, and `~/.config/autostart` still did not exist afterwards. macOS: type-checked only (`scripts/macos-typecheck/run.sh`, both targets). The setup with the uninstaller's `un.RemoveSignIn` section was built again on the test PC and its checks passed; that section, compiled alone against a scratch key, removed the value without `/P` and kept it with `/P`. Never installed or uninstalled |
| Third-party license texts | `THIRD_PARTY_LICENSES.md`, made by cargo-about 0.9.3 offline from `Cargo.lock` for the four targets (638 crate entries, 437 KB), is in every archive and installer and required by their checks. Made on the test PC and in WSL (Ubuntu 26.04) with the pinned Linux binary: byte-identical. `scripts/check.sh` and the Linux build job make it again and fail when it differs. The packages were not rebuilt with it on the test PC; the xtask tests cover the file lists |
| First release, 0.1.0 (2026-12-18) | Published by the release workflow on GitHub's runners with all 9 assets, an annotated tag `v0.1.0` at the built commit (`824244a`) and the brief notes, as the latest release. Three attempts: the first failed on Windows, whose runner could not reach github.com while it downloaded the pinned NSIS (every Windows test had passed), and on macOS, where `packet_loss_does_not_reach_the_decoder` showed 163 of its 200 frames within the 15 s wait with no loss reaching the decoder; the test now waits for ten dropped packets and ten more frames instead. The second stopped at the plan, GitHub answering 503 to the checkout three times; its re-run passed every job: Linux (fmt, cargo deny, the license file check, clippy, tests, the archive, `.deb` and AppImage), ARM Linux (clippy and tests without the app, the archive), Windows (clippy, tests including the Windows video test, the zip and the setup) and macOS (clippy, tests, the archive, `.dmg` and `.app.tar.gz`, each unpacked and checked, signatures verified with `codesign --verify --strict`). The published Linux programs need glibc 2.39 (`wsf-app`) and 2.34 (`wsf`), measured on the downloaded archive. Nothing has been installed from it on any machine yet |
| Open after the first release | No setup, `.deb`, AppImage or `.dmg` has been installed on any machine. A flaky test can fail the Windows build job: `windows::video_tests::play_shows_the_stream_and_resumes_at_a_keyframe` failed once on the test PC while another build ran (`failed` was `[0]`, frame 0 refused by the decoder, instead of `[4]`), then passed three times alone and in a full `scripts/check.sh`. Reproduced on 2026-12-18 with 24 busy loops on the test PC's 20 threads: 6 of 40 runs failed, each time because Media Foundation's H.264 decoder (software, on WARP) returned no picture for the first keyframe right after its input, so `MfDecoder` called frame 0 undecodable. Without load it passed every time. The same can happen in the viewer: a stream's first frame then counts as lost and costs a refresh. Fixed on 2026-12-20 (open problem 8 below, D42) |

## Phase 5 status (2026-12-17)

| Item | Status |
|---|---|
| Toolkit trial (D11) | Done: GPUI chosen. Trial apps tested on the Windows PC (tray menu, two windows on monitor 2 without focus, accessibility tree, idle CPU), compiled on Linux, type-checked for macOS with a stand-in shader file. Screen readers, the macOS menu bar and the Linux tray not tried |
| Background service and local control channel (5a, D37) | Implemented. Windows: tested in simulation: unit tests over in-memory pipes (hello first and version check, a line of exactly 1 MiB read and one byte more refused, bad JSON closing only that client, `raise` relayed), two clients of one service with a node on 127.0.0.1 (a `run "allow ... clipboard"` from one gives the other `changed` and the new permission), a stale pairing answer refused with two nodes on 127.0.0.1, the named pipe (a second first instance fails, a client of the same user passes the SID check), and the console demo test (`wsf service`, then `wsf console status` and `shutdown`). A scripted run on the PC paired two hidden services on 127.0.0.1 through two interactive `wsf console` clients (both showed the same code, both answered `y` over the channel, `pairing succeeded`); after both consoles quit, `wsf console peers` still showed the session connected. Linux (WSL, Ubuntu 26.04): tested in simulation: `scripts/check.sh` passed up to the release build, including the socket test (mode 0600, a client of the same user connects), the two service tests and the console demo test; `cargo deny` was not run there. macOS: type-checked only. Unanswered pairing prompts expire after 120 s (not covered by a test). No client of another user has been tried on any OS |
| App window, tray and menu bar (5b, D38) | Slice B1 implemented: `wsf-app` with the tray (Windows, Linux) or menu bar (macOS), the main window with the left rail, the Devices page with pairing, the Settings page and the pairing dialog; it starts `wsf service` when none runs and allows one app per home. Windows: compiled, and the 10 unit tests of what it shows pass (console lines with full IDs and the right verb, permission checks and what they send, Control only while local capture runs, Show on monitor only for an online device with a local viewer, Stop showing for the monitor that shows it, the online count, list order, the code in groups of three, settings rows with a pending restart). Linux (WSL, Ubuntu 26.04): compiled. macOS: type-checked with a stand-in shader file. On the PC (release build, scratch home, two services on 127.0.0.1 with synthetic displays): the window opened on monitor 2 (focus not checked), idle CPU with the window open was 0.96 % of one core in one 60 s sample (57.8 MB), the UI Automation tree had the rail as tabs, the device as a list item, buttons with Invoke and switches with Toggle, and toggling "Share the clipboard" through UI Automation made the service report `clipboard allowed`. The tray icon and its menu were not used, no screen reader has read it, and it has not run on Linux. Offscreen renders of the pages come from `examples/render_pages.rs` (Linux) |
| App pages Arrangement, Displays, Key maps, Diagnostics (5b, slice B2) | Implemented as in the mockups, every action a console line with full IDs. Arrangement: the local monitors to scale, placed devices beside their edge, the monitors that show a device, Left / Right / Above / Below / Nowhere per device, Show on and Stop showing per monitor, and the pointer sentences; no dragging (placement is chosen per device; dragging along an edge would need the topology to store an offset). Displays: the chooser (device, monitor, a new virtual display with the monitor's size or a common one, 60 / 120 / 165 Hz and sharp text, or one of the device's screens; sizes are what the display looks like, and sharp text doubles the pixels in each direction with `x2`, where the console's `x2` only doubles the scale), the displays shown here with state, configuration and counters, and those peers view; while the page shows a running display the bridge fetches a snapshot every second. Key maps: the four presets as check boxes, plain or Mac F keys with the legend, single keys with Remove. Diagnostics: abilities and OS permissions, the events with a filter in local time, Copy a report. Windows: compiled, and the 18 unit tests of the model pass; the new ones cover the canvas geometry, the pointer sentences, the chooser's `view` lines, the display rows, preset tick and untick lines down to `clear`, the `fkeys` line, Remove lines that `parse_key` accepts after the console's split at spaces, the event filter and a report without the pending pairing code. macOS: type-checked. On the PC (release build, scratch home, two services on 127.0.0.1): the window opened on monitor 2 without taking the focus (the foreground window before and after belonged to other programs), idle CPU with the window open was 0.94 % of one core in one 60 s sample (53.6 MB), the Arrangement page's UI Automation tree had the placement as a radio group (Left, Right, Above, Below, Nowhere) and Show on monitor 1 and 2, and choosing Left through UI Automation made the service report `placed left`. Displays, Key maps and Diagnostics were rendered offscreen only; nothing ran on Linux or macOS |
| App paths run on the PC, and those not run | Run on the PC on 2026-12-17 (release build, scratch homes, with clicks by hand in the tray menu): tray only, without a window, idle CPU was 0.34 % of one core in one 60 s sample (39.1 MB); a second start exited with 0 and opened the first app's window on monitor 2; in the tray menu a click ticked Share the clipboard under the device, and the trust store saved `allow_clipboard: true`; Quit closed the window and the icon. With no service running and a `service.json` that turned injection and discovery off, the app started exactly one `wsf service`, which read that file and listened on UDP `[::]:47800` (no firewall prompt was noticed), and Quit from the tray stopped the app and that service. Not run on any OS: Restart the service, the Displays chooser (not rendered either), the menu bar on macOS, the tray on Linux, any screen reader. A started service that waits for a permission dialog (the Wayland portal) is not started twice: fixed from reading the code, not run |
| Not built (mockup items) | The pill in the picture and the toasts while in control, dragging on the Arrangement canvas, "Add a key" in the window (`wsf console keymap <id> set`), editing the name and port in the window (`wsf service --name`, `--port`), per-display rate changes on a running stream. Port, `--bind` and `--peer-addr` apply only to a service started from the command line; the app starts it without flags |

## Manual tests for Phase 5a: the background service

On the PC and on the Mac, each in a terminal, with the build of the commit
under test. Nothing here hooks input, captures a screen or needs a second
machine; `--test-display` keeps the displays synthetic. Use a scratch home so
the real one stays untouched.

1. Write `{"kvm":false}` to `<scratch>/service.json`, then start it:
   `wsf --home <scratch> service --test-display --no-inject`.
   Among its first lines it prints `listening ...` and `id ...`; it reads no
   input.
2. In a second terminal: `wsf --home <scratch> console status`. It prints the
   same ID, the address and the platform, and exits with 0.
   `wsf --home <scratch> console no-such-command` prints an error and exits
   with 1 (`echo $?` on the Mac, `echo $LASTEXITCODE` in PowerShell).
3. `wsf --home <scratch> console` opens the interactive console. Type
   `peers`, `settings`, then `quit`: the console ends, the service keeps
   running (step 2 still works).
4. macOS: `ls -l <scratch>/control.sock` shows `srw-------` and your user.
   Windows: nothing to look at; the pipe has no file.
5. Another account on the same computer, if there is one: as that user, step 2
   with the same home path fails (permission denied, or no service). Note what
   it printed.
6. `wsf --home <scratch> console settings kvm on`, then `console settings`:
   `service.json: kvm on`, `in effect now: kvm off`. Set it back with
   `settings kvm off`.
7. Two machines, both with `wsf service --test-display --no-inject` (no
   scratch home needed if the real one holds the pairing): in a `wsf console`
   on one, `accept`; in a `wsf console` on the other, `pair <host:port>`. Both
   consoles print the `code ... [y/N]` line; answer `y` in both and wait for
   `pairing succeeded with`. Then close both consoles: `wsf console peers` on
   either still shows the other `connected`.
8. `wsf --home <scratch> console shutdown`. The service prints `shutting
   down` and `stopped` and exits within a few seconds; on the Mac
   `control.sock` is gone.
9. Start `wsf run` on the same home while the service runs: it refuses
   (a node is already running). Stop the service, start `wsf run`, and run
   step 2 against it: `wsf console` works with `wsf run` too.

## Manual tests for Phase 5b: the app (next hardware session)

The PC and the MacBook on the same commit of `development`, with release
builds of both binaries (`cargo build --release`), started from
`target/release`. Each part is short and optional; nothing here takes over
input unless a step says so.

### Part A: the app on each machine (5 minutes each)

1. Start `wsf-app` (PC: `target\release\wsf-app.exe`; Mac:
   `target/release/wsf-app`). Expected: a tray icon (PC, maybe under ^) or a
   menu bar icon (Mac) appears, and `wsf service` runs (Task Manager or
   Activity Monitor). The main window opens too; with `--tray` it stays closed,
   and Open Workstation Fabric in the icon's menu opens it.
2. Close the main window. The icon stays; `wsf console status` in a terminal
   still answers. Reopen the window from the icon's menu (PC: a left click on
   the icon opens it too).
3. Start `wsf-app` a second time: no second icon; the first app's window comes
   to the front.
4. Quit from the icon: the app and `wsf service` both end.
5. Mac only: which app does macOS name in Privacy & Security when the service
   asks for Input Monitoring, Accessibility and Screen Recording: `wsf`,
   `wsf-app` or Terminal? Grants made to Terminal in earlier sessions may not
   apply. Record what each list shows.
6. Mac only, if the build failed with `xcrun: error: unable to find utility
   "metal"`: build again with `--features gpui_platform/runtime_shaders` on
   the `wsf-app` crate and record whether the window draws.
7. Switch the system between light and dark: the window follows.

### Part B: pairing and permissions from the windows (5 minutes)

1. Unpair the two machines first if they are paired (Devices, the device,
   Connection details, Unpair, then Unpair again to confirm).
2. On the Mac: Devices, Pair device, Accept requests for 2 min (the countdown
   starts). On the PC: Devices, Pair device, the Mac under "On this network",
   Pair. Both windows show the same six digits in
   groups of three; accept on both. Both list the other as paired, with every
   switch off.
3. On the Mac: All permissions, turn on "Control this keyboard and mouse" and
   "Add virtual displays" for the PC. Each switch is dimmed until the service
   confirms. On the PC: the tray menu shows the Mac with Control
   and Show on monitor 2.
4. Connection details, Ping: the result line appears there.

### Part C: daily actions from the tray and the pages (15 minutes, takes over input)

Starts only when the person at the machines agrees; the emergency hotkey works
throughout.

1. PC Settings: "Control other devices from this keyboard and mouse" is on
   (the default since D72; else turn it on and Restart the service).
   Diagnostics: "Capture keyboard and mouse" says Ready.
2. PC Displays, Show display: the Mac, monitor 2, a new virtual display at
   the monitor's size and 60 Hz, Show. The Mac's virtual display appears on
   monitor 2; the page lists it with its counters under Stream details, which
   change every second.
   Moving into it controls the Mac. Stop showing ends it. Then the same with
   "Sharp text (HiDPI)" on: the desktop looks as large as before with sharper
   text, and the page names it `2560×1440 at 60 Hz, HiDPI (5120×2880
   pixels)`. If the Mac refuses the size, record what the page and the
   events say.
3. PC Arrangement: the Mac, Left. The canvas shows it left of the monitors;
   pushing the pointer past the left edge of monitor 1 controls the Mac. The
   pointer sentence says the same; Nowhere removes it, and Undo in the message
   puts it back.
4. PC Key maps: the Mac, turn on "Ctrl is Command" and choose Mac functions;
   control the Mac: Ctrl+C copies, F1 dims the screen. Turn both off: the map
   is cleared.
5. Tray, the Mac, Control: the PC's input goes to the Mac; Ctrl+Alt+Shift+F12
   takes it back. While the PC controls the Mac, the Mac's window shows
   "Desktop PC controls this Mac" with Release.
6. Tray, the Mac, Share the clipboard on both machines (Mac: its menu bar
   menu): copy on one, paste on the other.
7. PC Diagnostics, Recent events: the events of the steps above, filtered by
   Control, Displays and Network. Copy report and paste it into a text editor: no
   pairing code, no clipboard text.
8. Close every window of the app on both machines and keep a stream running
   for two minutes: it keeps running, and `wsf-app` uses no more CPU than with
   nothing streaming (nothing polls without the Displays page).

### Part D: accessibility (optional, 10 minutes)

1. PC: Narrator (Ctrl+Windows+Enter), then NVDA if installed. Tab through the
   Devices page: each control is announced with its name and role, and
   switches with their state. Record anything silent.
2. Mac: VoiceOver (Command+F5), the same walk; the menu bar menu is read.

3. Settings, Appearance: pick a theme, drag the zoom, change the accent of a
   built-in theme (a copy appears), export it and import it again. Close and
   open the app: the look is the same. Turn on reduced motion and high contrast
   in the system, go back to the window: the switches jump and the lines get
   strong.

### Part E: idle cost (optional, 3 minutes)

With the app open and nothing streaming, Task Manager (PC) or Activity Monitor
(Mac) shows `wsf-app` near 0 % CPU; after closing the window, lower still.
Record the numbers.

### Open questions for the Mac session

- Whether `<home>/control.sock` fits the 104-byte socket path limit when the
  home is under a long path (only a custom `--home` can be long; record the
  path used).
- Whether `runtime_shaders` is needed on this Mac (Part A, step 6).
- Whether the menu bar menu updates while open, or only on the next open.

### Part F: a Linux desktop (optional, 15 minutes)

Decides the egui fallback of D11 for Linux. A Linux PC or a spare disk with
KDE Plasma 6 (Wayland) and, if possible, a GNOME session with the AppIndicator
extension; an X11 session if one is installed. Release build from the same
commit.

1. Start `wsf-app` in the Wayland session. The first start of the service asks
   for the RemoteDesktop permission (the portal dialog). Answer it within a
   minute. Expected: one dialog, not two, and the app connects; if it said
   "did not answer within 10 s", press Start once more and record whether a
   second dialog appeared (there must be one service only: `pgrep -a wsf`).
2. The tray icon appears (KDE: in the system tray; GNOME: only with the
   AppIndicator extension). Its menu lists the paired devices and the same
   items as on the PC. Open, then Quit: the app and the service end.
3. The window draws, follows light and dark, and can be moved between
   monitors. Repeat steps 1 to 3 in an X11 session.
4. Orca (Super+Alt+S on GNOME; `orca` on KDE): Tab through the Devices page.
   Each control is read with its name and role; switches with their state.
   Record anything silent: silence here is a reason to fall back to egui.
5. Record which desktop, session type and versions were used.

## Second hardware session (2026-12-17)

The same PC and MacBook, both on `092b1b9`. On the Mac `scripts/check.sh`
passed (248 tests, 4 ignored) and the release build worked. Only Part A of the
plan ran, for 15 minutes; its steps 10 (network loss) and 12 (the encoder with
speed over quality) did not fit, and Parts B and C were not run. The Mac had an
external 2560x1440 monitor, through the hub, as its main display, which was
not in view at the time; the virtual display was its third screen.
So "nothing visible" below may mean that something showed on that monitor: the
volume overlay, Spotlight, the lock screen's password field. Numbers are in
[PERFORMANCE.md](PERFORMANCE.md).

| Test | Result |
|---|---|
| `ctrl-is-command`: Ctrl+A, C, V and Z in TextEdit | Worked |
| Alt+C (Control+C) in Terminal | Stopped `sleep` |
| Alt+Up (Control+Up) | Opened Mission Control: the arrow carries the Fn and keypad flags that the shortcut needs |
| Other arrows, Home, End, Page Up and Down, keypad, Ctrl+Tab | Not reported one by one; "most worked" |
| `fkeys mac`: F1 and F2 | Brightness down and up |
| `fkeys mac`: F3 | Nothing visible; Mission Control did not open |
| F4, F10 and F12, around `keymap <Mac> fkeys plain` | A short sound each, nothing visible. Which mode applied is not known: the change was sent while control was on, these keys were pressed before leaving the picture, and a volume key makes a sound too |
| F11 after the change | Showed the desktop, as a plain F11 does: the change applied from the next control |
| F7 to F9 | Not tried |
| Typing into a password field of a web page | Letters arrived |
| Locking the Mac with Alt+Ctrl+Q (Control+Command+Q) | Locked. Then no key on the Mac's own keyboard had a visible effect on the lock screen; Touch ID unlocked it. Cause not found: open problem 7 |
| The stream across the lock | ScreenCaptureKit ended the capture 33 to 59 s after the lock, which was not logged itself (error -3815, "Failed to find any displays or windows to capture"); the viewer asked again and the picture was back 1.1 s later |
| Ctrl+Alt+Del on the PC while controlling | Control ended at once (`secure screen`); Esc closed the security screen |
| Windows+L on the PC while controlling | Control ended at once (`secure screen`); the PC unlocked normally |
| Emergency hotkey | Used once, worked |
| Control through the picture | 39 times in 15 minutes: 36 ended by leaving the picture, 2 by the security screen, 1 by the hotkey; no failure |
| Power assertion on the Mac during the stream | `pmset -g assertions` listed `PreventUserIdleDisplaySleep` of `wsf`, with its name |
| Power request on the PC | Not checked (`powercfg /requests` was not run) |
| Network loss, speed over quality, Parts B and C | Not run |

### Mac probe (2026-12-17)

A throwaway Swift script on the Mac, not in the repository: a listen-only event
tap at the HID level, the MacBook's own keyboard, Karabiner-Elements on.

| Key | What the event tap saw |
|---|---|
| F1, F2 | System-defined event, subtype 8, NX keys 3 and 2 (brightness down, up) |
| F3 | Key code 0xA0 with flags 0x800100, Fn among them (Mission Control) |
| F4 | Karabiner-Elements turns it into Print Screen, which arrives as F13 (0x69); its own code was not seen |
| F5 | Key code 0xB0 with Fn (Dictation) |
| F6 | Key code 0xB2 with Fn (Do Not Disturb) |
| F7, F8, F9 | NX keys 20 (rewind), 16 (play), 19 (fast) |
| F10, F11, F12 | NX keys 7 (mute), 1 (sound down), 0 (sound up) |
| fn with F3 to F11 | Fn as a flags-changed event (key 63), then the plain F key codes |
| Left Control, Option and Command | Left Command, left Control and left Option: the tap sees Karabiner-Elements' output |

Posted by the script: Control+Up, with the Fn and keypad flags on the arrow,
opened Mission Control. Key code 0x81 posted without the Fn flag had no visible
effect, with the hidden main display as above; what 0xA0 without the flag did
was not recorded. Reading the general pasteboard
from Terminal brought no prompt or warning; its `accessBehavior` was 2 (always
allow) for Terminal.

Second probe: the script posted key events from a private-state event source
at the HID level and compared the window list before and after each. Key code
0xA0 with the Fn flag (0x800000) opened Mission Control, the same WindowManager
windows as Control+Up; 0xA0 without flags did nothing. Key codes 0x81 and 0xB1,
each with Fn, each brought up one new window owned by "Siri" (layer 23, no
name), which Escape hid; 0x81 without Fn did nothing. Nobody saw whether that
window is Spotlight's search field. `wsf` posts from a source with the HID
system state, not a private one, so this confirms the key codes and the flag,
not `wsf`'s own posting.

## First hardware session (2026-12-17)

The Windows PC (two 2560x1440 monitors, Ethernet) and a MacBook Pro (Apple
silicon, macOS 27.2.1, Wi-Fi), both built from `development` at `de35f37`.
Numbers are in [PERFORMANCE.md](PERFORMANCE.md).

| Test | Result |
|---|---|
| Build on the Mac | Worked. The result of `scripts/check.sh` was not recorded |
| `live_virtual_display` on the Mac | Passed: HEVC and H.264, 60 frames each with one keyframe, display removed |
| Viewer window alone on the PC | Passed: 355 of 360 pictures at 120 Hz on a 60 Hz monitor, focus kept |
| Discovery, pairing, reconnection after a restart | Worked, on the local address although Tailscale was running |
| Generated stream, 60 and 165 Hz | No frame dropped in 2 minutes |
| Mac's virtual display on the PC | Full screen, sharp text, normal colors, smooth, pointer visible, as seen on the PC |
| End of the view | The display left the Mac after 62 s |
| PC controls the Mac | Pointer, clicks, double and right click, dragging, scrolling, letters: good. F keys: nothing |
| Copy and paste on the Mac | With Windows+C and Windows+V only |
| Emergency hotkey | 3 of 3 |
| Control through the picture | In 9 times, out 8 times, no failure |

### Open problems

1. **F keys do nothing on the Mac.** F3 does not open Mission Control. Likely
   cause, read in the code and not tried: `MacInjector::post` sets the event's
   flags to the held modifiers alone and so removes the ones that
   `CGEventCreateKeyboardEvent` gives F keys, arrows and keypad keys
   (`SecondaryFn`, `NumericPad`). Keep those bits. The same may break Ctrl+arrow
   shortcuts. Whether a plain F3 then opens Mission Control, or needs the key
   code of that function, has to be tried.
   Changed since, type-checked only: posted key events now carry `SecondaryFn`
   on F keys, the navigation block and the arrows, and `NumericPad` on keypad
   keys and the arrows, as real ones do.
   Second session: Control+Up now opens Mission Control. With `fkeys mac`, F1
   and F2 changed the brightness, but F3 did nothing visible. A real F3 is key
   0xA0 with the Fn flag (Mac probe); `wsf` posts 0xA0 without it. Likely the
   cause, not confirmed. Changed since, type-checked only: functions sent as
   key events (Mission Control, Spotlight, Dictation, Do Not Disturb) now carry
   Fn. F5 and F6 send Dictation (0xB0) and Do Not Disturb (0xB2), as the probe
   saw. Next and previous track go out as the NX keys fast and rewind (19 and
   20), which the real F9 and F7 send. Second probe: 0xA0 posted with Fn
   opened Mission Control, and without it did nothing. Not tried through `wsf`
   yet.
2. **No key map.** Ctrl+C and Ctrl+V do not copy and paste on the Mac. The map
   must be configurable per device; [DECISIONS.md](DECISIONS.md) D21 has the
   design. Changed since: the Mac injector sends Print Screen, Scroll Lock and
   Pause as F13, F14 and F15, as macOS does with a PC keyboard (type-checked
   only). The key map is built: the console command `keymap`, one map per
   controlled peer on the controlling device, four presets (the test Mac uses
   `ctrl-is-command`) and `fkeys mac` for the Mac's top-row functions. The map
   is unit-tested and runs in a loopback test; the Mac's functions are
   type-checked only. Second session: `ctrl-is-command` from the PC to the Mac
   worked (copy, paste, undo, Control+C in Terminal, Control+Up), and a change
   of `fkeys` applied from the next control. Not tried: a map on the Mac for
   the PC.
3. **No shared clipboard.** Planned in Phase 2, not started; the session had
   expected it. Changed since: plain text is shared between two devices that
   both allow it (`allow <peer> clipboard`), with marks of private content
   respected. The core runs in loopback tests; the Windows adapter is compiled
   and never ran against a real clipboard; the macOS adapter is type-checked
   only; Linux has none. See "Phase 2 clipboard status" below. Since
   2026-12-22 it carries images, formatted text and files too, and plain text
   has worked between the two machines ("Clipboard status" below).
4. **Encoding on the Mac takes about 9 ms**, the largest part of the delay. Look
   at the encoder's settings and measure again. The 9 ms are from the picture's
   presentation time to the encoded frame, so they include ScreenCaptureKit's
   delivery and the wait for the encoder. Changed since, type-checked only: the
   encoder logs these three parts every 10 s at info level (`-v`) and says
   which rate control it opened. A switch, `WSF_MACOS_ENCODER_SPEED=1`, made it
   prefer speed over quality for a comparison.
   Second session: the encode call itself takes 8.2 to 9.1 ms on average;
   delivery and the wait before the call add less than 1 ms. Speed over
   quality was not measured in a stream. Later, on the same Mac, the gated
   test `live_virtual_display` timed 60 encode calls per setting on an
   unchanged 1920x1080 picture. HEVC averaged 6.6 ms with quality over speed
   and 6.9 ms with speed over quality; H.264 6.3 and 6.6 ms. Speed over quality
   gave no shorter call, so `wsf` keeps the default and the switch was
   removed. Still open: the encode call takes about 9 ms in a real stream.
5. **Ctrl+Alt+Del and the lock screen do not end control.** Read in the code, not
   tried: the capture has no notice of a session change, so after the security
   screen the PC's input may be swallowed again. The ways out are the hotkey,
   `release` or `quit` on the controlled device, and cutting the network.
   Changed since, compiled and unit-tested only: the Windows capture checks
   every 250 ms which desktop gets input. When input moves to another desktop
   (Ctrl+Alt+Del, lock screen, UAC prompt, user switch) it ends control like
   the hotkey and forgets the keys that were held. Changed since, type-checked
   only and never run on a Mac: a Mac that controls a peer checks every 250 ms
   whether its screen is locked or its session switched away. If so, it ends
   control the same way, and its event tap passes every event through and
   reports nothing until the session returns. Second session: Ctrl+Alt+Del and
   Windows+L each ended control at once. Not tried: a UAC prompt, switching
   users, and whether a modifier stayed held on the Mac afterwards.
6. **Nothing keeps the screen saver and the display timeout away** while a
   display is shown or a peer is controlled. Changed since: `wsf run` holds a
   power request on Windows and a power assertion on macOS while a stream runs
   here or a device is controlled. Compiled on Windows, where a unit test
   creates one; type-checked on macOS; on Linux the Inhibit portal since a
   later session on 2026-12-20 (D46), compiled only. Second session: the
   Mac held its assertion during the stream. The PC's request was not looked
   at, and no session lasted long enough for a screen saver to start.
7. **The Mac's own keyboard did nothing on its lock screen** after it was locked
   with Control+Command+Q through the picture; Touch ID unlocked it. Control
   started and ended a few times around the lock; none was active from 16:33:22
   to 16:33:58 local time. Two explanations, neither checked: the password
   field was on the Mac's main display, the external monitor that was not
   in view; or Control and Command stayed down in the Mac's event state because
   `wsf` posts with the HID system state and its releases did not reach the
   locked screen. The probe saw posted events take flags from that state.
8. **The Windows decoder test `after_damaged_frames_the_next_keyframe_decodes`
   failed once** (2026-12-17, `scripts/check.sh` while the Linux gate compiled in
   WSL on the same CPU): after a round of damaged frames, a valid keyframe gave
   no picture (`MF_E_TRANSFORM_NEED_MORE_INPUT` with no sample). It passed in 6
   runs alone, 4 runs of the whole `wsf-platform` suite and the next full
   `scripts/check.sh`. Suspected, not checked: Microsoft's H.264 decoder works
   on threads of its own even as a synchronous transform, so under CPU load its
   output can lag the input. In the product this would drop one keyframe and
   ask for another. Fix at the cause when Phase 3 resumes (for example, one
   decoder thread, or draining until the output arrives).
   Fixed on 2026-12-20 (D42). The same lag also failed
   `play_shows_the_stream_and_resumes_at_a_keyframe` (the 0.1.1 release run).
   Cause, seen in a trace: under CPU load the decoder sometimes answered the
   first frame after it was created with "needs more input" and nothing else;
   that picture came out with the next frame's input. Once a decoder had given
   a picture, every later frame gave its own at once. A drain drops the
   decoder's references, one decoder thread and a start-of-stream message
   still failed (D42 lists the numbers). Now a new or flushed decoder may hold
   up to four frames from a keyframe on before its first picture, and frames
   other than keyframes are refused before a keyframe; after that, a frame
   without a picture still counts as damaged. Measured on the test PC (20
   threads) with busy loops beside the tests, debug builds: before the fix
   `play_shows_the_stream_and_resumes_at_a_keyframe` alone failed 9 of 40 runs
   (24 loops) and the Windows tests together 1 of 12 (24 loops); after it, 0 of
   150 alone (40 loops), 0 of 40 together (24 loops), 0 of 20 runs of the whole
   `wsf-platform` suite with its default test threads (24 loops), and 0 of 20
   of `after_damaged_frames_the_next_keyframe_decodes` (40 loops). That test
   never failed under load before the fix either (0 of 20), so its own failure
   of 2026-12-17 is not shown fixed, only explained by the same lag after a
   flush. The gated GPU test passed once afterwards with H.264 and HEVC on the
   RTX 3080 and on the CPU. Tests now compare each picture with the frame it
   names.
   On 2026-12-20, under 24 busy loops, one run of 20 of the Windows video and
   source tests timed out in `a_stream_between_two_nodes_shows_the_picture`
   (30 s), in the code before the label check (see "Review of the decoding and
   display code").
9. **The console demo test `two_nodes_pair_ping_restart_unpair` failed under
   heavy load** (2026-12-20): after `beta` restarted, `alpha` reported the
   session but `beta` did not within 20 s. It failed in one `scripts/check.sh`
   run and in 2 of 3 runs alone, while 24 busy loops, the Linux gate in WSL and
   a second workspace build shared the CPU. Afterwards neither the build before
   that day's changes (f9b2a98) nor the one with them failed: 0 of 8 runs each
   with 24 busy loops, 0 of 6 each with the Windows decoder tests looping
   beside them. Those changes do not touch sessions. Not found: whether the
   duplicate-session rule (`Inner::register`) can leave one side without a
   session for longer than 20 s when both devices dial at once under load.
   It failed the same way once more on 2026-12-21, in a `scripts/check.sh` run
   with no other build beside it; 0 of 20 runs of the test alone failed
   afterwards, four at a time.

### Not tried yet

- Losing the network while controlling, and during a stream.
- The Mac controlling the PC; crossing over the edge of a placed device; a key
  map on the Mac for the PC.
- `fkeys mac` beyond F1 to F3.
- Copy and paste over the picture, typing on the Mac's lock screen with the
  hub unplugged from the Mac.
- An existing screen of the Mac, HiDPI, 120 Hz, H.264, two displays at once.
- Closing the lid, sleep, stopping the recording from the menu bar.
- Five minutes per rate as the plan below asks, another room, an hour of use.
- Any AMD or Intel GPU, any Linux desktop, the PC as a source, the driver.
- The shared clipboard, in either direction.

### Next hardware session (planned)

The PC and the MacBook, both on the same commit of `development`, with the hub
unplugged from the Mac. What the second session left open. Each part is
optional, and every part that takes over input starts when the person at the
machines agrees and ends by a time limit: the console gets `stop` and `quit`,
then `wsf` is ended.
The emergency hotkey works throughout.

#### Part A: the PC controls the Mac through the picture (10 minutes)

On the PC: `wsf run --kvm` (release build) with its console fed from a file,
`keymap <Mac> use ctrl-is-command mac-functions` and `view <Mac> on 2`. On the
Mac: `RUST_LOG=info target/release/wsf run`, `allow <PC>` and
`allow <PC> extend`.

1. F keys, with Music playing: F3 opens Mission Control, F4 the Spotlight
   search field, F5 starts dictation, F6 turns Do Not Disturb on, F7 to F9 go
   to the previous track, pause and the next track, F10 mutes, F11 and F12
   change the volume with its overlay. Record which do nothing. F4 should
   also show whether the window owned by "Siri" that 0x81 with Fn brought up
   in the second probe is Spotlight's search field.
2. Lock the Mac with Alt+Ctrl+Q (Control+Command+Q), move the pointer back to
   the PC's monitor, then type the password on the Mac's own keyboard. Record
   whether it unlocks.
3. Network loss: hold Shift in TextEdit through the picture and turn the
   Mac's Wi-Fi off on the Mac itself for 5 s. Within about half a second the
   PC's input is local again; the picture ends after about 3 s; on the Mac
   Shift is not stuck. Wi-Fi on: the picture returns, and the pointer controls
   the Mac again. Repeat with 30 s. Record how long each return took.
4. Optionally, `powercfg /requests` in an administrator prompt on the PC lists
   `wsf.exe` under DISPLAY.

#### Part B: the Mac controls the PC (optional)

The PC's console gets `allow <Mac>`, and `deny <Mac>` after 5 minutes.

1. On the Mac: quit `wsf`, start `RUST_LOG=info target/release/wsf run --kvm`,
   then `keymap <PC> use swap-ctrl-command` and `place <PC> <side>`, the side
   where the PC's monitors stand.
2. Cross into the PC over that edge, and back. Type in Notepad. With
   Karabiner-Elements on, the Mac's physical Control, Option and Command keys
   should arrive as Ctrl, Windows and Alt: check Ctrl+C and Ctrl+V.
3. The Mac's hotkey: Control+Option+Shift+F12 as the event tap sees them,
   which with Karabiner-Elements are other physical keys; record which keys
   worked.
4. Cut the Mac's Wi-Fi while a key is held on the PC: the PC releases it within
   half a second.
5. While controlling the PC, lock the Mac with its own keys
   (Control+Command+Q). Control ends at once, the PC has no held key, and the
   Mac's pointer does not cross into the PC while the Mac is locked. The tap
   may send those keys to the PC instead; then record what the PC did and lock
   with a short press of the Touch ID button.

#### Part C: the clipboard (optional)

It replaces what is on both clipboards.

1. `allow <Mac> clipboard` on the PC and `allow <PC> clipboard` on the Mac.
   Both consoles print `clipboard shared with`. Record whether macOS asks about
   "Paste from Other Apps", and what `wsf run` printed about it at start.
2. Copy a line in Notepad and paste it in TextEdit. Then the other way, with a
   few lines and an accented letter: the line ends and the letter arrive
   intact.
3. Copy a password from the password manager in use (KeePass, 1Password or
   Bitwarden, on either machine) and paste on the other: the earlier text
   arrives, not the password. Record which manager was tried.
4. `deny <Mac> clipboard` on the PC: both consoles print `clipboard no longer
   shared with`, and a new copy on either side stays there.

#### Part D: glass to glass (optional, 5 minutes, no input takeover)

A phone that films slow motion at 240 frames per second. On the Mac, open a
millisecond counter twice: one window on its own panel, one on the virtual
display shown on the PC. Film both screens for 10 s and follow "Glass to glass"
in [PERFORMANCE.md](PERFORMANCE.md).

## Redesign and themes status (2026-12-22)

The window was redrawn (D78) and got Settings > Appearance (D79). Nothing in
`wsf-core`, the protocol or the service changed for it.

| Item | Status | Evidence |
|---|---|---|
| Design system: roles, text sizes, density, corners, zoom, focus ring | Drawn offscreen | `ui/kit.rs`; every page in WSL2 (lavapipe) at 900x600, 1100x720 and 1700x1000 |
| All pages, dialogs and the pairing question | Drawn offscreen | The same renders compared with the approved mock; the list of controls and console lines of the old window checked against the new one: none is gone |
| Live activity only from running sessions | Unit-tested | `only_running_sessions_are_live_activity` |
| Changes wait for the service; Undo of a placement; volume by click, drag and keys | Tested in simulation | GPUI tests in `ui.rs` that read the console lines sent |
| Focus stays in a dialog and returns to its opener | Tested in simulation | The test fails when the controls behind the dialog keep their tab stops |
| 19 themes, copies, import, export, a damaged or later file | Unit-tested | `appearance.rs` |
| A scroll bar where the content does not fit | Tested in simulation | 0.4.0 showed none. A GPUI test drags the page's bar past both ends, lets go and clicks under the thumb. Pages, dialogs and menus drawn in WSL2 at 900x600 and 1100x820: a bar on those that do not fit, none on the others. Not tried in a real window yet |
| The Guide page: 11 topics with steps, pictures and what to do when it does not work | Tested in simulation | GPUI test: a topic stays open while its step is followed on another page, and one click leads back to all. A unit test finds every control the texts name in the app. All topics drawn in WSL2, light and dark, at 900 and 1100 wide. Not tried in a real window yet |
| Reduced motion and high contrast of the OS | Compiled | On all three systems, macOS in the release run of 0.3.0 |
| The window on a real desktop, screen readers, the font menus with a real font list, the file dialogs, frame times | Not started | |

## Clipboard status: images, formatted text and files (2026-12-22)

On 2026-12-22 sharing plain text between the test PC and the test Mac was
reported to work, with installed builds based on 0.2.0 (the apps, and whether
both directions were tried, were not recorded). D75 to D77 build on that: formatted text, images, files and
a history. The tests below ran on Windows and in WSL (Ubuntu 26.04), between
nodes on 127.0.0.1 with fake clipboards and temporary folders.

Two `wsf run` programs also ran against each other on Windows on 2026-12-22,
in a window station that is not the user's. Both used its one clipboard, so
each copy was seen by both, the worst case for an echo: a text and a bitmap of
1920x1080 set by another program were in both histories, the clipboard's change
counter then stood still, and no received file was left at the end. A file of
300 MB was sent, and it was still listed after the sender restarted.

| Item | Status | Evidence |
|---|---|---|
| Every kind arrives and is on the other clipboard | Done in simulation | `tests/clipboard.rs`: text with HTML and RTF, a PNG with its thumbnail, files with equal names, 100 files with the longest names in one offer, the session kept |
| Files need `files` on the receiver | Done in simulation | Refused without it, no trace on the receiver, the reason in the sender's history; the same copy goes once it is allowed |
| Newer copies win | Done in simulation | A text overtakes files held on their way, which leave nothing; a copy made on the receiver meanwhile stays and the clip is `Kept` |
| Nothing goes back | Done in simulation | HTML and PNG that read back encoded differently, and a received file's path spelled differently, are not sent |
| A peer that lies | Done in simulation | Wrong sizes, parts that do not go together, too many files, text that is not UTF-8, an image that is none or is cut off, names with a path: nothing on the clipboard, no file left |
| What cannot go | Done in simulation | Folders, over 200 MB, over 100 files, a missing file, long text, large images: listed with the reason |
| Cancel, `deny`, clear, the life of received files | Done in simulation | Files go with the last of history and clipboard, when a clip fails and at the start and stop of a node |
| PNG limits, thumbnail within a control line, offer checks, no content in `Debug` | Unit-tested | `clip.rs`; the report of the app leaves the history out (`model.rs`) |
| Windows adapter | Tested on Windows | `tests/windows_clipboard.rs`, in a window station that is not the user's. CF_HTML and DROPFILES also unit-tested |
| macOS adapter | Tested on a macOS runner | Its test, on a pasteboard of its own, passed in the release run of 0.3.0: text, HTML and RTF, a PNG and two files come back, and a copy marked as concealed does not. A TIFF and content of real programs were not tried |
| Peers below minor version 4 | Done in simulation | They get the text on the old stream, and nothing for an image |
| App: "Copied" on the Clipboard page, console `clipboard` | Unit-tested | Model tests of the rows; rendered offscreen in WSL at 1100 and 900 px. Never clicked. `clipboard` ran in the two programs above, `copy`, `cancel` and `clear` were compiled only |

## Phase 2 clipboard status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Permission per peer, off by default, kept in `peers.json` | Done in simulation | Trust store unit test, also for files without the field |
| Announcement, text stream, mutual opt-in, `deny` at once, no echo or relay, 1 MiB limit, baseline when sharing starts | Done in simulation | `tests/clipboard.rs` on loopback with a fake clipboard on both nodes and a raw peer for the receiver's checks |
| Console: `allow` and `deny` with `clipboard`, events, `peers` | Compiled | Not run in a console test |
| Marks of private content (Windows formats, nspasteboard.org types) and line ends | Unit-tested | Pure functions in `wsf-platform`, tested on every OS |
| Windows adapter (message-only window, `CF_UNICODETEXT`, sequence number) | Compiled | Never ran against a real clipboard by then. Its gated live test never ran and was replaced on 2026-12-22 |
| macOS adapter (general pasteboard, "Paste from Other Apps" report) | Compiled | Built on the Mac by `scripts/check.sh` in the second hardware session; never run against the pasteboard. Reading the pasteboard from Terminal brought no prompt there (Mac probe) |
| Linux adapter | Not started | Needs the portal's Clipboard interface or data-control on Wayland, selection ownership on X11 |
| Two real machines | Plain text reported to work on 2026-12-22 | See the section above |

## Linux viewer status (2026-12-20)

D43. Built on 2026-12-20; nothing of it has run on a Linux desktop.

| Item | Status | Evidence |
|---|---|---|
| NVDEC probe | Run in WSL2 | A throwaway C program (not in the repository) on the RTX 3080: H.264 to 4096x4096, HEVC to 8192x8192 (also 4:4:4); with no display delay and each frame one whole picture, 30 of 30 frames of NVENC's H.264 and HEVC gave their picture inside their own call |
| Decoder (`linux/nvdec.rs`), sizes and offsets of the declarations | Done in simulation | Pinned against gcc 15 on x86_64. Gated `gpu_nvdec_decodes` (`WSF_LIVE_GPU_TESTS=1`, WSL2, RTX 3080): NVENC's H.264 and HEVC of generated pictures at 1280x720 and 1278x722 (a height that is not a multiple of 16), 40 frames each, one picture per frame, worst luma 41.7 to 47.2 dB and chroma 53.7 to 57.7 dB against the pictures they came from, at most 7.8 dB against the picture before, full range BT.709 from the stream, a frame other than a keyframe refused first. With the chroma read at the coded height instead, the test fails at 1278x722 (checked once, then put back). No damaged input was given to NVDEC |
| Renderer (`linux/present.rs`) | Done in simulation | Twins of the four Windows drawing tests (colors by the standards, pixel for pixel, chroma on the left column, scaling on black) on Mesa's lavapipe in every Linux test run in WSL2; the gated test also drew a decoded picture there. GitHub's `ubuntu-24.04` image has no Mesa Vulkan driver installed, so these tests print "skipped" in the release workflow. With one Vulkan device per test, about one run in ten of the tests crashed inside Mesa or the Vulkan loader in WSL2 (3 of 30 whole suites); the tests now share one device and crashed in none of 160 runs |
| Window (`linux/wayland.rs`), present modes | Compiled, never run | WSL2's own compositor (WSLg) was not used: it shows windows on the test PC's desktop and may take the focus. The output choice is unit-tested |
| H.264 parser and decoding process for VA-API (`h264/syntax.rs`, `h264/dpb.rs`, `h264/va.rs`; D47) | Done in simulation | Unit tests on every OS: order counts of types 0, 1 and 2, memory management operations 1 to 6, long-term frames in a later list, list modifications 0 to 2, gaps in `frame_num`, each refusal by name, the headers of the Linux source's writer, the buffers' sizes, offsets and bit fields against gcc (libva 2.23). Gated `gpu_nvidia_parser_agrees` (WSL2, RTX 3080): on NVENC's streams at 1280x720, one with a keyframe at 30 and one with the refresh of D44 (frame 39 never given), all 119 pictures agree with NVIDIA's parser, made-up frame included; list 0 of frame 40 starts with frame 38. Windows: Microsoft's encoder, CAVLC and CABAC, 270 slices. 1000 streams with seeded damaged, lost and swapped frames (about 8,700 frames) through parser and buffers: no panic, every bound kept, an IDR picture decodes after each. Each new test was seen to fail with its logic broken |
| VA-API decoder (`linux/vaapi/decode.rs`), only with `WSF_VAAPI_DECODE=1` | Compiled | Never run: no AMD or Intel GPU here, and the WSL user is not in the `render` group. Gated `gpu_vaapi_decodes` (VA-API's encoder into its decoder, 1278x722) is written for a PC with such a GPU. The driver's decode status is asked after each picture; only the reading of its error list and the list's layout (against gcc) are tested |
| `display_viewer`, X11 refusal, no NVIDIA | Compiled | Message texts only |
| Screens without the remote desktop session | Compiled, never run | Falls back to the outputs' logical rectangles |
| Default view size in pixels (`native_mode`) | Done in simulation | The app's chooser test covers a 150 % monitor; the service caches the sizes from its screen poll |
| `wsf` links | Checked | `ldd` of the release `wsf` in WSL2: libgcc_s, libm, libc, as before |

Limits: AMD and Intel GPUs only with `WSF_VAAPI_DECODE=1`, never run on a GPU
(D47), no B slices, no X11 session, no odd picture sizes, no control through
the picture (Linux has no input capture), and the window probably takes the
focus when it opens. Since 2026-12-20 the Inhibit portal keeps the display
awake (D46), compiled only.

## Review of the decoding and display code (2026-12-20)

Two reviews with fresh eyes, one of Windows and Linux, one of macOS and the
shared code, read everything that decodes frames of peers or shows them
(nothing could run for the macOS part). Neither found a memory-safety defect,
an unbounded allocation or a panic across a C boundary. Fixed after them:

- macOS: a frame with two parameter sets of one kind is refused; a second
  sequence parameter set could have described another picture size than the
  one checked before decoding. Three zero bytes, or two and a 2, inside a unit
  are refused. A frame starts a session only if its slices show it needs no
  earlier picture, not only because the peer says so.
- Linux, NVDEC: after the parser's callback refused a sequence, nothing more of
  that frame reaches the decoder, which is dropped; it was made for the
  sequence before.
- Linux, window: a driver that offers only FIFO, which can stop the playing
  thread while the window is hidden, cannot show displays; wgpu's GL backend,
  which offers only FIFO on Wayland, is no longer used.
- NVENC: a driver that cannot drop a reference sends a keyframe instead of
  ending the stream.
- Checked rather than changed: NVENC writes a level that fits the frames it
  keeps (H.264 level 5.0 at 1278x720 at 60 Hz, 5.1 at 1920x1080 at 60 Hz, 5.2 at
  165 Hz and at 3840x2160 at 60 Hz, 6.0 at 2560x1440 at 165 Hz, read from the
  stream in WSL2). HEVC's level was not read; HEVC is not offered.

Left as they were, each unlikely or minor, and fixed in a later session on
2026-12-20:

- `view` without a size in the console asked the viewer for the monitor's size
  on an async thread, which waited while another view's window opened. It now
  takes the size the screen poll keeps.
- On Linux the screen poll asked the compositor for its outputs while holding
  the viewer's lock, so a compositor that stopped answering would have blocked
  new windows too. The viewer is now shared and taken out of the lock before
  use; a separate lock still opens one window at a time.
- A Linux window got no events before its first picture, so closing it did
  nothing until then. The playing thread now lets the window handle its events
  while it waits for the first picture.
- Windows: once a decoder had started, a picture was not compared with the
  frame it names. It is now, and a picture of another frame counts as damage
  (D42, amended). Traced first without the check, under 24 busy loops: in 40
  runs of `after_damaged_frames_the_next_keyframe_decodes` and 20 runs of the
  Windows video and source tests, 47,257 pictures carried the frame given and 60
  did not, each of those from the same damaged predicted frame, which brought
  back the picture before it. Every keyframe after the start gave its own
  picture. With the check that frame is refused, which the test allows; its
  next keyframe then takes the path of a flushed decoder, which the test
  already passed. One run of the 20 timed out in
  `a_stream_between_two_nodes_shows_the_picture` (30 s) under that load, in the
  code before the check. With the check, the gated
  `gpu_and_cpu_decode_h264_and_hevc` (no window: NVIDIA's H.264 and HEVC at
  2560x1440 through the decoders on the RTX 3080 and on the CPU, 280 frames a
  run, any refused frame failing the test) passed 5 runs idle and 3 under 24
  busy loops.

Second review (2026-12-20), of VA-API decoding and the Linux keep-awake
request, with fresh eyes: no high or medium findings; the parser and the
reference handling kept every bound traced. Fixed after it:

- VA-API: the driver is asked for each picture's status, and a decoding error
  it reports is damage. Drivers that conceal errors report nothing.
- VA-API: a P slice that names a frame made up for a gap, on a surface nothing
  was decoded into, is refused; it would have predicted from memory the
  decoder never wrote. NVENC's refresh of D44 still decodes: its made-up frame
  reuses a decoded surface (the gated comparison with NVIDIA's parser passed
  again).
- VA-API: a sequence that keeps no frames may have I slices only, and nothing
  of it is listed to the driver as kept.
- Linux without the Inhibit portal: `wsf` asked the portal again every second
  while a stream ran or a device was controlled, each time with a thread, a
  runtime and a D-Bus connection. It now asks once until that ends.

Still open, for the Mac tests:

- macOS: whether VideoToolbox returns pictures of the shown
  or of the coded size (the decoder refuses the latter), and whether it gives
  each picture inside its decode call.

## macOS viewer status (2026-12-20)

D45. Built on 2026-12-20 on the test PC; type-checked for both macOS targets
(`scripts/macos-typecheck/run.sh`), which neither links nor runs anything.

| Item | Status | Evidence |
|---|---|---|
| Splitting frames into parameter sets and units (`bitstream::split`) | Done in simulation | Tests on every OS: the inverse of `annex_b`, each refusal and limit, 6000 seeded random and damaged frames without a panic |
| Decoder (`macos/decode.rs`, VideoToolbox) | Implemented | Gated tests written for the Mac (`gpu_videotoolbox_round_trip`, `gpu_colors_follow_the_stream`), never run |
| Panel (`macos/present.rs`), AppKit on the main thread of `wsf run` and `wsf service` | Implemented | A test program for the Mac (`tests/macos_window.rs`), never run. The change to `main` touches the Mac as a source too |
| `display_viewer`, `native_mode` in pixels | Implemented | |

Not built: hiding the cursor over the picture (needs private API).

## Phase 3b status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Display request, replies, media connection with its own congestion setting | Done in simulation | `tests/display.rs` on loopback, with a raw source and a raw viewer for the refusals; protocol unit tests |
| Permissions to view and to extend, withdrawn at once | Done in simulation | Trust store unit test; integration tests per permission |
| Assignments in `layout.json`, supervisor with retries | Done in simulation | Layout unit test; integration tests with a restart, an outage, failing adapters |
| Threads of both ends and their teardown | Done in simulation | Integration tests count the capture and window objects after every kind of end: `unview`, withdrawal, unpairing, shutdown on either side, a dropped node, errors, a panic, an end while the display is still being opened |
| Loss and outages | Done in simulation | 2 % loss each way without a decode error; an outage longer than the idle timeout, then the same virtual display key |
| Control through the picture | Done in simulation | 13 `KvmController` unit tests; integration tests for entering, leaving, a moved remote screen, two peers on two monitors, and local input after the picture is lost |
| Input beside video under loss | Done in simulation | Integration test: at least 130 of 150 pointer positions arrive at 2 % loss, the episode stays alive |
| Console (`view`, `unview`, `displays`, `allow` and `deny` per permission, `--test-display`) | Done in simulation | Console test with two processes |
| Full rate on one PC | Seen once | Two release builds with `--test-display` over loopback on Windows, 2560x1440 at 165 Hz for 20 s: 185 Mbit/s, no loss, every frame shown, `ping` beside it 0.05 ms. Says nothing about a network |
| Two real machines | Run once, short | First hardware session above; most of the steps below are open |
| Real capture, codecs, windows and virtual displays | Not part of 3b | Phases 3c to 3g |

The pictures of `--test-display` are counted, not shown.

## Manual tests for Phase 3b: the connection between two machines

The PC and the MacBook (or any two machines), paired. No display adapter is
involved: the source sends generated bytes, the viewer checks and counts them.
Nothing appears on either screen. Run the release build on both.

1. `wsf run --test-display` on both, with `--no-inject` on both so that the
   pointer stays out of it. Both print `test displays: ...`. `screens` lists and
   numbers the screens of both.
2. Permissions. On the PC: `view <Mac> on 1 2560x1440@60`. Expect `not showing a
   display of ...: refused: not allowed` once, not repeated. On the Mac `allow
   <PC> extend`: within 15 s the Mac prints `... is viewing a virtual display
   of this device`, the PC `showing a virtual display of ...`. `peers` on the
   Mac shows `extend allowed`, the other permissions unchanged. `deny <PC>
   extend`: both print the end at once. `view <Mac> on 1 screen 1` needs
   `allow <PC> view` instead.
3. Over cable, then over Wi-Fi (and the Mac on Wi-Fi with the PC on cable), for
   `2560x1440@60` and `2560x1440@165`, five minutes each: run `displays` on the
   PC every minute and once on the Mac. Record in
   [PERFORMANCE.md](PERFORMANCE.md): the adapter, the link speed, sent and
   target Mbit/s, loss, parity, round trip, first packet to complete (average
   and p99), between frames (p99), dropped frames, frames recovered by resend
   and by parity. Record the CPU use of both processes. The estimated values are
   not measurements.
4. Expected on cable: loss near 0 %, a target that reaches its maximum (the
   second number stops growing) within a minute, hardly any dropped frames. On
   Wi-Fi some loss and a lower target are normal. A count of shown frames that
   stands still is not.
5. The other way round: `view <PC> on 1 2560x1440@60` on the Mac, with the
   permission on the PC. Then both directions at once, and two displays at once
   on the PC's two monitors.
6. Outage: pull the cable, or turn Wi-Fi off, for 5 s, then for 30 s. Expect an
   end on the PC about 3 s after the cut. After the short outage the session is
   still there and the display comes back within a few seconds; after the long
   one the devices connect again first, which can take 15 s more. Record how
   long it took.
7. Ping beside the stream: `ping <Mac> 20` on the PC with and without a stream
   at 165 Hz. Record both; on cable they should hardly differ.
8. `unview 1`, `quit` on either side, and killing the process on either side
   while a stream runs: the other side reports the end, at the latest after 8 s.
   `displays` then shows no stream.
9. Restart `wsf run --test-display` on the PC: the assignment is remembered and
   the display comes back by itself.

## Phase 3a status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Packets, Reed-Solomon parity, validation of untrusted input | Done in simulation | `video::packet` unit tests; seeded hostile datagrams in both directions |
| Resends, delivery order, giving up, refresh requests | Done in simulation | `video::send` and `video::receive` unit tests; simulated link with loss, jitter, reordering, outages |
| Pacing, adaptive bitrate and parity | Done in simulation | `video::rate` unit tests; simulated capacity drop. The constants are not calibrated |
| Jitter handling (presentation time) | Done in simulation | `video::playout` unit tests |
| Codec, chroma and default bitrate negotiation | Done in simulation | `video::negotiate` unit tests |
| Adapter traits, `Pipeline` (still refinement), `Player` and its loop, virtual display pool | Done in simulation | Unit tests with synthetic adapters and a fake display driver |
| Counters, measured and estimated apart | Done in simulation | `video::stats` unit tests; no real stream measured yet |
| Streams between nodes, permissions, console commands | See above | Phase 3b |
| Real capture, codecs, windows and virtual displays | See above and below | Phases 3c to 3g |

## Phase 3c status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| H.264 decoding on the CPU | Done in simulation | `video_tests`: Microsoft's software encoder to `MfDecoder`, every frame gives its picture at once, sizes that are not multiples of 16, size changes, 300 rounds of damaged and reordered frames |
| H.264 and HEVC decoding on the GPU | Run on one PC | Gated test `gpu_and_cpu_decode_h264_and_hevc`: RTX 3080, 2560x1440, 120 frames each, all compared with the original |
| HEVC decoding on the CPU | Run on one PC | Same test, 20 frames |
| Drawing (BT.601 and BT.709, full and limited range, crop, scaling) | Done in simulation | `video_tests` on the WARP rasterizer |
| Fullscreen window | Seen in the hardware session | Gated test `gpu_window_shows_a_stream_without_taking_the_focus`: right bounds, 359 of 360 pictures presented, closed and removed. In a second run without a screen saver the focus stayed where it was |
| Decoder probe | Run on one PC | HEVC up to 8192x8192 and H.264 up to 4096x4096, both on the GPU. The path without the HEVC extension is compiled only |
| Lost graphics device, unplugged monitor | Compiled, never run | Manual steps below |
| Connection to the node | Run on hardware | `wsf run` hands this viewer to the node (3b). HEVC from the Mac in the hardware session |

## Manual tests for Phase 3c: the viewer window on Windows

Steps 1 to 4 need only the PC with two monitors, unlocked, with no screen
saver running. The others need a stream from another device (Phases 3b and
later).

1. `WSF_LIVE_GPU_TESTS=1 cargo test -p wsf-platform -- --ignored --nocapture
   --test-threads 1 gpu_` in Git Bash. For 3 s the second monitor shows gray
   gradients with a band of noise, a checkerboard below and a white box that
   moves down to the right, without tearing or stutter. It covers the taskbar
   and leaves no black or white border. The output must not contain `nothing
   is visible`; record the `between presents` line in
   [PERFORMANCE.md](PERFORMANCE.md).
2. Focus: while it runs, keep typing in an editor on the primary monitor. No
   character is lost, and the editor stays the active window. Click on the
   picture: the editor still keeps the focus.
3. Cursor: move the pointer onto the second monitor while it runs. It
   disappears over the picture and is back when the window closes.
4. Swap the primary monitor in the Windows settings and repeat step 1, so
   that both monitors have shown the picture.
5. At 165 Hz: stream at the monitor's own refresh rate, full screen, and
   watch a slowly scrolling page. Record the stream statistics.
6. Text at 100 % and 150 % scale: one pixel lines must be sharp. Blur means
   that the picture is scaled; compare the stream's size with the monitor's.
7. Unplug the monitor, or turn it off, while it shows a stream: the stream
   ends (`Closed`), and no window is left on the other monitor. Do the same
   with a resolution change.
8. Win+Ctrl+Shift+B restarts the graphics driver: the stream ends with
   `Direct3D 11 device lost` or continues. It must not freeze on a black
   window.
9. Remove the "HEVC Video Extensions" app on a PC that can spare it: the
   decoders list has no HEVC, and a stream uses H.264.
10. Leave the PC alone while it shows a stream for longer than its screen saver
    and display timeout, and do the same while controlling the peer with this
    PC's mouse. Neither should start (open problem 6). `powercfg /requests`,
    run from an administrator prompt (it refuses otherwise), should list the
    reason of `wsf` meanwhile, and nothing once both end.
11. A PC with an AMD and one with an Intel GPU: step 1, and the decoder
    sizes.

## Phase 3d status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Refresh from a long-term reference (media core) | Done in simulation | Unit tests of `Sender` and `LongTerm`; the simulated link runs an encoder like VideoToolbox's, also with a reference that the viewer has forgotten. Run once over 6000 seeds of bad links and 9000 of single lost frames without a failure |
| Encoded frames to Annex B, serial numbers of virtual displays, screen modes, bitrate rule, removal of unused displays | Done in simulation | `bitstream`, `macos_state` and `displays` unit tests, run on Windows |
| Virtual displays (`CGVirtualDisplay`) | Run on one Mac | First hardware session above. The private selectors below fit that macOS |
| Capture (ScreenCaptureKit) | Run on one Mac | First hardware session above, virtual displays only |
| Encoding (VideoToolbox, H.264 and HEVC) | Run on one Mac | HEVC up to the picture on the PC; H.264 only in the live test, not decoded |
| Screen recording permission in `wsf run` | Run on one Mac | No line once granted; the prompt was not recorded |
| Live test | Passed once | `live_virtual_display` in `macos/host.rs`, ignored and gated by `WSF_LIVE_DISPLAY_TESTS=1` |

Private API used, all in `macos/virtual_display.rs`. It is looked up at run
time with these argument types; anything missing or different makes virtual
displays `Unsupported`. `can_extend` false on a Mac means that this list no
longer fits; the debug log says what is missing.

| Class | Selectors |
|---|---|
| `CGVirtualDisplayDescriptor` | `init`; `setQueue:`, `setName:` (object); `setWhitePoint:`, `setRedPrimary:`, `setGreenPrimary:`, `setBluePrimary:` (`CGPoint`); `setSizeInMillimeters:` (`CGSize`); `setMaxPixelsWide:`, `setMaxPixelsHigh:`, `setSerialNum:`, `setProductID:`, `setVendorID:` (`unsigned int`); `setSerialNumber:` (`unsigned int`, only if it exists) |
| `CGVirtualDisplay` | `initWithDescriptor:` (object); `applySettings:` (object, returns `BOOL`); `displayID` (returns `unsigned int`) |
| `CGVirtualDisplaySettings` | `init`; `setHiDPI:` (`unsigned int`); `setModes:` (object); `setRotation:` (`unsigned int`, only if it exists) |
| `CGVirtualDisplayMode` | `initWithWidth:height:refreshRate:` (two `unsigned int` or two `NSUInteger`, then `double`) |

## Manual tests for Phase 3d: a Mac as the source

On the MacBook, after the preparation under "Manual hardware tests for Phase
2a and 2b". Steps 1 to 4 need only the Mac. The others need the Windows PC as
the viewer, paired, with `allow <pc> extend` (and `view` for step 12) on the
Mac. Set `RUST_LOG=wsf_platform=debug` there: a property that VideoToolbox
refuses, a codec without low latency rate control and the scale of a captured
display are only logged.

1. Build: `scripts/check.sh` links ScreenCaptureKit, VideoToolbox, Core Media
   and Core Video for the first time. `wsf --help` must start.
2. Permission: `wsf run` prints `permission missing: Screen & System Audio
   Recording` and macOS asks. Grant it to the app it names, restart, and the
   line is gone. Do this on every macOS version at hand (15, 26, 27) and record
   the text of the prompt, the list in which the app appears, and whether
   macOS 27 uses Remote Desktop and the line stays although the picture works.
   Refuse once: a stream must fail with a message that names the permission.
3. `WSF_LIVE_DISPLAY_TESTS=1 cargo test -p wsf-platform -- --ignored
   --nocapture live_virtual_display`. It prints what the Mac encodes, streams
   60 frames of a virtual display with each codec and removes it. Expect one
   keyframe per codec; 60 mean that long-term references do not work, which
   costs bitrate after a loss but nothing else. Run it ten times in a row and
   watch for a crash of WindowServer (it logs the user out).
4. While step 3 runs, and later during a stream: System Settings > Displays
   shows "Workstation Fabric" with the right resolution. Afterwards it is gone.
5. `view <mac> on 1` on the PC: the Mac's desktop extends onto the PC's
   monitor within a few seconds. Move a window there. Text must be sharp, and
   one pixel lines one pixel wide.
6. Color: a white page with black text must look like on the Mac, not washed
   out or crushed. To read it from the stream: `decode` in the viewer takes
   range and matrix from the parameter sets, so log its `Color`; it must say
   full range, BT.709. If not, VideoToolbox did not write the color
   description.
7. Arrangement: put the virtual display to the left of the built-in one, stop
   the view, wait two minutes, start it again: it is on the left again. Change
   its resolution in System Settings, stop, wait, start: it must come back at
   the size asked for (the second identity), and then look in
   `/Library/ColorSync/Profiles/Displays` for the profiles.
8. HiDPI: `view <mac> on 1 3840x2160x2`. The desktop must look like 1920x1080
   and be sharp. The log line `capturing ... points with ... pixels each` must
   say 2. If it says 1, macOS did not enter the HiDPI mode and the picture is
   scaled up; that needs another mode list.
9. Frame rate: play a 60 fps video full screen and read `displays` on both
   sides. 60 frames per second must arrive, not 30 or 45; if fewer do, the
   minimum interval of the capture is too strict. Repeat with `@120`; higher
   rates on virtual displays are known to be unreliable.
10. Codecs: the PC takes HEVC. Remove its HEVC extension, or use a PC without
    it, and repeat steps 5, 6 and 9 with H.264.
11. Loss: stream over Wi-Fi from another room, or with a tool that drops 2 to
    5 % of the packets. `displays`: the picture freezes for less than 0.3 s,
    and the stream keeps its rate. Compare cable and Wi-Fi: round trip, loss,
    packets sent again, parity, and capture to encoded. Record all of it in
    [PERFORMANCE.md](PERFORMANCE.md).
12. `view <mac> on 1 screen 1`: the built-in display, at its full pixel size.
    Plug in a Retina monitor while `wsf` runs and view that one: CoreGraphics
    may not know its pixel size then, and the picture would be soft.
13. Lid: close it with power connected and the stream running, and without
    power. Sleep and wake the Mac. Lock the screen. The stream ends or goes on;
    it must come back without help, and `wsf` must not crash.
14. Stop the recording from the menu bar of the Mac: record what it offers and
    whether the stream comes back by itself.
15. Quit `wsf`, and kill it with `kill -9`, while a virtual display is on: it
    disappears at once and its windows return to the built-in display.
16. Ten times in a row: `view`, wait for the picture, `unview`, wait 70 s.
    Then switch the size ten times quickly. No crash of WindowServer, and no
    display stays behind.
17. Leave a stream on for an hour with something moving: memory of `wsf` and of
    WindowServer must not grow.

## Phase 3e status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Conversion of the desktop's format to NV12, with the pointer | Done in simulation | `source_tests` on the WARP rasterizer, against values computed by hand and through the viewer's drawing code |
| H.264 encoder on the CPU | Done in simulation | `source_tests`: 180 pictures through the viewer's decoder, each compared; bitrate within 20 % before and after a change; keyframe on request; colors |
| H.264 and HEVC encoders on the GPU | Run on one PC | Gated test `gpu_encoders_give_every_picture_at_once`: RTX 3080, 2560x1440, 300 pictures each |
| A real codec between two nodes | Done in simulation | `a_stream_between_two_nodes_shows_the_picture` on the CPU in every run; gated `gpu_streams_between_two_nodes` at 60 and 165 Hz |
| Capture (Desktop Duplication) | Compiled, never run | Unit tests of the pointer shapes and of the limit on the rate. Nothing may capture the screen of the development PC |
| Client of the display driver | Compiled, never run | Requests and control codes tested against `protocol.h` |
| Names, places and refresh rates of the monitors | Run on one PC | Gated test `gpu_monitors_have_one_name_everywhere`: the three lists of Windows agree |
| Live test | Written, never run | `live_displays` in `windows/host.rs`, ignored and gated by `WSF_LIVE_DISPLAY_TESTS=1` |

## Manual tests for Phase 3e: a Windows PC as the source

On a PC whose screen may be recorded, with a second device as the viewer (a PC
until other viewers exist), paired, with `allow <viewer> view` on the source.
Set `RUST_LOG=wsf_platform=debug` on the source: the encoder that is used and
properties that it refuses are only logged. Record numbers in
[PERFORMANCE.md](PERFORMANCE.md).

1. `WSF_LIVE_DISPLAY_TESTS=1 cargo test -p wsf-platform -- --ignored
   --nocapture live_displays`. It streams 60 pictures of every monitor with
   every codec.
2. `view <source> on 1 screen 1`: the desktop appears within about a second.
   Text is sharp, black is black and white is white. Move the pointer: it
   appears in the picture and follows without jumps.
3. Start the stream while nothing moves on the screen. The picture must not be
   black. This is the least certain part of the capture.
4. Pointer shapes: the arrow, the text cursor over a light and over a dark
   page (Windows inverts the screen under it), the resize arrows, the hand, the
   busy circle, and the same with an inverted and an enlarged pointer from
   Settings > Accessibility. None may show a black or white box.
5. Move the mouse quickly for ten seconds over a still desktop, then over a
   playing video. `displays` on the source: the frame count grows by no more
   than about the refresh rate.
6. A permission prompt (run something as administrator) and Windows+L: the
   viewer keeps the last picture. Unlocked within 10 s, it goes on. After more
   than 10 s the stream ends and comes back by itself after unlocking.
7. Change the refresh rate, then the arrangement of the monitors: the stream
   goes on, and control through the picture still hits the right place. Change
   the resolution: the stream ends, and a new one is refused with
   `no such screen` until the screen is viewed again: the assignment names the
   size it had. The same after moving one of two screens of equal size.
8. Rotate the monitor in the settings: the stream ends, and the log names the
   reason.
9. A game in exclusive fullscreen, entered and left with Alt+Tab.
10. HDR on: the picture may be too bright or pale but must not be black.
    Record how it looks.
11. Video with copy protection: black in the picture, nothing else is harmed.
12. An hour with a video playing, then an hour idle: memory of `wsf` does not
    grow, and idle it uses next to no CPU and no GPU.
13. PCs with an AMD and with an Intel GPU, and a laptop with two GPUs: steps 1
    to 5. Check in the log which encoder runs, that it does not refuse the
    group length, and in `displays` that the sent bitrate follows the target.
    Both are only known for NVIDIA.
14. `WSF_LIVE_GPU_TESTS=1 cargo test -p wsf-platform -- --ignored --nocapture
    --test-threads 1 gpu_encoders` on the same PCs.
15. The virtual display, on a spare machine or a virtual machine with the
    driver installed: the steps of Phase 3g below. In addition: press Windows+P
    and choose "PC screen only" before starting the view. It must fail with a
    message in the log that says to choose Extend.

## Phase 3f status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Format negotiation with PipeWire | Done in simulation | `spa` unit tests on every OS, against the words that the builder of the C headers writes |
| PipeWire client | Done in simulation | `scripts/linux-pipewire-test.sh` under WSL2: a private daemon with WirePlumber and a test source in the same process. 200 pictures compared byte by byte, damaged ones skipped, the newest one after a pause, a source that resizes, disappears or offers another size, a killed daemon, 50 starts and stops with as many files and threads as before |
| RGB to NV12 | Done in simulation | `convert` unit tests; time in [PERFORMANCE.md](PERFORMANCE.md) |
| Parameter sets and slice headers | Done in simulation | `h264` unit tests; on Windows `MfDecoder` decodes pictures behind them in three profiles, also of 318x242 |
| Encoding (VA-API, H.264) | Compiled, never run on a GPU | Struct sizes, offsets and bit fields pinned to those of the C headers. The calls ran once through the real libva into a stand-in driver that checked and printed what it got (not in the repository). The test `gpu_encodes_h264` is ignored and gated by `WSF_LIVE_GPU_TESTS=1` |
| Encoding (NVENC, H.264) | Done in simulation | `gpu_nvenc_encodes`, gated by `WSF_LIVE_GPU_TESTS=1`, ran under WSL2 on a GeForce RTX 3080 (driver 610.57 on the Linux side): 60 generated pictures each at 1278x720 and 1920x1080, encoded on another thread than the one that opened the encoder. A keyframe only at the start, with parameter sets, smaller frames after the bitrate cut. Since 2026-12-20 (D44) the refresh at frame 40, which names frame 38, is a frame predicted from 38 instead of a keyframe; the same test then decodes the stream without frame 39 with NVDEC: at 1278x720 the refresh has 10481 bytes and every later picture at least 41.6 dB, at 1920x1080 19431 bytes and 41.5 dB. Microsoft's decoders on Windows (CPU and GPU) decoded such streams without frame 39 too, in a throwaway test (59 pictures, no error). On Windows `nvenc_streams_decode` decoded these streams with Microsoft's CPU decoder: full range (it reports BT.709 whether or not a stream says so, so the matrix is not checked), worst picture 39.9 and 40.1 dB luma, 48.3 and 47.1 dB chroma, the picture before it 7.8 dB. Struct sizes, offsets and versions pinned to the C header. The choice between NVENC and VA-API is unit-tested on every OS. WSL2 is no Linux desktop: nothing was captured |
| Encoding (NVENC, HEVC) | Encodes, not offered | The same test encodes HEVC. Its keyframe after the bitrate cut comes out coarse: 24.7 and 23.8 dB. Since D44 a refresh after a loss is no keyframe: 11060 bytes and at least 41.7 dB at 1278x720, 20753 bytes and 41.5 dB at 1920x1080, decoded by NVDEC without frame 39. A keyframe after the cut is still coarse. Presets, two-pass, the keyframe scale and adaptive quantization do not change that; a cap on the intra quantizer does, with keyframes 3.5 times the size of H.264's, and HEVC's P frames were no better. Kept off by decision. See [DECISIONS.md](DECISIONS.md) D34 and [PERFORMANCE.md](PERFORMANCE.md) |
| ScreenCast portal, tokens, refusals | Compiled, never run on a desktop | Ran once against a stand-in portal on a private bus (not in the repository): session, restored token, refusal, the end by the portal, the fd to the PipeWire client |
| Virtual displays and existing screens | Compiled, never run | `live_virtual_display` in `linux/host.rs`, ignored and gated by `WSF_LIVE_DISPLAY_TESTS=1`. Matching a stream with a pointer region is unit-tested |
| DMA-BUF, HEVC, choice of references | Not started | [DECISIONS.md](DECISIONS.md) D34 |

The permission check at the start of `wsf run` used to open the D-Bus connection
that all portal calls share, on a runtime that ended right after. Every later
call, the one for remote desktop included, would have hung. Each use now has its
own connection.

## Manual tests for Phase 3f: a Linux PC as the source

On spare PCs with an AMD, an Intel and an NVIDIA GPU (NVIDIA's proprietary
driver), once with GNOME and once with KDE Plasma (6.8 or later), in a Wayland
session, with the Windows PC as the viewer. Pair them and `allow <pc> extend`,
`allow <pc> view` and `allow <pc>` on the Linux PC. Set
`RUST_LOG=wsf_platform=debug` there. Do steps 2, 3, 5 and 6 on each GPU vendor.
AMD and Intel use VA-API, NVIDIA uses NVENC; none of them has run on a Linux
desktop.

1. `wsf run` reports no missing permission. Take the user out of the `render`
   group on a desktop that does not grant access to the GPU in another way: the
   warning names the group (AMD and Intel only).
2. AMD and Intel: `WSF_LIVE_GPU_TESTS=1 cargo test -p wsf-platform -- --ignored
   --nocapture gpu_encodes_h264`. Record the line with the driver and its packed
   headers. The frames must get smaller after the 60th. NVIDIA:
   `WSF_LIVE_GPU_TESTS=1 WSF_NVENC_OUT=<folder> cargo test -p wsf-platform --
   --ignored --nocapture gpu_nvenc_encodes`, then copy the folder to the Windows
   PC and run `WSF_NVENC_STREAMS=<folder> cargo test -p wsf-platform -- --ignored
   --nocapture nvenc_streams_decode` there. Record the encode times.
3. `WSF_LIVE_DISPLAY_TESTS=1 cargo test -p wsf-platform -- --ignored --nocapture
   live_virtual_display`. The dialog appears once, not on the second run.
4. `view <linux> on 1 2560x1440@60` on the PC. A monitor of exactly that size
   appears in the display settings. Repeat with `@165` and with 3840x2160. On
   Plasma before 6.8 a size other than 1920x1080 must fail with a message that
   says so.
5. Text must be sharp, and one pixel lines one pixel wide. A white page with
   black text must look as on the Linux PC. The cursor is in the picture.
6. Control through the picture: the pointer must be where the cursor is, on every
   corner of the virtual display. Move that display to the other side in the
   settings while the stream runs, and check again.
7. `unview 1`, then `view` again within a minute, and again after two minutes:
   no dialog, the windows on the display stay the first time.
8. Several monitors: `view <linux> on 1 screen 2`. Pick the wrong monitor in the
   dialog: the stream fails and names the right one, and the next try asks
   again. Pick the right one: it shows, and later tries do not ask.
9. Set a fractional scale (125 % and 150 %) on that monitor and repeat step 8 and
   step 6. The picture has the full pixel size.
10. Change the resolution of a monitor while it is viewed. The stream ends and
    comes back with the new size, or the viewer says that the screen is gone.
11. Refuse the dialog: the viewer reports a failure, and no dialog appears for a
    minute. Leave it unanswered: it goes away after two minutes.
12. Revoke the permission in the settings of the desktop, both while a stream runs
    and between two streams. The stream ends, and the next try asks.
13. Lock the screen, let it blank, and sleep and wake the PC while a stream runs.
    Record what the viewer shows. The stream comes back without help.
14. Stop the sharing from the panel of the desktop: the stream ends.
15. Loss: stream over Wi-Fi from another room. Every refresh is a keyframe here.
    Record loss, dropped frames and bitrate in [PERFORMANCE.md](PERFORMANCE.md).
16. CPU use of `wsf` at 2560x1440 with a 60 fps video full screen, with an
    unchanged desktop, and during the minute after a stream. Also record capture
    to encoded from `displays`.
17. With `wsf run --no-inject`: `view <linux> on 1 2560x1440@60` shows the
    picture, and moving the pointer over it does nothing on the Linux PC.
18. A PC with only an NVIDIA GPU now encodes, through NVENC. With
    `RUST_LOG=wsf_platform=info` the log names the GPU (`encoding with NVENC on
    ...`), and the viewer's `displays` shows H264. Do steps 4 to 6, 15 and 16
    there, and on a laptop with an Intel and an NVIDIA GPU, which must use NVENC.
    Then without the NVENC library (the `nouveau` driver, or the proprietary
    driver without `libnvidia-encode`), and in an X11 session: `wsf run` says
    what is missing, and a request is refused, not left hanging.

## Phase 3g status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Driver (`drivers/windows-display`): up to 4 monitors with one exact mode each, added, removed and kept alive over IOCTLs | Compiled | `build.cmd` with warnings as errors; reviewed once by reading, then changed without another review |
| Package (INF, catalog) | Compiled | Microsoft's InfVerif and Inf2Cat accept it; unsigned |
| Monitor description (EDID) | Done in simulation | `edid_test`, part of the build |
| Client in `wsf` | Compiled | Phase 3e above |
| Installing, loading, showing a monitor | Not run | Needs a spare machine or a virtual machine with test signing: [drivers/windows-display/README.md](../drivers/windows-display/README.md) |

Manual test on that machine, after the steps of the README up to its step 4:

1. `view <that machine> on 1 2560x1440@60` from another
   device. A monitor appears in Settings > System > Display with exactly that
   size and rate, named "WSF Display". Repeat with 2560x1440 at 165 Hz,
   3840x2160 at 60 Hz and 5120x2880 at 60 Hz.
2. Move it in the arrangement, put a window on it, end the stream, start it
   again within a minute and after two minutes: the place and the window are
   kept.
3. Kill `wsf` while the monitor exists: it disappears within about 6 s.
4. Sleep and resume with a monitor and without one, then add one.
5. Disable and enable the device in Device Manager while monitors are being
   added; remove the device while one exists. No hang, no crash of the driver
   host (`WUDFHost`) in the event log.
6. CPU use of `WUDFHost` with an unchanged desktop: close to 0.

## Phase 2c status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Session detection (`XDG_SESSION_TYPE`, then `WAYLAND_DISPLAY`, then `DISPLAY`) | Compiled, unit-tested | `linux_state` tests, run on Windows and Linux |
| Wayland injection (RemoteDesktop portal v2, `persist_mode` 2, `ConnectToEIS`, EI sender over `reis`: keyboard, absolute pointer, buttons, discrete scroll) | Compiled, never run | Clippy and tests under WSL2; no portal or desktop there. Hyprland and Sway report the missing portal |
| Wayland screens (EI absolute pointer regions, logical pixels, `scale_milli` 1000) | Compiled, never run | Region-to-screen conversion and primary choice unit-tested |
| Restore token (`<home>/portal-restore-token`, atomic, mode 0600, replaced after every Start) | Compiled, unit-tested | Round trip, replacement, junk rejection and mode 0600 tested on Linux |
| X11 injection (XTest: keycode = evdev + 8, absolute motion on the root window, buttons 1/2/3/8/9, wheel buttons 4 to 7 from accumulated notches) | Compiled, never run | Keycode, button and wheel helpers unit-tested; no X server used |
| X11 screens (RandR 1.5 `GetMonitors`, root window fallback, `scale_milli` 1000) | Compiled, never run | Primary-screen choice unit-tested |
| Permission report (session type, portal or X display) | Compiled, never run | `wsf run` prints what is missing |
| Linux capture and cursor warp (controller side) | Not started | Return `Unsupported`; next step |
| uinput | Not planned for now | Weakest consent model; an admin-installed opt-in later ([D23](DECISIONS.md)) |
| Live injector test | Written, never run | `live_injector` in `linux.rs`, ignored and gated by `WSF_LIVE_INPUT_TESTS=1` |

Nothing on Linux injected input or opened a portal session: WSL2 has no
GNOME or KDE portal, and the PC is in use (no live input there, WSLg
included). The manual steps below are the first real run.

## Manual tests for Phase 2c: a Linux machine as a receiver

The Windows PC controls a spare Linux machine (or a Linux install on a
second disk) on the same LAN, paired with it. Run these at both machines
yourself. Escape hatch: Ctrl+Alt+Shift+F12 on the PC, or `quit` in the
Linux console from an SSH session; the portal session also ends from the
desktop's "remote desktop" indicator (GNOME) or notification (KDE).

1. Build on the Linux machine: rustup, then `cargo build --release` in the
   repository. No C libraries are needed.
2. GNOME on Wayland (Ubuntu 26.04 or Fedora): `wsf run`. Expect
   `waiting for the remote desktop permission dialog on this screen` and a
   dialog naming the app; allow keyboard and pointer. No
   `peers cannot control this device` line, no `permission missing` line.
   Refuse it once instead: expect
   `peers cannot control this device: input injection failed: the remote desktop permission was refused`.
3. Restore token: `ls -l <home>/portal-restore-token` shows mode
   `-rw-------`. `quit` and run again: expect `restoring the remote desktop
   permission` and record whether a dialog still appears (expected on
   GNOME before 51 and Plasma before 6.7). Revoke the grant in the desktop's
   settings, if it lists one, and run again: a fresh dialog appears.
4. In the Linux console `allow <PC>`; on the PC `screens` lists the Linux
   monitors in logical pixels at 100 % (a 4K panel at 200 % shows as
   1920x1080). With two monitors, check both rectangles and the primary
   flag against Settings > Displays.
5. `wsf run --kvm` on the PC, `place <Linux> right` (or left), cross: the
   pointer enters at the proportional height; push into every edge and
   corner of every monitor, including the top bar and hot corners; cross
   back.
6. Typing: keys are physical positions and the Linux keyboard layout picks
   the characters. Compare US and ABNT2 on both sides, matched and
   mismatched: letters, digits, punctuation, dead keys, ç, the ISO key next
   to left Shift, AltGr combinations, Caps Lock, F1 to F12, Super (the
   Windows key opens Activities or the KDE menu), arrows, keypad, Num Lock,
   Menu, PrintScreen.
7. Mouse: left, right, middle, back, forward; double- and triple-click;
   drag a window and drag-select text; wheel up, down, tilt or Shift+wheel,
   and a high-resolution wheel (fractional notches). Record the scroll
   direction (EI's axis sign is unverified) and whether high-resolution
   scrolling is smooth.
8. Hotkey and releases: Ctrl+Alt+Shift+F12 on the PC while controlling;
   `release` and `deny <PC>` on Linux; hold a key and a button on Linux
   and cut the PC's network: Linux releases them within half a second.
9. End the session from the desktop (GNOME's indicator, KDE's
   notification) while controlled: expect a `remote desktop session ended`
   warning, injection errors on the next input, and no stuck keys. Restart
   wsf for a new session.
10. KDE Plasma 6 on Wayland: repeat steps 2 to 9. Record the Plasma
    version and whether the dialog lets keyboard or pointer be unticked
    (without the pointer, start fails after 10 s: no absolute pointer
    device).
11. An X11 session (GNOME on Xorg, Xfce or similar): `wsf run` prints no
    dialog line; repeat steps 4 to 8. X11 screens come from RandR; record
    them with a rotated or mirrored monitor too. Lock the screen and type:
    record whether keys reach the locker (XTest input goes where physical
    input goes, so they probably do).
12. Hyprland or Sway, if available: expect `peers cannot control this
    device: not supported on this platform: this Wayland compositor has no
    RemoteDesktop portal ...`.

Record results here and the levels in
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md).

## Phase 2b status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| macOS screens (`CGGetActiveDisplayList`, points, `scale_milli` 1000) | Run on one Mac | `cargo check` and `cargo clippy -D warnings` for `aarch64-apple-darwin` and `x86_64-apple-darwin` on Windows |
| macOS injection (`CGEventPost` at the HID tap, tagged events, explicit modifier flags, click counts, line scrolling) | Run on one Mac, F keys fail | As above; modifier flags, double-click counting and scroll accumulation unit-tested on Windows (`macos_state`). The Fn and keypad flags of key events and F13 to F15 for Print Screen, Scroll Lock and Pause came after the session: type-checked only |
| macOS capture (active HID-level event tap on its own run loop, shared `CaptureFilter` and lease, tap re-enabled after a timeout) | Built, never run | As above; flags-changed decoding and button and scroll conversions unit-tested on Windows |
| Cursor warp (`CGWarpMouseCursorPosition`, then re-association) | Built, never run | As above |
| Permission report and requests (Accessibility, Input Monitoring, Post Event) | Run on one Mac | `wsf run` prints missing ones; `permissions()` is empty on other OSes |
| Secure Event Input detection | Not done | No maintained binding exposes `IsSecureEventInputEnabled`; documented limitation in [SECURITY.md](SECURITY.md) |
| Live adapter test | Built, never run | `live_adapters` in `macos.rs`, ignored and gated by `WSF_LIVE_INPUT_TESTS=1` |

On Windows this code can only be type-checked (see
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md)).

## Phase 2a status (2026-12-16)

| Roadmap item | Status | Evidence |
|---|---|---|
| `wsf-platform` crate with capture and injection adapters | Windows capture and macOS injection run on hardware; the other halves and Linux never run | Adapter helper unit tests; live tests ignored and gated by `WSF_LIVE_INPUT_TESTS=1` |
| Ownership state machine, loss of peer releases everything | Done in simulation | Unit tests; integration tests for Stop, silence (blackhole), session loss mid-drag, unpair, deny, release, shutdown, hotkey |
| Edge transitions across a basic topology, mixed resolutions and scales | Done in simulation | `KvmController` unit tests; loopback crossing round trip |
| Emergency local hotkey without the network | Run on hardware, with the network up | Capture filter unit tests; integration tests on both roles. Three times on the PC in the hardware session |
| Low-latency input channel (datagrams plus reliable stream), sub-second heartbeat | Done in simulation | 100 ms keepalives both ways, 500 ms silence timeout; datagram validation tests |
| Input latency measurement | Not started | Out of scope for 2a (only counts of dropped capture events are logged) |
| Clipboard sync | Not started | Out of scope for 2a |

Not in 2a or 2b by design: cross-machine drag, relative (raw) mouse mode for
games, taking control back by local activity on the receiver, a GUI, a
visible "being controlled" indicator beyond the console line. Ctrl/Cmd
remapping came after the first hardware session as the key map
([D21](DECISIONS.md)), level 5.

## Manual hardware tests for Phase 2a and 2b (weekend batch)

The setup: the Windows PC (keyboard, mouse, two 1440p monitors) controls the
MacBook Pro (M5, macOS 26 or 27) in part A; the MacBook controls the PC in
part B. Both are on the same LAN and paired (see "Remaining before Phase 1
counts as validated" below).

These steps move the real cursor and swallow local input. Run them yourself,
at both machines, with nothing open that matters; never let a script or a
tool run them. Escape hatches: the hotkey, and `release` or `quit` on the
controlled device. Ctrl+Alt+Del on the controlling Windows PC should end
control as well; that is compiled, not tried (open problem 5 above). On the Mac, turn on Remote Login (System Settings > General > Sharing) first, so
`ssh <mac> pkill -x wsf` from the PC ends everything if the Mac's keyboard
and trackpad are swallowed.

### Preparation on the Mac

1. Install the Xcode Command Line Tools (`xcode-select --install`) and
   rustup; the toolchain in `rust-toolchain.toml` installs itself. Run
   `scripts/check.sh`: the first macOS compile, link and test run. Record
   any failure here; the macOS adapter has never been built before.
2. Permissions. Run `wsf run` (from `target/release`) and note the
   `permission missing:` lines. Grant them in System Settings > Privacy &
   Security to the app macOS names, which is the terminal app (Terminal,
   iTerm) when `wsf` runs in one:
   - macOS 26: Accessibility and Input Monitoring. A prompt should appear.
   - macOS 27.0 to 27.2: Device Control and Data Access, and Input
     Monitoring.
   - macOS 27.3 or later: System & App Protection Override and Input
     Monitoring. Expect no prompt: add the terminal with +, click OK on each
     warning and choose the full "Override System Protections" grant, then
     look for the "Accessing keyboard and mouse" menu bar indicator. Also
     try the narrower "Choose Apps" grant first and record whether
     injection and capture work with it (reports say capture does not).

   Restart `wsf run`: no `permission missing:` line. Record the macOS
   version, which prompts appeared and which grant was needed. Grants given
   to an unsigned binary itself (not the terminal) may be lost on rebuild:
   record whether that happens.
3. Adapter self-test on each machine, while nobody else uses it:
   `WSF_LIVE_INPUT_TESTS=1 cargo test -p wsf-platform -- --ignored
   live_adapters`. Expect a pass, the cursor jumping to the primary screen
   centre and a Shift tap.

### Part A: the Windows PC controls the MacBook

4. `wsf run` on the Mac: no `peers cannot control this device` line. In its
   console: `allow <PC>`. On the PC, `screens` lists the Mac's display in
   points at 100 % (the "looks like" size in System Settings > Displays,
   for example 1512x982 on a 14-inch panel at the default setting), and the
   PC's two 2560x1440 monitors with their Windows scale.
5. `wsf run --kvm` on the PC: `input capture on`. In its console
   `place <Mac> right` (or left, matching the desk; the edge is the outer
   edge of the monitor on that side). `peers` shows `placed right` on the
   PC and `control allowed` for the PC on the Mac.
6. Crossing: move to that edge. Expect `control started` on both, the PC's
   cursor parked at the centre of its primary monitor and the Mac pointer
   entering at the proportional height. Pointer speed on the Mac: record
   whether it feels right going from 1440p pixels to Retina points.
7. Edges on the Mac: push into every edge and corner, the menu bar and the
   Dock (does the Dock reveal and do hot corners fire?). The pointer stays
   on the Mac's screen; the PC's cursor does not drift.
8. Return: cross back. `control ended <Mac> returned`, the PC's cursor at
   the matching height of its edge, no re-crossing until it leaves the
   edge.
9. Typing on the Mac. Keys are physical positions and the Mac's input
   source decides the characters, so compare the Windows layout (US or
   ABNT2) with the Mac's input source (U.S., ABC, Brazilian) both matched
   and mismatched: letters, digits, punctuation, dead keys (´ ` ~ ^), ç, the
   ISO key next to left Shift on ABNT2. There is no modifier remapping in
   this phase: Windows Ctrl arrives as Control (Ctrl+C does not copy), the
   Windows key is Command (Win+C, Win+V, Win+Tab, Win+Space), Alt is
   Option and AltGr (right Alt) is right Option. Also Caps Lock (on the Mac
   it should toggle once per press), F1 to F12, Delete, Home, End, Page
   Up/Down, arrows, keypad, Num Lock (the Mac's Clear), Insert,
   PrintScreen and Pause (no Mac key: PrintScreen is ignored), and the Menu
   key.
10. Keys held across transitions: `control <Mac>` in the PC console with
    Enter held for a second: control starts, Enter does not repeat on the
    Mac, nothing stays pressed. Hold Shift while crossing back: no stuck
    Shift on the Mac.
11. Mouse on the Mac: left, right, middle, back and forward buttons;
    double-click (open a Finder folder) and triple-click (select a
    paragraph in TextEdit); drag a window and drag-select text; wheel up
    and down; tilt or Shift+wheel. With the Mac's natural scrolling on,
    compare the direction with a mouse plugged into the Mac. Crossing back
    is blocked while a button is held.
12. Emergency hotkey on the PC while controlling: Ctrl+Alt+Shift+F12 gives
    the PC its keyboard and mouse back at once and they stay local; the Mac
    shows `control ended`, nothing stuck. Repeat with the Mac's network
    off. Hold AltGr while crossing both ways: no stuck Ctrl on the PC.
13. Network loss: hold a key and a mouse button on the Mac, then cut the
    PC's network. Within about half a second the Mac releases them and the
    PC gets its input back. Repeat on Wi-Fi to see whether the 500 ms
    silence timeout ends control spuriously (tune `Timeouts` if so).
14. `release` and `deny <PC>` on the Mac while controlled; `unpair` on
    either side; `quit` on each side. Each ends control on both, nothing
    stays pressed.
15. Kill the PC's `wsf` (Task Manager) while controlling: the PC's input
    returns (Windows drops the hooks), the Mac releases within half a
    second.
16. Protected input on the Mac: type into a password field (Safari, a
    System Settings authentication dialog) and record whether posted keys
    arrive. Lock the Mac (Win+Ctrl+Q, which is Command+Control+Q) and try
    to type: nothing should reach the lock screen. On the PC, focus an
    elevated window and cross: record whether capture still sees input.
17. Revoke the Post Event grant on the Mac while it is controlled: record
    what happens (expected: injection stops; check the Mac's own input
    stays usable).
18. Load: a 1 kHz or 8 kHz mouse at full speed on the PC while controlling:
    watch for `input capture dropped N events` at quit and for Windows
    removing the hook (input suddenly local again).

### Part B: the MacBook controls the Windows PC

19. `wsf run` on the PC and `allow <Mac>`; `wsf run --kvm` on the Mac:
    `input capture on; emergency release: Control+Option+Shift+F12 (with Fn
    on laptop keyboards)`. If it prints `input capture unavailable`, check
    Input Monitoring and Post Event. `place <PC> left` (or where it is).
20. Crossing from the trackpad into the PC, across both monitors and back.
    The Mac's cursor parks at the centre of its display: record whether it
    visibly jitters, and whether motion stops when the parked cursor would
    reach a screen edge (the adapter reports the proposed location; if
    macOS clamps it, it must switch to the event's delta fields).
21. Typing on the PC from the Mac keyboard: Command arrives as the Windows
    key (Cmd+C does not copy; use Control+C), Option is Alt, right Option is
    AltGr (try ABNT2 or US-International on Windows). Caps Lock: one press
    toggles it once on the PC; record the Mac's own Caps Lock light. Fn
    stays local; F-keys need Fn unless "Use F1, F2, etc. keys as standard
    function keys" is on. Record what the Touch ID key and media keys do.
    On an ISO (for example Brazilian) MacBook keyboard, macOS may swap the
    codes of the key left of 1 and the key next to left Shift; the adapter
    does not correct this yet, so record whether those two keys arrive
    swapped on the PC.
22. Trackpad and mouse on the PC: click, tap-to-click, two-finger click
    (right button), drag; two-finger scrolling (fractional, arrives as
    wheel units: record smoothness and direction with natural scrolling on
    and off); a wheel mouse plugged into the Mac. Gestures (Mission
    Control swipes, pinch) are not captured: record whether they act on the
    Mac during control.
23. Hotkey on the Mac while controlling: Control+Option+Shift+F12 (with Fn)
    gives the Mac its input back at once; the PC shows `control ended`.
    Repeat with the network cut.
24. Repeat steps 10, 13 and 14 in this direction. Kill the Mac's `wsf`
    (`ssh <mac> pkill -9 -x wsf` from the PC): the Mac's input returns at
    once, the PC releases within half a second.
25. Secure Event Input: turn on Terminal > Secure Keyboard Entry (or open a
    password field) on the Mac, cross to the PC and type. Expected: keys
    are not forwarded and reach the Mac instead, the mouse still works and
    can cross back; the hotkey does not work in this state. Record what
    happens.
26. At `quit` on the Mac, look for `macOS disabled the event tap N times`
    and `input capture dropped N events`.

Record results in this file and the levels in
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md) (level 6 only for what was
observed).

## Phase 1 status (2026-12-16)

Phase 1 is complete in simulation; its hardware validation runs in the same
batch as Phase 2a (see "Remaining before Phase 1 counts as validated").

| # | Criterion | Status | Evidence |
|---|---|---|---|
| 1 | Private repo, `main` and `development`, release-only CI | Done | Licensed MIT OR Apache-2.0 since 2026-12-17, public since 2026-12-18 with the first release (D39). GitHub default branch `main` (chosen 2026-12-17); all work targets `development` (see AGENTS.md). The release workflow ran on GitHub for the first time on 2026-12-18 and published 0.1.0 |
| 2 | Local gate passes | Done on Windows and Linux | `scripts/check.sh` on Windows 11; fmt, clippy, all tests including ignored, release build on Ubuntu 26.04 (WSL2) |
| 3 | mDNS discovery between machines | Done for Windows and macOS | First hardware session above. Linux: two processes on one host discover each other |
| 4 | Pairing code comparison | Done on hardware | Integration tests; console demos on Windows and Linux |
| 5 | Automatic connection, names, platform, RTT | Done on hardware | Integration tests; console demos |
| 6 | Unpaired, copied certificate, wrong version refused | Done in simulation | Integration tests |
| 7 | Network loss detected, reconnection, restart | Done in simulation | UDP impairment proxy (10 % loss, blackout), graceful and crash restart tests |
| 8 | Unpair is immediate on both sides | Done in simulation | Integration tests; console demos |
| 9 | Automated tests for 4 to 8 | Done | 22 unit, 18 integration, 1 mDNS test (ignored by default), 1 CLI demo |
| 10 | Feasibility report and capability matrix | Done | [FEASIBILITY.md](FEASIBILITY.md), [PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md) |

Deferred from the Phase 1 list, with reasons in [DECISIONS.md](DECISIONS.md):

- Platform adapter traits (D8): arrived in Phase 2a with the Windows
  adapter (`InputInjector`).
- OS credential storage for the identity key (D10).
- Post-quantum key exchange (D12).

## Remaining before Phase 1 counts as validated

Steps 1 to 4 were done once between the Windows PC and the MacBook on 2026-12-17.
Steps 5 to 7 and every pair with a Linux machine are open.

Run on real hardware, on the same LAN:

1. Build on the MacBook: `scripts/check.sh` (first macOS compile).
2. On each pair of machines (Windows, macOS, Linux): `wsf run` on both and
   confirm `discovered` shows the other within a few seconds. Windows will
   show a firewall prompt the first time; allow private networks only.
3. `accept` on one, `pair <id-prefix>` on the other, compare codes, `y` on
   both.
4. `peers` and `ping <id-prefix> 20`: record the RTT in
   [PERFORMANCE.md](PERFORMANCE.md).
5. Unplug the network cable or turn Wi-Fi off for 15 s: expect
   `disconnected` within 8 s and `connected` again after reconnecting.
6. Sleep one machine, wake it: expect reconnection without input.
7. `unpair` on one side: both report it, and the session does not come back.

## Phase 3b log

- Found while repeating the console test: after a dial that the peer cancelled
  at once, quinn keeps the connection until the idle timeout, and shutting down
  waited up to 10 s for it. Shutdown now gives connections 1 s to drain.
- Connected the media core to the node: a first frame on every stream that
  says what it is for, display requests on the session, one media connection
  per stream, dialed by the source.
- Found while testing: both connections of a stream can report its end first,
  so each side now knows which one has the reason; a stream that ends while the
  media connection is still being set up gives its reason at once.
- The local cursor now moves before input becomes local again when control ends
  with a warp. Before, a motion in between counted from the parking point,
  which through a picture would have taken control again.
- Changes to the media core: the play loop presents the last picture again
  every 500 ms without frames, because only that tells that the window was
  closed over a still picture; a capture can report that its screen moved; the
  sum of the latency estimate saturates, because half of it comes from the
  peer.

## Phase 2c log

- Added the Linux receiver adapter: RemoteDesktop portal and EI on Wayland
  (`ashpd`, `reis`), XTest and RandR on X11 (`x11rb`), picked by session
  type at runtime ([D22](DECISIONS.md)). No C libraries.
- `injector` takes the node home on every OS, for the Linux restore token.
  `wsf run` on Wayland starts the portal session before the node, so
  screens are known before a controller crosses.
- Pure helpers (session detection, X keycodes and buttons, wheel clicks,
  region-to-screen conversion, restore-token file) live in the cfg-free
  `linux_state` module, tested on Windows and Linux. The X11 injector
  reuses `macos_state`'s notch accumulator.
- Validated under WSL2 Ubuntu 26.04: `cargo fmt`, `cargo clippy -D
  warnings`, `cargo test` (the live test skipped by its gate) and a release
  build. Nothing was run against a desktop.

## Phase 2b log

- Added the macOS adapter (`objc2-core-graphics`, `objc2-core-foundation`,
  `objc2-application-services`, see [D20](DECISIONS.md)) and the
  permission report in `wsf run`.
- Put the adapter's state logic (modifier flags, flags-changed decoding,
  click counting, scroll accumulation, button numbers) in the cfg-free
  `macos_state` module so its unit tests run on Windows.
- Added the `aarch64-apple-darwin` and `x86_64-apple-darwin` targets and
  type-checked the workspace for both with `cargo check` and `cargo clippy
  -D warnings`. Without a Mac nothing was built into a binary or run.

## Phase 2a log

- Added the `wsf-platform` crate (Windows screens, low-level hooks,
  `SendInput`; `Unsupported` elsewhere), the only crate with `unsafe`.
- Added screens, the input stream and pointer datagrams to the protocol,
  the control permission, the layout file and the console commands.
- Generated the key tables from Chromium's `dom_code_data.inc` (commit
  `863ae6f`).
- Added symmetric keepalives (receiver to controller) so a controller
  restores local input within the silence timeout on a dead network.
- Review fixes: the emergency hotkey latches the lease (a lost hotkey report
  can no longer let the next renewal re-arm suppression); AltGr's fake Ctrl
  release follows its press; an integration test covers control after the
  duplicate-session race of a real pairing; release packages ship
  `THIRD_PARTY_NOTICES.md`.

## Phase 1 log

- Created the private repository, branches, release workflow, workspace and
  documentation.
- Researched virtual displays, input, video, audio, Rust libraries, GUI
  frameworks, licenses and GitHub Actions costs.
- Implemented identity, trust store, QUIC transport, pairing, discovery,
  session lifecycle and the `wsf` console.
- Found and fixed during validation and review: `wsf run --port` was
  ignored without `--bind`; the release workflow would have overwritten
  README.md with cargo-deny's; discovery had no cap on devices or addresses;
  `pair <id-prefix>` did not check the device reached.
