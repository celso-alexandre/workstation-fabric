# Workstation contexts: saved setups, switching and local actions

Research date: 2026-12-21. Scope: Phase 6 of [ROADMAP.md](../ROADMAP.md). A
context is a named setup that switches several devices at once (display
assignments, arrangement and key maps, audio routes, clipboard sharing) and
runs local actions on one device (launch an application, place its window,
switch a monitor's input over DDC/CI, notification and clipboard policies).
The decisions taken from this are D58 to D63 in
[DECISIONS.md](../DECISIONS.md).

## Conventions

- **Verified** statements carry a source tag like `[S12]`, resolved in the
  [Sources](#sources) list. "Verified" means the statement was read at that
  address during this research; nothing here was tested on hardware.
- **Inference** marks conclusions drawn from verified facts. They need
  confirmation.
- ddcutil is GPL-2.0: it is cited for facts (packet layouts, delays, test
  vectors from the DDC/CI specification it quotes), never copied. ddc-rs,
  mccs-rs, m1ddc, MonitorControl and display-switch are MIT.
- The DDC/CI 1.1 and MCCS 2.2a specifications themselves were not read (not
  freely available). The framing below comes from three implementations that
  agree and from the specification's test vectors as ddcutil quotes them.

---

## 1. Summary

- **Saved setups are stored per machine and applied whole elsewhere too.**
  PowerToys Workspaces stores apps with their window positions and monitors
  [S1][S2]; autorandr and kanshi store output configurations matched by EDID
  or output names [S5][S6]; DisplayFusion stores window positions by process
  [S9]. None of them coordinates several machines.
- **Partial failure differs by tool.** PowerToys Workspaces reports each app,
  leaves started apps running on a cancel and undoes nothing [S1]. Home
  Assistant's scenes skip entities that do not exist and leave the rest
  applied [S14][S15]. kanshi treats a profile as a whole and forgets it when
  applying fails [S7].
- **Missing monitors.** PowerToys Workspaces puts a window whose monitor is
  gone on the primary monitor, minimized [S3]; kanshi and autorandr do not
  apply a profile whose outputs are not all connected [S5][S7].
- **Window placement:** Windows and macOS can move other applications'
  windows (`SetWindowPos`, the Accessibility API with its permission)
  [S28][S32]. Wayland gives a client no way to place another client's window
  [S37][S38][S39]; only compositor interfaces do (sway, Hyprland, KWin
  scripting) [S40][S41][S42], and GNOME needs a Shell extension (inference).
  X11 sessions are gone from GNOME 50 and Ubuntu 26.04's own session, and
  Plasma 6.8 is Wayland only [S45][S46][S47].
- **Do Not Disturb:** neither Windows nor macOS has a public API that turns it
  on [S26][S27][S23]. GNOME's switch is a setting (`show-banners`) [S50];
  KDE Plasma has `Inhibit` on its notification service, released when the
  caller leaves the bus [S53][S54].
- **DDC/CI:** the same packets on every OS. Windows sends them through
  `dxva2` [S61][S62][S63]; Linux through `/dev/i2c-N` [S71]; macOS on Apple
  silicon only through the private `IOAVService` functions [S17][S19].
  Monitors differ: input values, quirks in replies and capabilities strings,
  and DisplayPort monitors that leave the machine they switched away from.

---

## 2. Saved setups in existing tools

### 2.1 PowerToys Workspaces (Windows)

- Stores per app its name, title, executable path, package and AUMID,
  command-line arguments, whether it ran as administrator, minimized or
  maximized, its rectangle and monitor number; per workspace the monitors with
  their DPI and rectangles, and whether existing windows are moved [S2].
- Launches each app, then moves its window: it cannot start an app at a
  position [S1]. It takes the visible top-level windows that appear after the
  launch (not tool windows, not captionless popups, on the current virtual
  desktop), matches them to the app by process name or install path, and
  places them with `SetWindowPlacement`, scaled by the ratio of saved and
  current DPI [S3][S4].
- Waits up to 10 s for apps (restarted while windows keep appearing), then 3 s
  for placement [S3].
- A monitor that is gone (matched by number): the window goes to the primary
  monitor's work area, minimized [S3].
- Partial failure: a status per app; exit code 10 when an app failed, was
  skipped or has no confirmed placement; started apps stay on a cancel and
  nothing is rolled back; the documentation advises against retrying a launch
  that timed out [S1].
- Apps that run as administrator cannot be placed by a non-elevated
  PowerToys [S1][S30].

### 2.2 autorandr and kanshi (Linux)

- autorandr `--save` writes a profile whose `setup` lists the expected EDIDs
  (wildcards allowed); `--change` applies the profile that matches, else keeps
  the configuration or applies `--default`; hooks run before and after a
  switch [S5].
- kanshi profiles name outputs by connector (possibly unstable across
  reboots) or by "Make Model Serial"; a profile applies when its outputs match
  all connected outputs, the first in the file wins, and `exec` commands run
  after a successful apply in no guaranteed order. A failed apply is logged
  and the current profile forgotten [S6][S7].

### 2.3 display-switch

A Rust daemon (MIT) that switches monitor inputs over DDC/CI when a USB device
connects or disconnects (for example a USB switch shared by two machines). Its
`display-switch.ini` names the inputs (`Hdmi1`, `DisplayPort2`, raw values such
as `0x10`) and per-monitor sections whose `monitor_id` is a case-insensitive
substring of the monitor's ID; it runs on Windows, macOS and Linux [S8]. Its
README notes that USB-C ports usually answer as DisplayPort 2 [S8].

### 2.4 DisplayFusion

Window Position Profiles save the windows open at the moment, identified by
process file name, window class and text; they launch nothing. A profile can
be tied to a Monitor Profile and is applied 15 to 20 s after it [S9]. Monitor
profiles load from a hotkey or its command-line tool [S10].

### 2.5 Software KVMs

- Deskflow (and Input Leap, Synergy before it): one configuration file with
  `screens`, `aliases`, `links` and `options` (clipboard sharing among them);
  hotkeys switch screens. No profiles: "You can have multiple config files",
  chosen with `--config` [S11].
- Mouse Without Borders: up to four computers arranged by dragging, clipboard
  sharing, no saved layouts [S12].

### 2.6 Home Assistant scenes

A scene stores a target state per entity. Applying it groups entities by
domain and runs the domains in parallel; a domain without support is logged
and skipped; an entity that does not exist is logged and skipped; one already
in the target state gets no call [S13][S14][S15]. Inference: "snapshot, then
apply what can be applied and skip the rest without undoing it" is the closest
precedent for a context.

### 2.7 macOS display tools

m1ddc (MIT) switches inputs with values 15 and 16 (DisplayPort 1 and 2), 17
and 18 (HDMI 1 and 2) and 27 (USB-C), and has an `input-alt` for some LG
displays that writes VCP 0xF4 with the source address 0x50 [S16][S17].
BetterDisplay's maintainer calls the LG values "more like recommendations"
that vary by display [S20]; Lunar's FAQ says some LG models take inputs 3 and
4, others 1 and 2 [S21].

### 2.8 What carries over

- Store a part per device and apply it whole: every tool above keeps the
  setup of one machine. Coordinating machines is new here.
- Apply what can be applied, report per item, undo nothing (PowerToys, Home
  Assistant).
- Skip what is already in place (Home Assistant), so a switch does not restart
  what both setups keep.
- Launch, then wait for the window with a timeout (PowerToys: 10 s).
- Identify monitors by EDID where the OS allows it (autorandr, kanshi, m1ddc,
  ddcutil), and let the input values come from the monitor's capabilities or
  the user, not from a table alone (display-switch, m1ddc, Lunar).

---

## 3. Local actions per OS

### 3.1 Launching

- Windows and Linux: start the program file. Whether it already runs can be
  checked by the path of running processes (inference).
- macOS: `open` reuses a running instance unless `-n` is given; `--args`
  passes arguments, and whether they reach an app that already runs is not
  documented [S36].

### 3.2 Placing windows

- **Windows.** `SetWindowPos` moves top-level windows in screen coordinates;
  `SWP_ASYNCWINDOWPOS` posts the request to the window's thread, so a hung
  window does not block the caller [S28]. User Interface Privilege Isolation
  drops messages to windows of processes with higher rights [S29], so a
  normal process cannot move an elevated window (PowerToys needs to run
  elevated for that [S30]). A thread that is not per-monitor DPI aware gets
  virtualized coordinates [S31].
- **macOS.** The Accessibility API sets `kAXPositionAttribute` (global, top
  left of the menu-bar screen at 0,0) and `kAXSizeAttribute` of another app's
  windows [S32][S33], for a process the user trusts under Privacy & Security,
  Accessibility [S34][S35].
- **Linux, Wayland.** xdg-shell has no request that sets a position: `move`
  is an interactive move that needs a serial from user input [S37].
  wlr-foreign-toplevel-management can maximize, minimize, activate and
  fullscreen others' windows but not move them, and KWin, Mutter and others
  do not implement it [S38]; ext-foreign-toplevel-list is read only [S39].
  sway (`move position`, `move to output`), Hyprland (dispatchers) and KWin
  (scripts loaded over D-Bus) can place windows through their own interfaces
  [S40][S41][S42][S43]. GNOME needs a Shell extension (inference).
- **Linux, X11.** `_NET_MOVERESIZE_WINDOW` asks the window manager to move and
  resize a window [S44]. But Mutter dropped its X11 backend in GNOME 50
  [S45], Ubuntu 26.04's session is Wayland only (X11 apps run through
  XWayland) [S46], and Plasma 6.8 is Wayland exclusive [S47][S48].

### 3.3 Do Not Disturb

- **Windows.** `SHQueryUserNotificationState` only reads the state [S26].
  Starting a focus session (`FocusSessionManager.TryStartFocusSession`) is a
  Limited Access Feature that needs a token from Microsoft [S27]. Inference:
  tools that turn it on use undocumented interfaces.
- **macOS.** `INFocusStatusCenter` only reads whether a Focus is on [S23].
  The Shortcuts action "Set Focus" can turn one on [S24], and `shortcuts run
  "Name"` runs a shortcut from the command line [S25]: a user's own shortcut is
  the only route, and only at the moment it runs.
- **Linux, GNOME.** The Do Not Disturb switch is the inverted
  `org.gnome.desktop.notifications show-banners` setting [S49][S50]; GNOME's
  notification service has no `Inhibit` [S51], nor does the freedesktop
  specification [S52]. The setting persists: a process that sets it and
  crashes leaves it so (inference).
- **Linux, KDE Plasma.** `org.freedesktop.Notifications` has `Inhibit(desktop
  entry, reason, hints)` returning a cookie, `UnInhibit(cookie)` and an
  `Inhibited` property [S54]; Plasma watches the caller's bus name and lifts
  its inhibitions when it goes away [S53].

---

## 4. DDC/CI

### 4.1 Framing

- The monitor answers at the 7-bit I2C address 0x37. A write is `0x6E 0x51
  (0x80 | n) data… checksum`, where the checksum is the XOR of 0x6E, 0x51, the
  length byte and the data. With Linux's i2c-dev the program writes from 0x51
  on; the bus sends the address byte [S55][S59][S60].
- A reply is `0x6E (0x80 | n) data… checksum` with the checksum the XOR of
  0x50 and every byte from 0x6E on [S55][S60][S18].
- Test vectors of the specification as ddcutil quotes them [S55]: the request
  `6E 51 82 F5 01` has checksum 0x49; `6E 51 81 B1` has 0x0F; the reply `6E 82
  A1 00` has 0x1D; the null message `6E 80` has 0xBE.
- Get VCP Feature: request data `01 code`; reply data `02 RC code TP MH ML SH
  SL` (result 0 OK, 1 unsupported; type 0 a set parameter, 1 momentary; maximum
  and current value, high byte first) [S55][S18]. Set VCP Feature: `03 code VH
  VL`, no reply [S55][S56].
- The null message (length 0) means no answer or not ready; monitors send it
  while switching inputs [S55].
- Quirks seen by ddcutil: replies that start with 0x6E twice; an LG model with
  0x51 in the length byte [S55][S18].
- Delays: 40 ms between a request and reading its reply, 50 ms after a set,
  50 ms between capability fragments [S57][S59]; Windows documents about 40 ms
  for a get and 50 ms for a set [S61][S62]; m1ddc reads after 50 ms [S17].
- At most 35 data bytes; a capability fragment carries at most 32 [S56].

### 4.2 Capabilities

- Request `F3 OH OL`, reply `E3 OH OL` and up to 32 bytes; the offset grows by
  each fragment's length and an empty fragment ends the string [S55][S58].
  Windows does this in `CapabilitiesRequestAndCapabilitiesReply`, which can take
  seconds [S63].
- The string lists features under `vcp(...)`, each a two-digit hex code,
  optionally followed by its values in parentheses: `60(0F 11 12)`. Real
  strings break the form: no spaces between codes (`0203(10 00)0405`), junk
  before a tag, no outer parentheses, a trailing NUL, nested values, lowercase
  hex, duplicates [S64]. A parser that reads hex in pairs of two characters
  handles the missing spaces [S65].

### 4.3 Input values (VCP 0x60)

- 0x01 and 0x02 VGA, 0x03 and 0x04 DVI, 0x05 to 0x0E analog video inputs,
  0x0F and 0x10 DisplayPort 1 and 2, 0x11 and 0x12 HDMI 1 and 2 [S66].
- Not standard: USB-C as 0x1B (m1ddc) [S16], or as DisplayPort 2 (display-
  switch) [S8]. Some monitors report the value in both bytes (Dell U3821DW:
  0x0F0F for DisplayPort 1); the advice is to use the low byte [S67][S66].
- Inference: the values a monitor accepts are best taken from its
  capabilities string, with a raw value as the fallback.

### 4.4 Windows

- `GetPhysicalMonitorsFromHMONITOR` returns the physical monitors behind a
  display monitor, possibly several (clone mode) [S68]; `SetVCPFeature`,
  `GetVCPFeatureAndVCPFeatureReply`, `GetCapabilitiesStringLength` and
  `CapabilitiesRequestAndCapabilitiesReply` send the packets above [S61][S62][S63].
  Microsoft warns that many monitors do not fully implement the standard [S61].
- `DisplayConfigGetDeviceInfo` gives each target's friendly name, EDID
  manufacturer and product codes and a device path [S69]; the source's GDI
  name (`\\.\DISPLAYn`) links it to a display monitor [S70]. Inference: the
  device path is a stable key per monitor and port; the EDID serial would need
  the registry.

### 4.5 Linux

- `/dev/i2c-N`, `ioctl(I2C_SLAVE = 0x0703, 0x37)` (it fails with EBUSY if a
  kernel driver owns the address), then `write` and `read` [S71][S72].
- A DRM connector's sysfs folder has an `edid` file and, when the driver sets
  it, a `ddc` link [S73]. ddcutil's survey: on amdgpu DisplayPort the `ddc`
  link points to a bus that fails and the usable one is the connector's
  `i2c-N` (AUX) folder; behind a DisplayPort hub there is no link; NVIDIA's
  driver has neither, and its buses are named "NVIDIA i2c adapter N at …";
  matching by EDID read at address 0x50 is what works everywhere [S74].
- Access: the user needs read and write on `/dev/i2c-N` and the `i2c-dev`
  module. ddcutil ships a udev rule that tags display adapters' buses
  (`ATTRS{class}=="0x03*"`) for the logged-in user [S75][S76]. Installing such
  a rule needs an administrator.
- NVIDIA sometimes needs a driver option for I2C to work [S77].

### 4.6 macOS on Apple silicon

- No public API. m1ddc and MonitorControl look up the `DCPAVServiceProxy`
  entries whose `Location` is `External`, create an `IOAVService` from each
  (`IOAVServiceCreateWithService`), read the EDID with `IOAVServiceReadI2C`
  at 0x50, and write DDC/CI packets with `IOAVServiceWriteI2C` to 0x37 with
  0x51 as the offset [S17][S18][S19][S22]. The functions are declared by those
  tools themselves; they are not in the SDK [S17].
- m1ddc matches a service to a display by the EDID's serial, else by vendor,
  model and serial [S19]; MonitorControl scores candidates by EDID UUID,
  location, product name and serial [S22].
- MonitorControl: no DDC on the built-in HDMI port of M1 Macs, nor through
  DisplayLink (see [virtual-displays.md](virtual-displays.md), section 5.2).

### 4.7 EDID

The base block: the header `00 FF FF FF FF FF FF 00`; bytes 8 and 9 the
manufacturer as three 5-bit letters, big endian (1 is 'A'); bytes 10 and 11 the
product code, little endian; bytes 12 to 15 the serial number; four 18-byte
descriptors at 54, 72, 90 and 108, where a descriptor starting with three zero
bytes has its tag in byte 3 (0xFC name, 0xFF serial text) and its text from
byte 5, ended by a line feed and padded with spaces; byte 127 makes the sum of
all 128 bytes 0 modulo 256 [S78][S79][S19].

---

## 5. Open questions

1. The DDC/CI framing has not been checked against the VESA specifications
   themselves (not freely available).
2. USB-C on VCP 0x60: 0x1B or DisplayPort 2 differs by monitor; the
   capabilities string or the user decides.
3. Windows: nothing documented links a physical monitor handle to a target
   when one display monitor has several physical monitors (clone mode).
4. Whether Plasma 6.8 has shipped, and which Plasma Kubuntu 26.04 carries.
5. Home Assistant's behaviour for an entity that exists but is unavailable.

---

## Sources

Saved setups

- [S1] PowerToys Workspaces: https://learn.microsoft.com/en-us/windows/powertoys/workspaces
- [S2] WorkspacesData.h: https://github.com/microsoft/PowerToys/blob/main/src/modules/Workspaces/WorkspacesLib/WorkspacesData.h
- [S3] WindowArranger.cpp: https://github.com/microsoft/PowerToys/blob/main/src/modules/Workspaces/WorkspacesWindowArranger/WindowArranger.cpp
- [S4] WindowFilter.h: https://github.com/microsoft/PowerToys/blob/main/src/modules/Workspaces/workspaces-common/WindowFilter.h
- [S5] autorandr: https://github.com/phillipberndt/autorandr
- [S6] kanshi(5): https://man.archlinux.org/man/kanshi.5.en
- [S7] kanshi main.c: https://gitlab.freedesktop.org/emersion/kanshi/-/blob/master/main.c
- [S8] display-switch: https://github.com/haimgel/display-switch
- [S9] DisplayFusion Window Position Profiles: https://www.displayfusion.com/HelpGuide/WindowPositionProfiles/
- [S10] DisplayFusion Monitor Profiles: https://www.displayfusion.com/HelpGuide/WorkingWithDisplayFusionMonitorProfiles/
- [S11] Deskflow server configuration: https://github.com/deskflow/deskflow/wiki/Server-Text-Config
- [S12] Mouse Without Borders: https://learn.microsoft.com/en-us/windows/powertoys/mouse-without-borders
- [S13] Home Assistant scenes: https://www.home-assistant.io/integrations/scene/
- [S14] Home Assistant state.py: https://github.com/home-assistant/core/blob/dev/homeassistant/helpers/state.py
- [S15] Home Assistant light reproduce_state.py: https://github.com/home-assistant/core/blob/dev/homeassistant/components/light/reproduce_state.py

macOS display tools and Focus

- [S16] m1ddc: https://github.com/waydabber/m1ddc
- [S17] m1ddc i2c.h: https://github.com/waydabber/m1ddc/blob/main/headers/i2c.h
- [S18] m1ddc i2c.m: https://github.com/waydabber/m1ddc/blob/main/sources/i2c.m
- [S19] m1ddc avservice.m: https://github.com/waydabber/m1ddc/blob/main/sources/avservice.m
- [S20] BetterDisplay issue 3132: https://github.com/waydabber/betterdisplay/issues/3132
- [S21] Lunar FAQ: https://lunar.fyi/faq
- [S22] MonitorControl Arm64DDC.swift: https://github.com/MonitorControl/MonitorControl/blob/main/MonitorControl/Support/Arm64DDC.swift
- [S23] INFocusStatusCenter: https://developer.apple.com/documentation/intents/infocusstatuscenter
- [S24] Shortcuts "Set Focus": https://matthewcassinelli.com/shortcuts/turn-focus-off
- [S25] Shortcuts from the command line: https://support.apple.com/guide/shortcuts-mac/run-shortcuts-from-the-command-line-apd455c82f02/mac

Windows

- [S26] SHQueryUserNotificationState: https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shqueryusernotificationstate
- [S27] FocusSessionManager: https://learn.microsoft.com/en-us/uwp/api/windows.ui.shell.focussessionmanager
- [S28] SetWindowPos: https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowpos
- [S29] User Interface Privilege Isolation: https://learn.microsoft.com/en-us/previous-versions/dotnet/articles/bb625963(v=msdn.10)
- [S30] PowerToys and administrator mode: https://learn.microsoft.com/en-us/windows/powertoys/administrator
- [S31] High DPI desktop applications: https://learn.microsoft.com/en-us/windows/win32/hidpi/high-dpi-desktop-application-development-on-windows

macOS Accessibility and `open`

- [S32] AXUIElementSetAttributeValue: https://developer.apple.com/documentation/applicationservices/1460434-axuielementsetattributevalue
- [S33] kAXPositionAttribute: https://developer.apple.com/documentation/applicationservices/kaxpositionattribute
- [S34] AXIsProcessTrustedWithOptions: https://developer.apple.com/documentation/applicationservices/1459186-axisprocesstrustedwithoptions
- [S35] Allow accessibility apps: https://support.apple.com/guide/mac-help/allow-accessibility-apps-to-access-your-mac-mh43185/mac
- [S36] open(1): https://keith.github.io/xcode-man-pages/open.1.html

Linux windows and notifications

- [S37] xdg-shell: https://wayland.app/protocols/xdg-shell
- [S38] wlr-foreign-toplevel-management: https://wayland.app/protocols/wlr-foreign-toplevel-management-unstable-v1
- [S39] ext-foreign-toplevel-list: https://wayland.app/protocols/ext-foreign-toplevel-list-v1
- [S40] sway(5): https://man.archlinux.org/man/sway.5.en
- [S41] Hyprland dispatchers: https://github.com/hyprwm/hyprland-wiki/blob/main/content/configuring/core/dispatchers.md
- [S42] KWin scripting API: https://develop.kde.org/docs/plasma/kwin/api/
- [S43] KWin scripting.h: https://invent.kde.org/plasma/kwin/-/blob/master/src/scripting/scripting.h
- [S44] EWMH: https://specifications.freedesktop.org/wm/latest/ar01s04.html
- [S45] Mutter NEWS: https://gitlab.gnome.org/GNOME/mutter/-/blob/main/NEWS
- [S46] Ubuntu 26.04 release notes: https://documentation.ubuntu.com/release-notes/26.04/summary-for-lts-users/
- [S47] KDE, going all in on a Wayland future: https://blogs.kde.org/2025/11/26/going-all-in-on-a-wayland-future/
- [S48] Plasma's last X11 release: https://planet.kde.org/david-edmundson-2026-06-02-ex-11-prepping-for-plasmas-last-x11-supported-release/
- [S49] org.gnome.desktop.notifications schema: https://gitlab.gnome.org/GNOME/gsettings-desktop-schemas/-/blob/master/schemas/org.gnome.desktop.notifications.gschema.xml.in
- [S50] GNOME Shell doNotDisturb.js: https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/main/js/ui/status/doNotDisturb.js
- [S51] GNOME Shell org.freedesktop.Notifications.xml: https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/main/data/dbus-interfaces/org.freedesktop.Notifications.xml
- [S52] Desktop Notifications specification: https://specifications.freedesktop.org/notification/latest/protocol.html
- [S53] Plasma notification server: https://invent.kde.org/plasma/plasma-workspace/-/blob/master/libnotificationmanager/server_p.cpp
- [S54] Plasma org.freedesktop.Notifications.xml: https://invent.kde.org/plasma/plasma-workspace/-/blob/master/libnotificationmanager/dbus/org.freedesktop.Notifications.xml

DDC/CI and EDID

- [S55] ddcutil ddc_packets.c: https://github.com/rockowitz/ddcutil/blob/3.0.3-dev/src/base/ddc_packets.c
- [S56] ddcutil ddc_packets.h: https://github.com/rockowitz/ddcutil/blob/3.0.3-dev/src/base/ddc_packets.h
- [S57] ddcutil parms.h: https://github.com/rockowitz/ddcutil/blob/3.0.3-dev/src/base/parms.h
- [S58] ddcutil ddc_multi_part_io.c: https://github.com/rockowitz/ddcutil/blob/3.0.3-dev/src/ddc/ddc_multi_part_io.c
- [S59] ddc-rs: https://github.com/arcnmx/ddc-rs/blob/main/src/lib.rs
- [S60] ddc-i2c-rs: https://github.com/arcnmx/ddc-i2c-rs/blob/main/src/lib.rs
- [S61] GetVCPFeatureAndVCPFeatureReply: https://learn.microsoft.com/en-us/windows/win32/api/lowlevelmonitorconfigurationapi/nf-lowlevelmonitorconfigurationapi-getvcpfeatureandvcpfeaturereply
- [S62] SetVCPFeature: https://learn.microsoft.com/en-us/windows/win32/api/lowlevelmonitorconfigurationapi/nf-lowlevelmonitorconfigurationapi-setvcpfeature
- [S63] CapabilitiesRequestAndCapabilitiesReply: https://learn.microsoft.com/en-us/windows/win32/api/lowlevelmonitorconfigurationapi/nf-lowlevelmonitorconfigurationapi-capabilitiesrequestandcapabilitiesreply
- [S64] mccs-rs test data: https://github.com/arcnmx/mccs-rs/blob/main/caps/src/testdata.rs
- [S65] mccs-rs caps parser: https://github.com/arcnmx/mccs-rs/blob/main/caps/src/caps.rs
- [S66] ddcutil vcp_feature_codes.c: https://github.com/rockowitz/ddcutil/blob/3.0.3-dev/src/vcp/vcp_feature_codes.c
- [S67] Dell U3821DW and VCP 0x60: https://www.dell.com/community/Monitors/U3821DW-unexpected-values-for-VCP-Code-60/m-p/7830223
- [S68] GetPhysicalMonitorsFromHMONITOR: https://learn.microsoft.com/en-us/windows/win32/api/physicalmonitorenumerationapi/nf-physicalmonitorenumerationapi-getphysicalmonitorsfromhmonitor
- [S69] DISPLAYCONFIG_TARGET_DEVICE_NAME: https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-displayconfig_target_device_name
- [S70] DISPLAYCONFIG_SOURCE_DEVICE_NAME: https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-displayconfig_source_device_name
- [S71] Linux i2c-dev interface: https://docs.kernel.org/i2c/dev-interface.html
- [S72] Linux i2c-dev.c: https://github.com/torvalds/linux/blob/master/drivers/i2c/i2c-dev.c
- [S73] Linux drm_sysfs.c: https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/drm_sysfs.c
- [S74] ddcutil sysfs_simple.c: https://github.com/rockowitz/ddcutil/blob/3.0.3-dev/src/sysfs/sysfs_simple.c
- [S75] ddcutil udev rule: https://github.com/rockowitz/ddcutil/blob/3.0.3-dev/data/usr/lib/udev/rules.d/60-ddcutil-i2c.rules
- [S76] ddcutil, I2C permissions: https://www.ddcutil.com/i2c_permissions/
- [S77] ddcutil and NVIDIA: https://www.ddcutil.com/nvidia/
- [S78] Linux drm_edid.h: https://github.com/torvalds/linux/blob/master/include/drm/drm_edid.h
- [S79] Linux drm_edid.c: https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/drm_edid.c
