# Virtual extended displays and DDC/CI input switching: feasibility research

Research date: 2026-12-16. Scope: creating virtual extended displays (not mirrors) on Windows 11, macOS on Apple Silicon, and Linux, plus switching physical monitor inputs over DDC/CI, for a closed-source, possibly commercial, cross-platform Rust application.

## How to read this report

- **Verified** statements carry a source tag such as `[W1]`. The tag points to the Sources list at the end. "Verified" means the source says it; for project READMEs and bug reports it means the project or reporter says it, not that it was tested here.
- **Inference** marks conclusions drawn from verified facts that no source states directly.
- **Unverified** marks things that could not be confirmed.
- License readings are engineering readings, not legal advice. Have counsel confirm before shipping anything that bundles third-party code or binaries.
- Nothing in this report was tested on hardware.

---

## 1. Summary

### 1.1 Summary table

| OS / environment | Mechanism | Documented public API? | Extended or mirror | Signing / install burden | License constraints | Risk |
|---|---|---|---|---|---|---|
| Windows 10/11 | Own IddCx (UMDF) indirect display driver | Yes, Microsoft DDI and sample [W1][W7] | Extended; Windows treats it as a monitor | High: INF + catalog, EV cert, Partner Center account, attestation or WHCP/HLK signing, admin install [W9][W10] | MS sample is MS-PL; MIT forks usable with notices [W8][W15] | Medium: signing policy, not the technology |
| Windows | Bundle a third-party IDD (VDD, SudoVDA) | n/a | Extended | Their signature, their publisher identity | VDD MIT; SudoVDA README-only MIT/CC0; Parsec VDD binary has no redistribution grant [W15][W17][W18] | Medium-high for a commercial product |
| Windows | HDMI/DP dummy plug (EDID emulator) | n/a (hardware) | Extended | None | None | Low technical, poor UX (hardware per display) |
| macOS (Apple Silicon) | `CGVirtualDisplay` (private CoreGraphics classes) | **No**. Apple DTS confirmed no public API or entitlement exists [M1] | Extended; macOS treats it as a plugged-in monitor [M5] | Developer ID + notarization works; App Store not possible [M7][M11] | DeskPad MIT, go-macos BSD-3, OpenDisplay now GPL-3.0 [M5][M4][M7] | **High**: private API, observed WindowServer crashes and behavior changes [M9] |
| macOS | HDMI/USB-C dummy plug + ScreenCaptureKit | Capture is public | Extended | None | None | Low technical; counts against the Mac's external display limit (Inference) |
| macOS | AirPlay "Use As Separate Display", Sidecar | User feature, no API | Extended | n/a | n/a | Not automatable; not a product path |
| Linux GNOME (Wayland) | ScreenCast portal source type `VIRTUAL` (Mutter `RecordVirtual`) | Yes (portal spec + Mutter D-Bus) [L1][L3][L4] | Extended | None; user consent dialog, restore tokens | Portal client crates MIT (ashpd) | Low-medium |
| Linux KDE Plasma (Wayland) | ScreenCast portal `VIRTUAL` (KWin virtual output) | Yes via portal; KWin's own protocol is private [L10][L11] | Extended | None; consent dialog | n/a | Medium: fixed 1920x1080 until Plasma 6.8 [L9] |
| Linux Sway / wlroots | `swaymsg create_output` (headless output) | Sway IPC, labeled "developer use only" in source [L12] | Extended | None | n/a | Medium |
| Linux Hyprland | `hyprctl output create headless` | Documented in Hyprland wiki [L15] | Extended | None | n/a | Medium |
| Linux X11 | xrandr on a disconnected or `VIRTUAL` output; NVIDIA `ConnectedMonitor` + `CustomEDID` | Partly (xrandr, NVIDIA README) [L17][L18] | Extended | NVIDIA path needs xorg.conf + session restart | n/a | Medium-high: driver-dependent |
| Linux (any) | EVDI kernel module + libevdi | Yes (project API) [L22] | Extended (real DRM connector) | DKMS build per kernel, Secure Boot MOK signing [L23] | Module GPL-2.0, libevdi LGPL-2.1 [L22] | Medium-high: out-of-tree module |
| Linux (any) | vkms | Kernel test driver [L24] | Separate DRM device; mixed results | modprobe/configfs, root | In-kernel GPL | High: built for testing |
| DDC/CI Windows | Monitor Configuration API (`SetVCPFeature` 0x60) | Yes [D1] | n/a | None | n/a | Medium: monitor-dependent |
| DDC/CI macOS (Apple Silicon) | `IOAVService` I2C (private IOKit) | No | n/a | None | m1ddc, MonitorControl, ddc-macos all MIT [D5][D6][D10] | Medium-high |
| DDC/CI Linux | `/dev/i2c-*` via i2c-dev (ddcutil or own code) | Kernel i2c-dev interface | n/a | i2c-dev module + udev permissions [D3] | ddcutil GPL-2.0 [D2] | Medium |

### 1.2 Bottom line

- **Windows** is the most solid platform: a documented driver model built for exactly this use case, mature MIT/MS-PL reference code, and HDR plus high refresh support. The hard part is signing and distribution, not the technology.
- **macOS** has no supported way to create a virtual display. Every third-party virtual-display product uses the private `CGVirtualDisplay` classes. It works today on Apple Silicon, including macOS 26 and 27, but carries real breakage risk and rules out the Mac App Store.
- **Linux** depends on the compositor. GNOME and KDE (via the ScreenCast portal) and Sway and Hyprland (via compositor commands) all create true extended outputs. X11 needs driver tricks. EVDI is the compositor-agnostic fallback but costs a kernel module.
- **DDC/CI** input switching works on all three, but the VCP 0x60 values differ by monitor, docks and DisplayLink often block it, and DisplayPort monitors can disappear from the source machine when switched away.

---

## 2. Windows

### 2.1 The Indirect Display Driver (IddCx) model: verified facts

- An IDD is a third-party UMDF driver built on the IddCx class extension. Microsoft names its scenarios as remote display, **virtual displays**, and USB display dongles [W1].
- The driver creates the adapter, reports monitor arrival and departure, provides monitor descriptions (EDID) and modes, and "process[es] the desktop images to display on the monitor" [W1].
- It is user-mode only: "The IDD uses a user-mode model and doesn't support kernel-mode components." The driver can use any DirectX API; "IddCx provides the desktop image to encode in a DirectX surface." It must not call GDI, windowing APIs, OpenGL, or Vulkan [W1].
- The IDD runs in Session 0 inside the UMDF host (`WUDFHost.exe`) with no components in the user session [W1][W6]. Session 0 guidelines: no UI, use RPC or named pipes to talk to services, only call Windows functions a service could call [W6].
- At build time the driver declares its IddCx version; the OS loads the matching IddCx [W1].
- Microsoft's sample (`video/IndirectDisplay`) is an IddCx 1.4 driver plus `IddSampleApp`, which creates the device with `SwDeviceCreate` and destroys it with `SwDeviceClose` [W7]. The sample README tells production drivers to set a unique `DeviceGroupId` in the INF so the driver gets its own host process [W7][W21].
- Windows treats IDD monitors as real monitors you can extend onto: VDD's README says "Windows sees it as a display you can extend your desktop to" [W15]; SudoVDA's says it "acts and functions just like a real one" [W17].

### 2.2 IddCx versions

From Microsoft's version table [W2]:

| IddCx | `IddCxGetVersion` | Added (abridged) | First Windows release |
|---|---|---|---|
| 1.4 | 0x1400 | Remote session drivers, `IddCxAdapterSetRenderAdapter`, physical size | Win10 19H1 |
| 1.5 | 0x1500 | System-memory swap chains | Win10 20H1 |
| 1.7 | 0x1700 | `IddCxMonitorQueryHardwareCursor2` | Server 2022 |
| 1.8 | 0x1800 | Precise present regions flag | Win11 21H2 |
| 1.9 | 0x1900 | `IddCxSetRealtimeGPUPriority`; UMDF process pooling disallowed | Win11 22H2 |
| 1.10 | 0x1A00 | HDR10 and SDR wide color gamut | Win11 23H2 (22H2 September Update per [W3]) |
| 1.10 | 0x1A80 | Adds runtime power management | Win11 24H2 [W3] |
| 1.11 | 0x1B00 | D3D12 swap chains, DisplayID-only descriptors, atomic I2C, reencode count update | "Windows 11, 26H1" per the DDI reference [W5] |

- A single driver binary built against 1.10 or 1.11 runs on Windows 10 1803+ if it checks availability at runtime (`IDD_IS_FUNCTION_AVAILABLE`, `IDD_IS_FIELD_AVAILABLE`) [W3][W4].
- For 1.11, the driver must call `IddCxCheckOsFeatureSupport` before creating adapters, because an OS can report 0x1B00 yet support only some 1.11 features [W4].
- The 1.11 page and DDI reference are marked as prerelease documentation [W4][W5].

### 2.3 HDR, high refresh, multiple monitors

- **HDR (verified):** HDR requires 1.10+. The driver sets `IDDCX_ADAPTER_FLAGS_CAN_PROCESS_FP16`, implements the `...2` DDI variants, processes FP16 surfaces from `IddCxSwapChainReleaseAndAcquireBuffer2`, handles the 3x4 color matrix and HDR metadata, and applies SDR white level to cursors [W3].
- **HDR in practice (project-reported):** VDD says HDR needs Windows 11 23H2+ [W15]. SudoVDA says HDR is "only fully supported on Windows 11 24H2"; on 23H2 you "try your luck"; no HDR on Windows 10 [W17].
- **Refresh and resolution (project-reported):** SudoVDA emulates 640x480 to 7680x4320 and refresh rates up to 500 Hz [W17]. Parsec's VDD goes "up to 4K and 240 Hz" [W18]. VDD accepts fractional rates such as 59.94 Hz [W15].
- **Multiple monitors (project-reported):** SudoVDA defaults to at most 10 monitors (registry `maxMonitors`) [W17]. Parsec VDD allows up to 16 displays per adapter [W18]. virtual-display-rs supports up to 10 [W19].
- **GPU selection:** `IddCxAdapterSetRenderAdapter` (1.4) picks the GPU that renders the IDD's swap chain [W2]. SudoVDA exposes `IOCTL_SET_RENDER_ADAPTER` and defaults to the GPU with the most VRAM [W17]. Inference: the encoder should run on the same GPU as the render adapter to avoid a cross-adapter copy, which matters on hybrid laptops.

### 2.4 Can the driver hand frames straight to our encoder?

Verified:

- The swap chain gives the driver each desktop frame as a DirectX surface; Microsoft's stated intent is for the driver to encode it [W1]. With 1.11 a driver can receive `ID3D12Resource` frames and must signal which command queue consumes them [W4].
- An unreleased low-latency streaming project (lowlat) documents a driver-direct design: the driver shares each swap-chain buffer once, read-only, with a fence, publishes the handles in a section, and signals an event per frame; "Nothing waits on the host." It notes that only the system account can use the handles, because they are handle values in the driver's process. Project-measured handover was 0.19 ms after acquire at the median, against 9.3 ms when taken a composition late [W24]. These numbers are the project's own and unreleased.

Three ways to get frames, with tradeoffs:

| Option | How | Pros | Cons |
|---|---|---|---|
| A. Capture the virtual monitor like any monitor | DXGI Desktop Duplication or Windows.Graphics.Capture from a user-session process | Simplest; works with any IDD, including third-party; how Sunshine/Apollo-style hosts use VDD and SudoVDA (Inference from those projects' docs [W15][W17]) | Extra composition step and latency; capture runs in the user session |
| B. Driver shares surfaces with our process | Shared D3D resources + fence + event from WUDFHost to a service | Lowest latency, no duplication pass [W24] | Session 0 to user session handoff; per [W24] needs a system-account consumer; complex synchronization; driver changes need re-signing |
| C. Encode inside the driver | Hardware encoder in WUDFHost, send bitstream to our app or network | One process, no handoff | Encoder SDKs and networking inside a Session 0 driver host; driver crash takes the display down; every encoder change needs re-signing. Whether vendor encoders (NVENC/AMF/QSV, Media Foundation) behave in WUDFHost was **not verified** |

Recommendation (Inference): ship option A first, design the driver so option B can be added later behind a feature flag.

### 2.5 How a user-mode app controls the driver

Verified patterns from existing drivers:

- **Device interface + IOCTLs.** SudoVDA defines `IOCTL_ADD_VIRTUAL_DISPLAY`, `IOCTL_REMOVE_VIRTUAL_DISPLAY`, `IOCTL_SET_RENDER_ADAPTER`, `IOCTL_GET_WATCHDOG`, `IOCTL_DRIVER_PING`, `IOCTL_GET_PROTOCOL_VERSION` on a custom interface GUID [W17]. Parsec VDD works the same way, and the app "must ping the driver regularly: about a second after the last ping, the driver starts removing displays" [W18].
- **Named pipes + config file.** VDD uses XML settings and pipes [W15]; virtual-display-rs uses JSON over pipes plus registry [W15][W19].
- **Registry.** SudoVDA reads `HKLM\SOFTWARE\SudoMaker\SudoVDA` for GPU, monitor count, watchdog, and bit depth; changes need a driver reload [W17].
- **Mode changes** are made with the normal Win32 display APIs, not the driver [W18].

Inference: a watchdog (displays removed when the controlling app dies) is worth copying; it prevents stranded invisible monitors that hold windows.

### 2.6 Install and uninstall

Verified:

- **Software device:** `SwDeviceCreate` with hardware IDs matching the INF; the device exists while the handle is open [W7].
- **Root-enumerated device node:** virtual-display-rs and Parsec VDD create a `Root\...` device node in the Display class (`4D36E968-E325-11CE-BFC1-08002BE10318`) and install the INF with `nefconc`; uninstall removes the node [W18][W19].
- Installation needs administrator rights [W15].
- Known quirk: Windows saves a layout per combination of connected displays (`HKLM\SYSTEM\CurrentControlSet\Control\GraphicsDrivers\Connectivity`); removing a display from the middle makes the rest fall back to default modes, so Parsec's app removes the newest first [W18].
- Known quirk: VDD-style drivers need a signed-in user to be controlled by an app; headless hosts need auto sign-in or a service [W18].

### 2.7 Signing

| Path | What it takes | Where it loads | Notes |
|---|---|---|---|
| Test signing | `bcdedit` test mode | Dev machines only | Not for customers (common knowledge; no source fetched) |
| Self-signed cert added to machine Root + TrustedPublisher | `certutil -addstore` for both stores, then install | Works for UMDF IDDs on x64 per virtual-display-rs [W19] | Installs a root CA on customer machines (Inference: unacceptable for a commercial product and blocked by many enterprise policies). Reported failing on Windows 11 ARM64 [W16] |
| Attestation signing | Hardware Developer Program account, **EV certificate**, CAB submitted in Partner Center [W10] | Windows 10 desktop and later; **not** Windows Server 2016+ [W9] | Microsoft now titles this "Attestation signed drivers for testing scenarios" and says "For testing purposes only" [W9] |
| WHCP / HLK ("WHQL") | Pass HLK tests, submit `.hlkx` | All Windows incl. Server; Windows Update retail [W9] | "Recommended method"; cost and effort of HLK for an IDD **not researched** |

Verified details:

- User-mode drivers "don't require digital signing", but driver packages "must be signed for installation to proceed" [W11].
- The Windows Driver Policy that started evaluation with the April 2026 update (cross-signed trust removal, WHCP required) "applies to kernel-mode drivers only" [W12][W13]. An IDD is user-mode, so it is not directly covered (Inference from [W1][W12]).
- Partner Center registration requires an EV code-signing certificate [W10][W14c]. Microsoft Q&A replies from April 2026 say Azure Trusted Signing (Artifact Signing) cannot replace it; those are community answers, not policy [W14].
- Attestation-signed drivers "can't be published to Windows Update for retail audiences" [W9].
- **Could not verify** whether Microsoft still permits shipping an attestation-signed driver to retail customers in your own installer. Earlier Microsoft guidance was widely read as allowing it (not re-verified here); the April 2026 wording says testing only; the only Q&A answer on the question is AI-generated [W14b]. This is a top open question for counsel and Microsoft.
- VDD ships Microsoft-signed x64 and ARM64 packages via an attestation flow ("ARM64 attestation packaging for Microsoft-signed HVCI install") [W15][W16]. Parsec's VDD installs on Windows Server 2019+ [W18]; Inference: that implies HLK/WHQL signing, since Server only loads HLK-signed device drivers [W9].

### 2.8 Existing Windows projects and licenses

| Project | License (verified) | IddCx target | Closed-source use | Notes |
|---|---|---|---|---|
| Microsoft `IndirectDisplay` sample | MS-PL (repo license) [W8] | 1.4 [W7] | **Yes.** MS-PL allows modification and binary distribution under a compatible license; keep notices; source parts stay MS-PL | Best base to fork |
| VirtualDrivers/Virtual-Display-Driver (MttVDD) | MIT, "Copyright (c) 2024 Virtual Display" [W15]; derived from the MS sample | 1.11 (26.12.3, 2026-12-03) [W15] | **Yes** to learn from and reuse code with MIT + MS-PL notices. Bundling their signed binary is allowed by MIT, but the publisher identity and attestation are theirs (Inference) | Most complete open IDD: HDR 10/12-bit, D3D12, ARM64, custom EDID, virtual I2C |
| SudoMaker/SudoVDA (used by Apollo) | No LICENSE file; README says "MIT and CC0 or Public Domain (for changes I made, please consult Microsoft for their license)" [W17] | 1.10 [W15] | **Probably yes**, with care: the grant lives only in the README; underlying MS code is MS-PL | Clean IOCTL interface, watchdog, 500 Hz modes |
| ClassicOldSong/Apollo | GPL-3.0 (API metadata) | n/a | **No** for its code | Host app around SudoVDA |
| nomi-san/parsec-vdd | MIT for the header and tray app (API metadata) [W18] | 1.9 per [W15] | Header/app: yes. **Driver binary: no.** It is Parsec's driver from `builds.parsec.app`, a Parsec Teams/Warp feature; no redistribution grant found [W18] | Good reverse-engineered docs |
| MolotovCherry/virtual-display-rs | MIT [W19] | 1.4 or 1.5 (sources differ [W15][W18]) | **Yes**; useful Rust IDD reference | Last push 2025-03; x64 only |
| rustdesk-org/RustDeskIddDriver | MS-PL (API metadata) | 1.4 [W15] | Yes, with MS-PL terms | |
| ge9 / roshkins IddSampleDriver | README: MIT and CC0/Public Domain for their changes [W21] | 1.0 [W15] | Probably yes, same caveat as SudoVDA | Old |
| Amyuni usbmmidd_v2 | **Not verified**; vendor forum unreachable | 1.2 [W15] | Do not bundle without a vendor agreement | Signed by Amyuni |
| NortheBridge/LuminalVGD | AGPL-3.0 (API metadata) | n/a | **No** | |
| AlkaidLab/foundation-sunshine (ZakoDisplay) | GPL-3.0 (repo) | 1.10 [W15] | **No** | |
| KtzeAbyss/Easy-Virtual-Display | No license detected (API metadata) | 1.9 [W15] | **No** (no grant) | |
| Sunshine | GPL-3.0 | n/a | **No** for code | |

A commercial precedent: RealVNC documents a "Virtual Display Driver" for Windows 11 and Windows Server 2025 (search-result text only; the help page returned 403, so details are unverified).

### 2.9 Rust tooling

- `windows-drivers-rs` (`wdk`, `wdk-sys`, MIT OR Apache-2.0) is Microsoft's Rust WDK binding set; it supports UMDF in principle but says it "is not yet recommended for production use", and crates.io builds only cover KMDF 1.33 [W25]. IddCx bindings are not included as far as could be seen (Unverified).
- virtual-display-rs proves an IDD can be written in Rust [W19].
- Inference: write the driver in C++ from the MS sample, keep it small, and put everything else (control, capture, encode, networking) in the Rust app.

### 2.10 Windows recommendation

1. Fork the MS-PL sample; borrow from VDD (MIT) and SudoVDA (MIT/CC0) for HDR, mode lists, IOCTLs, and the watchdog. Keep attribution files.
2. Build against IddCx 1.10 with runtime checks; treat 1.11 features as optional via `IddCxCheckOsFeatureSupport`.
3. Device: root-enumerated node installed by our elevated installer, plus an IOCTL interface with a watchdog. Give each virtual monitor a stable EDID serial so Windows restores layouts.
4. Frames: capture with Desktop Duplication or WGC first; add driver-direct sharing later if latency demands it.
5. Signing: get an EV certificate and a Partner Center account now; use attestation for betas; budget for WHCP/HLK before general availability unless Microsoft confirms attestation is fine for installer distribution.
6. Fallbacks: VDD's signed MIT build for internal development; HDMI/DP dummy plugs for customers who cannot install drivers.

---

## 3. macOS (Apple Silicon)

### 3.1 `CGVirtualDisplay`: verified facts

- It is a set of undocumented Objective-C classes in CoreGraphics: `CGVirtualDisplayDescriptor`, `CGVirtualDisplayMode`, `CGVirtualDisplaySettings`, `CGVirtualDisplay`. You build a descriptor and modes, then call `applySettings:`; WindowServer registers a synthetic display, which lives while the object is retained [M8][M4].
- Apple DTS, October 2026: "the macOS SDK headers don't declare `CGVirtualDisplay` or its related classes. There's also no documented macOS API or entitlement that lets an app create an additional display in the current login session." The only path offered is a Feedback Assistant enhancement request [M1].
- macOS treats the result as a monitor: DeskPad says launching it is equivalent to plugging in a monitor and macOS arranges windows onto it [M5]. OpenDisplay calls it "a true extended display" [M7].
- Creating the display needs no Screen Recording permission as far as the sources show; capturing it does (DeskPad notes Screen Recording permission for its window view) [M5].

### 3.2 macOS versions and who uses it

- Chromium's test utility "Requires macOS version 11.0+" and "relies on undocumented CoreGraphics APIs and risks breakage at any time" [M2]. A 2021 Chromium commit enabled it on macOS 10.15 and 11 [M2b].
- Chromium's header annotates a `transferFunction` property as `API_AVAILABLE(macos(13.3))`, suggesting HDR-capable virtual modes from 13.3 (Inference from a reverse-engineered header) [M2c].
- Users: BetterDisplay (closed-source; v5 supports macOS 26.3+ and 27) [M9], DeskPad [M5], OpenDisplay (macOS 14+) [M7], vdisplay [M8], Chromium and Electron test suites [M2][M3].
- Apple's own use: a commenter guessed Sidecar uses these APIs [M12]; **not verified**. Whether Sidecar, Universal Control, or Mac Virtual Display use `CGVirtualDisplay` internally could not be confirmed.
- DisplayLink Manager on macOS needs Screen Recording permission "to generate the image" for DisplayLink monitors, and macOS 15 requires monthly renewal of that permission [M13]. How DisplayLink creates its displays internally is not public.

### 3.3 Distribution: App Store, notarization, sandbox

- App Review Guideline 2.5.1: "Apps may only use public APIs" [M11]. go-macos/virtualdisplay: "A program that links this package cannot ship on the Mac App Store" [M4]. OpenDisplay ships its Mac sender outside the store for this reason [M7].
- Notarization works with it: OpenDisplay's sender is "signed with a Developer ID certificate and notarized by Apple" [M7]. Inference: notarization does not scan for private API use, but Apple could change that.
- Sandboxed use needs the temporary Mach-service exception `com.apple.VirtualDisplay` [M6]. Inference: ship unsandboxed, Developer ID, notarized.

### 3.4 Observed breakage and quirks

| When | What | Source |
|---|---|---|
| macOS 14 | Requires distinct serial numbers per virtual display and a non-zero vendor ID; Chromium had to adapt | [M2c] |
| macOS 15.0 | DeskPad cursor disappeared on Sequoia (issues #33, #41, closed) | [M21] |
| macOS 26.x | WindowServer crash in `VirtualDisplayApplySettings` after a Screen Sharing disconnect with certain BetterDisplay options | [M9] #5672 |
| macOS 27.0 / 27.0.1 | WindowServer aborts in `GenerateModeListForDisplay` while virtual displays are repeatedly created (user logged out) | [M9] #5870 |
| macOS 27 beta | Mirror set with an over-8K-backing HiDPI virtual master refused; macOS forces LoDPI | [M9] #5673 |
| macOS 27.2 | Mirrored virtual screen goes black after Fast User Switching; pointer freezes 2-4 s entering a mirrored virtual screen | [M9] #5954, #5955 |
| Any | Releasing the object destroys the display "unless the display's mode has been changed at any point"; removal is asynchronous (716 ms measured) | [M4] |
| Any | CoreGraphics display ID pool "can become corrupted" with rapid create/destroy | [M3] |
| Since SCK introduction | ScreenCaptureKit shows the wrong virtual display's content after reconfiguration with several virtual displays (FB17797423) | [M10] |
| Any | Layouts depend on display IDs derived from the EDID serial | [M8] |

Note: the BetterDisplay issues are bug reports; several are closed with app-side workarounds. They show that the API surface is fragile under reconfiguration, not that it is broken.

### 3.5 Resolution, refresh, HiDPI

- Electron's addon limits virtual displays to 720x720 minimum and 8192x8192 maximum and warns limits vary by Mac [M3].
- go-macos/virtualdisplay: "HiDPI is advertised, never entered": setting HiDPI makes Retina modes selectable, it does not switch to them. Its own refresh constants are 1-240 Hz (package limits, not Apple's) [M4].
- Chromium creates HiDPI modes at half the pixel size of the backing (`width / 2`) at 60 Hz [M2c].
- BetterDisplay's maintainer: 120 Hz can be configured for a virtual screen "but it might not work properly in practice, so I recommend keeping the refresh rate at 60Hz" [M9b]. A user reports a 4096x1152 HiDPI 120 Hz virtual screen (8192x2304 backing) working standalone on an M4 Max under macOS 27 beta [M9] #5673.
- BetterDisplay added a per-screen "Enable resolutions over 8K (4K HiDPI)" setting [M9] #5374, which suggests about 8K backing width is the normal ceiling. Chip-specific limits could not be verified from a current source.
- Does a virtual display count against Apple Silicon's external display limit? **Not verified.** Inference: no, since no display controller is involved, but test it.

### 3.6 Documented alternatives

- **No public API or entitlement** for host virtual displays [M1].
- **DriverKit:** no display or framebuffer family found in Apple's DriverKit docs or entitlement list [M15]. Inference: not an option.
- **PGDisplay / Virtualization framework:** for virtual machine guests only, as the DTS thread notes [M1].
- **HDMI or USB-C dummy plug (EDID emulator):** a real display to macOS, captured with ScreenCaptureKit. Counts against the Mac's external display limit; M1 MacBook Air supports one external display [M16].
- **AirPlay to Mac / "Use As Separate Display":** user feature from macOS 12, Mac-to-Mac extended display works [M14]. No API; cannot be driven by our app.
- **Sidecar:** targets an iPad signed in to the same Apple ID (third-party summary seen in search results; not checked against Apple documentation); not usable between Macs or from other OSes.
- **DisplayLink:** needs DisplayLink hardware and its own app; not a software option.

### 3.7 macOS licenses

| Project | License | Use in closed source |
|---|---|---|
| DeskPad (Stengo) | MIT [M5] | Yes, with notice |
| thomasdye12/DeskPad fork | MIT [M6] | Yes |
| vdisplay | MIT [M8] | Yes |
| go-macos/virtualdisplay (Go) | BSD-3-Clause [M4] | Yes; good reference for quirks |
| Chromium `virtual_display_util_mac.mm` | Chromium BSD-style (Unverified for this file) | Likely yes |
| Electron | MIT | Yes |
| OpenDisplay | GPL-3.0 now; up to v0.4.x MIT [M7] | Only the old MIT releases |
| BetterDisplay | Proprietary (repo holds only a README) [M9] | No |
| Rust wrapper | None found; servo `core-foundation-rs` issue #462 proposed one, maintainers suggested a separate `core-graphics-private` crate, never confirmed merged [M12] | Declare the classes with `objc2` (MIT/Apache/Zlib) |

### 3.8 macOS risk assessment

- **Likelihood of breakage:** Medium. The classes have shipped since at least macOS 10.15/11 [M2b] and work on 27, but Apple changed requirements in 14 and WindowServer crashes appear under heavy reconfiguration in 27 [M2c][M9].
- **Impact:** High. If Apple removes or locks the classes, the Mac side of the product loses virtual displays with no replacement [M1].
- **Distribution:** Mac App Store excluded [M11]; notarized Developer ID works today [M7].
- **Mitigations (Inference):**
  - isolate `CGVirtualDisplay` in one small module with runtime class and selector checks (Chromium has an `IsAPIAvailable()` check [M2]);
  - never change a virtual display's mode with `CGDisplaySetDisplayMode`, recreate instead [M4];
  - rate-limit create/destroy [M3][M9];
  - test every macOS beta from June each year;
  - file a Feedback request as DTS suggests [M1];
  - keep the dummy-plug fallback documented.

### 3.9 macOS recommendation

Use `CGVirtualDisplay` through `objc2` declarations in an unsandboxed, notarized helper; capture with ScreenCaptureKit; encode with VideoToolbox. Default to 60 Hz and HiDPI modes up to about 8K backing; offer 120 Hz as experimental. Fallback: EDID dummy plug captured with ScreenCaptureKit.

---

## 4. Linux

### 4.1 X11

Verified:

- `xrandr --setmonitor` defines a logical monitor with a geometry tied to an output [L19]; it does not create a new output. Forum reports found via search are mixed (one KDE user said KDE ignored it; not fetched).
- The `VIRTUAL1`/`VIRTUAL2` outputs are a feature of the old `xf86-video-intel` driver; an NVIDIA developer forum reply says "no other driver supports that" [L18].
- The common workaround on other drivers is adding a mode to a real but disconnected connector (`xrandr --addmode HDMI-2 ...` and placing it with `--right-of`) [L18b]. VirtualDrivers' Linux VDD (a GTK/xrandr app, license not asserted) says AMD and Intel "work out of the box" this way [L21].
- NVIDIA's proprietary driver will not add modes to disconnected outputs at runtime [L21]; the documented route is `ConnectedMonitor` plus `CustomEDID` in xorg.conf [L17], which needs a session restart [L21].
- `xf86-video-dummy` is a RAM-only framebuffer for a separate, headless X server [L20]; it does not extend an existing desktop.
- Inference: all X11 routes extend the desktop (windows can be moved there) but depend on the driver and on a free connector, and the NVIDIA route needs root and a restart.

### 4.2 Wayland: the ScreenCast portal `VIRTUAL` source type

- The portal spec defines source type `4: VIRTUAL, "Extend with new virtual monitor"`, selected via `types` in `SelectSources`; the spec documents interface version 6; `persist_mode`/`restore_token` arrived in version 4 [L1][L2].
- Availability by backend, checked in current source:

| Portal backend | `VIRTUAL` creates a new monitor? | Source |
|---|---|---|
| xdg-desktop-portal-gnome | **Yes** (maps to Mutter `RecordVirtual`) | [L4] |
| xdg-desktop-portal-kde | **Yes** ("Virtual Output"), default 1920x1080 | [L10] |
| xdg-desktop-portal-wlr (Sway, other wlroots) | **No**: only `MONITOR` and `WINDOW` | [L14] |
| xdg-desktop-portal-hyprland | **No**: it advertises `VIRTUAL` but uses it to label region and workspace shares | [L16] |

- Chromium/WebRTC's portal client reportedly does not support `VIRTUAL` [L9b], so browser-based clients are not a reference.
- The version in which each backend added `VIRTUAL` was not determined.

### 4.3 GNOME (Mutter)

- `org.gnome.Mutter.ScreenCast.Session.RecordVirtual` records "a virtual area that will be represented as a virtual monitor". Properties include `is-platform` (treat it like a real monitor, not a screen share; API version 3) and `modes` (a list of size and refresh rate; with modes set the stream stops being resizable and "size is controlled by the compositor as if it was a regular monitor") [L3].
- gnome-remote-desktop has used virtual monitors to extend the desktop since GNOME 42, via `screen-share-mode` = `extend` [L5].
- GNOME 50 added predefined mode lists for `RecordVirtual` with HiDPI and mode emulation (Phoronix, February 2026; the article returned 403 here, so this comes from the search summary only) [L7].
- Known issue: cursor artifacts only with `RecordVirtual` streams [L8].
- Inference: go through the portal (RemoteDesktop + ScreenCast with `VIRTUAL`) rather than Mutter's private D-Bus API. Expect a consent dialog on first use; restore tokens avoid repeats.

### 4.4 KDE Plasma (KWin)

- The portal creates a KWin virtual output [L10]. Until recently its size was fixed at 1920x1080 and renegotiating froze the stream; the fix "screencast: Resizable Virtual Monitors" landed in master on 2026-07-29 and the bug is marked fixed in **Plasma 6.8.0** [L9].
- KWin's own `zkde_screencast_unstable_v1.stream_virtual_output` exists, but the protocol says "Regular clients must not use this protocol" [L11]. krfb-virtualmonitor uses it and broke when KWin 6.7.0 added an event (bug 521662, unresolved in the results) [L9c].
- Inference: on Plasma < 6.8, virtual displays are stuck at 1920x1080; require 6.8+ or accept that size.

### 4.5 Sway and other wlroots compositors

- `swaymsg create_output` adds a 1920x1080 headless output (`HEADLESS-N`), which can then be configured like any output; sway always adds a secondary headless backend at startup. The source comment says: "This command is intended for developer use only." [L12]
- Common pairing: headless output + wayvnc [L13].
- Capture: the wlr portal shares it as a normal `MONITOR` [L14].
- Other wlroots compositors: not researched; each needs its own command, if any.

### 4.6 Hyprland

- `hyprctl output create headless [name]` and `hyprctl output remove [name]`; the wiki recommends headless outputs for VNC, RDP, or Sunshine [L15]. Default names increment (HEADLESS-2, ...), so scripts should look names up [L15b].
- Since Hyprland 0.55 the config moved from hyprlang to Lua [L15], so configuration syntax varies by version.
- Capture via the portal as `MONITOR` (not `VIRTUAL`, see 4.2).

### 4.7 Other compositors

niri, COSMIC, Mir, and others were not researched. Treat them as unsupported until checked.

### 4.8 Kernel level: EVDI and vkms

**EVDI (DisplayLink):**

- A kernel module plus `libevdi`; user space adds displays, connects them with an EDID, and receives screen updates (`evdi_open`, `evdi_connect2`, `evdi_grab_pixels`, `evdi_register_buffer`) [L22].
- It is a standard DRM driver, so `xrandr` and GNOME/KDE display settings control it [L22]. Inference: it gives a true extended desktop on X11 and on Wayland compositors that handle extra DRM devices.
- Licenses: module **GPL-2.0**, library **LGPL-2.1**, rest of repo MIT [L22]. Inference: a proprietary app can dynamically link libevdi under LGPL terms; ship the module as source built with DKMS.
- Minimum kernel 4.15; DisplayLink verifies Ubuntu kernels "up to 6.15"; newer or non-Ubuntu kernels "may require extra development" [L22]. Latest release v1.15.1 (2026-09-15).
- With Secure Boot, the module must be signed (DKMS + MOK enrollment) [L23].
- The README says module-to-library communication "is not access-controlled or authenticated" [L22].
- Rust bindings: `evdi` crate (MIT, last updated 2023) [L26].

**vkms:**

- "a software-only model of a KMS driver that is useful for testing and for running X (or similar) on headless machines"; configfs instances (planes, CRTCs, encoders, connectors); runtime hotplug and EDID changes without module reload are still TODO (kernel docs 7.4.0-rc7) [L24].
- A KDE user experiment: with vkms alone the panel did not redraw; with GPU rendering on the main card and output on vkms, the vkms screen rendered correctly side by side, but disabling the laptop screen broke things [L25].
- Inference: not a product path.

### 4.9 Which Linux mechanisms give a true extended desktop

| Mechanism | Extended desktop? | Notes |
|---|---|---|
| GNOME portal `VIRTUAL` / `RecordVirtual` | Yes | `is-platform` and `modes` make it behave like a monitor [L3] |
| KDE portal `VIRTUAL` | Yes | Resizable only from Plasma 6.8 [L9] |
| Sway `create_output` | Yes | Headless output in the layout [L12] |
| Hyprland headless output | Yes | [L15] |
| X11 disconnected connector / `VIRTUAL1` / NVIDIA `ConnectedMonitor` | Yes | Driver-dependent [L17][L18] |
| X11 `--setmonitor` | Partial | Splits existing framebuffer; desktops may ignore it [L18b] |
| xf86-video-dummy | No | Separate X server [L20] |
| EVDI | Yes | Real DRM connector [L22] |
| vkms | Unreliable | Test driver [L24][L25] |

### 4.10 Linux recommendation

1. Detect the session (X11 vs Wayland, `XDG_CURRENT_DESKTOP`) and pick a backend:
   - GNOME and KDE: portal `VIRTUAL` through `ashpd` (MIT), PipeWire stream for capture;
   - Sway: `create_output` over IPC, then portal `MONITOR` capture;
   - Hyprland: `hyprctl output create headless`, then portal `MONITOR` capture;
   - X11: disconnected-connector xrandr, with NVIDIA needing a one-time root setup.
2. Fallback: EVDI (DKMS + MOK, LGPL linking), then dummy plugs.
3. Publish a supported-compositor matrix; do not promise "any Linux".

---

## 5. DDC/CI monitor input switching

### 5.1 Windows

- `SetVCPFeature(hMonitor, 0x60, value)` in `dxva2.dll`, with a physical monitor handle from `GetPhysicalMonitorsFromHMONITOR`. It takes about 50 ms to return [D1].
- Microsoft's warning: "Many monitors don't fully implement that standard; so your use of these commands might result in undefined monitor behavior. We don't recommend using these functions for arbitrary monitors without physically validating that they work as intended." [D1]
- Read back with `GetVCPFeatureAndVCPFeatureReply` (same API family; not separately fetched).
- Inference: the API needs an `HMONITOR`, which only exists for monitors attached to the desktop. A machine whose monitor has switched away and dropped off cannot send the command to switch back.

### 5.2 macOS on Apple Silicon

- m1ddc (MIT) creates an `IOAVService` with `IOAVServiceCreateWithService` from the `DCPAVServiceProxy` I/O Registry entry of each external display [D5]. `ddc-macos` declares `IOAVService` and `IOAVServiceWriteI2C`/`ReadI2C` itself rather than taking them from SDK headers [D10]; Inference: this is private IOKit API with the same breakage risk as `CGVirtualDisplay`. Input values: DP1 = 15, DP2 = 16, HDMI1 = 17, HDMI2 = 18, USB-C = 27, with LG-specific `input-alt` values (208, 209, 144, 145, 210) [D5].
- m1ddc: "Whether a monitor accepts DDC/CI on an inactive input depends on the model." Reads retry up to four times [D5].
- MonitorControl (MIT): no DDC on the built-in HDMI port of "all M1 Macs" and the entry-level M2 Mac mini; "DisplayLink docks and dongles do not allow for DDC control on Macs"; macOS 27 needs v4.4.0+ [D6].
- Rust: `ddc-macos` (MIT) implements the `ddc` traits and uses `IOAVServiceWriteI2C`/`ReadI2C` on Apple Silicon [D10].

### 5.3 Linux

- ddcutil uses `/dev/i2c-N` exposed by the video driver; licensed **GPL-2.0** [D2][D2b]; latest 3.0.2 (2026-09-23) [D2]. libddcutil is in the same GPL-2.0 repo (Inference: linking it would put the app under GPL obligations).
- Needs the `i2c-dev` module ("Kernel module i2c-dev must be loaded", unless built in) [D3b] and read/write access to `/dev/i2c-*`, normally via the packaged `60-ddcutil-i2c.rules` udev rule with the `uaccess` tag [D3].
- No support for laptop panels or VMs; NVIDIA's proprietary driver "may require special configuration" [D2].
- Inference: do not link libddcutil. Either call a user-installed `ddcutil` binary as a separate process, or implement DDC/CI over i2c-dev with the MIT `ddc-i2c` crate. Our installer would still need the udev rule and `modules-load.d` entry.

### 5.4 Rust crates

| Crate | License | Platform |
|---|---|---|
| `ddc` 0.3.0, `ddc-hi` 0.4.1 | MIT | Traits / high level (ddc-hi last updated 2021) |
| `ddc-winapi` 0.2.2 | MIT | Windows Monitor Configuration API |
| `ddc-i2c` 0.2.2 | MIT | Linux i2c-dev |
| `ddc-macos` 0.2.2 | MIT | macOS incl. Apple Silicon |
| `monitor-input` 1.2.10 | Apache-2.0 | CLI/library for input switching on all three |

(crates.io API, 2026-12-16 [D10].)

### 5.5 Reliability caveats

- **Values differ by monitor.** Dell U3821DW returns 0xF0F for DP1 and 0x1111 for HDMI1 instead of 0x0F/0x11 [D7]; an HP model reports DP2 as 0x13 instead of 0x10 [D4]; LG uses alternate codes [D5].
- **Read-back lags.** On the HP model, VCP 0x60 keeps reporting the old input until the new input has a valid signal [D4]. Some monitors return invalid values or 0 [D7b].
- **Docks and DisplayLink.** DisplayLink blocks DDC on Macs [D6]. On Linux, dock ports often lack DDC/CI (freedesktop bug 100954; Intel i915 issue 37) [D8]. DisplayLink's Windows software supports brightness and contrast via DDC/CI from v9.0 [D9]; input switching through DisplayLink on Windows was not confirmed.
- **DisplayPort disconnects.** Switching a DisplayPort KVM can look like an unplug; Windows then moves windows to the primary display. EDID emulators are the usual fix [D11]. Inference: a monitor switched away by DDC may cause the same re-layout on the machine that lost it; HDMI behavior is model-dependent.
- **Auto input switching.** Inference (no source fetched): many monitors scan for another active input when theirs loses signal, which can fight our switching; document disabling it in the monitor menu. DDC/CI is also often switchable off in monitor menus.
- **Verify after switching.** Inference: write 0x60, wait for signal, read back with retries, and treat "no reply" as unknown rather than failure.

### 5.6 DDC recommendation

Use `ddc-winapi`, `ddc-macos`, and `ddc-i2c` (all MIT) behind one trait. Store a per-monitor input map learned from the capabilities string, plus user overrides. Route each switch command through a machine that currently sees the monitor (normally the coordinating machine). Verify by reading back with retries and a timeout. Treat docks, DisplayLink, and M1 HDMI as unsupported for DDC.

---

## 6. Fundamental limitations and highest-risk assumptions

1. **macOS has no supported virtual display API.** The whole Mac story rests on private classes Apple can change in any release, including point releases [M1][M4]. Highest technical risk in the project.
2. **Windows retail signing path is unclear.** Microsoft's April 2026 wording limits attestation signing to testing [W9]. If that means retail installers need WHCP/HLK, the cost and schedule change. An EV certificate is required either way [W10].
3. **Linux is several products.** Four Wayland mechanisms, an X11 matrix, and a kernel-module fallback; each compositor release can break things (KWin 6.7 broke krfb-virtualmonitor [L9c]; KDE sizes were fixed until 6.8 [L9]).
4. **Consent and sessions.** Linux portals show consent dialogs; macOS capture needs Screen Recording permission with periodic renewal on macOS 15 [M13]; Windows IDD control apps need a signed-in user [W18]. Unattended or pre-login operation will be limited on all three (Inference).
5. **Latency of capture-based paths.** Capturing a virtual display adds a composition step; the only driver-direct numbers come from an unreleased project [W24]. High refresh on macOS virtual displays is unofficial [M9b].
6. **Display lifetime and layout identity.** macOS displays die with their process [M8]; Windows saves layouts per display combination [W18]; macOS layouts key off EDID serials [M8]. Stable, per-machine EDID serials matter on every OS (Inference).
7. **DDC/CI is a best-effort feature.** Monitor-specific values, read-back lag, docks, and DisplayPort hot-unplug make it unreliable as a core path [D1][D4][D11].

---

## 7. Recommended approach per OS

| OS | Primary | Fallback |
|---|---|---|
| Windows 10/11 (x64, ARM64) | Own IddCx 1.10 UMDF driver (from the MS-PL sample, informed by MIT VDD/SudoVDA), IOCTL control with watchdog, Desktop Duplication/WGC capture, own EV + attestation signing now, WHCP/HLK before GA if required | Dummy plug + same capture; VDD MIT build for internal testing |
| macOS on Apple Silicon | `CGVirtualDisplay` via `objc2` in an isolated module with runtime checks; ScreenCaptureKit + VideoToolbox; Developer ID + notarization, no App Store | EDID dummy plug + ScreenCaptureKit |
| Linux GNOME / KDE (Wayland) | ScreenCast portal `VIRTUAL` (+ RemoteDesktop portal), PipeWire capture, restore tokens; KDE requires Plasma 6.8+ for sizes other than 1920x1080 | EVDI; dummy plug |
| Linux Sway / Hyprland | `swaymsg create_output` / `hyprctl output create headless`, portal `MONITOR` capture | EVDI; dummy plug |
| Linux X11 | xrandr mode on a disconnected connector (Intel `VIRTUAL1` where present); NVIDIA `ConnectedMonitor` + `CustomEDID` with restart | EVDI; dummy plug |
| DDC/CI (all) | MIT `ddc-*` crates, learned per-monitor input map, read-back verification, commands routed via a machine that sees the monitor | Manual input switching; treat as optional |

---

## 8. Open questions

1. Does Microsoft allow retail distribution of an attestation-signed UMDF driver in our own installer after the April 2026 documentation change? Ask Microsoft and counsel. [W9][W14b]
2. What does WHCP/HLK certification cost for an IDD with no hardware? Which HLK tests apply to a software-only IDD? Not researched.
3. Can hardware encoders (NVENC/AMF/QSV or Media Foundation) run inside WUDFHost? Would that justify encoding in the driver?
4. Is SudoVDA's README-only license enough for counsel, or should we base only on the MS-PL sample and MIT VDD?
5. Do macOS virtual displays count against the external display limit on base M-series chips?
6. What are the per-chip maximum virtual display sizes and refresh rates on M1-M5 under macOS 26 and 27? Test on hardware.
7. Does Apple plan any public virtual display API? File the Feedback request DTS suggested [M1].
8. Since which versions do xdg-desktop-portal-gnome and -kde support `VIRTUAL`? This sets the minimum distro versions.
9. Can our app use the RemoteDesktop + ScreenCast portals unattended after a one-time consent on GNOME and KDE, across reboots?
10. Is `swaymsg create_output` stable enough despite its "developer use only" comment, and what do other wlroots compositors offer?
11. Does DDC input switching work on our target monitors when the target input is inactive, and over HDMI vs DisplayPort? Build a test matrix.
12. Does macOS 26/27 still require periodic Screen Recording re-approval? Verified only for macOS 15 [M13].
13. Amyuni usbmmidd license terms: not retrievable.

---

## Sources

### Windows

- [W1] Indirect Display Driver Model Overview: https://learn.microsoft.com/en-us/windows-hardware/drivers/display/indirect-display-driver-model-overview
- [W2] IddCx versions: https://learn.microsoft.com/en-us/windows-hardware/drivers/display/iddcx-versions
- [W3] Updates for IddCx 1.10 and later: https://learn.microsoft.com/en-us/windows-hardware/drivers/display/iddcx1.10-updates
- [W4] Updates for IddCx 1.11 and later: https://learn.microsoft.com/en-us/windows-hardware/drivers/display/iddcx1-dot-11-updates
- [W5] IDDCX_DEVICE_FEATURES_1_11: https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/iddcx/ne-iddcx-iddcx_device_features_1_11
- [W6] Session Zero Guidelines for UMDF Drivers: https://learn.microsoft.com/en-us/windows-hardware/drivers/wdf/session-zero-guidelines-for-umdf-drivers
- [W7] Microsoft IndirectDisplay sample: https://github.com/microsoft/Windows-driver-samples/tree/main/video/IndirectDisplay ; IddSampleApp: https://github.com/microsoft/Windows-driver-samples/blob/main/video/IndirectDisplay/IddSampleApp/main.cpp
- [W8] Windows-driver-samples license (MS-PL): https://github.com/microsoft/Windows-driver-samples/blob/main/LICENSE
- [W9] Driver Signing Options: https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/driver-signing-offerings
- [W10] Attestation Sign Windows Drivers: https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-attestation
- [W11] Windows Driver Signing Tutorial: https://learn.microsoft.com/en-us/windows-hardware/drivers/install/windows-driver-signing-tutorial
- [W12] The Windows Driver Policy: https://support.microsoft.com/en-US/Windows/Hardware/Drivers/the-windows-driver-policy
- [W13] Removing trust for the cross-signed driver program (Tech Community, 2026): https://techcommunity.microsoft.com/blog/windows-itpro-blog/advancing-windows-driver-security-removing-trust-for-the-cross-signed-driver-pro/4504818
- [W14] Q&A, Trusted Signing instead of EV for Hardware Program: https://learn.microsoft.com/en-us/answers/questions/5866910/hardware-program-verification-using-azures-trusted
- [W14b] Q&A, attestation-signed driver in own installer (AI-generated answer): https://learn.microsoft.com/en-us/answers/questions/6086134/can-an-attestation-signed-driver-be-shipped-to-cus
- [W14c] Driver code signing requirements: https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-reqs
- [W15] VirtualDrivers/Virtual-Display-Driver (README, LICENSE, release 26.12.3): https://github.com/VirtualDrivers/Virtual-Display-Driver ; https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3
- [W16] VDD issues #511 (ARM64 attestation) and #465 (ARM64 install failure): https://github.com/VirtualDrivers/Virtual-Display-Driver/issues/511 ; https://github.com/VirtualDrivers/Virtual-Display-Driver/issues/465
- [W17] SudoMaker/SudoVDA README and IOCTL header: https://github.com/SudoMaker/SudoVDA ; https://github.com/SudoMaker/SudoVDA/blob/master/Common/Include/sudovda-ioctl.h
- [W18] nomi-san/parsec-vdd: https://github.com/nomi-san/parsec-vdd
- [W19] MolotovCherry/virtual-display-rs: https://github.com/MolotovCherry/virtual-display-rs
- [W20] rustdesk-org/RustDeskIddDriver: https://github.com/rustdesk-org/RustDeskIddDriver
- [W21] ge9/IddSampleDriver and roshkins/IddSampleDriver: https://github.com/ge9/IddSampleDriver ; https://github.com/roshkins/IddSampleDriver
- [W22] Apollo (GPL-3.0): https://github.com/ClassicOldSong/Apollo ; Sunshine (GPL-3.0): https://github.com/LizardByte/Sunshine
- [W23] LuminalVGD (AGPL-3.0): https://github.com/NortheBridge/LuminalVGD ; foundation-sunshine (GPL-3.0): https://github.com/AlkaidLab/foundation-sunshine ; Easy-Virtual-Display: https://github.com/KtzeAbyss/Easy-Virtual-Display
- [W24] lowlat driver design notes: https://github.com/nomi-san/lowlat/blob/main/docs/11-drivers.md
- [W25] microsoft/windows-drivers-rs: https://github.com/microsoft/windows-drivers-rs
- RealVNC virtual displays (403 when fetched; search snippet only): https://help.realvnc.com/hc/en-us/articles/31739688741405
- Amyuni usbmmidd forum (connection refused): https://www.amyuni.com/forum/viewtopic.php?t=3030

### macOS

- [M1] Apple Developer Forums, DTS answer on public API for host displays: https://developer.apple.com/forums/thread/853218
- [M2] Chromium multiscreen testing: https://chromium.googlesource.com/chromium/src/+/main/docs/ui/display/multiscreen_testing.md
- [M2b] Chromium commit enabling VirtualDisplayMacUtil on 10.15: https://chromium.googlesource.com/chromium/src/+/5caebb51e00b81581b9d91ce37318c9fb09a6c44
- [M2c] Chromium virtual_display_util_mac.mm: https://chromium.googlesource.com/chromium/src/+/main/ui/display/mac/test/virtual_display_util_mac.mm
- [M3] Electron multi-monitor testing: https://electronjs.org/docs/latest/development/multi-monitor-testing
- [M4] go-macos/virtualdisplay: https://pkg.go.dev/github.com/go-macos/virtualdisplay
- [M5] Stengo/DeskPad: https://github.com/Stengo/DeskPad
- [M6] thomasdye12/DeskPad fork: https://github.com/thomasdye12/DeskPad
- [M7] peetzweg/opendisplay README: https://github.com/peetzweg/opendisplay/blob/main/README.md
- [M8] pacifistazero/vdisplay: https://github.com/pacifistazero/vdisplay
- [M9] waydabber/BetterDisplay and issues #5374, #5672, #5673, #5870, #5954, #5955: https://github.com/waydabber/BetterDisplay ; https://github.com/waydabber/BetterDisplay/issues/5870 ; https://github.com/waydabber/BetterDisplay/issues/5673 ; https://github.com/waydabber/BetterDisplay/issues/5672 ; https://github.com/waydabber/BetterDisplay/issues/5954 ; https://github.com/waydabber/BetterDisplay/issues/5955 ; https://github.com/waydabber/BetterDisplay/issues/5374
- [M9b] BetterDisplay discussion #3625 (maintainer on 120 Hz): https://github.com/waydabber/BetterDisplay/discussions/3625 ; #5636: https://github.com/waydabber/BetterDisplay/discussions/5636
- [M10] ScreenCaptureKit confuses virtual displays: https://developer.apple.com/forums/thread/786829
- [M11] App Review Guidelines (2.5.1): https://developer.apple.com/app-store/review/guidelines/
- [M12] servo/core-foundation-rs issue #462: https://github.com/servo/core-foundation-rs/issues/462
- [M13] Plugable, DisplayLink and Screen Recording: https://kb.plugable.com/displaylink-and-screen-recording-troubleshooting
- [M14] Apple, set up Mac as AirPlay receiver: https://support.apple.com/guide/mac-help/mchleee00ec8/mac ; MacRumors on Mac-to-Mac extended display: https://www.macrumors.com/2021/06/09/airplay-mac-to-mac-external-display/
- [M15] Apple DriverKit documentation: https://developer.apple.com/documentation/driverkit
- [M16] Apple, displays on MacBook Air: https://support.apple.com/en-kg/122212
- [M17] Michael Tsai, macOS 27 and external displays: https://mjtsai.com/blog/2026/10/09/macos-27-and-external-displays/
- [M21] DeskPad issues #33 and #41 (Sequoia cursor): https://github.com/Stengo/DeskPad/issues/33 ; https://github.com/Stengo/DeskPad/issues/41

### Linux

- [L1] xdg-desktop-portal ScreenCast: https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html
- [L2] xdg-desktop-portal impl ScreenCast: https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.impl.portal.ScreenCast.html
- [L3] Mutter ScreenCast D-Bus interface: https://gitlab.gnome.org/GNOME/mutter/-/blob/main/data/dbus-interfaces/org.gnome.Mutter.ScreenCast.xml
- [L4] xdg-desktop-portal-gnome screencast.c: https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/blob/main/src/screencast.c
- [L5] gnome-remote-desktop MR 334 (extend with virtual monitor): https://gitlab.gnome.org/GNOME/gnome-remote-desktop/-/merge_requests/334
- [L6] wayland-devel, June 2021: https://lists.freedesktop.org/archives/wayland-devel/2021-June/041847.html
- [L7] Phoronix, GNOME 50 virtual monitor improvements (403 when fetched): https://phoronix.com/news/gnome-50-remote-desktop-hidpi
- [L8] Mutter issue 3105: https://gitlab.gnome.org/GNOME/mutter/-/issues/3105
- [L9] KDE bug 512620: https://bugs.kde.org/show_bug.cgi?id=512620
- [L9b] KDE bug 485850: https://bugs.kde.org/show_bug.cgi?id=485850
- [L9c] KDE bug 521662: https://bugs.kde.org/show_bug.cgi?id=521662 ; bug 481912: https://bugs.kde.org/show_bug.cgi?id=481912
- [L10] xdg-desktop-portal-kde screencast.cpp: https://github.com/KDE/xdg-desktop-portal-kde/blob/master/src/screencast.cpp
- [L11] zkde-screencast-unstable-v1 protocol: https://github.com/KDE/plasma-wayland-protocols/blob/master/src/protocols/zkde-screencast-unstable-v1.xml
- [L12] sway create_output.c and server.c: https://github.com/swaywm/sway/blob/master/sway/commands/create_output.c ; https://github.com/swaywm/sway/blob/master/sway/server.c
- [L13] wayland-devel, May 2021 (sway headless + wayvnc): https://lists.freedesktop.org/archives/wayland-devel/2021-May/041841.html ; sway-vdctl: https://github.com/odincat/sway-vdctl
- [L14] xdg-desktop-portal-wlr screencast.c: https://github.com/emersion/xdg-desktop-portal-wlr/blob/master/src/screencast/screencast.c
- [L15] Hyprland wiki, Using hyprctl: https://wiki.hypr.land/0.42.0/Configuring/Using-hyprctl/ ; Virtual GPU: https://wiki.hypr.land/configuring/extra/virtual-gpu/
- [L15b] sunshine-hyprland-virtual-display: https://github.com/jhonsnake/sunshine-hyprland-virtual-display
- [L16] xdg-desktop-portal-hyprland Screencopy.cpp: https://github.com/hyprwm/xdg-desktop-portal-hyprland/blob/master/src/portals/Screencopy.cpp
- [L17] NVIDIA X Config Options: https://http.download.nvidia.com/solaris/565.77/README/xconfigoptions.html
- [L18] NVIDIA forum on VIRTUAL1: https://forums.developer.nvidia.com/t/can-i-make-two-monitors-into-one-screen-so-that-an-app-would-go-fullscreen-on-both-of-the-monitors/82494
- [L18b] KDE bug 429048 (virtual external monitors): https://bugs.kde.org/show_bug.cgi?id=429048 ; extending desktop over VNC: https://ashwinschronicles.github.io/extending-desktop-to-another-device-over-vnc
- [L19] xrandr man page: https://manpages.debian.org/xrandr
- [L20] Xdummy man page: https://manpages.debian.org/testing/x11vnc/Xdummy.8
- [L21] VirtualDrivers/Linux-Virtual-Display-Driver: https://github.com/VirtualDrivers/Linux-Virtual-Display-Driver
- [L22] DisplayLink/evdi (README, LICENSE, module/LICENSE, library/LICENSE, evdi_lib.h): https://github.com/DisplayLink/evdi
- [L23] DisplayLink, Secure Boot and DKMS: https://support.displaylink.com/knowledgebase/articles/1181617
- [L24] vkms kernel documentation: https://docs.kernel.org/gpu/vkms.html
- [L25] KDE Discuss, VKMS + KRFB experiment: https://discuss.kde.org/t/experiment-virtual-kms-vkms-krfb/44999
- [L26] crates.io: ashpd https://crates.io/crates/ashpd ; evdi https://crates.io/crates/evdi

### DDC/CI

- [D1] SetVCPFeature: https://learn.microsoft.com/en-us/windows/win32/api/lowlevelmonitorconfigurationapi/nf-lowlevelmonitorconfigurationapi-setvcpfeature
- [D2] ddcutil home: https://www.ddcutil.com/
- [D2b] rockowitz/ddcutil (GPL-2.0): https://github.com/rockowitz/ddcutil
- [D3] ddcutil I2C permissions: https://www.ddcutil.com/i2c_permissions/
- [D3b] ddcutil kernel module: https://www.ddcutil.com/kernel_module/
- [D4] ddcutil wiki, HP: https://github.com/rockowitz/ddcutil/wiki/HP
- [D5] waydabber/m1ddc and ioregistry.m: https://github.com/waydabber/m1ddc ; https://github.com/waydabber/m1ddc/blob/master/sources/ioregistry.m
- [D6] MonitorControl: https://github.com/MonitorControl/MonitorControl
- [D7] Dell community, U3821DW VCP 60 values: https://www.dell.com/community/Monitors/U3821DW-unexpected-values-for-VCP-Code-60/m-p/7830223
- [D7b] Arch forum, getvcp 60 invalid value: https://bbs.archlinux.org/viewtopic.php?id=279198 ; ddcutil issue #100: https://github.com/rockowitz/ddcutil/issues/100
- [D8] freedesktop bug 100954: https://bugs.freedesktop.org/show_bug.cgi?id=100954 ; drm/intel issue 37: https://gitlab.freedesktop.org/drm/intel/issues/37
- [D9] DisplayLink, DDC/CI brightness and contrast on Windows: https://support.displaylink.com/knowledgebase/articles/1096210
- [D10] crates.io: ddc, ddc-hi, ddc-winapi, ddc-i2c, ddc-macos, monitor-input: https://crates.io/crates/ddc-hi ; https://crates.io/crates/ddc-winapi ; https://crates.io/crates/ddc-i2c ; https://crates.io/crates/ddc-macos ; https://crates.io/crates/monitor-input ; ddc-macos source: https://github.com/haimgel/ddc-macos-rs
- [D11] StarTech, windows resize with KVM switch: https://startech.com/en-ch/faq/windows-resize-kvm-switch ; Plugable forum: https://support.plugable.com/t/ms-windows-apps-not-remembering-their-locations-through-a-kvm-switch-event/20992
