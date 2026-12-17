# Video pipeline feasibility: low-latency LAN desktop streaming

Research date: 2026-12-16. Scope: a closed-source, possibly commercial, cross-platform Rust application that streams desktops (often virtual displays) between LAN machines: capture, hardware encode, network, hardware decode, GPU render in a native fullscreen window. Target machines: Windows 11 with RTX 3080 (AMD and Intel must also work), MacBook Pro with Apple M5, Linux with NVIDIA, AMD or Intel. Targets: 1080p60, 1440p60, 1440p100-165, 4K60. Desktop text clarity matters.

## How to read this report

Each section separates three kinds of statement:

- **Verified**: checked against the cited source during this research. Where the source is secondary (press, forum, vendor marketing) the text says so.
- **Inference**: my reasoning from verified facts. Treat these as hypotheses for benchmarking.
- **Unverified**: I looked and could not confirm. These carry over into the open questions in section 8.

Version numbers for crates come from the crates.io API and for GitHub repositories from the GitHub API, both queried on 2026-12-16.

## Executive summary

- Zero-copy capture-to-encode exists on all three platforms through public APIs: DXGI Desktop Duplication or Windows.Graphics.Capture (D3D11 textures) on Windows, ScreenCaptureKit (IOSurface) on macOS, PipeWire DMA-BUF through the ScreenCast portal on Linux. The Linux NVIDIA Wayland path is the least reliable of these.
- Hardware encode at the target rates is within reach on the RTX 3080. NVIDIA's published single-engine figures for Ampere HEVC P1 low-latency are 943 fps at 1080p, which scales by pixel count to roughly 530 fps at 1440p and 236 fps at 4K (inference from throughput, not a latency measurement).
- Text clarity is the hard part. True 4:4:4 hardware encode exists on NVIDIA (H.264 and HEVC) and on some Intel generations, but not on AMD (AMD documents all VCN codecs as 4:2:0). On Apple, HEVC 4:4:4 encode works only through undocumented VideoToolbox profile constants, according to one July 2026 developer report with no Apple answer. A fallback that works on any 4:2:0 encoder is Microsoft's AVC444 approach (two 4:2:0 streams recombined into 4:4:4).
- Transport should be custom: UDP (or QUIC datagrams with a custom congestion controller), per-frame Reed-Solomon FEC, NACK when the round trip fits the frame budget, and reference frame invalidation through LTR on unrecoverable loss. Moonlight's code shows the FEC plus speculative RFI pattern works. QUIC datagrams are subject to QUIC's congestion controller (RFC 9221), and quinn's stock controllers are loss-based, so a custom controller is needed.
- wgpu 31 (released 2026-12-04) has the hal-level hooks needed to import decoded frames without CPU copies on DX12, Metal and Vulkan, but they are recent, unsafe, and their signatures changed in v30 and v31. Vulkan DMA-BUF import is single-plane only.
- License blockers: none if FFmpeg is built LGPL (no `--enable-gpl`, no `--enable-nonfree`, dynamic linking), since all hardware encoders and decoders in FFmpeg are in the non-GPL, non-nonfree lists. Do not ship x264/x265. Do not copy code from Sunshine/Moonlight (GPL-3.0) or RustDesk (AGPL-3.0). Codec patents are the unresolved commercial risk: HEVC Advance lists a per-copy royalty for "HEVC Software" and it is not clear whether an app that only calls OS or GPU encoders counts. This needs counsel.
- macOS has two structural risks: no public API to create a virtual display (Apple DTS confirmed this in October 2026; CGVirtualDisplay is private), and changing screen-capture consent rules (monthly re-consent since Sequoia; a separate "Remote Desktop" privacy category reported in macOS 27).

---

## 1. Capture APIs

### 1.1 Windows: DXGI Desktop Duplication (DDA) vs Windows.Graphics.Capture (WGC)

**Verified**

