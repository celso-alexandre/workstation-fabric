# Platform support

What works where, and how sure the evidence is. Levels never claim more than was
observed:

| Level | Meaning |
|---|---|
| 1 | Not started |
| 2 | Researched |
| 3 | Implemented (code exists, not built for this platform) |
| 4 | Compiled for this platform |
| 5 | Tested in simulation (automated tests, loopback or single host) |
| 6 | Tested on real hardware (two physical machines on a real network) |
| 7 | Fully validated (level 6 across the supported OS versions, with measurements) |

Phase 7 rows were added on 2026-12-21 from tests on the Windows PC and in
WSL (private daemons and headless compositors); none of them met a second
machine. The rest was last updated 2026-12-17, after two sessions with two machines: a Windows 11
Pro PC (x86_64, GeForce RTX 3080, Ethernet) and a MacBook Pro (Apple silicon,
macOS 27.2.1, 14-inch panel, Wi-Fi) on one LAN. "Hardware session" below means
the first one, "second session" the second; their results are in
[PROGRESS.md](PROGRESS.md). Linux has only run under WSL2 on the same PC.
Before the second session `scripts/check.sh` passed on the Mac at `092b1b9`, so
every test that is neither ignored nor specific to another OS has run on
macOS too: the platform-independent tests, also where a row names only
Windows. Tests of Windows or Linux adapters cannot run on a Mac.

## Phase 1: network foundation

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Identity, device ID, key file | 6 | 6 | 5 | Unit tests. Key file mode 0600 verified by test on Linux only. Hardware session: both identities and their files were used across restarts. The key file mode was not looked at on the Mac |
| Trust store | 6 | 6 | 5 | Unit tests. Hardware session: pairing and permissions survived restarts of both programs |
| QUIC sessions, mutual TLS, authorization | 6 | 6 | 5 | Integration tests on 127.0.0.1, including copied-certificate and wrong-version refusal. Hardware session: sessions between the PC and the Mac. The refusals were not repeated there |
| Pairing (code comparison) | 6 | 6 | 5 | Integration tests; CLI demo test on Windows; two-process console demo on Linux. Hardware session: paired once, same code on both screens |
| Reconnection, restart, crash restart | 6 | 6 | 5 | Integration tests, including a UDP proxy with 10 % loss and a blackout. Hardware session: reconnected by itself after either program was restarted. No outage, sleep or crash was tried there |
| Revocation | 5 | 5 | 5 | Integration tests (also on the Mac) and both console demos |
| mDNS discovery | 6 | 6 | 5 | Hardware session: the PC found the Mac within seconds, with Tailscale running on the PC; what the Mac listed was not recorded. Linux: ignored test run explicitly, plus discovery between two processes on one host |
| Dual-stack `[::]` bind | 6 | 6 | 5 | Hardware session: both listened on `[::]` and connected over IPv4. Linux console demo listened on `[::]` and peers connected over IPv4 |
| CLI console | 6 | 6 | 5 | Windows: CLI demo test drives two `wsf run` processes. Linux: scripted two-node console demo. Hardware session: used on both |

`scripts/check.sh` passed on the Mac before the second session (248 tests, 4
ignored). See [PROGRESS.md](PROGRESS.md) for what the manual test plan still
holds.

