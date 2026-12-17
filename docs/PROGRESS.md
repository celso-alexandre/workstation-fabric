# Progress

Phase 3d, the macOS source, is type-checked and waits for a Mac (see below).

Current phase: 3 (display streaming). Phase 3a, the media core without I/O, is
implemented; streams between nodes (3b) come next. Of phase 2 (software KVM),
Phase 2a (core logic and Windows adapter), Phase 2b (macOS adapter) and Phase
2c (Linux adapter, receiver side) are implemented and wait for the hardware
tests below; Linux as the controller (capture) is open. Criteria are from
[ROADMAP.md](ROADMAP.md); levels from [PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md).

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
| Streams between nodes, permissions, console commands | Not started | Phase 3b |
| Real capture, codecs, windows and virtual displays | In progress | Phases 3c to 3g |

Nothing uses this code outside its tests yet. No picture was captured,
encoded, sent or shown.

## Phase 3c status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| H.264 decoding on the CPU | Done in simulation | `video_tests`: Microsoft's software encoder to `MfDecoder`, every frame gives its picture at once, sizes that are not multiples of 16, size changes, 300 rounds of damaged and reordered frames |
| H.264 and HEVC decoding on the GPU | Run on one PC | Gated test `gpu_and_cpu_decode_h264_and_hevc`: RTX 3080, 2560x1440, 120 frames each, all compared with the original |
| HEVC decoding on the CPU | Run on one PC | Same test, 20 frames |
| Drawing (BT.601 and BT.709, full and limited range, crop, scaling) | Done in simulation | `video_tests` on the WARP rasterizer |
| Fullscreen window | Opened, never seen | Gated test `gpu_window_shows_a_stream_without_taking_the_focus`: right bounds, 359 of 360 pictures presented, closed and removed. A screen saver was on, so nothing was visible and no window had the focus to lose |
| Decoder probe | Run on one PC | HEVC up to 8192x8192 and H.264 up to 4096x4096, both on the GPU. The path without the HEVC extension is compiled only |
| Lost graphics device, unplugged monitor | Compiled, never run | Manual steps below |
| Connection to the node | Not started | Phase 3b opens the streams that end here |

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
10. Leave the PC alone while it shows a stream until the screen saver or the
    display timeout starts, and do the same while controlling the peer with
    this PC's mouse. Nothing keeps the display on yet: record what happens.
11. A PC with an AMD and one with an Intel GPU: step 1, and the decoder
    sizes.

## Phase 3d status (2026-12-17)

| Item | Status | Evidence |
|---|---|---|
| Refresh from a long-term reference (media core) | Done in simulation | Unit tests of `Sender` and `LongTerm`; the simulated link runs an encoder like VideoToolbox's, also with a reference that the viewer has forgotten. Run once over 6000 seeds of bad links and 9000 of single lost frames without a failure |
| Encoded frames to Annex B, serial numbers of virtual displays, screen modes, bitrate rule, removal of unused displays | Done in simulation | `bitstream`, `macos_state` and `displays` unit tests, run on Windows |
| Virtual displays (`CGVirtualDisplay`) | Type-checked, never run | The private selectors below are not covered by the type-check |
| Capture (ScreenCaptureKit) | Type-checked, never run | `scripts/macos-typecheck/run.sh` for both macOS targets |
| Encoding (VideoToolbox, H.264 and HEVC) | Type-checked, never run | Same |
| Screen recording permission in `wsf run` | Type-checked, never run | Same |
| Live test | Written, never run | `live_virtual_display` in `macos/host.rs`, ignored and gated by `WSF_LIVE_DISPLAY_TESTS=1` |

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
| macOS screens (`CGGetActiveDisplayList`, points, `scale_milli` 1000) | Type-checked, never run | `cargo check` and `cargo clippy -D warnings` for `aarch64-apple-darwin` and `x86_64-apple-darwin` on Windows |
| macOS injection (`CGEventPost` at the HID tap, tagged events, explicit modifier flags, click counts, line scrolling) | Type-checked, never run | As above; modifier flags, double-click counting and scroll accumulation unit-tested on Windows (`macos_state`) |
| macOS capture (active HID-level event tap on its own run loop, shared `CaptureFilter` and lease, tap re-enabled after a timeout) | Type-checked, never run | As above; flags-changed decoding and button and scroll conversions unit-tested on Windows |
| Cursor warp (`CGWarpMouseCursorPosition`, then re-association) | Type-checked, never run | As above |
| Permission report and requests (Accessibility, Input Monitoring, Post Event) | Type-checked, never run | `wsf run` prints missing ones; `permissions()` is empty on other OSes |
| Secure Event Input detection | Not done | No maintained binding exposes `IsSecureEventInputEnabled`; documented limitation in [SECURITY.md](SECURITY.md) |
| Live adapter test | Written, never run | `live_adapters` in `macos.rs`, ignored and gated by `WSF_LIVE_INPUT_TESTS=1` |