| Property | DXGI Desktop Duplication | Windows.Graphics.Capture |
|---|---|---|
| Output | DXGI surface (`ID3D11Texture2D` via QI). Format is always `DXGI_FORMAT_B8G8R8A8_UNORM` with `DuplicateOutput` ([MS](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api)). `DuplicateOutput1` can return the fullscreen app's original format such as R10G10B10A2, avoiding a conversion ([MS](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_5/nf-dxgi1_5-idxgioutput5-duplicateoutput1)) | `Direct3D11CaptureFrame.Surface`, with `SystemRelativeTime` as the QPC time the compositor rendered the frame ([MS](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.direct3d11captureframe)) |
| Dirty regions | `GetFrameDirtyRects` and `GetFrameMoveRects`. Moves must be applied before dirty rects. The OS may coalesce regions so they include unchanged pixels ([MS](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api)) | `DirtyRegions` and `DirtyRegionMode` on the frame and session, documented only for SDK 26100 (Windows 11 24H2) and later ([MS](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.dirtyregionmode)) |
| Cursor | Reports pointer position per frame and shape through `GetFramePointerShape`; app must draw it if the hardware overlays the pointer ([MS](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api)) | `IsCursorCaptureEnabled` (added in Windows 10 2004 / SDK 19041) ([MS](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession)). No separate shape channel documented |
| Frame rate control | Frames arrive when the desktop or pointer changes; `AcquireNextFrame` has a timeout ([MS](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutputduplication-acquirenextframe)) | `MinUpdateInterval`, documented only for SDK 26100+ ([MS](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.minupdateinterval)). OBS PR #12759 (merged 2026-11-28) describes WGC as capped at 60 fps by default pacing and sets `MinUpdateInterval` on 26100+ to lift it ([OBS](https://github.com/obsproject/obs-studio/pull/12759)). One developer reported that the default of 0 gave about 50 fps for 144 fps content while 1 ms gave 144 fps; Microsoft's maintainer could not reproduce it ([GitHub](https://github.com/robmikh/Win32CaptureSample/issues/82)) |
| Invalidation | `DXGI_ERROR_ACCESS_LOST` on desktop switch, mode change, or switching to or from a fullscreen app; app must recreate the duplication ([MS](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutputduplication-acquirenextframe)) | Not researched in depth |
| Secure desktop (UAC, lock screen) | "only an application that runs at LOCAL_SYSTEM can access the secure desktop" (`E_ACCESSDENIED` otherwise) ([MS](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutput1-duplicateoutput)) | Unverified |
| Limits | Default maximum of four concurrent duplicating processes per session; the D3D device must be created on the adapter the output is connected to ([MS](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutput1-duplicateoutput)) | Capture border controlled by `IsBorderRequired` ([MS](https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession)) |
| Protected content | `SetWindowDisplayAffinity(WDA_MONITOR)` returns black in captures; `WDA_EXCLUDEFROMCAPTURE` (Windows 10 2004+) removes the window; Microsoft says affinity is not a DRM guarantee ([MS](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowdisplayaffinity), [Windows blog](https://blogs.windows.com/windowsdeveloper/2019/09/16/new-ways-to-do-screen-capture/)) | Same affinity rules apply. A secondary FAQ says both APIs return black for DRM video ([sageinfinity](https://sageinfinity.github.io/docs/FAQ/dxgiwgc)) |

- Sunshine exposes both (`ddx` and `wgc`) as capture options ([Sunshine config](https://docs.lizardbyte.dev/projects/sunshine/latest/md_docs_2configuration.html)).
- The Win32CaptureSample author reported a Desktop Duplication behavior change in 24H2 that hurt performance (referenced as issue #83; I did not read the details) ([GitHub](https://github.com/robmikh/Win32CaptureSample/issues/82)).
- I found no published measurement comparing DDA and WGC latency. Secondary sources call DDA the lowest-latency method for full monitors and WGC the choice for single windows ([deepwiki on Sunshine](https://deepwiki.com/qiin2333/foundation-sunshine/4.1.1-windows-capture-methods)).

**Virtual displays on Windows (verified)**: the Indirect Display Driver model (IddCx) is a public, user-mode UMDF driver model meant for "virtual monitors" and "remote display", and IddCx hands the driver the desktop image in a DirectX surface. Microsoft ships a sample ([MS](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/indirect-display-driver-model-overview)). Distribution needs a signed driver: attestation signing requires an EV certificate and Partner Center submission, and attestation-signed drivers cannot go to Windows Update for retail audiences ([MS](https://learn.microsoft.com/windows-hardware/drivers/dashboard/code-signing-attestation)). An actively maintained open-source IddCx driver exists under MIT ([VirtualDrivers/Virtual-Display-Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver), license from GitHub API).

**Inference**

- Use DDA as the primary Windows capture path for full-display streaming. It gives move and dirty rects, a separate cursor shape channel (useful for drawing the cursor locally on the client at display rate), works with IddCx virtual monitors as ordinary outputs, and can reach the secure desktop when running as a LOCAL_SYSTEM service. Keep WGC as a fallback (and for per-window capture) with `MinUpdateInterval` set on 26100+.
- On laptops where the panel is wired to the iGPU but NVENC lives on the dGPU, DDA must use the iGPU device and the frame must cross adapters. Benchmark that copy.

### 1.2 macOS: ScreenCaptureKit (SCK)

**Verified**

- `SCStreamConfiguration` is available from macOS 12.3 ([Apple](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration)).
- Each output frame carries an IOSurface plus per-frame metadata including dirty rects, content rect and scale ([WWDC22 10155](https://developer.apple.com/videos/play/wwdc2022/10155/), [SCStreamFrameInfo](https://developer.apple.com/documentation/screencapturekit/scstreamframeinfo)). Apple said a constantly updating source on a 120 Hz display can produce up to 120 fps ([WWDC22 10155](https://developer.apple.com/videos/play/wwdc2022/10155/)).
- `minimumFrameInterval` defaults to 0, meaning the maximum supported frame rate ([Apple](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/minimumframeinterval)). `queueDepth` defaults to its minimum of 3 and should not exceed 8 ([Apple](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/queuedepth)). `pixelFormat`, `showsCursor`, `colorSpaceName` and `captureDynamicRange` are configurable ([Apple](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration)).
- Consent: macOS Sequoia (15) moved from a planned weekly re-consent prompt to a monthly one during the betas; developers reported that SCK apps also get it ([9to5Mac](https://9to5mac.com/2024/08/14/macos-sequoia-screen-recording-prompt-monthly/), [TidBITS](https://tidbits.com/2024/08/19/apple-reduces-excessive-sequoia-permission-requests-shifts-to-monthly)).
- `com.apple.developer.persistent-content-capture` (macOS 14.4+) is "for a Virtual Network Computing (VNC) app [that] needs persistent access to screen capture" and requires Apple's request form ([Apple](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.persistent-content-capture)).
- macOS 27 beta 4 shows a "Remote Desktop" entry in Privacy & Security separate from "Screen & System Audio Recording"; `CGPreflightScreenCaptureAccess()` ignores it; an Apple DTS engineer confirmed there is no API to query that privilege silently (August 2026) ([Apple forums 841530](https://developer.apple.com/forums/thread/841530)). A remote-support vendor says the new model began with macOS 15, does not expire monthly, and resets on OS upgrades ([N-able, secondary](https://documentation.n-able.com/takecontrol/userguide/Content/Allow-remote-control-MacOS.htm)).
- On macOS 26.1 plain executables (no app bundle) still prompted but did not appear in the Screen Recording pane ([Apple forums 807898](https://developer.apple.com/forums/thread/807898)). Ship the host as a signed app bundle.
- Virtual displays: Apple DTS (October 2026): "the macOS SDK headers don't declare `CGVirtualDisplay`... There's also no documented macOS API or entitlement that lets an app create an additional display in the current login session" ([Apple forums 853218](https://developer.apple.com/forums/thread/853218)). BetterDisplay, DeskPad and similar tools use the private API ([go-macos/virtualdisplay](https://pkg.go.dev/github.com/go-macos/virtualdisplay)).
- Sunshine's December 2026 prerelease adds an SCK + VideoToolbox macOS host with HDR10 ([Sunshine releases](https://github.com/LizardByte/Sunshine/releases)).

**Unverified**

- Whether the persistent-content-capture entitlement suppresses the monthly prompt, and whether it covers the macOS 27 "Remote Desktop" category. The forum poster who holds the entitlement asked; nobody answered.
- Whether `SCContentSharingPicker` avoids the monthly prompt. Forum and press claims conflict ([TidBITS comments](https://tidbits.com/2024/08/19/apple-reduces-excessive-sequoia-permission-requests-shifts-to-monthly), [MacRumors forum](https://forums.macrumors.com/threads/apple-tweaks-screen-recording-app-permissions-to-decrease-popup-frequency-in-macos-sequoia-15-1.2439469/page-2)), and the picker does not fit unattended host use anyway.
- Whether SCK captures a `CGVirtualDisplay` display like any other `SCDisplay`. Tools that combine the two exist ([go-macos/virtualdisplay](https://pkg.go.dev/github.com/go-macos/virtualdisplay)), but I did not confirm frame rate limits on virtual displays.

**Inference**

- SCK to VideoToolbox is zero-copy (IOSurface-backed `CVPixelBuffer` into `VTCompressionSession`). Request `420v`/`420f` output when encoding 4:2:0 so SCK does the color conversion, or BGRA for 4:4:4 experiments.
- Set `queueDepth` to the minimum and release sample buffers promptly. Each queued frame is a frame of potential delay.
- Virtual display creation on macOS is a product risk: it depends on a private API that a macOS update can break, and it rules out the Mac App Store.

### 1.3 Linux

**Verified**

- The ScreenCast portal (interface version 6) exposes source types MONITOR (1), WINDOW (2) and VIRTUAL (4), cursor modes Hidden (1), Embedded (2) and Metadata (4), `persist_mode` 0/1/2 and single-use restore tokens (version 4+). `OpenPipeWireRemote()` returns an fd for `pw_context_connect_fd` ([portal docs](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html)).
- PipeWire negotiates DMA-BUF by listing formats with modifiers first; explicit sync needs extra fds and a sync-timeline metadata block ([PipeWire](https://docs.pipewire.org/page_dma_buf.html)). Sunshine's source notes explicit sync arrived in PipeWire 1.2 ([Sunshine source](https://docs.lizardbyte.dev/projects/sunshine/master/pipewire_8cpp_source.html)), and its December 2026 prerelease adds explicit-sync DMA-BUF capture ([Sunshine releases](https://github.com/LizardByte/Sunshine/releases)).
- NVIDIA's driver README says explicit sync needs kernel 6.8.x or newer ([NVIDIA](https://download.nvidia.com/XFree86/Linux-x86_64/595.80/README/wayland-issues.html)). Early-2026 reports still describe flicker and stale frames with PipeWire capture on NVIDIA under GNOME and KDE ([Arch forums](https://bbs.archlinux.org/viewtopic.php?id=311914), [KDE bug 514179](https://bugs.kde.org/show_bug.cgi?id=514179)).
- Virtual monitors: Mutter has a `RecordVirtual` method on its private `org.gnome.Mutter.ScreenCast` interface ([Debian sources](https://sources.debian.org/src/mutter/49.4-1/data/dbus-interfaces/org.gnome.Mutter.ScreenCast.xml)); a KDE bug says xdg-desktop-portal-kde hardcodes virtual screens to 1920x1080 ([KDE bug 485850](https://bugs.kde.org/show_bug.cgi?id=485850)).
- KMS capture "Requires either DRM master or CAP_SYS_ADMIN" ([FFmpeg devices](https://ffmpeg.org/ffmpeg-devices.html)). Sunshine still ships KMS capture and in December 2026 added vblank-paced KMS capture ([Sunshine releases](https://github.com/LizardByte/Sunshine/releases)).
- Sunshine added XDG portal/PipeWire and KWin direct screencast capture plus Vulkan encoding in v2026.516 (May 2026) ([GamingOnLinux](https://www.gamingonlinux.com/2026/05/sunshine-game-streaming-tool-adds-vulkan-encoding-plus-xdg-pipewire-and-kwin-direct-screencast-capture/)).

**Inference**

- Primary path: portal + PipeWire with DMA-BUF and metadata cursor mode, `persist_mode = 2` so the user consents once.
- Fallbacks: KMS capture through a small privileged helper holding `CAP_SYS_ADMIN` (useful for headless or virtual outputs and the login screen, at the cost of a security-sensitive install step); X11 via XShm or XComposite for X11 sessions. X11 capture copies through system memory unless you use GL/EGL texture-from-pixmap tricks; I did not research X11 in depth.
- Linux virtual displays depend on the compositor (GNOME private API, KDE with limits, wlroots headless outputs). There is no single portable route.

---

## 2. Hardware encode and decode

### 2.1 NVIDIA NVENC / NVDEC

**Verified**

- Video Codec SDK 13.1 needs driver 610+ on Windows and Linux, supports Turing through Blackwell, and limits GeForce GPUs to 12 simultaneous encode sessions ([SDK 13.1 readme](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/read-me/index.html)). SDK 13.0 needed 570+ (search summary of the same docs). Driver support for the old presets and rate-control modes was removed starting with driver 590 ([deprecation notices](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/deprecation-notices/index.html)).
- Capability matrix ([NVIDIA](https://developer.nvidia.com/video-encode-decode-support-matrix)):

| GeForce family | H.264 / HEVC encode | AV1 encode | 4:4:4 encode (H.264 / HEVC) | NVENC engines | HEVC 4:4:4 decode | AV1 decode |
|---|---|---|---|---|---|---|
| Turing (RTX 20 / GTX 16) | Yes | No | Yes / Yes | 1 | Yes | No |
| Ampere (RTX 30, incl. 3080) | Yes | **No** | Yes / Yes | 1 | Yes (8/10/12-bit) | Yes (8/10-bit) |
| Ada (RTX 40) | Yes | Yes | Yes / Yes | 1-2 | Yes | Yes |
| Blackwell (RTX 50) | Yes | Yes | Yes / Yes | 1-3 | not checked | Yes |

  So AV1 encode is RTX 40 and RTX 50, not RTX 30. The RTX 3080 can decode AV1 but not encode it.
- Low latency in the programming guide: tuning info "low latency" or "ultra-low latency" with presets P1-P7; CBR recommended for game streaming; async mode recommended but available only on Windows 10+ (Linux is synchronous only); intra refresh via `enableIntraRefresh`/`intraRefreshPeriod`/`intraRefreshCnt` (slice-based for H.264/HEVC, tile-based for AV1); reference invalidation via `NvEncInvalidateRefFrames` keyed by input timestamp; LTR via `enableLTR` (not with B-frames); infinite GOP; bitrate and resolution changes through `NvEncReconfigureEncoder`; D3D11, D3D12 and CUDA input surfaces; RGB input is converted with CUDA pre-processing ([NVENC guide 13.1](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/index.html)).
- Single-engine throughput at 1080p 4:2:0 8-bit ([NVENC application note 13.1](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-application-note/index.html)), Ampere measured on an RTX 3090:

| Preset / RC / tuning | H.264 Ampere | HEVC Ampere | HEVC Ada | AV1 Ada |
|---|---|---|---|---|
| P1 CBR LL | 868 fps | 943 fps | 1055 fps | 1090 fps |
| P3 CBR LL | 613 fps | 467 fps | 494 fps | 774 fps |
| P5 CBR LL | 273 fps | 307 fps | 343 fps | 512 fps |

  A single session cannot exceed one engine's throughput unless split-frame encoding is used, which arrived in SDK 12.0 on Ada for HEVC and AV1 (same source).
- The NVENC headers are MIT-licensed; FFmpeg dropped the nonfree requirement for NVENC in 2016 because "nvEncodeApi.h header is now MIT licensed" and the CUDA/NVENC libraries ship with the driver ([FFmpeg-devel 2016](https://lists.ffmpeg.org/pipermail/ffmpeg-devel/2016-April/193549.html), [nv-codec-headers](https://github.com/FFmpeg/nv-codec-headers)).
- UHQ tuning increases end-to-end latency by over 400% and the authors call it unsuitable for interactive use ([arXiv 2605.01187](https://arxiv.org/abs/2605.01187)).

**Inference**

- Dividing throughput by pixel count: Ampere HEVC P1 LL is about 530 fps at 1440p (about 1.9 ms/frame) and 236 fps at 4K (about 4.2 ms/frame); P3 LL gives about 262 fps at 1440p and 117 fps at 4K. 1440p165 and 4K60 look feasible on one RTX 3080 engine at P1-P3. These figures are throughput, not latency, and are for 4:2:0. 4:4:4 throughput is not published; measure it.

### 2.2 AMD AMF

**Verified**

- AMF headers are MIT ([LICENSE.txt](https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/AMF/master/LICENSE.txt)). AMF 1.5.3 requires Adrenalin 26.9.2; Windows 10/11 and listed Linux distributions are supported ([AMF repo](https://github.com/GPUOpen-LibrariesAndSDKs/AMF)).
- Encode by VCN generation: VCN 3.x (RDNA2: Navi21-24) H.264 and HEVC, no AV1; VCN 4.0 (Navi31-33) and VCN 5.0 (Navi44/48) add AV1 8/10-bit. "All codecs are 4:2:0" ([AMF wiki](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/wiki/GPU-and-APU-HW-Features-and-Support)). AMF 1.5.0 added 4:4:4/4:2:2 to VideoConverter only, not encode ([AMF repo](https://github.com/GPUOpen-LibrariesAndSDKs/AMF)).
- FFmpeg's AMF wrapper exposes an ultra-low-latency usage and intra refresh in macroblocks per slot ([AMF wiki](https://github.com/GPUOpen-LibrariesAndSDKs/AMF/wiki/Recommended-FFmpeg-Encoder-Settings)). Sunshine defaults to `amd_usage = ultralowlatency` and `amd_rc = vbr_latency` ([Sunshine config](https://docs.lizardbyte.dev/projects/sunshine/latest/md_docs_2configuration.html)).

**Inference**: AMD hosts cannot produce native 4:4:4. For text, use more bitrate at 4:2:0, or the AVC444-style two-stream packing in section 2.7.

### 2.3 Intel QSV / oneVPL

**Verified**

- libvpl is MIT; supported platforms include Lunar Lake ([intel/libvpl](https://github.com/intel/libvpl)). One forum post shows the runtime reporting an Intel EULA, so the runtime may not be MIT (single report) ([Intel community](https://community.intel.com/t5/Media-Intel-Video-Processing/Unable-to-Initialize-HEVC-decoder-on-Intel-Core-Ultra-7/m-p/1709910)).
- Intel feature tables list HEVC 8-bit (AYUV) and 10-bit (Y410) 4:4:4 encode for some generations ([Intel](https://www.intel.com/content/www/us/en/docs/onevpl/developer-reference-media-intel-hardware/1-1/features-and-formats.html)). I could not map rows to Arc generations from the page.
- Sunshine implemented 4:4:4 encode for Intel and NVIDIA on Windows in v2025.118.151840 ([newreleases mirror of Sunshine notes](https://newreleases.io/project/github/LizardByte/Sunshine/release/v2025.118.151840)).

### 2.4 Apple VideoToolbox (M-series, M5)

**Verified**

- M5 Pro / M5 Max Media Engine: "hardware-accelerated H.264 and HEVC, AV1 decode, and ProRes encode and decode" ([Apple newsroom, March 2026](https://www.apple.com/newsroom/2026/03/apple-debuts-m5-pro-and-m5-max-to-supercharge-the-most-demanding-pro-workflows/)). A press table lists AV1 decode for base M5 ([CG Channel, secondary](https://www.cgchannel.com/2025/10/apple-unveils-its-new-m5-chip/)). Apple lists no AV1 encode.
- `kVTVideoEncoderSpecification_EnableLowLatencyRateControl` (macOS 11.3+) enforces infinite GOP, no B-frames or lookahead, temporal layers ([Apple](https://developer.apple.com/documentation/videotoolbox/kvtvideoencoderspecification_enablelowlatencyratecontrol)). WWDC21 introduced it for H.264 ([WWDC21 10158](https://developer.apple.com/videos/play/wwdc2021/10158/)). Apple's macOS 26 sample "Encoding video for low-latency conferencing" uses it with both H.264 and HEVC (Main, Main10) ([Apple](https://developer.apple.com/documentation/videotoolbox/encoding-video-for-low-latency-conferencing)). In 2023 FFmpeg developers saw HEVC low-latency session creation fail with -12902 on their machine ([FFmpeg-devel](https://ffmpeg.org/pipermail/ffmpeg-devel/2023-September/313753.html)).
- VBR is documented as incompatible with low-latency rate control; CBR is "not supported in all operating modes" (Apple DTS, September 2025) ([Apple forums 799459](https://developer.apple.com/forums/thread/799459)).
- LTR: `kVTCompressionPropertyKey_EnableLTR` (macOS 12+), with `kVTEncodeFrameOptionKey_AcknowledgedLTRTokens` and `kVTEncodeFrameOptionKey_ForceLTRRefresh` ([Apple](https://developer.apple.com/documentation/videotoolbox/kvtcompressionpropertykey_enableltr)). This is the VideoToolbox building block for reference frame invalidation.
- 4:4:4: a July 2026 forum post reports that `kVTProfileLevel_HEVC_Main444_AutoLevel`, `kVTProfileLevel_HEVC_Main44410_AutoLevel` and `kVTProfileLevel_H264_High444Predictive_AutoLevel` appear in `VTSessionCopySupportedPropertyDictionary`, are absent from headers, and "do seem to work OK" on macOS with Xcode 26.4. No reply from Apple ([Apple forums 837412](https://developer.apple.com/forums/thread/837412)).
- A Chromium guide states Apple Silicon decodes HEVC RExt 8-10 bit 4:0:0/4:2:0/4:2:2/4:4:4 in hardware ([GitHub, secondary](https://github.com/StaZhu/enable-chromium-hevc-hardware-decoding)).
- Moonlight added AV1 hardware decoding on macOS for M3 and later ([moonlight-qt releases](https://github.com/moonlight-stream/moonlight-qt/releases)).

**Inference**: the Mac can be both host (SCK → VT HEVC/H.264 low latency) and client (VT decode of H.264/HEVC/AV1). HEVC 4:4:4 on the Mac is plausible for decode and possible but undocumented for encode. Plan for 4:2:0 as the supported Mac-host path.

### 2.5 Linux: VA-API and Vulkan Video

**Verified**

- `nvidia-vaapi-driver` translates VA-API decode to NVDEC and does not support encode ([pop-os fork README](https://github.com/pop-os/nvidia-vaapi-driver), [Debian wiki](https://wiki.debian.org/HardwareVideoAcceleration)).
- Vulkan Video: H.264/H.265 encode extensions first appear in SDK 1.3.275 and AV1 encode in 1.3.302 ([Igalia status](https://blogs.igalia.com/vjaquez/vulkan-video-status/)). RADV gained H.264/H.265 encode ([Phoronix](https://Phoronix.com/news/RADV-Vulkan-VIdeo-H265-H264)). Intel ANV disabled encode on newer hardware in February 2026 for insufficient testing ([Phoronix](https://phoronix.com/news/intel-vulkan-video-disable-new)), and AV1 encode for DG2/Alchemist merged for Mesa 26.3-devel ([Phoronix](https://phoronix.com/news/Intel-DG2-Vulkan-Video-AV1)).
- Sunshine ships Vulkan encoding on Linux and enabled it for wlroots capture in December 2026 ([Sunshine releases](https://github.com/LizardByte/Sunshine/releases)). Sunshine also gained hardware 4:4:4 and HDR encode on NVIDIA Linux through CUDA/CUDA-GL paths in v2026.906 (same source).

**Inference**: on Linux, use VA-API for AMD and Intel encode and decode today, NVENC/NVDEC through CUDA on NVIDIA, and treat Vulkan Video as the future single path once driver coverage settles.

### 2.6 Windows Media Foundation and D3D12 Video

**Verified**

- `CODECAPI_AVLowLatencyMode` exists for MF encoders and decoders and "might also reduce the decoding or encoding quality" ([MS](https://learn.microsoft.com/en-us/windows/win32/medfound/codecapi-avlowlatencymode)). One developer reported that NVENC and Quick Sync MFTs ignored low-latency settings and latency crept up ([NVIDIA forums, anecdotal](https://forums.developer.nvidia.com/t/nvenc-h-264-encoder-mft-latency-increases-when-framerate-is-limited/63930)).
- Chrome 158 (blog dated 2026-12-11) moved Windows hardware encoding to the D3D12 video encode API on Windows 11 24H2 (26100.2033+) for Intel Gen11 through Xe3 and NVIDIA; AMD and Qualcomm stay on MF for now. Profiles include H.264 High, HEVC Main/Main10/Main 4:4:4 10 and AV1 Main/High (4:4:4) where the GPU supports them. The stated reason is control: with D3D12 the app owns reference management, rate control and headers ([Chrome blog](https://developer.chrome.com/blog/d3d12-video-encoding)).

**Inference**: MF is a last-resort Windows fallback. D3D12 video encode is a credible vendor-neutral Windows path (FFmpeg has `d3d12va` encoders), but you then own rate control and reference management, which is real work.

### 2.7 Codec choices for desktop text

**Verified**

- Moonlight introduced YUV 4:4:4 "for improved text clarity during remote desktop usage" ([moonlight-qt v6.1.0](https://github.com/moonlight-stream/moonlight-qt/releases/tag/v6.1.0)).
- Microsoft's RDP AVC444 encodes one 4:4:4 frame as two YUV420 H.264 subframes (main/luma view and auxiliary/chroma view) that the client recombines; AVC444v2 changes the recombination ([MS-RDPEGFX 3.3.8.3.2](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/8131c1bc-1af8-4907-a05a-f72f4581160f)).
- PyroWave is an intra-only DWT (CDF 9/7) codec in Vulkan compute, 4:2:0 and 4:4:4, under 0.1 ms encode/decode at 1080p and under 0.2 ms at 4K, targeting about 200+ Mbit/s on Ethernet; MIT ([README](https://raw.githubusercontent.com/Themaister/pyrowave/master/README.md), [repo](https://github.com/Themaister/pyrowave)). Its author finds artifacts hard to see above 200 Mbit/s at 1080p60 (about 1.5 bpp) ([blog](https://themaister.net/blog/2025/06/16/i-designed-my-own-ridiculously-fast-game-streaming-video-codec-pyrowave/)). Valve added it to the Steam client beta as an opt-in Remote Play codec on 2026-09-21 for Windows, macOS and Linux ([GamingOnLinux](https://www.gamingonlinux.com/2026/09/steam-beta-adds-experimental-new-pyrowave-video-codec-for-remote-play/page=1/)); press reports at least 100 Mbit/s needed ([TweakTown](https://www.tweaktown.com/news/113725/steam-remote-play-gets-new-diy-pyrowave-codec-made-by-one-person-for-high-bandwidth-low-latency-game-streaming/index.html)).

**Inference**

| Choice | Text clarity | Hardware coverage | Notes |
|---|---|---|---|
| H.264 4:2:0 | Worst for colored and subpixel-rendered text | Everything, including all decoders | Safe fallback |
| HEVC 4:2:0 | Better efficiency, same chroma loss | All target GPUs and Apple | Default for most links |
| AV1 4:2:0 | Best efficiency of the three | Encode: RTX 40/50, RDNA3+, Arc; **not RTX 3080, not Apple** | Decode is widespread (RTX 30+, M3+) |
| HEVC 4:4:4 (RExt) | Native full chroma | Encode: NVIDIA Turing+, some Intel; not AMD; Apple undocumented. Decode: NVIDIA (Turing+), Apple (secondary source) | Best "text mode" where available |
| AV1 High 4:4:4 | Native full chroma | Chrome lists it under D3D12 where the GPU supports it; coverage unclear | Unverified on target GPUs |
| AVC444-style packing (two 4:2:0 streams) | Near 4:4:4 | Any 4:2:0 encoder and decoder | Roughly double the encode/decode work; client recombination shader; see patent open question |
| Intra-only wavelet (PyroWave-like) | High at high bitrate, 4:4:4 available | Vulkan compute, any vendor | ~1.5 bpp means ~900 Mbit/s at 1440p165: needs 2.5GbE or faster; no motion compensation |

- 4:2:0 halves chroma resolution both ways, so one-pixel colored strokes and subpixel antialiasing smear. Text on a static desktop also benefits from P-frames: unchanged regions cost almost nothing, so a static page converges to high quality after a few frames. Scrolling is the worst case.
- Error recovery: prefer infinite GOP plus RFI (NVENC `NvEncInvalidateRefFrames`, VideoToolbox LTR acknowledgements, D3D12 explicit reference control) over periodic IDR, which causes bitrate spikes and visible pulsing. Keep intra refresh as the recovery path where RFI is unavailable (AMF intra refresh, NVENC intra refresh). Moonlight's client sends speculative RFI requests when FEC cannot recover a frame ([moonlight-common-c](https://raw.githubusercontent.com/moonlight-stream/moonlight-common-c/master/src/RtpVideoQueue.c)).

---

## 3. Rust options

### 3.1 Crates (crates.io API, 2026-12-16)

| Crate | Version | Last update | License | Notes |
|---|---|---|---|---|
| ffmpeg-next / ffmpeg-sys-next | 9.1.0 / 9.1.1 | 2026-11-11 | WTFPL | README: "currently in maintenance mode"; supports FFmpeg 3.4 to 8.0 per README ([repo](https://github.com/zmwangx/rust-ffmpeg)) |
| ffmpeg-the-third | 6.0.0+ffmpeg-9.0 | 2026-08-09 | WTFPL | Fork tracking FFmpeg 9.0 |
| rsmpeg / rusty_ffmpeg | 0.18.0+ffmpeg.8.0 / 0.17.0+ffmpeg.8.1 | 2025-08-24 / 2026-04-10 | MIT | Static or dynamic linking via env vars ([repo](https://github.com/larksuite/rsmpeg)) |
| nvidia-video-codec-sdk | 0.4.0 | 2025-09-15 | MIT | Binds SDK 12.1.14, not 13.x ([repo](https://github.com/ViliamVadocz/nvidia-video-codec-sdk)); small user base |
| cudarc | 0.19.10 | 2026-09-24 | MIT OR Apache-2.0 | CUDA driver API, useful for CUDA interop with NVENC/NVDEC |
| objc2-video-toolbox, objc2-screen-capture-kit, objc2-core-video, objc2-io-surface, objc2-metal | 0.3.2 | 2025-10-04 | Zlib OR Apache-2.0 OR MIT | Generated Apple framework bindings |
| screencapturekit | 12.0.2 | 2026-12-10 | MIT OR Apache-2.0 | Higher-level SCK wrapper |
| windows | 0.101.0 | 2026-11-30 | MIT OR Apache-2.0 | D3D11/D3D12/DXGI/WGC/MF bindings |
| windows-capture | 2.0.1 | 2026-08-08 | MIT | WGC and DXGI capture wrapper |
| ashpd / pipewire | 0.14.3 / 0.10.1 | 2026-11-21 / 2026-08-19 | MIT | Portal and PipeWire bindings |
| gstreamer (bindings) | 0.25.4 | 2026-09-21 | MIT OR Apache-2.0 | Bindings only; GStreamer itself is LGPL |
| openh264 | 0.9.10 | 2026-11-10 | BSD-2-Clause | Default feature compiles bundled source; `libloading` loads a user-supplied library ([repo](https://github.com/ralfbiedert/openh264-rs)) |
| rav1e | 0.8.1 | 2025-06-16 | BSD-2-Clause | Software AV1 encoder |
| dav1d (bindings) | 0.12.1 | 2026-11-28 | MIT | Upstream dav1d is BSD-2-Clause ([COPYING](https://github.com/videolan/dav1d/blob/master/COPYING)) |
| gpu-video (renamed from vk-video) | 0.5.0 | 2026-11-10 | MIT | Vulkan Video with wgpu integration: H.264 decode and encode, HEVC encode, no AV1; depends on wgpu ^30 ([docs.rs](https://docs.rs/crate/gpu-video/latest)) |
| cros-libva | 0.0.13 | 2024-12-06 | BSD-3-Clause | VA-API bindings |
| ash | 0.38.0+1.3.281 | 2024-04-01 | MIT OR Apache-2.0 | Raw Vulkan |
| wgpu / wgpu-hal | 31.0.1 | 2026-12-05 | MIT OR Apache-2.0 | See section 6 |
| quinn | 0.11.12 | 2026-09-14 | MIT OR Apache-2.0 | QUIC with datagrams |
| str0m / webrtc | 0.26.0 / 0.21.4 | 2026-11-22 / 2026-12-14 | MIT OR Apache-2.0 | WebRTC stacks, for reference or browser clients |
| reed-solomon-simd | 3.1.0 | 2025-10-14 | MIT AND BSD-3-Clause | Fast RS erasure coding |
| reed-solomon-erasure | 6.0.0 | 2022-09-23 | MIT | Older, unmaintained-looking |
| raptorq | 2.0.2 | 2026-11-19 | Apache-2.0 | Fountain code alternative |

### 3.2 FFmpeg licensing for a closed-source app

**Verified**

- FFmpeg is LGPL 2.1+, but "if [GPL] parts get used the GPL applies to all of FFmpeg". The compliance checklist for proprietary use: build without `--enable-gpl` and `--enable-nonfree`, link dynamically (DLLs on Windows), distribute the exact FFmpeg source matching your binaries, avoid GPL libraries such as libx264, and follow the notice and EULA items ([FFmpeg legal](https://ffmpeg.org/legal.html)).
- In FFmpeg's `configure` on master: the GPL external-library list includes libx264 and libx265; the nonfree lists are `decklink`, `libfdk_aac`, `libfdk_xhe_aac`, `libmpeghdec` and the hwaccel items `cuda_nvcc`, `cuda_sdk`. The autodetected hwaccel list (neither GPL nor nonfree) includes `amf`, `cuda`, `cuvid`, `d3d11va`, `d3d12va`, `dxva2`, `ffnvcodec`, `nvdec`, `nvenc`, `vaapi`, `videotoolbox` and `vulkan`; `libvpl` is in the plain hwaccel list ([FFmpeg configure](https://github.com/FFmpeg/FFmpeg/blob/master/configure)).
- Current FFmpeg releases: 9.1 "Gauss" (2026-11-20), 9.0.3, 8.1.4, 8.0.4, 7.1.6 ([FFmpeg download](https://ffmpeg.org/download.html)).
- FFmpeg's own page says on patents: "We do not know, we are not lawyers" ([FFmpeg legal](https://ffmpeg.org/legal.html)).

**Inference**: an LGPL FFmpeg build with only hardware codecs plus dav1d is compatible with a closed-source app under the checklist. FFmpeg's value here is mainly decode (hwaccel plumbing, bitstream parsing) and as a cross-vendor encoder shim; for the lowest latency you will want direct SDK control over RFI, intra refresh and reconfiguration on the host side anyway.

### 3.3 Direct SDK and other codec libraries

**Verified**

- GStreamer core packages are LGPL and GPL-dependent plugins live in "ugly"; closed-source apps must avoid GPL-linked plugins ([GStreamer licensing FAQ](https://gstreamer.freedesktop.org/documentation/frequently-asked-questions/licensing.html)).
- OpenH264: source is BSD-2 ([cisco/openh264 LICENSE](https://github.com/cisco/openh264/blob/master/LICENSE)). Cisco's patent coverage applies to the Cisco binary only if it is "separately downloaded to an end user's device", the end user can enable and disable it, the app displays "OpenH264 Video Codec provided by Cisco Systems, Inc." and reproduces the license text; coverage is limited to "THE PERSONAL USE OF A CONSUMER OR OTHER USES IN WHICH IT DOES NOT RECEIVE REMUNERATION" ([Cisco binary license](https://www.openh264.org/BINARY_LICENSE.txt)). The `openh264` crate's default feature compiles the bundled source, which gets no Cisco patent coverage.
- rav1e: BSD-2-Clause plus the AOM Patent License 1.0 ([LICENSE](https://github.com/xiph/rav1e/blob/master/LICENSE), [PATENTS](https://github.com/xiph/rav1e/blob/master/PATENTS)). dav1d: BSD-2-Clause. SVT-AV1: BSD 3-Clause Clear, which states "NO EXPRESS OR IMPLIED LICENSES TO ANY PARTY'S PATENT RIGHTS ARE GRANTED BY THIS LICENSE" ([SVT-AV1 LICENSE.md](https://gitlab.com/AOMediaCodec/SVT-AV1/-/blob/master/LICENSE.md)).
- AMF headers MIT, libvpl MIT, NVENC headers MIT (sections 2.1 to 2.3).

**Inference**: software codecs are fallbacks only; none of them meets the latency and bitrate targets at 1440p165 on a laptop CPU. Use OpenH264 only through the Cisco runtime download if you need a software H.264 fallback, and note the "no remuneration" clause needs counsel for a commercial product.

---

## 4. Transport

### 4.1 Options

**Verified**

- RFC 9221 QUIC DATAGRAM frames are not retransmitted, are ack-eliciting, have no flow control, and "employ the QUIC connection's congestion controller"; the sender must delay or drop when the controller says no ([RFC 9221](https://www.rfc-editor.org/rfc/rfc9221.html)).
- quinn: `send_datagram` may discard older unsent datagrams; `max_datagram_size` can change with path MTU ([docs.rs](https://docs.rs/quinn/0.11.12/quinn/struct.Connection.html)). quinn-proto ships Cubic, NewReno and an "Experimental!" BBR, plus a `Controller` trait for custom controllers ([docs.rs](https://docs.rs/quinn-proto/latest/quinn_proto/congestion/index.html)). GStreamer's quinn sink hit "datagram too large" with video until it checked `max_datagram_size` ([gst-plugins-rs #561](https://gitlab.freedesktop.org/gstreamer/gst-plugins-rs/-/issues/561)).
- RTP over QUIC (RoQ) is an IETF draft that leaves congestion control to QUIC and rate adaptation to the application; the -14 revision page shows it expired ([datatracker](https://datatracker.ietf.org/doc/draft-ietf-avtcore-rtp-over-quic/)).
- Congestion control for real-time media: SCReAMv2 is a ccwg working group draft (-01, 2026-07-06, intended Experimental, obsoletes RFC 8298, adds L4S support) ([datatracker](https://datatracker.ietf.org/doc/draft-ietf-ccwg-rfc8298bis-screamv2/)). The GCC draft (draft-ietf-rmcat-gcc-02, July 2016) expired and never became an RFC; it describes delay-based and loss-based controllers using transport-wide feedback ([datatracker](https://datatracker.ietf.org/doc/draft-ietf-rmcat-gcc/)).

### 4.2 How existing systems do it (study only)

| System | License | Video transport (verified facts) |
|---|---|---|
| Sunshine + Moonlight | GPL-3.0 (both; GitHub API) | Video in RTP over UDP with Reed-Solomon FEC per frame (parity = ceil(data × fec% / 100)); speculative RFI when missing packets exceed parity; frames can span multiple FEC blocks ([RtpVideoQueue.c](https://raw.githubusercontent.com/moonlight-stream/moonlight-common-c/master/src/RtpVideoQueue.c)). Control uses a bundled, modified ENet ([moonlight-common-c](https://github.com/moonlight-stream/moonlight-common-c)). Sunshine `fec_percentage` default 20, can be 0 since late 2026; single-frame VBV setting `nvenc_vbv_increase` ([config](https://docs.lizardbyte.dev/projects/sunshine/latest/md_docs_2configuration.html), [releases](https://github.com/LizardByte/Sunshine/releases)). Moonlight allows up to 500 Mbps (unofficial) ([v6.1.0](https://github.com/moonlight-stream/moonlight-qt/releases/tag/v6.1.0)) |
| Parsec | Proprietary | "BUD" protocol on UDP with DTLS 1.2, reliability semantics and a custom congestion control; claims 7 ms added latency on a LAN test setup ([Parsec technology](https://parsec.app/technology), [Parsec blog](https://parsec.app/blog/a-networking-protocol-built-for-the-lowest-latency-interactive-game-streaming-1fd5a03a6007)) |
| Steam Remote Play | Proprietary | Valve documents ports only: UDP 27031 and 27036, TCP 27036 and 27037 ([Steam support](https://help.steampowered.com/en/faqs/view/3E3D-BE6B-787D-A5D2)). PyroWave option since 2026-09 (section 2.7) |
| NVIDIA GameStream | Proprietary | Discontinued; removal rolled out from mid-February 2023 ([PC Gamer](https://pcgamer.com/nvidia-is-canning-gamestream-after-nine-years-and-users-are-pissed)) |
| RustDesk | AGPL-3.0 (GitHub API) | Software VP8/VP9/AV1 and hardware H.264/H.265 ([RustDesk blog](https://rustdesk.com/blog/rustdesk-vs-vnc)); direct connection with relay fallback. Video transport details unverified |
| WebRTC | BSD (libwebrtc) | RTP/SRTP with GCC-style delay-based congestion control and transport-wide feedback ([GCC draft](https://datatracker.ietf.org/doc/draft-ietf-rmcat-gcc/)) |

### 4.3 Inference: recommended transport design

- Plain UDP with your own framing, or QUIC datagrams with a custom quinn `Controller`. QUIC gives TLS 1.3, connection migration and a reliable stream for control and input in one socket. The catch is RFC 9221: datagrams go through the congestion controller, and Cubic/NewReno will cut the window on random Wi-Fi loss. A custom controller that paces at the encoder's target rate and reacts to queuing delay is required either way. A custom UDP protocol with DTLS or a Noise handshake is equally valid and keeps you in control of pacing.
- Packetize each encoded frame into MTU-sized packets (check `max_datagram_size`), pace them across a fraction of the frame interval rather than bursting a 300 KB IDR at line rate into a switch buffer.
- Loss recovery, cheapest first: on wired LAN the RTT is far below a 6 ms frame interval, so NACK retransmission of a few packets fits inside the deadline. On Wi-Fi, add per-frame Reed-Solomon FEC (adaptive, 0-20%). When a frame is unrecoverable, request RFI (LTR) and fall back to intra refresh, then IDR as last resort.
- Rate control: delay-gradient based (GCC-like or SCReAMv2) driving `NvEncReconfigureEncoder` and equivalents. On wired LAN the controller will sit at the configured cap most of the time; its job is handling Wi-Fi and contention.
- Cap per-frame size with single-frame VBV (CBR, VBV ≈ one frame) so bursts are bounded; Sunshine's configuration shows this approach.

---

## 5. Latency budgets and bandwidth

### 5.1 Published measurements (verified, with caveats)

- Parsec: "adds only 7 milliseconds of latency" on a LAN Ethernet test setup (vendor claim, no breakdown) ([Parsec](https://parsec.app/technology)).
- TechSpot found Moonlight "occasionally running in the 18-20 ms range" against Steam Remote Play (secondary review; methodology not checked) ([TechSpot](https://www.techspot.com/article/2198-steam-remote-play-vs-moonlight/)).
- A 2025 camera-timecode study of hardware encoders through OBS → WHIP → browser WHEP measured 5-9 frames at 60 fps (83-150 ms) in low-latency modes, NVIDIA RTX 5070 Ti at 6-7 frames ([arXiv 2511.18688](https://arxiv.org/html/2511.18688v2)). This shows that generic WebRTC/browser pipelines, not the encoder, dominate latency. It is not representative of a purpose-built pipeline.
- I found no rigorous, independent glass-to-glass study of LAN desktop streaming at 1440p or above with a breakdown per stage. That has to come from your own measurements.

### 5.2 Budget model (inference)

| Stage | 1440p165 (6.06 ms frame) | 4K60 (16.7 ms frame) | Basis |
|---|---|---|---|
| Wait for compositor frame / capture | 0-6 ms | 0-17 ms | One host refresh at most; capture is after composition |
| Color convert + encode | ~2-4 ms | ~4-8 ms | NVENC throughput scaled (section 2.1); 4:4:4 unknown |
| Packetize, pace, send on 1 GbE | ~1-2 ms | ~1-2 ms | 150 Mbit/s ÷ 165 fps ≈ 0.9 Mbit/frame ≈ 0.9 ms at 1 Gbit/s; larger for bursts |
| Switch + stack | < 0.5 ms wired; Wi-Fi adds several ms with jitter | same | Typical, not measured here |
| FEC / reassembly | < 0.5 ms | < 0.5 ms | |
| Hardware decode | ~1-4 ms | ~2-6 ms | Unmeasured; benchmark |
| YUV→RGB + present | < 1 ms GPU, then 0-1 refresh wait | same | With Mailbox/Immediate and VRR the wait approaches 0 |
| Scanout + panel | Half a refresh to mid-screen plus panel lag | same | Display dependent |

Rough targets: at 1440p165 with VRR and no queued frames, roughly 10-15 ms added versus a local display looks achievable; at 60 Hz with vsync on both ends, 25-40 ms. These are estimates to be replaced by measurement.

Rules that matter more than codec choice:

- No queued frames anywhere: SCK `queueDepth` minimum, DDA/WGC one frame in flight, encoder with no lookahead or B-frames, decoder in low-delay mode, client present mode Mailbox or Immediate. wgpu's Fifo is a queue of about three frames ([wgpu PresentMode](https://docs.rs/wgpu/31.0.1/wgpu/enum.PresentMode.html)), which alone can add up to three refreshes.
- Clock-domain mismatch: host composition at 165 Hz and client display at 144 Hz (or 120 Hz ProMotion) will beat. VRR on the client (G-Sync/FreeSync, ProMotion) absorbs this; without VRR choose between tearing (Immediate) and judder (Mailbox).

### 5.3 Bandwidth (inference from pixel rates)

Pixel rates: 1080p60 = 124.4 Mpx/s; 1440p60 = 221.2; 1440p100 = 368.6; 1440p144 = 530.8; 1440p165 = 608.3; 4K60 = 497.7.

| Bits per pixel | 1080p60 | 1440p60 | 1440p100 | 1440p165 | 4K60 |
|---|---|---|---|---|---|
| 0.1 | 12 Mbit/s | 22 | 37 | 61 | 50 |
| 0.2 | 25 | 44 | 74 | 122 | 100 |
| 0.3 | 37 | 66 | 111 | 182 | 149 |
| 1.5 (intra-only, PyroWave-like) | 187 | 332 | 553 | 912 | 746 |

- For HEVC/AV1 with P-frames, desktop content averages far below its peak because static regions are almost free. Text-clear motion (scrolling a code editor) is the case to size for. A working assumption is 0.2-0.3 bpp peak for 4:2:0 HEVC, so 120-180 Mbit/s at 1440p165 and 100-150 Mbit/s at 4K60; 4:4:4 needs more. Measure with real desktop recordings (section 8).
- Intra-only codecs at text-clear quality exceed 1 GbE at 1440p165 and approach it at 4K60. They suit 2.5GbE/10GbE links, or as an optional "LAN max quality" mode.

---

## 6. Receiver rendering with wgpu

**Verified (wgpu CHANGELOG and source, trunk as of 2026-12-16; [CHANGELOG](https://github.com/gfx-rs/wgpu/blob/trunk/CHANGELOG.md))**

- v27.0.0 (2025-10-01): `Features::EXTERNAL_TEXTURE` (WebGPU `GPUExternalTexture`, multiplanar YCbCr via WGSL `texture_external`), DX12 only at the time. In v31.0.1 docs the feature lists DX12 and Metal ([docs.rs](https://docs.rs/wgpu/31.0.1/wgpu/struct.Features.html)).
- v28.0.0: rendering onto multi-planar textures.
- v30.0.0 (2026-07-01): `Device::create_texture_from_hal` takes an explicit initial state, because the old behavior discarded contents of "zero-copy hardware-decoded video imports"; `dx12::Texture::with_plane_slice` wraps one plane of a multi-plane DXGI resource such as NV12; `vulkan::Queue::add_wait_semaphore` lets external producers (CUDA, D3D12 via external semaphores) be waited on without CPU blocking; `vulkan::Device::texture_from_dmabuf_fd()` imports DMA-BUFs.
- v31.0.0 (2026-12-04): NV12 and P010 on Metal (simulated with one texture per plane); `TEXTURE_FORMAT_NV12` on DX12, Vulkan and Metal; Vulkan external-memory feature flags removed (extensions auto-enabled when supported); `texture_from_d3d11_shared_handle` renamed `texture_from_shared_handle` and accepts D3D12 resource handles; `dx12::Adapter::device_from_raw` builds a wgpu device from an existing `ID3D12Device`; GLES DMA-BUF import; `Queue::present_with_damage`; hal hooks that make `VK_NV_low_latency2` (Reflex) usable on a wgpu swapchain.
- `wgpu_hal::vulkan::Device::texture_from_dmabuf_fd` says: "Currently only supports single-plane DMA-bufs" ([source](https://github.com/gfx-rs/wgpu/blob/trunk/wgpu-hal/src/vulkan/device.rs)).
- `wgpu_hal::metal::Device::texture_from_raw` and `texture_from_raw_planar` (two `MTLTexture` planes) exist ([source](https://github.com/gfx-rs/wgpu/blob/trunk/wgpu-hal/src/metal/device.rs)).
- wgpu worked around "extremely poor frame pacing" of Fifo/FifoRelaxed on AMD and NVIDIA under Vulkan on Windows (v27.0.4); Vulkan can present through a DXGI swapchain on Windows (v31, default off). Mailbox is listed for DX12, NVIDIA Vulkan and Wayland Vulkan; Immediate for most platforms except older DX12 and Wayland ([PresentMode docs](https://docs.rs/wgpu/31.0.1/wgpu/enum.PresentMode.html)).
- Firefox imports Direct3D video frames into wgpu for external textures (fixed for Firefox 144) ([Bugzilla 1983593](https://bugzilla.mozilla.org/show_bug.cgi?id=1983593)), so the DX12 path has a large production user.

**Inference: per-platform import path**

| Client | Decode | Import into wgpu | Maturity |
|---|---|---|---|
| Windows (any vendor) | D3D12 video decode (FFmpeg `d3d12va`) on a D3D12 device you create, shared with wgpu through `dx12::Adapter::device_from_raw`; or D3D11VA into textures created with shared NT handles | `texture_from_raw` + `with_plane_slice` per NV12 plane, or EXTERNAL_TEXTURE | Best of the three; Firefox exercises it |
| Windows NVIDIA alt. | NVDEC (CUDA) | CUDA → D3D12/Vulkan external memory, wait via external semaphore | More moving parts; only if NVDEC beats D3D12 decode |
| macOS | `VTDecompressionSession` → IOSurface-backed `CVPixelBuffer` (biplanar 4:2:0 or 4:4:4 formats) | `CVMetalTextureCache` per plane → `metal::Device::texture_from_raw_planar` → `create_texture_from_hal`; YUV→RGB in WGSL | APIs exist; new in v31; expect to hand-roll |
| Linux AMD/Intel | VA-API → `vaExportSurfaceHandle` DMA-BUF | Multi-plane NV12 is not supported by `texture_from_dmabuf_fd`: either convert to RGBA with VA-API VPP (single plane) then import, or import with raw `ash` and wrap with `vulkan::Device::texture_from_raw` | Weakest; plan engineering time |
| Linux alt. | Vulkan Video decode on wgpu's own VkDevice (gpu-video crate: H.264 only today) | Native `wgpu::Texture` | Promising, immature |

These are all unsafe hal APIs whose signatures changed in v30 and v31. Pin wgpu and budget for upgrades.

---

## 7. Codec patents and licensing for commercial distribution

**Verified**

- H.264: Via Licensing Alliance acquired MPEG LA in 2023 (secondary, [AWS re:Post](https://repost.aws/questions/QUqYSxlACWSUaPOqR_DxX-8w/question-regarding-use-of-patented-avc-codec-in-aws-mediaconvert)). For new streaming licensees from 2026, Via replaced the $100,000 cap with tiers up to $4.5M; existing licensees keep old terms; the article reports no change to product royalties ([Streaming Media, 2026-03-17](https://www.streamingmedia.com/Articles/News/Online-Video-News/H.264-Streaming-Fees-What-Changed-Whos-Affected-and-What-It-Means-173935.aspx)). Those fees target content services, not a private desktop-streaming tool.
- HEVC Advance (July 2026 program overview): licenses HEVC decoders and encoders "in Consumer HEVC Products, whether made available in devices, software or through Cloud Based Services"; royalties are due for "HEVC Software Sold separately from a device"; it does not license "The Transmission of HEVC Content"; HEVC Software rate $1.00 (Region 1) / $0.50 (Region 2) per copy at in-compliance rates, $1.25 / $0.667 at standard rates; an annual $25,000 credit applies to in-compliance enterprises ([Access Advance PDF](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf)). In 2016 HEVC Advance said some software downloaded to PCs and mobile devices after first sale would be royalty-free, and that software using existing hardware decode carries no royalty ([Streaming Media 2016](https://www.streamingmedia.com/Articles/News/Online-Video-News/HEVC-Advance-Makes-Some-Software-Royalty-Free-114938.aspx)); whether that still holds under current terms is unverified.
- Microsoft sells HEVC Video Extensions for $0.99 and a press report attributes the price to royalties (secondary) ([Windows Latest](https://windowslatest.com/2025/07/16/can-you-get-hevc-codec-for-free-on-windows-11)).
- AV1: AOM Patent License 1.0 is royalty-free, perpetual, worldwide, with defensive termination if the licensee sues over an implementation ([rav1e PATENTS](https://github.com/xiph/rav1e/blob/master/PATENTS)). The European Commission closed its preliminary investigation of AOM's licensing policy on 2023-05-23 "for priority reasons", explicitly "not a finding of compliance or non-compliance" ([AOM press release](https://www.businesswire.com/news/home/20230523005250/en), [CRA](https://crai.com/engagements/european-commission-closes-antitrust-investigation-of-royalty-free-licensing-policy-for-seps/)). Sisvel runs an AV1 pool and claims to have licensed about half the AV1 finished-product device market ([Sisvel](https://www.sisvel.com/insights/sisvel-has-licensed-half-the-av1-market-while-bringing-much-needed/)). Avanci Video and Access Advance's Video Distribution pool cover AV1 among other codecs for streaming services ([Streaming Media](https://www.streamingmedia.com/Articles/News/Online-Video-News/Avanci-Video-Signs-First-Licensee-and-Publishes-Rates-173422.aspx), [Access Advance PDF](https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf)).
- A 2003 AVC license proposal described OS suppliers paying so that apps using only OS-supplied AVC routines owe nothing (secondary summary; historical, not current terms) ([Streaming Media "H.264 Licensing Labyrinth"](https://www.streamingmedia.com/Articles/Editorial/Featured-Articles/The-H.264-Licensing-Labyrinth-65403.aspx?pageNum=4)).

**Inference**

- Using encoders and decoders that ship with the OS or GPU driver (VideoToolbox, Media Foundation, D3D12 Video, NVENC/NVDEC, AMF, VPL, VA-API) is the lowest-risk posture: the app ships no codec implementation. Whether an app that only drives a GPU encoder is selling "HEVC Software" under the HEVC Advance definition is a legal question I could not resolve from public material.
- Shipping your own software H.264/HEVC encoder or decoder (FFmpeg native decoders, OpenH264 compiled from source) is the case that most clearly falls into pool terms.
- AV1 is the lowest-royalty-risk codec on paper, with Sisvel's pool as a known counter-claim, but the RTX 3080 and every Apple chip cannot encode it.
- The AVC444-style packing idea originates in a Microsoft protocol; whether Microsoft holds patents on the recombination technique is an open question.

---

## 8. Limitations, risks, recommendation, benchmarks

### 8.1 Fundamental limitations

- Chroma: AMD hardware cannot encode 4:4:4 at all; Apple only through undocumented profiles. Cross-vendor "text mode" needs either AVC444-style packing or a compute codec.
- Frame clocks: capture is bound to the host compositor's refresh. A virtual display at 165 Hz on a host whose GPU or compositor caps virtual outputs lower will not deliver 165 fps. Unverified per platform.
- macOS virtual displays require a private API (no public alternative, per Apple DTS).
- Consent: macOS re-consent prompts and the new "Remote Desktop" category; Linux portal consent per restore token; Windows secure desktop needs a LOCAL_SYSTEM service.
- Linux NVIDIA Wayland capture remains unreliable in 2026 reports.
- Bandwidth: text-clear 1440p165 needs on the order of 100-200 Mbit/s with HEVC and roughly 1 Gbit/s with an intra-only codec.

### 8.2 Highest-risk assumptions

1. That 1440p165 capture is reliably available: WGC needs `MinUpdateInterval` (26100+) to exceed 60 fps; DDA had a 24H2 regression report; SCK virtual-display rates are unverified.
2. That HEVC 4:4:4 encode at 1440p165 fits in the RTX 3080 per-frame budget (4:4:4 throughput unpublished).
3. That wgpu hal interop survives upgrades and covers multi-plane DMA-BUF on Linux (it does not today).
4. That a quinn custom congestion controller can pace hundreds of Mbit/s smoothly at sub-millisecond granularity.
5. That using OS/GPU encoders carries no per-copy HEVC royalty.
6. That macOS consent and private virtual-display APIs remain workable across macOS 27.x and 28.

### 8.3 Recommended per-platform pipeline

| Role / platform | Capture | Encode (primary → fallback) | Decode | Render / present | Notes |
|---|---|---|---|---|---|
| Host: Windows, NVIDIA (RTX 3080) | DDA in a LOCAL_SYSTEM service, D3D11 BGRA texture, cursor sent separately; WGC fallback with `MinUpdateInterval` | NVENC direct (D3D11 input, RGB in, HEVC P1-P3 ultra-low-latency CBR, infinite GOP, LTR/RFI, intra refresh). Text mode: HEVC 4:4:4 if client decodes it → H.264 | n/a | n/a | AV1 not available on Ampere |
| Host: Windows, AMD | DDA / WGC | AMF ultra-low-latency HEVC (AV1 on RDNA3+), intra refresh. Text mode: AVC444-style packing or higher bitrate 4:2:0 | n/a | n/a | No native 4:4:4 |
| Host: Windows, Intel | DDA / WGC | VPL or D3D12 video encode (HEVC; 4:4:4 where supported) → MF | n/a | n/a | Check 4:4:4 per generation |
| Host: macOS (M5) | SCK, `queueDepth` minimum, IOSurface; physical display or CGVirtualDisplay (private) | VideoToolbox HEVC with low-latency RC + LTR → H.264. 4:4:4 only if undocumented profiles prove stable | n/a | n/a | No AV1 encode; consent prompts |
| Host: Linux | Portal + PipeWire DMA-BUF, metadata cursor, persist mode 2 → KMS (CAP_SYS_ADMIN helper) → X11 | AMD/Intel: VA-API (Vulkan Video later). NVIDIA: NVENC via CUDA import | n/a | n/a | NVIDIA Wayland capture is the weak spot |
| Client: Windows | n/a | n/a | D3D12 video decode on shared device (any vendor) → NVDEC alt. | wgpu DX12, `with_plane_slice`/EXTERNAL_TEXTURE, Mailbox or Immediate + VRR | Most mature import path |
| Client: macOS (M5) | n/a | n/a | VideoToolbox (H.264/HEVC/AV1) | CVMetalTextureCache → `texture_from_raw_planar`; CAMetalLayer without display sync when testing tearing; ProMotion | 4:4:4 decode to verify |
| Client: Linux | n/a | n/a | VA-API (AMD/Intel), NVDEC (NVIDIA), Vulkan Video later | VPP to RGBA then `texture_from_dmabuf_fd`, or raw `ash` import | Multi-plane import gap |
| Transport (all) | | | | | UDP or QUIC datagrams with custom pacing controller; RS FEC adaptive; NACK on wired; RFI → intra refresh → IDR; delay-based rate control |

Fallback order for codecs negotiated at session start: HEVC 4:4:4 → AVC444-style H.264 → HEVC 4:2:0 → H.264 4:2:0; AV1 4:2:0 when both ends support it and the link is constrained.

### 8.4 Benchmarks to run on real hardware

1. Glass-to-glass latency with a photodiode or high-speed camera (flash a patch on the host, detect it on the client display), per resolution/refresh, VRR on and off, wired and Wi-Fi. Report median and p99.
2. Per-stage timing with GPU timestamps: capture arrival vs `SystemRelativeTime`/frame metadata, encode submit→bitstream, packet send, receive, decode, present (DXGI frame statistics, `CAMetalLayer` presented time, `VK_KHR_present_wait`).
3. Capture rate ceilings: DDA vs WGC (with and without `MinUpdateInterval`) at 144/165 Hz on Windows 11 24H2/25H2, physical and IddCx virtual displays; SCK on physical and CGVirtualDisplay displays at 120 Hz; PipeWire on GNOME, KDE, wlroots with NVIDIA and AMD.
4. Encoder per-frame latency and throughput at 1440p165 and 4K60: NVENC HEVC/H.264 4:2:0 and 4:4:4 at P1-P4 on RTX 3080; AMF on an RDNA2/3 card; Intel VPL/D3D12; VideoToolbox HEVC low-latency on M5 including the undocumented 4:4:4 profiles.
5. Text quality at fixed bitrates: record real desktop sessions (code editor scrolling, terminal, browser, ClearType on and off, light and dark themes) and compare HEVC 4:2:0, HEVC 4:4:4, AVC444-style, AV1, and an intra-only codec using PSNR/SSIM on chroma planes plus blind visual review. Find the bitrate for "text-clear" per mode.
6. Peak and average bitrate per content type under single-frame VBV, and the burst size of IDR and scene changes.
7. Loss recovery: induced loss 0.1-5% and Wi-Fi interference; measure frame freezes, RFI round trip, FEC overhead vs NACK.
8. Decode-to-present import paths in wgpu on each client (copy count verified with GPU captures), and CPU usage.
9. Power and thermals on the MacBook Pro as host and as client at 1440p120/4K60.

### 8.5 Open questions

1. Does Apple's persistent-content-capture entitlement suppress the monthly prompt and cover the macOS 27 "Remote Desktop" category? Will Apple grant it to this product?
2. Will Apple support the HEVC 4:4:4 VideoToolbox profiles, and does Apple Silicon decode HEVC 4:4:4 in hardware per Apple's own documentation?
3. Is there any supported route to virtual displays on macOS (DriverKit or otherwise)? DTS says none today.
4. Can unpackaged Win32 apps disable the WGC capture border without user interaction on Windows 11? Not researched to a conclusion.
5. What was the 24H2 Desktop Duplication performance regression (Win32CaptureSample issue #83), and is it fixed in 25H2?
6. Does an app that drives NVENC/AMF/VideoToolbox count as "HEVC Software" for HEVC Advance, or as an AVC product for Via LA? Needs patent counsel, as does the OpenH264 binary's "no remuneration" clause for a paid product.
7. Does Microsoft hold patents on AVC444-style two-stream 4:4:4 recombination?
8. Which Intel generations (Arc, Lunar Lake, Panther Lake) encode HEVC 4:4:4 and AV1 4:4:4 through VPL and D3D12?
9. When will wgpu support multi-plane DMA-BUF import, and does `EXTERNAL_TEXTURE` reach Vulkan?
10. Does any AMD generation decode HEVC 4:4:4? (A Sunshine discussion claims AMD lacks 4:4:4 decode; not authoritative: https://github.com/orgs/LizardByte/discussions/220)
11. What virtual-display refresh rates do IddCx, CGVirtualDisplay, Mutter `RecordVirtual` and KWin virtual outputs actually deliver at 1440p165?
12. Is NVIDIA's Wayland + PipeWire DMA-BUF capture with explicit sync reliable on current drivers (OBS 32.2.0 reportedly fixed a PipeWire NVIDIA issue; single secondary source: https://www.linuxcompatible.org/story/obs-studio-3220-linux-pipewire-fixes-av1-streaming-and-new-source-dialog/)?

---

## Sources

Capture: Windows
- https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api
- https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutputduplication-acquirenextframe
- https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/nf-dxgi1_2-idxgioutput1-duplicateoutput
- https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_5/nf-dxgi1_5-idxgioutput5-duplicateoutput1
- https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession
- https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.direct3d11captureframe
- https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.minupdateinterval
- https://learn.microsoft.com/en-us/uwp/api/windows.graphics.capture.graphicscapturesession.dirtyregionmode
- https://github.com/obsproject/obs-studio/pull/12759
- https://github.com/robmikh/Win32CaptureSample/issues/82
- https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwindowdisplayaffinity
- https://blogs.windows.com/windowsdeveloper/2019/09/16/new-ways-to-do-screen-capture/
- https://sageinfinity.github.io/docs/FAQ/dxgiwgc
- https://deepwiki.com/qiin2333/foundation-sunshine/4.1.1-windows-capture-methods
- https://learn.microsoft.com/en-us/windows-hardware/drivers/display/indirect-display-driver-model-overview
- https://learn.microsoft.com/windows-hardware/drivers/dashboard/code-signing-attestation
- https://github.com/VirtualDrivers/Virtual-Display-Driver

Capture: macOS
- https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration
- https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/queuedepth
- https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/minimumframeinterval
- https://developer.apple.com/documentation/screencapturekit/scstreamframeinfo
- https://developer.apple.com/videos/play/wwdc2022/10155/
- https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.persistent-content-capture
- https://9to5mac.com/2024/08/14/macos-sequoia-screen-recording-prompt-monthly/
- https://tidbits.com/2024/08/19/apple-reduces-excessive-sequoia-permission-requests-shifts-to-monthly
- https://forums.macrumors.com/threads/apple-tweaks-screen-recording-app-permissions-to-decrease-popup-frequency-in-macos-sequoia-15-1.2439469/page-2
- https://developer.apple.com/forums/thread/841530
- https://developer.apple.com/forums/thread/807898
- https://developer.apple.com/forums/thread/853218
- https://documentation.n-able.com/takecontrol/userguide/Content/Allow-remote-control-MacOS.htm
- https://pkg.go.dev/github.com/go-macos/virtualdisplay

Capture: Linux
- https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html
- https://docs.pipewire.org/page_dma_buf.html
- https://docs.lizardbyte.dev/projects/sunshine/master/pipewire_8cpp_source.html
- https://download.nvidia.com/XFree86/Linux-x86_64/595.80/README/wayland-issues.html
- https://bbs.archlinux.org/viewtopic.php?id=311914
- https://bugs.kde.org/show_bug.cgi?id=514179
- https://bugs.kde.org/show_bug.cgi?id=485850
- https://sources.debian.org/src/mutter/49.4-1/data/dbus-interfaces/org.gnome.Mutter.ScreenCast.xml
- https://ffmpeg.org/ffmpeg-devices.html
- https://www.gamingonlinux.com/2026/05/sunshine-game-streaming-tool-adds-vulkan-encoding-plus-xdg-pipewire-and-kwin-direct-screencast-capture/
- https://github.com/LizardByte/Sunshine/releases
- https://docs.lizardbyte.dev/projects/sunshine/latest/md_docs_2configuration.html

Encode / decode
- https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/read-me/index.html
- https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/deprecation-notices/index.html
- https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/index.html
- https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-application-note/index.html
- https://developer.nvidia.com/video-encode-decode-support-matrix
- https://github.com/FFmpeg/nv-codec-headers
- https://lists.ffmpeg.org/pipermail/ffmpeg-devel/2016-April/193549.html
- https://arxiv.org/abs/2605.01187
- https://arxiv.org/html/2511.18688v2
- https://github.com/GPUOpen-LibrariesAndSDKs/AMF
- https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/AMF/master/LICENSE.txt
- https://github.com/GPUOpen-LibrariesAndSDKs/AMF/wiki/GPU-and-APU-HW-Features-and-Support
- https://github.com/GPUOpen-LibrariesAndSDKs/AMF/wiki/Recommended-FFmpeg-Encoder-Settings
- https://github.com/intel/libvpl
- https://community.intel.com/t5/Media-Intel-Video-Processing/Unable-to-Initialize-HEVC-decoder-on-Intel-Core-Ultra-7/m-p/1709910
- https://www.intel.com/content/www/us/en/docs/onevpl/developer-reference-media-intel-hardware/1-1/features-and-formats.html
- https://newreleases.io/project/github/LizardByte/Sunshine/release/v2025.118.151840
- https://www.apple.com/newsroom/2026/03/apple-debuts-m5-pro-and-m5-max-to-supercharge-the-most-demanding-pro-workflows/
- https://www.cgchannel.com/2025/10/apple-unveils-its-new-m5-chip/
- https://developer.apple.com/documentation/videotoolbox/kvtvideoencoderspecification_enablelowlatencyratecontrol
- https://developer.apple.com/videos/play/wwdc2021/10158/
- https://developer.apple.com/documentation/videotoolbox/encoding-video-for-low-latency-conferencing
- https://developer.apple.com/documentation/videotoolbox/kvtcompressionpropertykey_enableltr
- https://developer.apple.com/forums/thread/799459
- https://developer.apple.com/forums/thread/837412
- https://ffmpeg.org/pipermail/ffmpeg-devel/2023-September/313753.html
- https://github.com/StaZhu/enable-chromium-hevc-hardware-decoding
- https://github.com/moonlight-stream/moonlight-qt/releases
- https://github.com/moonlight-stream/moonlight-qt/releases/tag/v6.1.0
- https://github.com/pop-os/nvidia-vaapi-driver
- https://wiki.debian.org/HardwareVideoAcceleration
- https://blogs.igalia.com/vjaquez/vulkan-video-status/
- https://Phoronix.com/news/RADV-Vulkan-VIdeo-H265-H264
- https://phoronix.com/news/intel-vulkan-video-disable-new
- https://phoronix.com/news/Intel-DG2-Vulkan-Video-AV1
- https://learn.microsoft.com/en-us/windows/win32/medfound/codecapi-avlowlatencymode
- https://forums.developer.nvidia.com/t/nvenc-h-264-encoder-mft-latency-increases-when-framerate-is-limited/63930
- https://developer.chrome.com/blog/d3d12-video-encoding
- https://learn.microsoft.com/en-us/windows-hardware/drivers/display/video-encoding-d3d12
- https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/8131c1bc-1af8-4907-a05a-f72f4581160f
- https://raw.githubusercontent.com/Themaister/pyrowave/master/README.md
- https://github.com/Themaister/pyrowave
- https://themaister.net/blog/2025/06/16/i-designed-my-own-ridiculously-fast-game-streaming-video-codec-pyrowave/
- https://www.gamingonlinux.com/2026/09/steam-beta-adds-experimental-new-pyrowave-video-codec-for-remote-play/page=1/
- https://www.tweaktown.com/news/113725/steam-remote-play-gets-new-diy-pyrowave-codec-made-by-one-person-for-high-bandwidth-low-latency-game-streaming/index.html

Rust and software licensing
- https://crates.io (API queried per crate, 2026-12-16)
- https://github.com/zmwangx/rust-ffmpeg
- https://github.com/larksuite/rsmpeg
- https://github.com/ViliamVadocz/nvidia-video-codec-sdk
- https://github.com/ralfbiedert/openh264-rs
- https://github.com/cisco/openh264/blob/master/LICENSE
- https://www.openh264.org/BINARY_LICENSE.txt
- https://github.com/xiph/rav1e/blob/master/LICENSE
- https://github.com/xiph/rav1e/blob/master/PATENTS
- https://github.com/videolan/dav1d/blob/master/COPYING
- https://gitlab.com/AOMediaCodec/SVT-AV1/-/blob/master/LICENSE.md
- https://gstreamer.freedesktop.org/documentation/frequently-asked-questions/licensing.html
- https://ffmpeg.org/legal.html
- https://github.com/FFmpeg/FFmpeg/blob/master/configure
- https://ffmpeg.org/download.html
- https://docs.rs/crate/gpu-video/latest

Transport
- https://www.rfc-editor.org/rfc/rfc9221.html
- https://docs.rs/quinn/0.11.12/quinn/struct.Connection.html
- https://docs.rs/quinn-proto/latest/quinn_proto/congestion/index.html
- https://gitlab.freedesktop.org/gstreamer/gst-plugins-rs/-/issues/561
- https://datatracker.ietf.org/doc/draft-ietf-avtcore-rtp-over-quic/
- https://datatracker.ietf.org/doc/draft-ietf-ccwg-rfc8298bis-screamv2/
- https://datatracker.ietf.org/doc/draft-ietf-rmcat-gcc/
- https://raw.githubusercontent.com/moonlight-stream/moonlight-common-c/master/src/RtpVideoQueue.c
- https://github.com/moonlight-stream/moonlight-common-c
- https://parsec.app/technology
- https://parsec.app/blog/a-networking-protocol-built-for-the-lowest-latency-interactive-game-streaming-1fd5a03a6007
- https://help.steampowered.com/en/faqs/view/3E3D-BE6B-787D-A5D2
- https://pcgamer.com/nvidia-is-canning-gamestream-after-nine-years-and-users-are-pissed
- https://rustdesk.com/blog/rustdesk-vs-vnc

Latency
- https://www.techspot.com/article/2198-steam-remote-play-vs-moonlight/
- https://arxiv.org/html/2511.18688v2

Rendering (wgpu)
- https://github.com/gfx-rs/wgpu/blob/trunk/CHANGELOG.md
- https://docs.rs/wgpu/31.0.1/wgpu/struct.Features.html
- https://docs.rs/wgpu/31.0.1/wgpu/enum.PresentMode.html
- https://github.com/gfx-rs/wgpu/blob/trunk/wgpu-hal/src/vulkan/device.rs
- https://github.com/gfx-rs/wgpu/blob/trunk/wgpu-hal/src/metal/device.rs
- https://bugzilla.mozilla.org/show_bug.cgi?id=1983593

Patents and codec licensing
- https://repost.aws/questions/QUqYSxlACWSUaPOqR_DxX-8w/question-regarding-use-of-patented-avc-codec-in-aws-mediaconvert
- https://www.via-la.com/licensing-2/avc-h-264/avc-h-264-license-fees
- https://www.streamingmedia.com/Articles/News/Online-Video-News/H.264-Streaming-Fees-What-Changed-Whos-Affected-and-What-It-Means-173935.aspx
- https://www.streamingmedia.com/Articles/Editorial/Featured-Articles/The-H.264-Licensing-Labyrinth-65403.aspx?pageNum=4
- https://accessadvance.com/wp-content/uploads/2025/07/HEVC-Advance-Program-Overview-July-2026.pdf
- https://www.streamingmedia.com/Articles/News/Online-Video-News/HEVC-Advance-Makes-Some-Software-Royalty-Free-114938.aspx
- https://windowslatest.com/2025/07/16/can-you-get-hevc-codec-for-free-on-windows-11
- https://aomedia.org/about/legal/
- https://www.businesswire.com/news/home/20230523005250/en
- https://crai.com/engagements/european-commission-closes-antitrust-investigation-of-royalty-free-licensing-policy-for-seps/
- https://www.sisvel.com/insights/sisvel-has-licensed-half-the-av1-market-while-bringing-much-needed/
- https://www.streamingmedia.com/Articles/News/Online-Video-News/Avanci-Video-Signs-First-Licensee-and-Publishes-Rates-173422.aspx

Repository licenses for Sunshine (GPL-3.0), Moonlight (GPL-3.0), moonlight-common-c (GPL-3.0), Apollo (GPL-3.0), RustDesk (AGPL-3.0) and Virtual-Display-Driver (MIT) were read from the GitHub API on 2026-12-16.