## Phase 2a, 2b and 2c: software KVM core, Windows, macOS and Linux adapters

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Key code tables (HID to scan code, kVK, evdev) | 6 | 6 | 5 | Pure data in `wsf-core`; unit tests (round trips, duplicates, spot checks against the Chromium source). Hardware session: US International keyboard on the PC, typed into the Mac; letters arrived right. Not tried: ABNT2, ISO, keypad, the direction from the Mac to the PC |
| Key map (`keymap`: per peer on the controller, presets, `fkeys mac`) | 6 | 5 | 5 | Names, presets, the mapping per episode and `layout.json` unit-tested; a loopback test maps keys between two nodes, including a release after an edit, the release at the end of an episode and F3 as Mission Control; these tests also ran on the Mac. Second session, the PC as the controller: `ctrl-is-command` gave Command+A, C, V and Z, Control+C and Control+Up on the Mac, and a change of `fkeys` applied from the next control. The Mac functions on the Mac: brightness down and up (system-defined events) worked; Mission Control (key 0xA0) had no visible effect; the others were not tried or could not be told apart from plain F keys. A map on a Mac as the controller has not run. Windows and Linux receivers skip the functions. Since then, type-checked for macOS and unit-tested, not tried on a Mac: F5 and F6 send Dictation and Do Not Disturb, and next and previous track are the NX keys fast and rewind, as the Mac probe saw. A second probe posted the codes with Fn from its own script, not through `wsf`: 0xA0 opened Mission Control; Spotlight's 0x81 brought up a window owned by Siri, not confirmed as Spotlight's search field |
| Ownership, permissions, release guarantees | 6 | 6 | 5 | Unit tests of the state machine; loopback integration tests with a recording injector, including network blackhole, session loss, unpair, deny, release, shutdown, hotkey. Hardware session: start, stop, hotkey and return, 12 episodes; no stuck key was reported. Network loss during control was not tried there |
| Edge crossing, entry mapping, mixed scales | 5 | 5 | 5 | `KvmController` unit tests (multi-monitor, mixed resolutions and scales, corners, held buttons, return crossing, parking), also run on the Mac; one loopback round trip. Hardware sessions: crossing only through a picture (see Phase 3), never over the edge of a placed device |
| Input stream and pointer datagrams | 6 | 6 | 5 | Loopback integration tests, including stale and foreign datagrams and malformed streams. Hardware session: over Wi-Fi, also beside a video stream |
| Capture filter (lease, held keys, hotkey) | 6 | 5 | 5 | Unit tests, also run on the Mac; integration tests run it through a fake hook. Hardware session: the hotkey gave the PC its input back three times out of three; once more in the second session. Windows: when input moves to another desktop (Ctrl+Alt+Del, lock screen, UAC prompt, user switch) the capture trips the lease and forgets what was held. Second session: Ctrl+Alt+Del and Windows+L each ended control at once; a UAC prompt and a user switch were not tried. The macOS event tap has not run. macOS, type-checked only: when the screen locks or the session is switched away, the capture ends control the same way and passes every event through until the session returns |
| Screen enumeration | 6 | 6 | 4 | Windows: found the two monitors of one PC in the gated test of Phase 3c, at 100 % only. macOS: `CGGetActiveDisplayList` in points. Hardware session: the built-in panel (1512x982 of 3024x1964), two external monitors that were later unplugged, and a virtual display, each noticed within seconds. Linux: X11 RandR 1.5 monitors (root window without them); on Wayland the regions of the RemoteDesktop session's EI absolute pointer device, in logical pixels. Compiled and region and primary-screen helpers unit-tested; never run on a desktop |
| Input capture (low-level hooks, event tap) | 6 | 4 | 2 | Windows: hardware session, keyboard, mouse and wheel of one PC, about 3 minutes of control. macOS: active HID-level `CGEventTap`, built, never run; its state logic (flags-changed decoding, scroll units) unit-tested on Windows. Linux: not started (researched; returns `Unsupported`), next after 2c |
| Input injection (`SendInput`, `CGEventPost`, EI, XTest) | 4 | 6 | 4 | Windows: compiled, never run; helper functions unit-tested. macOS: hardware session: pointer, clicks, double and right click, dragging, scrolling and letters worked. F keys did nothing (open problem 1 in [PROGRESS.md](PROGRESS.md)). Since then key events carry the Fn and keypad flags of real ones; second session: Control+Up opened Mission Control, brightness keys worked as system-defined events, letters reached a password field of a web page, Mission Control as key 0xA0 had no visible effect. Since then, type-checked and unit-tested, not tried on a Mac: Mac functions posted as key events (Mission Control, Spotlight, Dictation, Do Not Disturb) carry the Fn flag, as a real F3 does. A second probe posted them from a script, not through `wsf`: 0xA0 with Fn opened Mission Control and without it did nothing; 0x81 (Spotlight) with Fn brought up a window owned by Siri, not confirmed as Spotlight's search field. After a lock through the picture the Mac's own keyboard had no visible effect on the lock screen (open problem 7). Print Screen, Scroll Lock and Pause go out as F13 to F15; the probe saw macOS turn Print Screen into F13. Modifier flags, double-click counting and scroll accumulation unit-tested. Linux: GNOME 45+ and KDE Plasma 6.1+ on Wayland through the RemoteDesktop portal and EI (`ashpd`, `reis`), any X11 session through XTest (`x11rb`); compiled, keycode, button, wheel and restore-token helpers unit-tested, never run on a desktop. Hyprland, Sway and other wlroots compositors: their virtual pointer and keyboard, Phase 7 below (D67) |
| Permission report (`wsf run`) | n/a | 6 | 4 | macOS: Accessibility, Input Monitoring, Post Event and Screen Recording preflight and request calls. Hardware session: no line once the terminal had the permissions. What macOS asked the first time was not recorded. Linux: session type, the RemoteDesktop portal (version 2, keyboard and pointer) on Wayland, an X display with XTEST on X11; on Wayland also the ScreenCast portal and the PipeWire library, and, once those are there, an encoder through NVENC or VA-API; compiled only |

The live tests of the input adapters are ignored and also need
`WSF_LIVE_INPUT_TESTS=1`, because they move the real cursor. They have not run.
The Linux column is from `cargo test` under WSL2 (Ubuntu 26.04). WSL2 has no
GNOME or KDE portal and nothing may inject input on that PC, so the Linux
adapter was compiled, linted and its pure helpers unit-tested, but never
run; its live test (`live_injector`) is ignored and gated like the others.

### Shared clipboard (text, images, files)

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Permission, announcement, text stream, limits, no echo or relay | 5 | 5 | 5 | Platform-independent code in `wsf-core`. Loopback integration tests with a fake clipboard on both nodes, run on Windows, on Linux (WSL2) and on the Mac. On 2026-12-22 sharing plain text between a PC and a Mac was reported to work, with installed builds based on 0.2.0; the apps, and whether both directions were tried, were not recorded |
| Clips: formatted text, images, files, the second permission for files, newer copies, the history (D75 to D77) | 5 | 3 | 5 | The same kind of tests, run on Windows and in WSL (Ubuntu 26.04) on 2026-12-22, with a raw peer that lies about sizes, parts, names and images. Never between two machines |
| Marks of private content, line ends | 4 | 4 | n/a | Pure functions in `wsf-platform`, unit-tested on Windows and on the Mac for both conventions. Whether apps set the marks as documented was not observed |
| Layouts of HTML, files and bitmaps on the Windows clipboard | 5 | n/a | n/a | Pure functions in `wsf-platform`, unit-tested on Windows with damaged data too |
| Clipboard adapter | 5 (plain text: 6) | 5 (plain text: 6) | 1 | Windows: message-only window, sequence number, text, HTML, RTF, PNG, any bitmap, files. `tests/windows_clipboard.rs` runs it against the clipboard of a window station other than the user's: everything it writes comes back, and a bitmap set as another program sets it is read. Not tried with real programs beyond the plain text of 2026-12-22. macOS: general pasteboard with the same kinds; its test, on a pasteboard of its own, passed on a macOS runner in the release run of 0.3.0; never tried with real programs beyond plain text. Reading the pasteboard from Terminal brought no prompt (Mac probe). Linux: not started; `wsf_platform::clipboard()` returns `Unsupported` |

Between hardware sessions the macOS code is only type-checked, on the Windows
host with `scripts/macos-typecheck/run.sh`: `cargo check` and `cargo clippy -D
warnings` for `aarch64-apple-darwin` and `x86_64-apple-darwin`, with a stand-in
C compiler and without linking. That proves that the code matches the binding
crates' types, nothing more. Changes to it need another build and test on the
Mac.