"Type-checked" means rustc and Clippy accepted the code against the binding
crates' declarations. No macOS binary was produced, nothing was linked
against Apple's frameworks, and no macOS code has run. `ring`'s build
script needed a stand-in C compiler for the check (see
[PLATFORM_SUPPORT.md](PLATFORM_SUPPORT.md)).

## Phase 2a status (2026-12-16)

| Roadmap item | Status | Evidence |
|---|---|---|
| `wsf-platform` crate with capture and injection adapters | Windows compiled, never run; macOS type-checked in 2b, never run; Linux receiver side compiled in 2c, never run | Adapter helper unit tests; live tests ignored and gated by `WSF_LIVE_INPUT_TESTS=1` |
| Ownership state machine, loss of peer releases everything | Done in simulation | Unit tests; integration tests for Stop, silence (blackhole), session loss mid-drag, unpair, deny, release, shutdown, hotkey |
| Edge transitions across a basic topology, mixed resolutions and scales | Done in simulation | `KvmController` unit tests; loopback crossing round trip |
| Emergency local hotkey without the network | Done in simulation | Capture filter unit tests; integration tests on both roles. Windows hook path never run |
| Low-latency input channel (datagrams plus reliable stream), sub-second heartbeat | Done in simulation | 100 ms keepalives both ways, 500 ms silence timeout; datagram validation tests |
| Input latency measurement | Not started | Out of scope for 2a (only counts of dropped capture events are logged) |
| Clipboard sync | Not started | Out of scope for 2a |

Not in 2a or 2b by design: cross-machine drag, relative (raw) mouse mode for
games, taking control back by local activity on the receiver, Ctrl/Cmd
remapping ([D21](DECISIONS.md)), a GUI, a visible "being controlled"
indicator beyond the console line.

## Manual hardware tests for Phase 2a and 2b (weekend batch)

The setup: the Windows PC (keyboard, mouse, two 1440p monitors) controls the
MacBook Pro (M5, macOS 26 or 27) in part A; the MacBook controls the PC in
part B. Both are on the same LAN and paired (see "Remaining before Phase 1
counts as validated" below).

These steps move the real cursor and swallow local input. Run them yourself,
at both machines, with nothing open that matters; never let a script or a
tool run them. Escape hatches: on Windows, Ctrl+Alt+Del always works. On the
Mac, turn on Remote Login (System Settings > General > Sharing) first, so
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
| 1 | Private repo, `main` and `development`, release-only CI | Done, CI untested | Repo private. GitHub default branch `main` (owner's choice, 2026-12-17); all work targets `development` (see AGENTS.md). The release workflow has never run: it triggers only on a push to `main` |
| 2 | Local gate passes | Done on Windows and Linux | `scripts/check.sh` on Windows 11; fmt, clippy, all tests including ignored, release build on Ubuntu 26.04 (WSL2) |
| 3 | mDNS discovery between machines | Partly | Linux: two processes on one host discover each other. Not yet run on Windows, macOS, or between two machines |
| 4 | Pairing code comparison | Done in simulation | Integration tests; console demos on Windows and Linux |
| 5 | Automatic connection, names, platform, RTT | Done in simulation | Integration tests; console demos |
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

Postponed by the owner on 2026-12-16: real-hardware validation will run
later as one batch together with Phase 2 work. Phase 2 development starts
now on top of the simulation-tested Phase 1.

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
