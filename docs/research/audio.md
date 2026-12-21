# Bidirectional LAN audio routing: technical feasibility

Research date: 2026-12-16. Target: a proprietary, closed-source, cross-platform Rust application that

1. captures system audio (and per-application audio where possible) on several machines (Windows 11, macOS on Apple Silicon, Linux with PipeWire or PulseAudio),
2. encodes it (Opus), streams it over the LAN, mixes it, and plays it on a headset attached to one machine, and
3. forwards that headset's microphone to another machine, where it appears as a selectable input device (a virtual microphone) for apps such as Slack on macOS.

## Conventions

- **Verified** statements carry a source tag like `[S12]`, resolved in the [Sources](#sources) list. "Verified" means the statement was read on that page during this research; it does not mean it was tested on hardware.
- **Inference** marks conclusions drawn from verified facts or from general engineering knowledge. They need confirmation.
- **Unverified** marks things searched for and not confirmed, or sources that conflict.
- Crate versions and dates come from the crates.io API on 2026-12-16. They will drift.
- Nothing here is legal advice. License readings are a starting point for counsel.

---

## 1. Executive summary

- **System audio capture is feasible on all three platforms with OS APIs and no driver.** Windows has WASAPI loopback [S3] and, from build 20348, per-process loopback with include/exclude process trees [S1][S2]. macOS has Core Audio process taps from 14.2 [S7][S8] and ScreenCaptureKit audio from 13.0 [S17]. PipeWire can capture sink monitors and can link to any node's ports [S19][S21][S22]; PulseAudio exposes a monitor source per sink [S27].
- **Virtual microphone difficulty differs a lot by OS:**
  - **Linux (PipeWire):** easiest. A client stream with `media.class = "Audio/Source"` appears as a source other apps can record from [S20]. It needs no install and no root, and it exists only while our process runs.
  - **macOS:** feasible and documented. It needs an AudioServerPlugIn (HAL plug-in) that runs inside `coreaudiod` [S50]. Install needs an admin password, a copy into `/Library/Audio/Plug-Ins/HAL`, and a `coreaudiod` restart or reboot [S50][S55][S52]. Apple says AudioDriverKit is not for virtual devices [S52][S53]. BlackHole is GPL-3.0 and needs a commercial license for non-GPL products [S55]. libASPL is MIT [S56].
  - **Windows:** the hardest part of the project. There is no user-mode API to create a capture endpoint [S31]. A kernel-mode audio driver is required (PortCls/WaveRT like SysVAD [S33], or ACX, which is KMDF [S35]). Shipping one needs an EV certificate and Microsoft signing through Partner Center [S36][S38]. Microsoft's current pages describe attestation signing as "for testing purposes only" and point retail drivers to WHCP/HLK [S37]. The April 2026 Windows Driver Policy trusts WHCP-certified drivers by default and does not mention attestation-signed drivers [S39][S40]. Whether an attestation-signed virtual audio driver still loads by default on retail Windows 11 is **the highest-risk open question** in this report.
- **License blockers:** BlackHole (GPL-3.0) cannot go into a closed-source product without a commercial license from Existential Audio [S55]. Sonobus (GPL-3.0) [S76] and Snapcast (GPL-3.0) [S78] cannot be linked or copied either. Everything recommended below is permissive: libopus BSD-3 [S70], PipeWire MIT [S29], pipewire-rs MIT [S61], cpal Apache-2.0 [S60], rubato MIT OR Apache-2.0 [S67], windows-rs MIT OR Apache-2.0 [S63], libASPL MIT [S56], Microsoft driver samples MS-PL [S34], or commercial with negotiated terms (VB-CABLE [S42], VAC [S43], Thesycon [S44]).
- **Network design:** Opus at 48 kHz with 10 ms frames, or PCM on wired LAN. Add an adaptive jitter buffer and per-stream adaptive resampling to absorb clock drift between machines. Roc, Snapcast and Shairport Sync all correct drift by resampling or adding/dropping samples [S79][S78][S81]. Estimated one-way latency on wired LAN is roughly 35–60 ms (inference, Section 6.4).
- **Bluetooth headsets:** a classic Bluetooth headset drops to mono, lower-fidelity HFP when its microphone is active. On Windows 11 the only fix is LE Audio hardware plus 24H2 or later plus an updated driver [S84]. That conflicts directly with "listen to mixed audio and use the headset mic at the same time" and needs a hardware test.

---

## 2. Per-platform summary

| | Windows 11 | macOS (Apple Silicon) | Linux + PipeWire | Linux + PulseAudio only |
|---|---|---|---|---|
| **System capture** | WASAPI loopback on a render endpoint, shared mode only, DRM-protected streams excluded [S3] | Core Audio global tap (14.2+) [S7][S8]; ScreenCaptureKit `capturesAudio` (13.0+) [S17] | Capture stream on a sink's monitor ports (`stream.capture.sink`, `target.object`) [S19][S22] | Monitor source of the sink [S27] |
| **Per-app capture** | Process loopback, include or exclude a process tree, Windows 10 build 20348+ (so every Windows 11 build) [S1][S2] | Tap on specific process object IDs, or a global tap that excludes processes (14.2+) [S9][S12]; tap by bundle ID (26.0+) [S9] | Link a capture stream to the app's output stream node ports (`pw-link`-style links) [S21]; proven by the OBS PipeWire plugin [S23] | Only by moving the app's sink-input to a null sink, which reroutes it (inference) |
| **Playback (headset)** | WASAPI render; cpal [S60] | Core Audio; cpal [S60] | PipeWire stream; cpal PipeWire host since 0.18.0 [S60] | libpulse; cpal PulseAudio host since 0.18.0 [S60] |
| **Virtual mic** | **Kernel driver required** [S31]. Options: own SysVAD- or ACX-derived driver [S33][S35], VB-CABLE bundle [S42], VAC [S43], Thesycon SDK [S44] | AudioServerPlugIn (HAL plug-in) in `coreaudiod` [S50]; not AudioDriverKit [S52] | Our own stream with `media.class = Audio/Source` [S20]; or module-loopback / virtual-source [S25][S26] | `module-null-sink` + `module-remap-source` [S27]; `snd-aloop` (root, kernel module) [S28] |
| **Install burden** | Capture and playback: none. Virtual mic: admin install of a Microsoft-signed driver | Capture: none, but the user must grant permission. Virtual mic: admin `.pkg` that copies the `.driver` bundle and restarts `coreaudiod` | None (needs the libpipewire present on the system) | None for pactl modules; root for `snd-aloop` |
| **Permission prompts** | Mic: "Let desktop apps access your microphone" toggle [S82]; per-app desktop controls in Insider builds only [S83] | Mic TCC (`NSMicrophoneUsageDescription`) [S11]; system audio TCC (`NSAudioCaptureUsageDescription`, 14.2+) [S10]; Screen Recording for ScreenCaptureKit [S14] | None for native packages (Flatpak sandbox differs) | None |
| **License constraints** | Microsoft samples MS-PL (binary distribution allowed under a compatible license, notices kept) [S34]; VB-CABLE bundling "AS IS" under donationware terms, licenses bought for professional deployments [S42]; VAC per-instance [S43]; Thesycon by contract [S44] | BlackHole GPL-3.0 or commercial [S55]; libASPL MIT [S56]; Apple sample code "Apple MIT" per libASPL's repository metadata [S56] | libpipewire MIT; `libspa-alsa` is LGPL and `libjackserver` GPL-2, both PipeWire plug-ins we do not link [S29]; pipewire-rs MIT [S61] | libpulse license not verified in this research |

---

## 3. System audio capture

### 3.1 Windows

**Whole-device loopback (WASAPI)**

- Get the render endpoint's `IMMDevice` and call `IAudioClient::Initialize` with `AUDCLNT_STREAMFLAGS_LOOPBACK` [S3].
- Shared mode only: "Exclusive-mode streams cannot operate in loopback mode" [S3].
- Event-driven loopback works from Windows 10 1703 onward. Older versions needed a render-stream workaround [S3].
- A trusted audio driver "does not permit a loopback device to capture digital streams that contain protected content" [S3]. DRM-protected playback (some streaming services) can come through as silence.
- Loopback "by default contains the mix of all audio being played, regardless of the Terminal Services session" [S3].
- A Microsoft Q&A thread reports `IAudioCaptureClient::GetNextPacketSize` always returning 0 for loopback on Windows 11 ARM64, unresolved [S5]. This only matters for ARM64 Windows machines.
- Inference: apps that render in exclusive mode bypass the shared engine, so whole-device loopback should not see them. Test this.

**Per-process loopback**

- `ActivateAudioInterfaceAsync` with `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK` and `AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS { TargetProcessId, ProcessLoopbackMode }`. The mode includes or excludes "the render streams for the process and child processes" [S1].
- Minimum supported client: **Windows 10 Build 20348** [S1]. The Microsoft sample repeats the requirement and shows `includetree` and `excludetree` modes. The capture "is not tied to a specific audio endpoint" [S2].
- If the target process has no render streams, the capture returns silence [S2].
- `GetMixFormat` and `IsFormatSupported` are not implemented on the process-loopback client, so the caller picks the format itself. This comes from a Microsoft-side answer on Microsoft Q&A, seen through a search summary only [S4]. The miniaudio project also reports initialization failing on unsupported builds [S87].
- Inference: Windows 11 21H2 is build 22000 and Windows 10 22H2 is build 19045. So per-process loopback works on every Windows 11 release and on no consumer Windows 10 release. Windows 10 machines fall back to whole-device loopback.
- Inference: the important routing feature is **exclude mode with our own PID**. It captures "everything except what our app plays", which prevents feedback loops (Section 7).

**Latency knobs**

- Shared-mode default buffer is 10 ms. `IAudioClient3` can request smaller engine periods when the driver supports them [S6].
- The inbox HDAudio driver supports 128–480 samples (2.66–10 ms at 48 kHz) [S6].

### 3.2 macOS

**Core Audio process taps (preferred)**

- `AudioHardwareCreateProcessTap` is available from macOS **14.2** [S7].
- Taps are described by `CATapDescription`. Its initializers include `init(processes:deviceUID:stream:)`, `init(excludingProcesses:deviceUID:stream:)`, `init(stereoMixdownOfProcesses:)` and `init(stereoGlobalTapButExcludeProcesses:)`. Properties include `isPrivate`, `isExclusive`, `muteBehavior` and `bundleIDs` [S9]. `bundleIDs` is macOS 26.0+ [S9].
- To read a tap, put it inside an aggregate device and run an IOProc. Apple's sample "use[s] a tap as an input in a HAL aggregate device, just like a microphone" [S8]. The AudioCap project lists the steps: PID → process object, `CATapDescription`, `AudioHardwareCreateProcessTap`, `AudioHardwareCreateAggregateDevice`, then `AudioDeviceCreateIOProcIDWithBlock` and `AudioDeviceStart` [S12]. AudioCap is BSD-2-Clause [S12].
- Taps can be private (visible only inside the creating process) and can mute the tapped process's output [S8].
- Permission: the app needs `NSAudioCaptureUsageDescription` (14.2+) [S10]. "The first time you start recording from an aggregate device that contains a tap, the system prompts" [S8].
  - There is no public API to check or request this permission [S12][S13].
  - A denied permission shows up as silence, not as an error [S13].
  - AudioCap uses private TCC APIs to check it [S12]. Do not ship that.
- Per RecordKit's guide, "On macOS 26+, Screen Recording permission also grants access to system audio via Core Audio" [S14]. This is a third-party source.
- **Reported reliability problems (unresolved forum threads, no Apple replies):**
  - On macOS 26.5 beta, a tap delivered all-zero buffers for up to 16 minutes while audio was audible. Only destroying and recreating both the tap and the aggregate device restored audio [S15].
  - Tap levels were attenuated by about 20·log10(number of stereo output pairs) dB on multi-channel interfaces, for example −12 dB on an 8-output RME [S16].
- cpal added macOS loopback recording (through taps) in 0.17.0 "on macOS > 14.6", and fixed several tap issues in 0.18.0, including "loopback capture returning silence due to disabled tap auto-start" [S60].

**ScreenCaptureKit (fallback for macOS 13 to 14.1)**

- `SCStreamConfiguration.capturesAudio` and `excludesCurrentProcessAudio` exist from 13.0 [S17]. `captureMicrophone` is 15.0+ [S17].
- It requires the Screen Recording permission [S14].
- On macOS 15 Sequoia, ScreenCaptureKit apps get periodic re-approval prompts. They were weekly in early betas, then monthly, with no permanent opt-out reported [S18]. That is poor UX for an always-on background tool.
- Unverified: whether the monthly re-prompt also applies to the "System Audio Recording Only" permission that taps use.

### 3.3 Linux

**PipeWire**

- Capture streams auto-connect to the node named in `target.object` (a `node.name` or `object.serial`) [S19][S20].
- To record a sink's monitor rather than a source, the stream sets `stream.capture.sink = true`. WirePlumber's policy needs this to link a stream to a sink's monitor [S22]. The pipewire-rs `audio-capture` example contains this property, commented out, "if you want to capture from the sink monitor ports" [S22].
- `monitor.channel-volumes` controls whether monitor ports carry the raw signal or the volume-scaled one [S19].
- **Per-app capture:** PipeWire can link any output port to any input port. `pw-link` "list[s], create[s] and destroy[s] links between PipeWire ports" [S21].
  - The OBS plugin `obs-pipewire-audio-capture` captures individual applications and needs PipeWire 0.3.62+ [S23]. It is GPL-2.0, so use it as a reference for behavior only, and do not copy code.
  - Inference: create our capture stream with autoconnect off, watch the registry for `Stream/Output/Audio` nodes, and link their output ports to our stream's input ports. This fans out the app's audio without rerouting it, so the user still hears it locally.
- **Sandboxed per-app capture** through xdg-desktop-portal (ScreenCast v7 audio) appears to be in development: there is an open OBS PR tested against portal PR 2208 [S24]. A Fedora bug reports portal audio capture breaking in xdg-desktop-portal 1.20.4 [S24]. Not needed for a natively packaged app.

**PulseAudio (no PipeWire)**

- "All sinks have a corresponding 'monitor' source" [S27]. Whole-sink capture is easy.
- Inference: per-app capture means moving the app's sink-input to a null sink (and looping it back if the user should still hear it). That is intrusive. Treat it as a degraded mode.

---

## 4. Virtual microphone

### 4.1 Windows

**Is there a user-mode API? No (verified, with caveats).**

- A Microsoft staff answer on Microsoft Q&A: "you couldn't create an audio virtual endpoint by using audio service. If you want to create an audio virtual endpoint in windows, you need to use WDK to create windows device drivers" [S31].
- An OBS fork's issue tracker states the same [S85]. That is a weaker source.
- By contrast, Windows 11 (build 22000) has a user-mode **virtual camera** API, `MFCreateVirtualCamera` [S32]. I searched for an audio equivalent announced in 2025 or 2026 and found none. Inference: no audio equivalent exists as of this date.
- ACX, Microsoft's current audio driver model, "is built using the Kernel Mode Driver Framework (KMDF) and not the User Mode Driver Framework (UMDF)" [S35]. Inference: there is no user-mode driver framework path for an audio endpoint either.
- Driver-free workaround: the Virtual Cables project presents a USB Audio Class device over USB/IP. It depends on the usbip-win2 kernel driver, so a kernel component is still needed [S48].

**Kernel-driver options**

| Option | What it is | License | Signing | Notes |
|---|---|---|---|---|
| Own driver from **SysVAD** | WDM/PortCls WaveRT sample with a "virtual audio device" instead of hardware [S33] | MS-PL [S34] | Ours (EV + Partner Center) | SysVAD simulates capture with a tone [S33]; we would replace that with a ring buffer fed from user mode through a private interface |
| Own driver from **ACX** samples (e.g. SDCA VAD) | KMDF-based ACX virtual audio sample [S35] | MS-PL (same repo) [S34] | Ours | Newer model. The SDCA VAD sample also "simulates capture and loopback by generating a tone" [S35] |
| **VirtualDrivers/Virtual-Audio-Driver** | Virtual speaker + virtual mic, WDK-based, SysVAD-derived [S46] | MIT (original code) + MS-PL (Microsoft sample code) [S46] | "requires test signing to be enabled" [S46] | Beta. A search snippet said its drivers "operate in User Mode", but the page says it is WDK/SysVAD-based. Inference: kernel-mode |
| **lien030/Virtual-Audio-Driver** | SysVAD-derived virtual mic with a "direct PCM injection API" and a user-mode Rust client [S47] | MIT + MS-PL [S47] | Test signing required [S47] | Closest open-source match to our need; no releases; a fork would still need our own signing |
| **Scream** | Virtual network *render* device, multicast PCM to 239.255.77.77:4010 [S45] | MS-PL [S45] | Signed builds for Windows 10; Windows 11 needs test mode with Secure Boot off [S45] | Render only, no virtual mic |
| **VB-CABLE** (VB-Audio) | Kernel virtual cable: a render side plus a capture side | Donationware. "We allow the distribution of the VB-CABLE package AS IS together with your application (freeware or commercial software)"; silent install allowed "provided the donationware model remains applicable"; in professional environments "the distributor must purchase the appropriate number of VB-CABLE licenses"; A+B and C+D cables "cannot be distributed or bundled" [S42] | Done by VB-Audio | Listed volume prices start at 3.61 EUR/unit for 100 licenses [S42]. Shipped "AS IS", so we cannot rebrand it or make it capture-only |
| **Virtual Audio Cable (VAC)** | Kernel virtual cable | Business license "permits any kind of commercial usage"; one license covers one running instance; the full version is redistributable only with its license; custom builds and source licenses on request [S43] | Done by the vendor | Per-instance licensing |
| **Thesycon TVirtAudio SDK** | Creates and destroys standard input and output devices through "a private API exposed in user mode"; ships kernel-mode binary driver packages; Windows 10 1803+ and Windows 11 x64/arm64 [S44] | Commercial, terms through contact; source by separate agreement [S44] | Not stated; ask the vendor [S44] | The page says the driver is "not for use by end users", meaning it is meant to be integrated into a product [S44] |

**Signing requirements (verified, with an open question)**

- Attestation signing needs an EV code-signing certificate on the Partner Center (Hardware Dev Center) account. The CAB file is signed with it and submitted [S36][S38].
  - Individual submissions may be signed with a registered Authenticode certificate, but the account needs at least one EV certificate [S38].
  - Listed EV certificate authorities: Certum, DigiCert, GlobalSign, IdenTrust, Sectigo, SSL.com [S38].
- Microsoft's current wording (pages updated 2026-04 and 2026-08):
  - "For testing purposes only, you can submit your drivers for attestation signing, which doesn't require HLK testing" [S37].
  - Attestation-signed drivers "can't be published to Windows Update for retail audiences" [S37].
  - Attestation "only works on Windows 10 Desktop and later" [S37].
  - Windows Server 2016+ loads only HLK-passed dashboard-signed drivers [S37].
  - The signing-requirements table still lists Windows 10 as accepting "Attestation dashboard signed" drivers [S37].
- The **Windows Driver Policy** shipped in evaluation mode with the April 2026 update on Windows 11 24H2, 25H2, 26H1 and Server 2025.
  - The blog says the policy ensures "only kernel drivers that the Windows Hardware Compatibility Program (WHCP) have passed" load by default [S39].
  - Enforcement starts after 250 hours and 3 restarts without violations on Windows 11 [S39].
  - The policy's stated target is the old cross-signed program, and there is an allow list for reputable cross-signed drivers [S39][S40].
  - **Neither page mentions attestation-signed drivers** [S39][S40].
  - Inference: attestation signatures come from Microsoft, not from the cross-signed program, so they are probably not the target. Microsoft has not said so, though, and the "WHCP passed" wording could exclude them. A third-party product (AudioRoute) reported in 2026 that its Windows virtual input driver was "going through Microsoft's attestation process" [S49], which suggests the route is still used. **Unverified; this needs a direct test on an enforcement-mode Windows 11 machine and a question to Microsoft.**
- Since February 2026, Hardware Dev Center returns files that the INF does not reference unsigned. Enforcement mode is "to be announced" [S41]. Every runtime file must be referenced in the INF.
- SysVAD's own notes: without a trusted signature the driver will not install; test machines need `bcdedit /set TESTSIGNING ON`, which may require suspending Secure Boot and BitLocker [S33]. That is not acceptable for end users.
- SysVAD is HLK-tested by Microsoft, but some tests "are expected to fail" for a virtual driver (offload and loopback) [S33]. Inference: WHCP certification of a virtual-only driver may need HLK test exemptions or errata. That is real work and cost; scope it before committing.

**What a commercial product needs on Windows (inference)**

1. Decide whether a Windows virtual mic is needed at all. It is only needed on a Windows machine that *runs the consuming app* (for example Slack) while the headset sits on another machine. Capturing the headset mic on a Windows headset machine needs no driver.
2. If needed, choose one:
   - **(a) Own driver.** Build a capture-only virtual mic from SysVAD or ACX samples (MS-PL; keep notices) with a private user-mode feed. Buy an EV certificate and register in Partner Center. Ship attestation-signed while confirming the post-April-2026 policy behavior, and plan WHCP (HLK) as the durable path. Expect driver-engineering and kernel-debugging effort plus annual certificate cost.
   - **(b) Licensed driver.** License a commercial SDK (Thesycon) or a custom VAC build, and ask who signs, through which program (attestation or WHCP), and on what terms.
   - **(c) Bundle VB-CABLE "AS IS".** Fastest. The VB-Audio brand stays visible, professional deployments must buy licenses [S42], and the cable exposes a render endpoint users may select by mistake (Section 7). It also conflicts with users who already use VB-CABLE for something else.
3. In every case: admin-elevated install (`pnputil` or `DIFx`-style), uninstall support, ARM64 builds if Windows on ARM matters, and testing with HVCI/Memory Integrity enabled (inference).

### 4.2 macOS

**AudioServerPlugIn (HAL plug-in) is the supported route.**

- Apple's sample "Creating an Audio Server Driver Plug-in" builds "a virtual audio device by creating a custom driver plug-in". It is written in standard C. Its instructions: "Install the sample's `.driver` bundle to `/Library/Audio/Plug-Ins/HAL` and reboot your computer" [S50].
- AudioDriverKit (DriverKit) is for hardware only. Apple's AudioDriverKit docs, quoted by an Apple engineer in March 2025: "When creating a virtual device, best practice is to use an Audio Server Driver Plug-in instead ... AudioDriverKit only supports physical audio devices" [S52]. A WWDC21 statement says entitlements "will not be granted" for virtual-only DriverKit audio drivers [S53].
- Install and debug burden, from a developer who has shipped both [S52]:
  - "HAL plugins require an installer, and the installer has to kill coreaudiod in a post-install script."
  - "You have to turn off SIP to debug them."
  - Required properties mean "a lot of boiler-plate code".
- BlackHole's manual install: copy the bundle to `/Library/Audio/Plug-Ins/HAL`, then `sudo killall -9 coreaudiod` [S55]. Rogue Amoeba's Loopback ships an "ARK plugin, which installs with just your Administrator password" [S58]. That is a shipping proprietary product with the same install model.
- **Sandbox and IPC:** the plug-in runs inside the sandboxed `coreaudiod`. Per Apple QA1811 (2013), it "may only read files in its bundle" plus system libraries, and must list every Mach service it talks to under `AudioServerPlugIn_MachServices` in its Info.plist [S54]. Older mailing-list posts report:
  - POSIX shared memory is allowed by the `coreaudiod` sandbox profile [S86].
  - XPC connections from the plug-in failing or working only when the peer is a LaunchDaemon [S86].
  - Apple has given no current, authoritative guidance; a 2024 forum question on this went unanswered [S54].
  - Inference: the safest design is a shared-memory ring buffer created by the plug-in or a launchd helper, filled by the Rust app, plus a small Mach/XPC control channel through a LaunchAgent or LaunchDaemon. **Prototype this first on macOS 15 and 26.**
- **Signing:** Inference: sign the `.driver` bundle with Developer ID, ship it in a notarized `.pkg`. A tympan-aspl status note, seen only in a search snippet, says `amfid` rejects ad-hoc-signed HAL bundles on macOS 15 before any plug-in code runs [S57]. Unverified.
- **Can a Rust app ship a HAL plug-in? Yes (inference, supported by evidence).** The plug-in is a separate bundle loaded by `coreaudiod`; the app talks to it over IPC. Choices:
  1. C/C++ plug-in built on **libASPL**, a C++17 library for Audio Server plug-ins. MIT, "used in commercial and open-source applications and can be considered production-ready" [S56].
  2. C plug-in starting from Apple's sample. Its license is "Apple MIT" per libASPL's repository metadata [S56]; check the LICENSE.txt in the sample download.
  3. Rust `cdylib` plug-in through **tympan-aspl** (MIT OR Apache-2.0). It was first published 2026-05-17 as 0.1.0 and had 79 downloads [S57]. Too immature to depend on, but useful as a reference.
  4. BlackHole under a commercial license from Existential Audio ("A license is required for all non-GPLv3 projects") [S55].
  - Recommendation: option 1. Keep the plug-in minimal: one input-only device and a lock-free ring-buffer reader. All logic stays in Rust.
- **Clocking:** inference. The plug-in defines its own clock through its zero-timestamp callback, nominally host time at 48 kHz. The Rust app absorbs network drift by resampling before it writes into the ring (Section 6.3).
- **Who needs which permission:** inference. Slack (the consumer) needs its own microphone permission to open our virtual input. Our app writes into shared memory, which is not a capture API, so it should need no microphone permission on the Mac hosting the virtual mic. Test this.
- Licensed alternative for capture only: Rogue Amoeba's ARK-SDK (macOS 11+, Objective-C, terms on request) captures app and system audio [S58]. Its page does not mention virtual devices.

### 4.3 Linux

- **PipeWire, our own source node (recommended):** "the PW_KEY_MEDIA_CLASS property needs to be set to 'Audio/Sink' or 'Audio/Source'" for a stream to act as a sink or source [S20]. Inference: our Rust process creates an output-direction stream with `media.class = Audio/Source`, plus `node.name` and `node.description`. Apps like Slack, Chromium, Zoom and Discord, whether they use pipewire-pulse or native PipeWire, can then select it as a microphone. It disappears when our process exits, so nothing is installed. Test how each app re-enumerates devices.
- **module-loopback / pw-loopback:** the module "passes the output of a capture stream unmodified to a playback stream"; its virtual-source example sets `media.class = "Audio/Source"` on the playback side [S25].
- **pipewire-pulse `module-virtual-source`** takes `source_name`, `master` and related options [S26].
- **PulseAudio:** `module-null-sink` with its monitor ("a practical way to plumb output to input") plus `module-remap-source`, which "creates a virtual source ... on top of another source" [S27]. Inference: load both through libpulse at runtime and unload on exit.
- **ALSA `snd-aloop`:** a kernel module that redirects "PCM playback in the kernel back to the user space using the standard ALSA PCM capture API". It defaults to 8 substreams [S28]. It needs root to load. Last resort only.
- **Licenses:** "All PipeWire source files are licensed under the MIT License", except the `libspa-alsa.so` plug-in (LGPL) and `libjackserver.so` (GPL-2) [S29]. We link only libpipewire through pipewire-rs (MIT [S61]), so neither exception applies (inference).

---

## 5. Rust crates

| Crate | Version / date (crates.io, 2026-12-16) | License | Role and status |
|---|---|---|---|
| `cpal` | 0.18.2, 2026-08-16 [S60] | Apache-2.0 [S60] | Cross-platform device I/O. WASAPI, CoreAudio, ALSA, JACK, ASIO; native **PipeWire and PulseAudio hosts added in 0.18.0** [S60]. macOS tap-based loopback since 0.17.0 [S60]. Unreleased: explicit `build_loopback_stream()`, and `build_input_stream` "no longer transparently open[s] loopback" [S60]. No per-process loopback, no virtual devices (inference from changelog) |
| `wasapi` | 0.28.0, 2026-11-28 [S62] | MIT [S62] | Thin WASAPI bindings; README lists "Loopback capture" and a `record_application` example that "Records audio from a single application" [S62] |
| `windows` (windows-rs) | 0.101.0, 2026-11-30 [S63] | MIT OR Apache-2.0 [S63] | Raw COM access for `ActivateAudioInterfaceAsync`, process loopback, `IAudioClient3`, `IAudioSessionManager2` |
| `coreaudio-rs` | 0.14.2, 2026-04-29 [S64] | MIT/Apache-2.0 [S64] | HAL client wrapper |
| `objc2-core-audio` | 0.3.2, 2025-10-04 [S64] | Zlib OR Apache-2.0 OR MIT [S64] | Generated CoreAudio bindings; route to `AudioHardwareCreateProcessTap`, aggregate devices, `CATapDescription` (via objc2 families) |
| `pipewire` (pipewire-rs) | 0.10.1, 2026-08-19 [S61] | MIT [S61] | Native PipeWire client: streams, registry, link factory; links the system libpipewire |
| `opus` | 0.4.0, 2026-08-23 [S65] | MIT/Apache-2.0 [S65] | Safe bindings to libopus; actively maintained again in 2026 |
| `audiopus` | 0.3.0-rc.0, 2021-04-22 [S65] | ISC [S65] | Stale since 2021; avoid |
| `ruopus` | 0.2.0, updated 2026-12-15 [S66] | MIT [S66] | Pure-Rust Opus encoder and decoder ("No FFI"); conformance and speed claims are the author's own [S66]. Young |
| `rusty-opus`, `opus-rs` (pure Rust) | 0.9.x / 0.1.x [S66] | BSD-3-Clause (rusty-opus) [S66] | Pure-Rust ports with self-reported conformance; not evaluated |
| `rubato` | 5.1.1, 2026-12-10 [S67] | MIT OR Apache-2.0 [S67] | Async resampler; "The resampling ratio can be updated at any time" within `max_resample_ratio_relative`; `Slip` mode for drift of "a few ppm"; `process_into_buffer()` "performs no allocations" [S67]. Major versions 1.0 through 5.0 all shipped in 2026, so expect API churn |
| `neteq` | 1.0.4, 2026-11-30 [S68] | (MIT OR Apache-2.0) AND BSD-3-Clause [S68] | "Rust port of Google WebRTC NetEq: adaptive jitter buffer and packet loss concealment" [S68]. BSD-3 means attribution in the product |
| `webrtc-audio-processing` | 2.1.0, 2026-05-13 [S69] | Repository lists BSD-3-Clause; includes WebRTC source as a submodule [S69] | AEC, NS, AGC if needed; not needed for headset-only use |
| `tympan-aspl` | 0.1.0, 2026-05-17 [S57] | MIT OR Apache-2.0 [S57] | Rust AudioServerPlugIn framework; immature |

- libopus is BSD-3-Clause, and Xiph.Org and Broadcom grant royalty-free patent licenses with defensive termination [S70].
- **Patent note:** the Vectis Opus pool (Dolby, Fraunhofer, later NTT) launched in 2023 and charges €0.15 per unit. It states it "will focus on hardware devices and will not be directed towards stand-alone software, applications, services, or content" [S74]; this wording comes from the launch press release, seen through a search summary because the page returned 403. Dolby filed against Acer at the UPC in December 2025 [S74]. A software-only product appears out of the pool's scope, but get a legal read if the product ever ships on hardware.

Recommendation: `cpal` for ordinary device I/O. Direct `windows`, `objc2-core-audio` and `pipewire` calls for the special paths: process loopback, taps, per-app links and the virtual source node. Then `opus` (libopus), `rubato` and a NetEq-style jitter buffer: `neteq`, or a small purpose-built one, since LAN conditions are mild.

---

## 6. Network audio design

### 6.1 Codec and Opus settings

- Opus frame sizes: 2.5, 5, 10, 20, 40 or 60 ms. CELT covers 2.5–20 ms and SILK 10–60 ms. Algorithmic delay ranges from 5 to 65.2 ms [S72].
- Lookahead: CELT 2.5 ms; SILK 5 ms plus 1.5 ms resampling. Restricting the encoder to CELT reduces "the total look-ahead to 2.5 ms" [S73]. The commonly cited default is 26.5 ms with 20 ms frames [S73].
- Encoder controls [S71]:
  - `OPUS_APPLICATION_RESTRICTED_LOWDELAY` gives "the minimum possible coding delay by disabling certain modes".
  - `OPUS_SET_INBAND_FEC` and `OPUS_SET_PACKET_LOSS_PERC` control in-band FEC.
  - `OPUS_SET_DTX`: "only applicable to the LPC layer".
  - `OPUS_SET_EXPERT_FRAME_DURATION` sets 2.5–120 ms frames.
  - `OPUS_GET_LOOKAHEAD`: "Applications needing delay compensation should call this CTL rather than hard-coding a value".
- Decoder: pass a NULL payload for PLC, set `decode_fec = 1` to recover from the next packet's FEC, and make `frame_size` exactly the missing duration, a multiple of 2.5 ms [S71].
- In-band FEC uses SILK LBRR frames [S72]. Inference: it is unavailable in CELT-only (`RESTRICTED_LOWDELAY`) mode.

Proposed settings (inference):

| Stream | Mode | Frame | Bitrate | Loss handling |
|---|---|---|---|---|
| System audio (music, games, calls) | `RESTRICTED_LOWDELAY` (CELT), stereo, 48 kHz | 10 ms (5 ms if latency-critical) | 96–160 kbps | PLC only. On a LAN, sending each packet twice (or previous frame + current) is a cheap substitute for FEC |
| Mic (speech) to virtual mic | `VOIP` or `AUDIO`, mono, 48 kHz | 10 or 20 ms | 32–64 kbps | In-band FEC on, with a modest `PACKET_LOSS_PERC`. Keep DTX off on LAN, because silent gaps complicate drift estimation |
| Wired LAN, optional | Raw PCM (as VBAN and Scream do [S80][S45]) | 2.5–10 ms packets | about 1.5 Mbit/s for 48 kHz/16-bit stereo | Removes codec delay and CPU. Opus stays the default for Wi-Fi |

### 6.2 Jitter buffer

- WebRTC NetEq is the reference. It continuously adapts a target delay from inter-arrival statistics, compares a filtered buffer level against the target, and time-stretches with accelerate or preemptive expand. Missing packets are concealed by "Expand" and blended back by "Merge" [S75].
- Inference, LAN-sized design:
  - Sequence numbers plus sender media timestamps (in samples).
  - A target depth adapted from recent jitter (for example a high percentile over a few seconds), floored at 1–2 frames on wired and higher on Wi-Fi.
  - Opus PLC or FEC on gaps.
  - The buffer-level error drives the drift controller (6.3) instead of WSOLA time-stretching. Inaudible resampling-ratio changes beat audible stretching for music.
  - The `neteq` crate [S68] is an option if Wi-Fi behavior proves bad.

### 6.3 Clock drift compensation

- Every machine's audio device runs on its own crystal, so sample rates differ slightly and drift. Inference: the size must be measured on our hardware; do not assume a ppm figure.
- Prior art:
  - Roc uses resampling "for clock drift compensation" with a latency target controller [S79].
  - Snapcast clients sync time with the server continuously and correct "by playing faster/slower" (dropping or duplicating samples), typically within 0.2 ms [S78].
  - Shairport Sync adds or removes frames, optionally with libsoxr interpolation, and uses PTP for AirPlay 2 or an NTP variant for classic AirPlay [S81].
- Inference, design:
  - **One adaptive resampler per incoming stream.** On the headset machine, run each stream through `rubato`'s async resampler. Adjust the ratio with a slow PI controller whose input is the jitter-buffer fill error. Clamp the adjustment to a small range, then sum the streams in the headset device's clock domain into a single output stream.
  - Mixing in-app gives one output clock and one place for per-source volume. The alternative is one OS-mixed output stream per source; it needs no mixer code but still needs a resampler per stream.
  - The same controller runs on the virtual-mic side: headset-machine clock → network → resample → plug-in or driver ring buffer, whose clock is the virtual device's nominal rate. The control signal is the ring fill level.
  - Expose the controller gains and clamp as tunables. Real hardware will need tuning.
  - Wall-clock sync (NTP/PTP) is not needed. Nothing here must be sample-aligned across speakers; we only need bounded latency per stream.

### 6.4 Expected latency on LAN (inference; must be measured)

| Stage | Wired estimate | Basis |
|---|---|---|
| Capture buffer | about 10 ms (Windows shared default) [S6]; macOS and PipeWire configurable | [S6]; others unmeasured |
| Opus frame + lookahead | 10 ms + 2.5 ms (CELT low-delay) to 6.5 ms | [S73] |
| Network, wired | under 1 ms | inference |
| Jitter buffer | 10–30 ms wired; 40–100+ ms Wi-Fi | inference |
| Resampler + mix | about 1–3 ms | inference (sinc filter length) |
| Playback buffer | about 10 ms (Windows default) [S6] | [S6] |
| **Total one way** | **about 35–60 ms wired; 60–150 ms on Wi-Fi** | inference |

For comparison, classic AirPlay sources use about 2.0–2.25 s of latency and AirPlay 2 about 0.5 s [S81], and Snapcast's default backend buffers are 80–100 ms [S78]. Our target is far lower, because the user hears call audio and system sounds live.

### 6.5 Prior art and licenses

| Project | License | Relevant behavior |
|---|---|---|
| SonoBus | GPL-3.0 [S76] | P2P Opus (16–256 kbps per channel) or PCM; manual "safety buffer" sizing for jitter [S76]. Cannot be reused in closed source |
| VBAN (VB-Audio) | Protocol announced in 2015 as "free to use"; the current spec (rev 13, Sept 2025) says "all rights reserved", "Non Contractual" [S80] | UDP PCM, default port 6980 [S80]; PipeWire ships `module-vban-send/recv` [S80]. Get written terms before implementing for compatibility |
| Roc Toolkit | MPL-2.0; optional OpenFEC is CeCILL (GPL-like) [S79] | FECFRAME Reed-Solomon and LDPC-Staircase (via OpenFEC), receiver-driven drift compensation by resampling [S79]. MPL-2.0 is file-level copyleft (inference: usable unmodified in closed source with source offer for MPL files; avoid OpenFEC) |
| JackTrip | MIT for the project; Classic-mode GUI and Qt-open-source builds GPL [S77] | Uncompressed audio streaming |
| Scream | MS-PL [S45] | Kernel virtual render device, multicast PCM, receiver buffering about 4× the UDP payload recommended [S45] |
| AirPlay / Shairport Sync | Shairport Sync license not confirmed in this research [S81] | Timestamped playback, frame stuffing, PTP or NTP timing [S81] |
| Snapcast | GPL-3.0 [S78] | Server timestamps plus client time sync, sample drop/duplicate [S78] |

---

## 7. Echo, feedback and routing-loop prevention

**The loop to avoid:** machine B plays received network audio on its local output while B's system capture includes that output, and the result goes back to A, then to B, and so on.

Mechanisms per OS:

- **Windows:** use process loopback in **exclude mode with our own PID** [S1][S2]. Our own playback is never captured. On Windows 10 (no process loopback), refuse to render network audio on an endpoint we are loopback-capturing (match by device ID), or skip capture on that machine.
- **macOS:** use `init(stereoGlobalTapButExcludeProcesses:)` with our own process object [S9]. For ScreenCaptureKit, set `excludesCurrentProcessAudio = true` [S17].
- **PipeWire:** link only to chosen app stream nodes, or capture a monitor while filtering out our own nodes (by `application.process.id` or a custom property, inference). Set explicit targets so WirePlumber never auto-links our capture stream to our own virtual source.
  - Found while building it (D54, 2026-12-20): `application.process.id` and node names are set by the client, so they prove nothing; the client's `pipewire.sec.pid`, which the server sets from the socket, does. The registry's node globals do not carry `node.link-group`; it takes binding the node and reading its info.
- **PulseAudio:** monitor capture includes every sink-input, ours included. Play our received audio on a different sink than the one we capture, or skip system capture on the headset machine (inference).

Virtual-device hygiene (inference):

- Make the virtual mic **input-only** (HAL plug-in, own Windows driver, PipeWire `Audio/Source`) so users cannot pick it as a system output and create a loop.
- VB-CABLE and VAC expose a render endpoint ("CABLE Input"). Detect and refuse to loopback-capture it. Warn if it is set as the default output.

Graph-level guard (inference):

- Tag every stream with an origin machine ID and a hop count.
- Never forward a stream back to its origin, and drop anything with more than one hop. The routing topology (sources → headset machine, headset mic → one consumer) should be a DAG, so enforce that in the control plane.

Acoustic echo:

- With a headset, acoustic coupling is minimal, so no AEC is needed in our app (inference).
- Slack on the consumer Mac runs its own WebRTC AEC/NS/AGC on our virtual mic. Its echo reference is the Mac's local output, which is what we forward to the headset after our pipeline delay. Inference: AEC should tolerate a 40–80 ms offset. Test it.
- If users switch to speakers, offer AEC on the headset machine using the mix we play as the reference. Options: `webrtc-audio-processing` [S69]; on Linux, PipeWire `module-echo-cancel` (WebRTC AEC by default) [S30].
- Do not play the headset mic back into the headset (no sidetone) unless the user asks for it.

---

## 8. Permissions and privacy

| | Windows 11 | macOS | Linux |
|---|---|---|---|
| Capturing the headset mic (our app) | Desktop apps share one "Let desktop apps access your microphone" switch [S82]. Per-app desktop controls and first-use prompts were in Insider Experimental build 26340.9212 (Aug 2026), not confirmed for release [S83] | `NSMicrophoneUsageDescription` required [S11]; standard mic TCC prompt | No prompt for native apps (inference). Flatpak routes through portals |
| System or per-app audio capture | No permission prompt found for loopback in this research; unverified | Taps: `NSAudioCaptureUsageDescription` [S10]; prompt on first start of a tap aggregate [S8]; no status API; denial gives silence [S13]. ScreenCaptureKit: Screen Recording permission with Sequoia periodic re-prompts [S14][S18]. On 26+, Screen Recording also covers Core Audio system audio [S14] | None for native apps (inference) |
| Consumer app reading our virtual mic | Consumer's own mic permission | Consumer's own mic TCC (inference) | None (inference) |
| Activity indicators | Taskbar mic icon when an app uses the mic (reported by a third-party guide; not on the Microsoft page [S82]). Whether loopback or a virtual endpoint triggers it: unverified | Orange dot. Reports say any audio input device triggers it, including Dante Virtual Soundcard and audio interfaces [S59]. It cannot be disabled without turning off SIP [S88]. Expect it to show while Slack reads our virtual mic and while our app records the headset mic. Whether taps show an indicator: unverified | Desktop-dependent; unverified |

Privacy design (inference):

- Make capture state visible in our own UI (tray or menu-bar indicator), require per-machine pairing, encrypt and authenticate LAN streams (for example with a pre-shared or paired key), and never capture until the user enables a source.
- Silence can mean permission denied, a tap stall [S15], or real silence. Show "no signal" diagnostics rather than failing quietly.

---

## 9. Licensing summary

| Component | License | Closed-source use |
|---|---|---|
| libopus | BSD-3-Clause + royalty-free patent grants [S70] | Yes, with attribution |
| PipeWire (libpipewire) | MIT (LGPL/GPL only in unused plug-ins) [S29] | Yes |
| pipewire-rs, cpal, rubato, windows-rs, coreaudio-rs, objc2-*, opus crate, wasapi | MIT / Apache-2.0 / Zlib variants [S60]–[S67] | Yes, with notices |
| neteq crate | (MIT OR Apache-2.0) AND BSD-3-Clause [S68] | Yes, with attribution |
| Microsoft driver samples (SysVAD, ACX) | MS-PL [S34] | Yes for binaries under a compliant license; keep notices; no trademark rights. Inference: get counsel's read of §3(D) |
| libASPL | MIT [S56] | Yes |
| Apple AudioServerPlugIn sample | "Apple MIT" per libASPL metadata [S56] | Likely yes; check the sample's LICENSE.txt |
| **BlackHole** | **GPL-3.0; commercial license on request** [S55] | **No without a commercial license** |
| **SonoBus, Snapcast, obs-pipewire-audio-capture** | **GPL-3.0 / GPL-3.0 / GPL-2.0** [S76][S78][S23] | **No (reference only; do not copy code)** |
| Roc Toolkit | MPL-2.0 (OpenFEC CeCILL) [S79] | Possible with MPL file-level obligations; avoid OpenFEC |
| VB-CABLE | Donationware; AS-IS bundling allowed; buy licenses for professional deployments; A+B and C+D not bundleable [S42] | Yes, within terms; get written confirmation for our model |
| VAC | Per-instance Business license; custom and source licenses on request [S43] | By agreement |
| Thesycon TVirtAudio | Commercial [S44] | By agreement |
| VBAN protocol | 2015 "free to use" announcement vs. current "all rights reserved" spec [S80] | Get written terms if implementing |
| Opus patents (Vectis pool) | Hardware-device focused; software and apps excluded per the launch release [S74] | Inference: low risk for software-only; legal check if bundled with hardware |

---

## 10. Fundamental limitations and highest-risk assumptions

### Fundamental limitations (verified unless marked)

1. **Windows virtual mic needs a signed kernel driver**, with no user-mode alternative [S31][S35]. Signing needs an EV certificate and Partner Center [S36][S38]. The durable retail path (WHCP) needs HLK work that virtual drivers partly fail [S33][S37].
2. **DRM-protected audio is not captured** by WASAPI loopback [S3]. Behavior with macOS taps is unverified.
3. **macOS gives no public way to check system-audio-recording permission.** Denial looks like silence [S12][S13].
4. **Classic Bluetooth headsets drop to mono HFP when the mic is active** [S84]. High-quality stereo with the mic active needs LE Audio hardware, a Windows 11 24H2+ PC with LE Audio support and an updated driver [S84]. macOS and Linux behavior is not researched here; inference: the same HFP limitation applies to classic headsets.
5. **Per-process loopback needs Windows build 20348+** [S1]. Windows 10 machines get whole-device capture only (inference from build numbers).
6. **PulseAudio-only systems cannot fan out per-app audio** without rerouting it (inference).
7. **Clock drift exists between every pair of machines**, so adaptive resampling is mandatory and adds a small, variable latency (inference, consistent with [S78][S79][S81]).

### Highest-risk assumptions (ordered)

1. **An attestation-signed virtual audio driver keeps loading by default on retail Windows 11 under the 2026 Windows Driver Policy.** Microsoft's pages call attestation "testing purposes only" and the policy names only WHCP [S37][S39][S40]. If wrong, the Windows virtual mic needs WHCP certification or a licensed, already-signed driver. Mitigation: test now on an enforcement-mode machine; ask Microsoft through Partner Center; keep VB-CABLE or Thesycon as fallback.
2. **HAL plug-in ↔ app IPC works under the `coreaudiod` sandbox on macOS 15 and 26** [S54][S86]. Mitigation: build a throwaway libASPL plug-in with a shared-memory ring in week one.
3. **Core Audio taps are reliable for hours-long sessions** [S15][S16]. Mitigation: health monitoring, automatic tap and aggregate rebuild, level-calibration tests on multi-channel interfaces. ScreenCaptureKit fallback.
4. **End-to-end latency stays low enough for calls and video** (Section 6.4 is an estimate). Mitigation: measure early with loopback cables; offer a PCM mode on wired LAN.
5. **Consumer apps (Slack, Zoom, Teams, browsers) list and keep using our virtual devices correctly**, including hot-plug and device re-enumeration when our process starts or stops (PipeWire node lifetime, HAL device publish/unpublish). Mitigation: keep virtual devices persistent where possible (HAL plug-in always publishes; on Linux, consider a WirePlumber or pipewire.conf.d fragment that keeps a persistent virtual source and lets our stream feed it).
6. **VB-CABLE's terms fit our distribution model** (branding, volume, "professional environments") [S42]. Mitigation: written agreement before relying on it.

---

## 11. Recommended approach per OS, with fallbacks

### Windows 11

| Function | Primary | Fallback |
|---|---|---|
| System capture | Process loopback, `EXCLUDE` tree on our own PID [S1][S2] (via `windows`/`wasapi` crates) | Whole-device WASAPI loopback [S3] with the device-ID loop guard (Windows 10, or if process loopback fails) |
| Per-app capture | Process loopback `INCLUDE` tree per selected PID (enumerate sessions) | None |
| Playback | WASAPI shared via cpal; `IAudioClient3` low-latency period when available [S6] | Default 10 ms period |
| Headset mic capture | WASAPI capture via cpal | — |
| Virtual mic | **Phase 1:** bundle VB-CABLE AS IS under its terms [S42], or ship without a Windows virtual mic if Windows never hosts the consuming app. **Phase 2:** own capture-only SysVAD/ACX-derived driver (MS-PL [S34]), EV + attestation [S36], WHCP evaluated in parallel | Licensed Thesycon SDK [S44] or custom VAC [S43] |

### macOS (Apple Silicon)

| Function | Primary | Fallback |
|---|---|---|
| System capture | Core Audio global tap excluding our process (14.2+) [S7][S9]; `NSAudioCaptureUsageDescription` [S10]; health monitor and rebuild [S15] | ScreenCaptureKit audio (13.0+) with `excludesCurrentProcessAudio` [S17] (Screen Recording permission, periodic re-prompts [S18]) |
| Per-app capture | Tap on selected process objects (14.2+), bundle IDs on 26+ [S9] | ScreenCaptureKit app filter (not researched in detail) |
| Playback | Core Audio via cpal | — |
| Headset mic capture | Core Audio via cpal + `NSMicrophoneUsageDescription` [S11] | — |
| Virtual mic | Own input-only HAL plug-in on libASPL (MIT) [S56], shared-memory ring fed by the Rust app, signed `.pkg` with admin install and `coreaudiod` restart [S52][S55] | Commercial BlackHole license [S55]; or user-installed BlackHole that the user installs themselves (we only write to it; our product does not ship or link GPL code; get counsel's opinion) |

### Linux

| Function | Primary (PipeWire) | Fallback (PulseAudio) |
|---|---|---|
| System capture | pipewire-rs capture stream on the default sink's monitor (`stream.capture.sink`, `target.object`) [S19][S22] | Monitor source via libpulse or cpal's PulseAudio host [S27][S60] |
| Per-app capture | Registry watch + explicit links from app output ports to our stream [S21][S23] | Move sink-input to a null sink + loopback (intrusive) |
| Playback | PipeWire stream (cpal PipeWire host or pipewire-rs) [S60] | libpulse / cpal PulseAudio host [S60] |
| Virtual mic | Our own `Audio/Source` stream node [S20] | `module-null-sink` + `module-remap-source` loaded at runtime [S27]; `snd-aloop` only as a last resort [S28] |

### Cross-platform core (Rust)

- Transport: UDP with sequence numbers, media timestamps and stream and origin IDs. TCP or QUIC for control and pairing. Authenticated encryption on the media path.
- Codec: Opus via `opus` (libopus), 48 kHz, 10 ms frames (Section 6.1). Optional PCM for wired LAN.
- Receiver: per-stream jitter buffer → Opus decode with PLC/FEC → `rubato` async resampler driven by the buffer-fill PI controller → mixer → output device.
- Virtual-mic sender: headset mic → Opus → consumer machine → jitter buffer → resample to the virtual device clock → ring buffer.

---

## 12. Real-hardware tests required

1. **Windows driver trust:** install an attestation-signed test driver on a Windows 11 25H2 or 26H1 machine that has reached Windows Driver Policy enforcement mode (250 h, 3 restarts [S39]), with Secure Boot and HVCI on. Check that it loads and that no warning appears. Repeat for VB-CABLE.
2. **Process loopback:** include and exclude modes with Chrome or Edge (multi-process audio), Slack, Teams, Spotify and games; device switches (headset plug/unplug, Bluetooth reconnect); 44.1 vs 48 kHz endpoints; ARM64 Windows if supported [S5].
3. **DRM:** Netflix or another DRM-protected source on Windows loopback and macOS taps, to document what goes silent [S3].
4. **macOS taps:** 8-hour soak with zero-buffer detection and auto-rebuild [S15]; level check on built-in output vs a multi-channel interface [S16]; permission-denied UX; macOS 14.2, 15.x and 26.x.
5. **macOS HAL plug-in:** install, upgrade and uninstall through the signed and notarized `.pkg`; `coreaudiod` restart without reboot; Slack, Zoom, Teams, Chrome and Safari WebRTC device selection; app restart while the consumer holds the device open; sleep and wake; shared-memory IPC with the sandbox on (SIP on).
6. **Linux:** Ubuntu LTS, Fedora and Arch (PipeWire versions differ); per-app link stability when apps recreate streams; virtual source visibility in Chromium-based apps via pipewire-pulse; a PulseAudio-only distro.
7. **Bluetooth headsets:** classic headset (A2DP→HFP switch when the mic opens [S84]) and an LE Audio headset on a supported Windows 11 24H2+ PC; USB and 3.5 mm headsets as the baseline.
8. **Latency:** measure one-way latency per path with a loopback cable or a click-and-microphone setup on wired Gigabit, 5 GHz Wi-Fi and a congested 2.4 GHz network; compare Opus 5/10/20 ms and PCM.
9. **Clock drift:** 2-hour runs between each OS pair, logging the resampling ratio and jitter-buffer level; tune the PI gains; confirm no audible pitch artifacts on music.
10. **Loops:** deliberately misconfigure (virtual cable set as default output, two machines capturing each other) and confirm the guards from Section 7 stop it.
11. **Indicators and permissions:** record which OS indicators appear for loopback, taps, the virtual mic and headset mic capture on each OS.
12. **AEC interplay:** Slack call with the forwarded mic; check far-end echo at pipeline delays of 40–150 ms.

---

## 13. Open questions

1. Does Microsoft still allow attestation-signed (non-WHCP) kernel drivers to load by default on retail Windows 11 once the 2026 Windows Driver Policy is enforced? Neither [S39] nor [S40] mentions attestation.
2. Can a virtual-only audio driver obtain WHCP certification, given SysVAD's expected HLK failures [S33]? What exemptions apply, and what does it cost in time and money?
3. Will VB-Audio confirm in writing that our bundling model (closed-source commercial app, silent install) fits its "donationware model remains applicable" condition [S42]? What does it mean for enterprise customers?
4. Which Windows machines actually host the consuming app? If only macOS and Linux do, the Windows virtual mic can be dropped from scope.
5. On macOS 15 and 26, which IPC channels from a HAL plug-in to a user process work with SIP on? QA1811 is from 2013 [S54].
6. Does the monthly Screen Recording re-prompt also apply to the "System Audio Recording Only" permission used by taps [S18]?
7. Is the tap zero-buffer stall [S15] fixed in macOS 26 releases, and what signal detects it?
8. Does the Windows taskbar mic indicator appear for loopback capture or for a virtual endpoint? Does any macOS indicator appear for taps?
9. Are `ruopus` and other pure-Rust Opus crates conformant enough to drop the C dependency [S66]? Not evaluated.
10. Shairport Sync, libpulse and the Apple sample-code license texts were not read in full; confirm them before relying on them.
11. Which pairing and encryption scheme for LAN media? Not covered here.
12. Does Slack or Zoom filter or deprioritize virtual audio devices? Not researched; covered by test 5.

---

## Sources

Windows capture and audio stack
- [S1] AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS: https://learn.microsoft.com/en-us/windows/win32/api/audioclientactivationparams/ns-audioclientactivationparams-audioclient_process_loopback_params
- [S2] Application Loopback sample (README): https://github.com/microsoft/Windows-classic-samples/tree/main/Samples/ApplicationLoopback
- [S3] Loopback Recording: https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording
- [S4] Microsoft Q&A, process loopback GetMixFormat (seen via search summary): https://learn.microsoft.com/en-us/answers/a/1183153
- [S5] Microsoft Q&A, WASAPI loopback on Windows 11 ARM: https://learn.microsoft.com/en-us/answers/questions/5694431/coreaudio-wasapi-loopback-on-windows-11-arm-iaudio
- [S6] Low Latency Audio: https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/low-latency-audio
- [S87] miniaudio issue 484 (process loopback on unsupported builds): https://www.github.com/mackron/miniaudio/issues/484

macOS capture
- [S7] AudioHardwareCreateProcessTap (availability macOS 14.2): https://developer.apple.com/documentation/coreaudio/audiohardwarecreateprocesstap(_:_:) (data: https://developer.apple.com/tutorials/data/documentation/coreaudio/audiohardwarecreateprocesstap(_:_:).json)
- [S8] Capturing system audio with Core Audio taps: https://developer.apple.com/documentation/coreaudio/capturing-system-audio-with-core-audio-taps
- [S9] CATapDescription: https://developer.apple.com/documentation/coreaudio/catapdescription ; bundleIDs (macOS 26.0): https://developer.apple.com/documentation/coreaudio/catapdescription/bundleids
- [S10] NSAudioCaptureUsageDescription: https://developer.apple.com/documentation/bundleresources/information-property-list/nsaudiocaptureusagedescription
- [S11] NSMicrophoneUsageDescription: https://developer.apple.com/documentation/bundleresources/information-property-list/nsmicrophoneusagedescription
- [S12] AudioCap (BSD-2-Clause): https://github.com/insidegui/AudioCap
- [S13] Apple Developer Forums 771864 (System Audio Recording permission): https://developer.apple.com/forums/thread/771864
- [S14] RecordKit system audio guide: https://nonstrict.eu/recordkit/guides/system-audio-recording.html
- [S15] Apple Developer Forums 825780 (tap all-zero buffers): https://developer.apple.com/forums/thread/825780
- [S16] Apple Developer Forums 806799 (tap attenuation): https://developer.apple.com/forums/thread/806799
- [S17] SCStreamConfiguration capturesAudio / excludesCurrentProcessAudio / captureMicrophone: https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/capturesaudio ; https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/excludescurrentprocessaudio ; https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/capturemicrophone
- [S18] Sequoia screen recording prompts: https://9to5mac.com/2024/08/14/macos-sequoia-screen-recording-prompt-monthly/ ; https://tidbits.com/2024/08/19/apple-reduces-excessive-sequoia-permission-requests-shifts-to-monthly

Linux capture and virtual devices
- [S19] pipewire-props(7) (PipeWire 1.6.12 docs): https://docs.pipewire.org/page_man_pipewire-props_7.html
- [S20] PipeWire Streams: https://docs.pipewire.org/page_streams.html
- [S21] pw-cat(1): https://docs.pipewire.org/page_man_pw-cat_1.html ; pw-link(1): https://docs.pipewire.org/page_man_pw-link_1.html
- [S22] WirePlumber policy-node.lua (stream.capture.sink): https://gitlab.freedesktop.org/julian/wireplumber/-/blob/f8ced47a1a9595b32c59ece24b864bafbdcc74fe/src/scripts/policy-node.lua ; PipeWire notes: https://yutsuten.github.io/notes/tool/linux/audio/pipewire ; pipewire-rs audio-capture example: https://sources.debian.org/src/rust-pipewire/0.9.2-2/examples/audio-capture.rs
- [S23] obs-pipewire-audio-capture (GPL-2.0): https://github.com/dimtpap/obs-pipewire-audio-capture
- [S24] OBS PR 14260 (portal audio): https://obs-versions.com/community/pulls/14260 ; Fedora bug 2457844: https://bugzilla.redhat.com/show_bug.cgi?id=2457844
- [S25] PipeWire module-loopback: https://docs.pipewire.org/page_module_loopback.html
- [S26] pipewire-pulse module-virtual-source: https://manpages.debian.org/unstable/libpipewire-0.3-modules/pipewire-pulse-module-virtual-source.7.en.html
- [S27] PulseAudio modules: https://wiki.freedesktop.org/Software/PulseAudio/Documentation/User/Modules/
- [S28] snd-aloop introduction commit: https://android-kvm.googlesource.com/linux/+/597603d615d2b19a9e451d8cfac24372856a522d%5E%21 ; aloop.c: https://grok.openbmc.org/xref/openbmc/linux/sound/drivers/aloop.c?r=fb960bd2
- [S29] PipeWire LICENSE / COPYING: https://raw.githubusercontent.com/PipeWire/pipewire/master/LICENSE ; https://raw.githubusercontent.com/PipeWire/pipewire/master/COPYING
- [S30] PipeWire module-echo-cancel: https://docs.pipewire.org/page_module_echo_cancel.html

Windows virtual devices, drivers and signing
- [S31] Microsoft Q&A, virtual audio endpoint requires WDK driver: https://learn.microsoft.com/en-us/answers/questions/1622324/how-to-use-iaudioendpoint-and-connect-it-to-audio
- [S32] MFCreateVirtualCamera: https://learn.microsoft.com/en-us/windows/win32/api/mfvirtualcamera/nf-mfvirtualcamera-mfcreatevirtualcamera
- [S33] SysVAD sample: https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/sysvad-virtual-audio-device-driver-sample/
- [S34] Windows-driver-samples LICENSE (MS-PL): https://github.com/microsoft/Windows-driver-samples/blob/main/LICENSE
- [S35] ACX overview: https://learn.microsoft.com/en-us/windows-hardware/drivers/audio/acx-audio-class-extensions-overview ; SDCA VAD sample: https://learn.microsoft.com/en-us/samples/microsoft/windows-driver-samples/sdcavad/
- [S36] Attestation sign Windows drivers: https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-attestation
- [S37] Driver signing options: https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/driver-signing-offerings
- [S38] Driver code signing requirements: https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-reqs
- [S39] Advancing Windows driver security: removing trust for the cross-signed driver program: https://techcommunity.microsoft.com/blog/windows-itpro-blog/advancing-windows-driver-security-removing-trust-for-the-cross-signed-driver-pro/4504818
- [S40] The Windows Driver Policy: https://support.microsoft.com/topic/ecd2a78c-750c-415d-93f2-e37302ce0443
- [S41] HDC policy on signing unreferenced files: https://techcommunity.microsoft.com/t5/hardware-dev-center/attention-hdc-is-changing-the-policy-on-signing-unreferenced/ba-p/4495518
- [S42] VB-Audio licensing: https://vb-audio.com/Services/licensing.htm
- [S43] Virtual Audio Cable distribution / purchase / custom versions: https://vac.muzychenko.net/en/manual/distrib.htm ; https://vac.muzychenko.net/en/purchase.htm ; https://vac.muzychenko.net/en/customversion.htm
- [S44] Thesycon Virtual Audio Driver SDK: https://www.thesycon.de/eng/virtual_audiodriver.shtml
- [S45] Scream: https://github.com/duncanthrax/scream
- [S46] VirtualDrivers/Virtual-Audio-Driver: https://github.com/VirtualDrivers/Virtual-Audio-Driver
- [S47] lien030/Virtual-Audio-Driver: https://github.com/lien030/Virtual-Audio-Driver
- [S48] Virtual Cables (USB/IP): https://github.com/Tom56785/virtual-cables
- [S49] AudioRoute (KVR forum, attestation mention): https://www.kvraudio.com/forum/viewtopic.php?t=630214
- [S85] OBS fork issue on Windows virtual microphone: https://github.com/obs-rust/obs-studio/issues/3183

macOS virtual devices
- [S50] Creating an Audio Server Driver Plug-in: https://developer.apple.com/documentation/coreaudio/creating-an-audio-server-driver-plug-in
- [S51] AudioDriverKit: https://developer.apple.com/documentation/audiodriverkit
- [S52] Apple Developer Forums 775341 (HAL plug-in vs dext): https://developer.apple.com/forums/thread/775341
- [S53] Apple Developer Forums 682035 (AudioDriverKit virtual devices): https://developer.apple.com/forums/thread/682035
- [S54] QA1811 AudioServerPlugIn_MachServices: https://developer.apple.com/library/archive/qa/qa1811/_index.html ; unanswered 2024 thread: https://developer.apple.com/forums/thread/746223
- [S55] BlackHole: https://github.com/ExistentialAudio/BlackHole
- [S56] libASPL: https://github.com/gavv/libASPL
- [S57] tympan-aspl: https://docs.rs/tympan-aspl ; https://crates.io/crates/tympan-aspl
- [S58] Rogue Amoeba ARK: https://weblog.rogueamoeba.com/2024/12/13/the-developers-who-came-in-from-the-cold/ ; licensing: https://www.rogueamoeba.com/licensing/
- [S86] coreaudio-api list, coreaudiod sandbox (2013) and plug-in IPC threads: https://lists.apple.com/archives/coreaudio-api/2013/Mar/msg00092.html ; https://lists.apple.com/archives/coreaudio-api/2018/Feb/msg00029.html

Privacy and indicators
- [S59] macOS orange dot with audio inputs: https://developer.apple.com/forums/thread/696905 ; https://www.macrumors.com/2021/12/22/av-artists-frustrated-by-orange-dot-macos/ ; https://cdm.link/fix-the-orange-dot/
- [S82] Windows microphone app permissions: https://support.microsoft.com/en-us/windows/turn-on-app-permissions-for-your-microphone-94991183-f69d-b4cf-4679-c98ca45f577a ; third-party guide mentioning the taskbar mic icon: https://malwaretips.com/blogs/?p=449477
- [S83] Windows 11 per-app desktop privacy controls (Insider, Aug 2026): https://windowslatest.com/2026/08/19/windows-11-is-getting-a-major-privacy-upgrade-blocks-apps-spying-on-your-camera-and-mic-with-new-controls
- [S84] Windows 11 LE Audio stereo with mic: https://techcommunity.microsoft.com/blog/windowsosplatform/-/4447942 ; https://www.ghacks.net/2026/11/23/windows-11-tests-a-fix-for-bluetooth-headphones-losing-audio-quality-when-the-mic-turns-on/
- [S88] RecordingIndicatorUtility: https://github.com/cormiertyshawn895/RecordingIndicatorUtility

Rust crates
- [S60] cpal: https://crates.io/crates/cpal ; changelog: https://github.com/RustAudio/cpal/blob/master/CHANGELOG.md
- [S61] pipewire (pipewire-rs): https://crates.io/crates/pipewire
- [S62] wasapi: https://crates.io/crates/wasapi ; https://github.com/HEnquist/wasapi-rs
- [S63] windows: https://crates.io/crates/windows
- [S64] coreaudio-rs: https://crates.io/crates/coreaudio-rs ; objc2-core-audio: https://crates.io/crates/objc2-core-audio
- [S65] opus: https://crates.io/crates/opus ; audiopus: https://crates.io/crates/audiopus
- [S66] ruopus: https://crates.io/crates/ruopus ; rusty-opus: https://docs.rs/crate/rusty-opus/0.9.1 ; opus-rs: https://docs.rs/crate/opus-rs/0.1.32
- [S67] rubato: https://crates.io/crates/rubato ; https://docs.rs/rubato/latest/rubato/
- [S68] neteq: https://crates.io/crates/neteq
- [S69] webrtc-audio-processing: https://crates.io/crates/webrtc-audio-processing ; https://github.com/tonarino/webrtc-audio-processing

Codec, network audio and prior art
- [S70] Opus license and patents: https://opus-codec.org/license/
- [S71] Opus encoder CTLs: https://opus-codec.org/docs/opus_api-1.5/group__opus__encoderctls.html ; decoder: https://opus-codec.org/docs/opus_api-1.5/group__opus__decoder.html
- [S72] RFC 6716: https://www.rfc-editor.org/rfc/rfc6716.html
- [S73] High-Quality, Low-Delay Music Coding in the Opus Codec: https://arxiv.org/pdf/1602.04845 ; https://en.wikipedia.org/wiki/Opus_(audio_format)
- [S74] Vectis Opus pool launch: https://ipwatchdog.com/press/vectis-ip-launches-patent-pool-opus-codec/ ; Acer enforcement: https://www.accessnewswire.com/newsroom/en/computers-technology-and-internet/vectis-opus-patent-pool-licensor-enforces-against-acer-before-the-1114727 ; Managing IP: https://www.managingip.com/article/2b5ljtmb61r9fpyvsiha8/exclusive-dolby-backed-opus-pool-reveals-royalty-demands
- [S75] WebRTC NetEq design doc: https://webrtc.googlesource.com/src/+/HEAD/modules/audio_coding/neteq/g3doc/index.md
- [S76] SonoBus: https://github.com/sonosaurus/sonobus
- [S77] JackTrip LICENSE: https://github.com/jacktrip/jacktrip/blob/main/LICENSE.md
- [S78] Snapcast: https://github.com/badaix/snapcast
- [S79] Roc Toolkit: https://github.com/roc-streaming/roc-toolkit ; Roc 0.3 notes: https://gavv.github.io/articles/roc-0.3/
- [S80] VBAN spec: https://vb-audio.com/Voicemeeter/VBANProtocol_Specifications.pdf ; 2015 announcement: https://www.kvraudio.com/news-print.php?id=31956 ; PipeWire VBAN module: https://man.archlinux.org/man/extra/libpipewire/libpipewire-module-vban-send.7.en
- [S81] Shairport Sync: https://github.com/mikebrady/shairport-sync