## Phase 3: display streaming

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Media core (packets, recovery, rate control, timing, traits, counters) | 6 | 6 | 5 | Phase 3a. Unit tests and a simulated link in virtual time, run on Windows and Linux (WSL2). Hardware session: 5 GHz Wi-Fi with a very strong signal, some packets lost and all sent again in time, no frame dropped. A weak or busy network was not tried |
| Streams between nodes (requests, permissions, media connection, retries, teardown) | 6 | 6 | 5 | Phase 3b. Loopback integration tests with synthetic capture, codec and window, including 2 % loss, an outage, failing and panicking adapters; a console test with two `wsf run --test-display` processes. Run on Windows and Linux (WSL2). Hardware session: the Mac as the source, the PC as the viewer, 2 minutes of generated pictures and 5 minutes of the real desktop. Not tried there: the other direction, an outage, two displays at once |
| Control through a picture | 6 | 6 | 5 | Phase 3b. `KvmController` unit tests; loopback integration tests with a fake capture hook and two peers on two monitors. Hardware session: the pointer went from the PC's monitor into the picture of the Mac 9 times and back 8 times; it felt like one computer |
| Decoding (H.264, HEVC, 4:2:0) | 6 | 3 | 5 | Windows: Phase 3c, Media Foundation. H.264 on the CPU in every test run: each frame gives its picture (a new decoder's first may come with the next frame, D42), odd sizes, size changes, damaged and reordered frames. H.264 and HEVC on a GPU (GeForce RTX 3080, driver 610.88) and on the CPU in a gated test: 2560x1440, 120 frames from NVIDIA's encoder. Hardware session: HEVC from VideoToolbox, 2560x1440 at 60 Hz, more than 16000 frames without an error. Not tried: H.264 from a Mac, another GPU vendor. Linux (D43): NVDEC through NVIDIA's parser. A gated test in WSL2 on the GeForce RTX 3080 (driver 610.88) decoded NVENC's H.264 and HEVC of generated pictures at 1280x720 and 1278x722, 40 frames each, one picture per frame, worst luma 41.7 dB and chroma 53.7 dB, full range BT.709 read from the stream. WSL2 is no Linux desktop, and no peer's stream was decoded. AMD and Intel GPUs (D47): VA-API with `wsf`'s own H.264 parser and reference handling, offered only with `WSF_VAAPI_DECODE=1`. The parser agreed with NVIDIA's on all 119 pictures of two NVENC streams in WSL2 (one with a frame lost and a refresh from an older one) and plans Microsoft's encoder's CAVLC and CABAC streams on Windows; the calls to VA-API are compiled only, no driver has run them. macOS (D45): VideoToolbox, type-checked only; its tests for a Mac are written and have not run |
| Drawing decoded pictures | 6 | 3 | 5 | Windows: Phase 3c, Direct3D 11. Colors, pixel exactness, scaling and black bars checked on Microsoft's software rasterizer; hardware session: sharp text, normal colors and smooth movement, judged by eye. Linux: wgpu with the same shader in WGSL; the same four checks on Mesa's lavapipe in WSL2 in every Linux test run, and a picture from NVDEC drawn there. Never drawn on a GPU or into a window. macOS: a layer showing the decoded IOSurface, type-checked only |
| Capturing a display | 4 | 6 | 4 | Windows: Phase 3e, Desktop Duplication. Compiled, never run; the pointer shapes and the limit on the rate are unit-tested. macOS: Phase 3d, ScreenCaptureKit. Hardware session: a virtual display of 2560x1440 at 60 Hz with its pointer, streamed for minutes. Second session: ScreenCaptureKit ended the capture at the lock screen (error -3815), and the viewer had the picture back 1.1 s later. Not tried: an existing screen, HiDPI, other rates. Linux: Phase 3f, ScreenCast portal and PipeWire. The PipeWire client ran (level 5) under WSL2 against private copies of PipeWire 1.6.2 and WirePlumber 0.5.13 with generated pictures: right pixels, damaged buffers skipped, a lost source and a killed daemon reported, 50 starts and stops without a leak. The portal part is level 4. No desktop was captured |
| Encoding (H.264, HEVC, 4:2:0) | 5 | 6 | 5 | Windows: Phase 3e, Media Foundation. Conversion from the desktop's format and H.264 on the CPU in every test run, through the decoder and the drawing code, and once over a stream between two nodes on loopback. H.264 and HEVC on a GPU (GeForce RTX 3080, driver 610.88) in gated tests at 2560x1440, also between two nodes at 60 and 165 Hz. Generated pictures only; no other GPU vendor tried. macOS: Phase 3d, VideoToolbox. Hardware session: HEVC, about 9 ms per frame, long-term references accepted. Since then it logs where that time goes: in the second session the encode call itself took 8.2 to 9.1 ms on average, delivery and waiting less than 1 ms. Speed over quality was not measured in a stream. In the live test, 60 encode calls on an unchanged 1920x1080 picture averaged 6.6 ms for HEVC with quality over speed and 6.9 ms with speed over quality, 6.3 and 6.6 ms for H.264; `wsf` keeps the default and its switch for speed was removed. H.264 gave frames in the live test; nobody decoded them. The conversion to Annex B, the choice of references and the bitrate rule are unit-tested on Windows; the simulated link runs an encoder that picks its references the same way. Linux: Phase 3f, H.264 only, NVENC on NVIDIA and VA-API on AMD and Intel. NVENC ran (level 5) under WSL2 on a GeForce RTX 3080 with generated pictures at 1278x720 and 1920x1080: keyframes on request, a bitrate change, about 3.5 ms per frame at 1920x1080. Microsoft's CPU decoder on Windows decoded those streams at 39.9 dB or better against the pictures and reported full range. It reports BT.709 whether or not a stream says so, so the matrix in the stream is not checked. WSL2 is not a Linux desktop: no capture, no portal. HEVC from NVENC encodes but is not offered: its refresh keyframes come out coarse, and the quantizer cap that fixes them makes them 3.5 times the size of H.264's (decided in D34). VA-API is compiled, no GPU driver has run it; struct layouts and bit fields are compared with the C headers. Its parameter sets and slice headers are tested on Windows: Microsoft's decoder gives every picture at once, with the right size, range and bytes. The conversion to NV12 is unit-tested |
| Virtual displays | 4 | 6 | 4 | Windows: Phase 3e, client of the driver below. Compiled, never run; its requests are tested against the driver's header. macOS: Phase 3d, `CGVirtualDisplay` (private API). Hardware session: created at 1920x1080 and 2560x1440, placed beside the built-in panel, gone 62 s after the view was closed. The private selectors are checked at run time. The pool and the removal after a minute are unit-tested on Windows with a fake display. Linux: Phase 3f, `VIRTUAL` sources of the ScreenCast portal on GNOME and KDE. Compiled only. KDE before Plasma 6.8 makes them 1920x1080 only, and a request for another size fails. Hyprland's portal lists the type but makes no monitor |
| Fullscreen viewer window | 6 | 3 | 4 | Phase 3c. A gated test opened it on the second monitor of one PC: exact bounds, the focus stayed. Hardware session: the Mac's display filled the monitor, also while it was controlled through it. Not tried: unplugging the monitor, a lost graphics device, the screen saver. Linux: a Wayland xdg-shell toplevel, fullscreen on the matching output; compiled, never run (WSL2's own compositor was not used, as it shows windows on the test PC's desktop). macOS: a non-activating panel per monitor, AppKit on the main thread of `wsf run` and `wsf service`; type-checked only |
| Keeping the display awake during streams and control | 4 | 6 | 4 | `wsf run` holds a request while a stream runs or a device is controlled. Windows: power request for the display and the system; a unit test creates and drops one, nobody has seen it keep a screen saver away or looked for it with `powercfg /requests`. macOS: IOKit assertion `PreventUserIdleDisplaySleep`; second session: `pmset -g assertions` listed it during the stream. No session lasted long enough for a screen saver to start. Linux (D46): the Inhibit portal, idle and suspend, through `ashpd`; compiled, never run (WSL2 has no portal) |
| Virtual display driver | 4 | n/a | n/a | Phase 3g, `drivers/windows-display` (IddCx 1.4, UMDF 2.25). Built with Microsoft's driver kit; the INF passes InfVerif and the catalog tool accepts the package; the monitor description is tested as an ordinary program. Never installed or loaded |

The macOS viewer is type-checked only; see the table below for what is
planned. Streaming from a Mac needs macOS 12.3 or later. On Windows a screen
that is rotated in the display settings cannot be streamed, nor one screen to
two viewers at a time. Streaming from Linux needs a Wayland session with the
ScreenCast portal, libpipewire 0.3, and either NVIDIA's proprietary driver with
NVENC (libcuda and libnvidia-encode, API 12.0 or later) or libva 2 and a GPU
driver with a VA-API encoder for H.264 (AMD or Intel). Existing screens there
can be chosen only while the remote desktop session runs, because the list of
screens comes from it: not with `--no-inject`. Virtual displays work without
it, as a picture only.

## Phase 4: unified audio

Started 2026-12-20 with the core, the node, the console and the app, then the
adapters that capture and play on each OS the same day. None of them has
played or recorded a sound on a real machine. D48 to D56 in
[DECISIONS.md](DECISIONS.md). The rows added on 2026-12-20 for the Sound page,
the audio threads, destinations and the echo guard ran on Windows; in WSL2
they were only compiled (the Sound page also rendered offscreen) until the
Linux gate runs them. System audio needs Windows build 20348 or later
(Windows 11) or macOS 14.2 or later; on Linux it is linked to each
application's stream through PipeWire (D54).

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Audio core (Opus through `opus-pure`, datagrams, jitter buffer, drift compensation, resampler, mixer) | 5 | 3 | 5 | Platform-independent code in `wsf-core::audio`. Unit tests (TOC check, 3000 seeded damaged packets, the resampler's SNR, stopband and ratio jumps, the mixer's channels, volume and clamp) and a simulated minute in virtual time with the source's clock 200 ppm fast and slow, jitter and 2 % loss, also with a capture that pauses 500 ms and with numbers that jump by ±1000 (`audio/sim.rs`). Run on Windows and in WSL2 (Ubuntu 26.04) on 2026-12-20. macOS: type-checked only |
| Streams between nodes (request, protocol minor 1 and the gate for older peers, permissions, retries, volume and mute, stored listens, teardown) | 5 | 3 | 5 | Loopback integration tests with the synthetic host (`tests/audio.rs`), raw peers of minor 0 and 1; a console test with two `wsf run --test-audio` processes. Run on Windows and in WSL2 (Ubuntu 26.04) on 2026-12-20. Between two machines on 2026-12-21: a Mac's sound played on the Windows PC (D73), nothing else |
| App: two permission rows, tray checks, "Play its sound here" | 5 | 3 | 4 | Model unit tests on Windows; the window with the new switch was not opened |
| App: the Sound page (D51) and the tray's microphone check and volume submenus | 5 | 3 | 4 | Model unit tests on Windows of the rows, their states in plain words, the volume steps and the console lines they send. Rendered offscreen in WSL2 (lavapipe, no window) light and dark on 2026-12-20; the window was not opened |
| Playback thread and ring (D52): the callback copies, the thread mixes every 5 ms, gaps counted, a new format dropped for silence | 6 | 3 | 4 | Unit tests in virtual time on Windows: the tone starts 20 to 25 ms, what the ring holds, later than when the callback mixed itself (D73); no gap at the start or while the thread keeps up, a gap per call while it stalls; after a change of format only silence, then the tone at the new rate. The loopback tests play through it. On 2026-12-21 it played a Mac's music on the Windows PC: 0.2.0 dropped 30 % and more of the frames as late, the fix of D73 none of 25,990, both without a gap |
| Capture hand-offs by polling (D52): no wake from the device's thread; the Windows capture thread hands on through a passthrough | 4 | 3 | 4 | Unit tests of the ring and the hand-off thread on Windows (a passthrough makes up nothing). The Windows capture path is compiled, never run |
| Destinations and the echo guard (D51, D53) | 5 | 3 | 4 | Loopback tests with the synthetic host on Windows: a sound on the virtual microphone and not the speakers, a move that keeps volume and mute, the virtual microphone kept while its listen waits and closed with it, a listen of a peer's microphone held back while that peer hears this microphone and played once it stops, two stored listens both refused, a sound and a microphone in opposite directions both playing; the console test moves a sound to the virtual microphone. Loops through three or more devices are not detected |
| macOS device listener teardown (blocks on a serial queue, drained) | - | 3 | - | D50 point 3 as amended. Type-checked only |
| System audio capture | 4 | 3 | 5 | D50. Windows: WASAPI process loopback of everything except `wsf`'s own process tree, build 20348 or later (Windows 11, Windows Server 2022), converted by Windows to 48 kHz stereo float. Compiled, never run; a gated test (`live_audio_endpoints`, needs `WSF_LIVE_AUDIO_TESTS=1`) is written and has not run. macOS: a Core Audio process tap (14.2 or later) that leaves out `wsf`'s process, in a private aggregate device; 0.2.0 sent a Mac's music to the Windows PC on 2026-12-21. Keeping it off the Mac's own speakers meanwhile (D73) is type-checked only. Linux (D54): a PipeWire capture that `wsf` links to each application's playback stream, leaving out its own streams, loopbacks and filters, and whatever `wsf`'s sound reaches; front left, front right, mono and front center only. In WSL2 on 2026-12-20, against a private PipeWire 1.6.2 daemon: another process's 440 Hz came back at its level with its channels in place and this process's 1 kHz below 0.00001, also through a `pw-loopback` filter. Never on a desktop |
| Microphone capture | 4 | 3 | 5 | D50. Windows: the default capture endpoint, shared and event driven, converted by Windows to 48 kHz mono float; compiled, never run (the same gated test). macOS: the default input device through a HAL IOProc, in the device's own format; type-checked only. Linux: the default source through a PipeWire stream, 48 kHz mono float. In WSL2 on 2026-12-20, against a private PipeWire 1.6.2 daemon with no devices (`scripts/linux-pipewire-test.sh`): the same capture code read a 1 kHz tone back from a null sink's monitor, and a microphone stream with no source to connect to delivered silence at 48 kHz. No microphone was recorded |
| Output | 4 | 3 | 5 | D50. Windows: the default render endpoint, 48 kHz stereo float converted by Windows; compiled, never run (the same gated test). macOS: the default output device through a HAL IOProc, in the device's format; type-checked only. Linux: a PipeWire stream, 48 kHz stereo float. In the private daemon a tone played into the null sink came back at its amplitude, frequency and channel order, and 20 outputs opened and closed left no file or thread behind. Nothing was heard |
| Silence while a capture gives nothing | 5 | 3 | 5 | D50. The arithmetic (`audio::Gaps`) and the capture thread of Linux and macOS, fed through a lock-free ring, are unit-tested on Windows and in WSL2: silence at the device's rate for the time that passed, nothing lost or added over a minute, skipped frames filled once, none made up for a device whose packets come every 21.3 ms with 5 ms of jitter. On Linux the microphone stream above got its silence from the watch. Never seen with a real device that stops |
| Virtual microphone | 2 | 3 | 5 | D51: the core plays a listen on it, tested with the synthetic host. Windows says unsupported (it needs a signed audio driver). macOS: the row below. Linux (D55): a PipeWire source node, `wsf-virtual-microphone`; in the private daemon a separate client recorded its tone at the level fed, and a default source set to it ended the microphone capture with a clear error. Never on a desktop |
| Virtual microphone, macOS plug-in (D56) | n/a | 3 | n/a | A loopback AudioServerPlugIn in Rust (`crates/wsf-microphone`): `wsf` plays into its output, applications record its input. Installed, updated and removed from the app's Sound page through the administrator prompt; carried in the app bundle, signed first. Its ring, clock and property table, the install command and its quoting, the version comparison, the bundle and the signing order are unit-tested on Windows; the plug-in, `wsf`'s side and the prompt are type-checked only. `coreaudiod` has never loaded it, and whether it loads a plug-in signed with the project's own certificate is the first question for a Mac |

## Phase 5: background service and interface

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Background service (`wsf service`) and `wsf console` | 5 | 3 | 5 | Windows: the console demo test starts `wsf service` on 127.0.0.1, runs `wsf console status` (prints the ID) and `wsf console shutdown` (the service exits); an error without a service. The protocol, its limits and the shared state are unit-tested over in-memory pipes and with nodes on 127.0.0.1. Linux (WSL, Ubuntu 26.04): `scripts/check.sh` passed up to the release build, with the two service tests and the console demo test; `cargo deny` not run there. macOS: type-checked only (see the note under Phase 2), which is not compiled. Never used between two machines |
| Local control channel, same user only | 5 | 3 | 5 | Windows: named pipe with a current-user DACL; tests: a second first instance of the same name fails, a client of the same user passes the token SID check. Linux (WSL, Ubuntu 26.04): Unix socket test passed (mode 0600, a client of the same user connects). macOS: the same socket code and test, type-checked only. No client of another user, and no squatted pipe or socket, has been tried on any OS |
| App: tray (Windows, Linux), menu bar (macOS), main window with Devices, pairing and Settings | 5 | 3 | 4 | `wsf-app` (slice B1). Windows: the unit tests of what it shows (tray menu, labels, console lines, settings rows) pass; the release build ran on the test PC against two services on 127.0.0.1 with synthetic displays: the window opened on monitor 2, its UI Automation tree had the rail as tabs, the device as a list item, buttons with Invoke and switches with Toggle (Control disabled while capture was off), and toggling "Share the clipboard" through UI Automation reached the service. A third run with clicks by hand in the tray menu: tray only at 0.34 % of one core idle, a second start opened the first window, a tick in the tray menu was saved, the app started its own service from a `service.json` with injection and discovery off, and Quit stopped the app and that service. Not run: Restart the service. Linux (WSL, Ubuntu 26.04): compiled. macOS: type-checked only, with a stand-in for the Metal shader file that only a Mac can build. Linux and macOS: not run. The toolkit trial (D11) ran GPUI's tray and windows on the Windows PC, not this app |
| App pages Arrangement, Displays, Key maps, Diagnostics | 5 | 3 | 4 | Slice B2. Windows: the unit tests of what the pages show pass (canvas geometry, pointer sentences, the chooser's `view` lines, display rows, preset, `fkeys` and Remove lines, the event filter, a report without the pending pairing code); the release build ran on the test PC against two services on 127.0.0.1: the Arrangement page's UI Automation tree had the placement as a radio group, and choosing Left through UI Automation made the service report `placed left`. The other three pages were rendered offscreen only. Linux (WSL, Ubuntu 26.04): compiled. macOS: type-checked only, with the stand-in shader file. Linux and macOS: not run |
| App: the redesigned window (D78) and Settings > Appearance (D79) | 5 | 3 | 4 | Windows: tests in GPUI windows without a screen: a permission waits for the service and falls back after a refusal, the focus stays in a dialog and returns, the volume by click, drag and keys, Undo of a placement, a theme kept over a restart, an unreadable color refused; unit tests of all 19 themes, of damaged and later files and of theme files that lie. Linux (WSL, Ubuntu 26.04): every page and dialog drawn offscreen (lavapipe) at 900x600, 1100x720 and 1700x1000, light, dark, Catppuccin Mocha, a high-contrast copy, large and compact. macOS: type-checked only. The window has not been opened on any OS since, no screen reader has read it, and the file dialogs of import and export have never opened |
| Reduced motion and high contrast of the OS | 4 | 3 | 4 | `wsf_platform::accessibility`: `SystemParametersInfoW` on Windows, `NSWorkspace` on macOS, the settings portal on Linux. Never seen to change anything on a real desktop |
| App: Start when I sign in (per-user sign-in entry) | 5 | 3 | 5 | R1 pass B. Windows: a test writes, reads and removes the Run value under a scratch subkey of `HKCU\Software`, and another adds `--tray` to the value of 0.2.0; the texts are unit-tested on every OS. Linux (WSL, Ubuntu 26.04): the autostart desktop entry written and removed in a temporary folder, the AppImage rule unit-tested. macOS: the LaunchAgent text and file round trip tested on Windows and Linux, the macOS code path type-checked only. The switch has never been clicked in the app, and no sign-in has started the app on any OS |
| Updater: check, signature, install steps (`wsf update`, the app's Updates card) | 5 | 3 | 5 | R2. Unit tests without network: the feed, versions, redirects, every signature refusal with minisign fixtures, the place of each install kind, the setup's arguments, the swap with each rename failing and everything put back, the AppImage rules (Linux: a planted link, permissions kept), the downloads folder, an archive unpacked by the system's `tar`, the archive and bundle replacements on temporary folders, the CLI's consent and the card's texts. Windows: one check against GitHub from a debug build (no update information for 0.1.0). Linux (WSL, Ubuntu 26.04): the same tests and the card rendered offscreen. macOS: type-checked only. No install step has run on a real install, and the app's card has never been clicked |

## Phase 6: workstation contexts

D58 to D63. Pass 1: the core, the protocol and the console. Pass 2: the
app's Contexts page and tray menu. The code of both is the same on every OS.
Pass 3 (D60 point 2, D62, D63): the local actions and the notification policy
in the core, the platform adapters and the console; their OS code differs per
OS. Pass 3b: the app's part of the actions.

| Capability | Windows | macOS | Linux | Evidence and notes |
|---|---|---|---|---|
| Contexts: save, switch, rename and delete across devices, the `contexts` permission, unpairing | 5 | 3 | 5 | Unit tests of the file, its bounds, the difference between setups and a peer's reply made safe; loopback integration tests between two nodes on 127.0.0.1 with placements, key maps and synthetic displays (`tests/contexts.rs`), a raw peer the context does not name, crossed switches; a console test with two `wsf run` processes. Run on Windows and in WSL (Ubuntu 26.04) on 2026-12-21. macOS: type-checked only. Never between two machines |
| Clipboard pause per context (D60) | 5 | 3 | 5 | Loopback test with fake clipboards: sharing stops on both nodes while the context is active and resumes with another, `peers.json` unchanged, the pause held after a restart. Run on Windows and in WSL (Ubuntu 26.04) on 2026-12-21. macOS: type-checked only. No real clipboard |
| App: the Contexts page with its name field, cards that open, the actions with their file chooser, "Find monitors" and input chooser, the quiet switch, the contexts permission switch and the tray's Contexts submenu (D61) | 5 | 3 | 4 | Model unit tests on Windows of the cards, the items' live states, the clipboard switches, the report rows, the waiting line, the name checks, the tray entries and the console lines they send; text field tests of input methods' UTF-16 offsets and the 40-character cut. Pass 3b: model tests of the action rows and what this OS cannot run, the quoted lines and a path with a double quote refused, the monitors and their inputs, the quiet switch locked with the reason. Then: a launch's arguments (split and checked as the core checks them, refused with control characters or an unclosed quote) and the standard inputs a monitor does not list. Rendered offscreen in WSL (lavapipe, no window) light and dark on 2026-12-21, with the input chooser open, a monitor that lists no inputs and the Arguments field open; the window was not opened, nothing was typed and no file chooser was opened |
| Local actions in the node: run after the setup in order, on a peer's switch only with `contexts`, kept from a peer's save and delete, a placement waiting for a launched program's window (D62) | 5 | 3 | 5 | Pass 3. Loopback tests with a fake desktop adapter that records its calls (`tests/contexts.rs`): the order and the report's items, the retries until a window appears and the error after the (short) wait, one try without a launch, a peer not allowed runs nothing, each device runs only its own actions, a peer's save and delete keep them. Unit tests of the checks and of a file with kinds from a later version. Run on Windows and in WSL (Ubuntu 26.04) on 2026-12-21. macOS: type-checked only |
| Notifications held while a peer controls this device: the node's policy (D60 point 2) | 5 | 3 | 5 | Loopback test with a fake desktop adapter and a recording injector: no call while not controlled, held when control starts, shown again when it ends and when the policy is turned off during control, only changes call the adapter. Run on Windows and in WSL on 2026-12-21. macOS: type-checked only |
| Notifications held: the OS side (D60 point 2) | n/a | n/a | 4 | Windows and macOS have no public interface; they report it. Linux: KDE Plasma `Inhibit` on the session bus and GNOME `show-banners` through `gsettings` with the restore file; compiled and linted in WSL, the restore rule unit-tested. Never run on a desktop |
| Open a program (D62) | 4 | 3 | 4 | No shell; skipped while a process of it runs. Windows: `DETACHED_PROCESS`, the running check by process image path; Linux: a process group of its own, the check through `/proc/<pid>/exe`. The running check is tested on Windows and in WSL (the test's own executable runs, a missing path does not); nothing was started. macOS: `open -a` for apps, `proc_pidpath` for the check; type-checked only |
| Place a program's windows on a local screen (D62) | 4 | 3 | see Phase 7 | Windows: `EnumWindows` with PowerToys' filter, `SetWindowPos` on a per-monitor aware thread without activation, maximized for the whole screen, a window that did not move reported (UIPI); compiled only. macOS: the Accessibility API on standard windows; type-checked only. Linux: sway, Hyprland and KWin in Phase 7 (D68). No window was moved |
| DDC/CI packets, capabilities string, input names, EDID (D63) | 5 | 3 | 5 | `wsf_core::ddc`, unit tests: the specification's checksum vectors as ddcutil quotes them, byte for byte, the requests, VCP replies with the low byte, capability fragments, capabilities strings with the quirks real monitors show, the EDID base block and the monitor key, and 5000 random and every truncated input without a panic. Run on Windows and in WSL on 2026-12-21. macOS: type-checked only |
| Switch a monitor's input over DDC/CI (D63) | 4 | 3 | 4 | Windows: `QueryDisplayConfig` for the key and name, the Monitor Configuration API, one physical monitor per display monitor (clone mode skipped); compiled only. Linux: the buses of connected connectors (their `ddc` link and AUX buses) and NVIDIA's named buses, and connectors' EDIDs, from sysfs (tested on a folder tree in WSL: a connected connector's two buses and an NVIDIA bus found; a disconnected connector's bus, another bus of the GPU and an SMBus skipped; a connector's EDID read), `/dev/i2c-N` with `I2C_SLAVE`; the bus I/O compiled only. macOS on Apple silicon: `IOAVService` through `dlsym`; type-checked only; Intel Macs not built. No monitor was asked or switched |

## Phase 7: production readiness

### Key storage

| Capability | Windows | macOS | Linux | Evidence |
|---|---|---|---|---|
| Identity key in the OS credential store (D64) | 5 | 3 | 5 | Windows: DPAPI into `identity.key.dpapi`, tested on the Windows PC in a temporary home (round trip, a changed blob and other entropy refused); never under a real install's home. macOS: the login keychain through `security-framework`, type-checked only; the gated keychain test never ran. Linux: the Secret Service through `oo7`, tested in WSL against gnome-keyring 50 on a private bus (`scripts/linux-secret-service-test.sh`: no provider, no default keyring, the session collection as the default refused, bus activation, an item kept across a daemon restart, a locked keyring without a prompter failing at once; a call that never answers gives up at its limit in a unit test); never on a desktop |
| Moving an existing key over two starts, the lost and unreadable key errors, `wsf identity reset` (D64) | 5 | 3 | 5 | Unit tests with a store in memory and a CLI test of exit code 3 and the reset, run on Windows and in WSL on 2026-12-21. macOS: type-checked only. No real install was moved |
| App: the Identity key row on Diagnostics and the card with "Try again" and "Make a new identity…" (D64) | 4 | 3 | 4 | Model unit tests of the row and the card's texts; compiled on Windows and in WSL, type-checked for macOS. Never rendered, opened or clicked |

### File transfer

| Capability | Windows | macOS | Linux | Evidence |
|---|---|---|---|---|
| Send and receive files between nodes: the stream, the checks, names, no overwrite, caps, cancel, the queue (D65, D66) | 5 | 3 | 5 | Loopback integration tests on 127.0.0.1 with temporary receiving folders (`tests/files.rs`), a raw peer that lies about names and sizes, the impairment proxy for cancels and for control beside a transfer. Run on Windows and in WSL (Ubuntu 26.04) on 2026-12-21. macOS: type-checked only. Never between two machines |
| Never executable, downloaded mark (D66) | 5 | 3 | 5 | Unix: mode 0644, checked in WSL. Windows: the `Zone.Identifier` stream (zone 3) written and kept across the rename, unit test on Windows. macOS: `com.apple.quarantine`, type-checked only. Linux has no mark |
| Free space and the Downloads folder | 4 | 3 | 4 | Windows: `GetDiskFreeSpaceExW` read in a unit test; `SHGetKnownFolderPath` compiled only. Linux: `statvfs` in WSL; `XDG_DOWNLOAD_DIR` parser unit-tested. macOS: `statvfs`, `~/Downloads`, type-checked only |
| App: "Send a file…", the Clipboard page with progress and history, the message about sent files, "Send files here", Settings rows, the tray lines, tooltip and dot | 5 | 3 | 4 | Tests on Windows of the texts and of the message from the choice to its end, in a window without a screen; rendered offscreen in WSL. On 2026-12-22 one file sent from a PC arrived on a Mac, with installed builds based on 0.2.0; the Clipboard page is newer |

### Linux compositors

| Capability | Windows | macOS | Linux | Evidence |
|---|---|---|---|---|
| Input injection on sway through the wlroots virtual pointer and keyboard, when no RemoteDesktop portal answers (D67) | n/a | n/a | 5 | Gated test on a private headless sway 1.11 in WSL (Ubuntu 26.04), 2026-12-21: a test window received motion, a click, both wheel axes, keys with Shift and Control in its modifiers, Caps Lock locked, Play/Pause, and the release of a key held when the injector went. Unit tests of the modifier state, the AltGr rule and the pointer math. Only the fallback keymap ran (the headless seat has no keyboard). Never on a desktop; Hyprland did not start here |
| Input injection on Hyprland, labwc, niri, river and Wayfire through the same protocols (D67) | n/a | n/a | 4 | The same code as on sway, compiled and linted for Linux; never run on these compositors. Hyprland 0.53.3 needs a DRM device and cannot start here; Hyprland before 0.56 drops wheel events from virtual pointers |
| Window placement on sway (D68) | n/a | n/a | 5 | Gated test on the private headless sway: its own window at the left half, right half and whole output, read back from `GET_TREE`. Unit tests of the framing, commands and replies |
| Window placement on KDE Plasma 6, through KWin scripts (D68) | n/a | n/a | 5 | Gated test on a private headless KWin 6.6.7 (`--virtual`, a private session bus): the three areas, read back with a second script. Unit test of the script |
| Window placement on Hyprland (D68) | n/a | n/a | 4 | Compiled; unit tests of the version decision, the requests and the replies. Hyprland 0.53.3 needs a DRM device to start and has none here; 0.57's Lua dispatch never ran anywhere |

### Media keys

| Capability | Windows | macOS | Linux | Evidence |
|---|---|---|---|---|
| Media keys go to the peer only with the key map preset `media-keys` (D69) | 5 | 3 | 5 | Capture filter unit tests and a loopback test (stays local without the preset, reaches the peer with it), run on Windows and in WSL on 2026-12-21. macOS: type-checked only |
| Media keys captured | 4 | 3 | n/a | Windows: the hook's virtual key code (table unit-tested); compiled only. macOS: system-defined events in the tap (decoding unit-tested); type-checked only. Linux has no capture |
| Media keys performed | 4 | 3 | 5 | Windows: `SendInput` with the virtual key; compiled only. macOS: the system-defined events it already posted; type-checked only. Linux: evdev codes through EI, XTest and the wlroots keyboard (unit-tested; Play/Pause reached a window on the private sway); EI and XTest never ran |

## Later phases

All at level 2 (researched). Details and sources in
[FEASIBILITY.md](FEASIBILITY.md).

| Capability | Windows | macOS | Linux |
|---|---|---|---|
| Input capture | Phase 2a above | Phase 2b above | InputCapture portal (GNOME, KDE, Hyprland), XInput2 on X11; Sway needs edge-window capture |
| Input injection | Phase 2a above; not into elevated windows without a service | Phase 2b above | Phase 2c above (GNOME, KDE, X11) and Phase 7 above (wlroots virtual pointer and keyboard: sway, Hyprland); an admin-installed uinput fallback later |
| Secure desktop, login screen | Signed system service needed | Login window unverified | Compositor-dependent |
| Virtual displays | Own IddCx driver (user mode), Microsoft signing required | `CGVirtualDisplay` (private API) | ScreenCast portal virtual source (GNOME, KDE), compositor IPC (Sway, Hyprland), EVDI fallback |
| Screen capture | Desktop Duplication, Windows.Graphics.Capture | ScreenCaptureKit | PipeWire through the portal |
| Hardware encode | NVENC, AMF, oneVPL, D3D12 | VideoToolbox | VA-API, NVENC |
| Hardware decode | D3D12 video, NVDEC | VideoToolbox | VA-API, NVDEC |
| 4:4:4 text-clear encode | NVIDIA only | Undocumented profiles | NVIDIA only |
| System audio capture | Phase 4 above | Phase 4 above | Phase 4 above: links to each application's stream (D54) |
| Virtual microphone | Kernel driver, signing risk | HAL plug-in (a Rust loopback device, D56), installed from the app as administrator | PipeWire source node, no install (D55) |

## Known platform limits (by design, documented, not worked around)

- Injected input does not reach elevated Windows windows unless a signed
  service is installed, and never reaches the secure desktop from a normal
  process.
- macOS Secure Event Input (password fields) blocks keyboard capture on a
  source Mac.
- Wayland compositors decide what is possible; portals show consent dialogs,
  and Ubuntu 26.04 (GNOME 50) asks again each session.
- X11 has no isolation between clients: XTest injection needs no consent,
  and any other X client could do the same or read input. XTest through
  Xwayland on a Wayland desktop reaches only X clients and asks through the
  portal every session, so wsf uses the portal directly in Wayland sessions.
- The wlroots virtual pointer and keyboard ask nobody: sway and Hyprland
  give them to every client that is not sandboxed, so on those compositors
  the `control` permission is the only gate. Hyprland's optional permission
  system can deny new keyboards by device name; with a final deny rule it
  needs an allow rule for wsf's virtual keyboard (`hl-virtual-keyboard`, or
  `hl-virtual-keyboard-` and the program's name with `misc:name_vk_after_proc`). Hyprland before
  0.56 drops wheel events from virtual pointers.
- Anti-cheat systems may ignore or flag injected input.
- Protected content (DRM video) is not captured.
