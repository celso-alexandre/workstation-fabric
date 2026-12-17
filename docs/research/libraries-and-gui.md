# Rust libraries and GUI framework evaluation

Status as of 2026-12-16. Scope: a closed-source, possibly commercial, native desktop application with Windows, macOS and Linux as first-class targets.

**Evidence labels used throughout**

- **[V]** Verified: read directly from the cited primary source (crates.io API, docs.rs, the project's own repository or site, GitHub docs) during this research.
- **[S]** Secondary: reported by a news or third-party site and not confirmed in a primary source.
- **[I]** Inference: my reasoning from verified facts. Not tested.
- **[U]** Could not be verified.

Crate versions and dates come from the crates.io API (`https://crates.io/api/v1/crates/<name>`), queried on 2026-12-16. "Released" means the publish date of the newest non-yanked stable version.

---

## 0. Summary

| Topic | Result |
|---|---|
| GUI recommendation | **GPUI 0.3.0, conditionally.** It is now on crates.io from a standalone Apache-2.0 repository, with supported backends for Windows (Direct3D 11), Linux (wgpu on Vulkan/GL, X11 and Wayland) and macOS (Metal), plus AccessKit-based screen-reader support on all three. Two gaps matter for this product: (1) no system tray API, and (2) **zero-copy GPU video surfaces exist only on macOS**. The Direct3D 11 and wgpu renderers skip surface primitives. Adopt GPUI only after a time-boxed spike passes the gates in section A5. |
| GUI fallback | **egui/eframe 0.38** (MIT OR Apache-2.0). It has AccessKit on by default, zero-copy `wgpu::Texture` registration for video frames on every platform, multi-window, fullscreen on a chosen monitor, and frequent releases. Second option: Slint 1.19, which has a built-in tray, AccessKit and a stable 1.x line, but its free license for proprietary apps requires attribution. |
| Pins | quinn `0.11.12` (lockfile must resolve quinn-proto `>=0.11.19`: there were 10 quinn-proto advisories in 2026); rustls `0.23.49` (`>=0.23.46` needed; transitive rustls-webpki `>=0.103.16`); rcgen `0.14.12`; mdns-sd `0.23.0` (breaking changes in most minor releases); postcard `1.2.0` (not the 2.0 release candidates); tokio `1.54.2` (1.54.0 was yanked) or the `~1.53` LTS line. |
| bincode | Development ceased permanently. RUSTSEC-2025-0141 (2025-12-16) marks it unmaintained, and bincode 3.0.0 was published the same day. Use postcard. |
| License policy | Allow MIT, MIT-0, Apache-2.0, Apache-2.0 WITH LLVM-exception, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, 0BSD, BSL-1.0, Unicode-3.0, CC0-1.0, and MPL-2.0 with a no-modification rule. Allow Unlicense, CDLA-Permissive-2.0, OFL-1.1 and Slint's LicenseRef only as per-crate exceptions. Everything else is denied by omission. Current cargo-deny has no `deny` key. |
| GitHub Actions (Free, private repo) | $12/month of included compute, not a fixed minute count. Per-minute rates: Linux x64 $0.006 (about 2,000 min), Linux arm64 $0.005, Windows $0.010 (about 1.67x Linux), macOS $0.062 (about 10.3x). `ubuntu-24.04-arm` has worked in private repos since 2026-01-29 (2 vCPU, billed at $0.005). `macos-13` was retired on 2025-12-04; Intel builds use `macos-15-intel` (docs also list `macos-26-intel`). Protected branches and rulesets are **not** available for private repos on Free (they need Pro or above). Action majors: checkout v7, rust-cache v2, rust-toolchain `@stable`, upload-artifact v7, download-artifact v8, action-gh-release v3. Using `gh release create` is simpler. |

---

## Part A: GUI framework

### A1. GPUI: requirement-by-requirement check

| Requirement | Finding | Label |
|---|---|---|
| Published on crates.io, usable outside Zed | `gpui` 0.3.0 was published 2026-12-09 together with `gpui_platform` 0.3.0 and per-platform crates (`gpui_platform_windows`, `gpui_platform_linux`, `gpui_renderer_d3d11`, `gpui_renderer_wgpu`, ...). The repository is now `github.com/zed-industries/gpui`. The Zed blog: "There is a new release of GPUI on crates.io, published from the new repository." Install with `cargo add gpui gpui_platform --features gpui_platform/font-kit,gpui_platform/wayland,gpui_platform/x11`. The README says to upgrade `gpui` and `gpui_platform` together. | [V] |
| Version history and cadence | Non-yanked releases: 0.2.0 (2025-10-09), 0.2.1 (2025-10-14), 0.2.2 (2025-10-22), then 0.3.0 (2026-12-09), a 14-month gap. 0.1.0 (2022, MIT) is yanked. No release cadence is documented. Several community republishes of Zed's GPUI appeared during the gap (`gpui-ce`, `gpui-pre`, and others). The repo is very active (last push 2026-12-16; 7.3k stars). Its GitHub "releases" are mostly precompiled shader bundles, not crate releases. | [V] cadence statement [I] |
| API stability promise | None. README: "GPUI is pre-1.0 and evolves actively alongside Zed and Delta, so releases can include breaking API changes." There is no MSRV guarantee: "GPUI makes no guarantees about a minimum supported Rust version (MSRV) and tracks the latest stable release." | [V] |
| Governance | Zed keeps merge rights and maintains the core. New core features start as a discussion. Zed is "talking with adopting companies" about shared stewardship. No broader governance structure has been announced. | [V] blog, [S] AlphaSignal |
| License | Apache-2.0 (crates.io metadata and README). Bundled fonts carry their own licenses, and one example asset is CC BY-SA 3.0. These are examples and assets, not linked code. Spot-checked dependencies (`gpui_*`, `taffy`, `windows-capture`, `zed-scap`, `postage`, `subsecond`) are all permissive. | [V] |
| Windows backend | Win32 windows, Direct3D 11 graphics, DirectWrite text. Needs a GPU and driver with Direct3D 11. Build needs MSVC Build Tools and a Windows SDK. Release builds call `fxc.exe` from the SDK to compile shaders (override with `GPUI_FXC_PATH`). The GNU toolchain is not covered. There is no DirectX 12 backend. | [V] |
| Linux backend | X11 and Wayland behind `gpui_platform` features `x11` and `wayland`. Neither is on by default, and at least one is required. With both enabled, GPUI picks Wayland if `WAYLAND_DISPLAY` is set, else X11. "If the selected display is unreachable, GPUI does not retry with the other backend." Wayland needs `xdg-shell`. Native file dialogs need `xdg-desktop-portal`. Renderer: wgpu with Vulkan or GLES (`gpui_renderer_wgpu` enables wgpu `vulkan` and `gles`). Blade was removed in Zed PR #46758 (merged around 2026-02-13), which replaced the Linux renderer with wgpu. | [V] docs and Cargo.toml, [S] commit date |
| macOS backend | Metal renderer, with precompiled shader bundles published by CI. | [V] |
| Web/iOS | Web via WebAssembly (multithreaded web builds need nightly). iOS is experimental. | [V] |
| Accessibility | "GPUI provides AccessKit adapters for macOS native accessibility, Windows UI Automation, and Linux AT-SPI." Wired into both Wayland and X11. Apps declare roles, `aria_label`, state, and `on_a11y_action`. A role adds no keyboard behavior, so the app must make controls focusable. Tested screen readers named by the docs: VoiceOver, Narrator, Orca. NVDA is not mentioned. | [V] |
| Keyboard navigation | Actions and key bindings, focus handles, `tab_stop`, and `focus_visible` (examples `tab_stop.rs`, `focus_visible.rs`). IME is supported. | [V] |
| Dark/light theming | `Window::appearance()` / `WindowAppearance` exposes the OS appearance. Theme tokens come from the app or from `gpui-component`. | [V] API, [I] theming approach |
| System tray / menu bar | No tray API upstream. A code search of the repo for "tray" finds only an unrelated Windows event handler. App menus (`set_menus`), the macOS dock menu and system notifications are supported. Some forks (for example `kael`, `adabraka-gpui`) add tray support. | [V] |
| Multi-window | Supported (examples `window.rs`, `move_entity_between_windows.rs`; Zed itself is multi-window). | [V] |
| Fullscreen on a specific monitor | `WindowOptions.display_id: Option<DisplayId>` picks the display. `cx.displays()` enumerates displays. `WindowBounds::Fullscreen(restore_bounds)` opens fullscreen, and the platform trait has `toggle_fullscreen()`. Per-platform behavior, especially on Wayland, is not verified. | [V] API, [U] runtime behavior |
| Custom GPU content (decoded video frames) | **macOS only.** `surface()` and `SurfaceSource` accept only a CoreVideo `CVPixelBuffer` behind `cfg(target_os = "macos"/"ios")`. In the Direct3D 11 renderer, `draw_surfaces()` returns `Ok(())` without drawing. The wgpu renderer has the comment "Surfaces are macOS-only for video playback and are not implemented by the WGPU renderer." `NativeView` (embedding a platform view) is also macOS-only: "Only macOS shows native views so far ... `NativeView::new` fails on every other platform." On Windows and Linux the only path is CPU-side frames through `img()` / `RenderImage`, uploaded into the sprite atlas. The third-party `gpui-video-player` crate does exactly that on Windows/Linux ("software rendering via the GPUI sprite atlas"). | [V] code, [V] crate README |
| Idle CPU | Views redraw only after `cx.notify()`. `WindowOptions` caps frame rate when inactive (default about 30 fps), in Low Power Mode, and under thermal pressure. The site claims 120 fps rendering. Actual idle CPU was not measured. | [V] API, [U] measurement |
| Widget library | `gpui-component` 1.0.0 (2026-12-14, Apache-2.0, repo `longbridge/gpui-kit`, about 23k stars) depends on `gpui = "=0.3.0"` and has shipped weekly since October 2026. GPUI core ships lower-level elements; most apps will want this crate. | [V] versions, [I] "most apps" |
| Build friction | The README lists optional `[patch.crates-io]` git forks for `calloop` (Linux idle-callback starvation) and `khronos-egl` (EGL panic). Cargo ignores `[patch]` sections in dependencies, so the app must add them, which adds git sources to the supply chain. | [V] |

**Verdict on GPUI:** it now meets the general cross-platform requirements: crates.io distribution, three desktop backends, screen readers, multi-window, monitor targeting and a permissive license. It does **not** meet "custom GPU content at parity", and it has no tray. API churn and the "latest stable Rust only" policy are ongoing costs. [I]

### A2. Comparison table

All license, version and date data below are [V] from crates.io unless marked.

| Framework | Latest stable (date) | License (crate) | Win / macOS / Linux | Screen readers | Tray | Custom GPU / video frames | API stability | Maintenance signal |
|---|---|---|---|---|---|---|---|---|
| **GPUI** | 0.3.0 (2026-12-09) | Apache-2.0 | D3D11 / Metal / wgpu (X11 and Wayland) | AccessKit on all 3 [V] | None upstream [V] | Zero-copy only on macOS. Win/Linux use CPU upload through the image atlas [V] | Pre-1.0, breaking changes, no MSRV [V] | Zed-maintained, very active repo; crate releases have been rare [V] |
| **egui / eframe** | 0.38.1 (2026-12-15) | MIT OR Apache-2.0 | winit + wgpu or glow on all 3 | AccessKit, `accesskit` feature on by default in eframe [V] | None built in; use `tray-icon` [I] | `egui_wgpu::Renderer::register_native_texture` registers a `wgpu::Texture` for use in an image widget [V]; paint callbacks for custom passes [I] | Breaking changes in most 0.x minors; MSRV 1.95 [V] | Releases every 2-8 weeks in 2026 [V] |
| **Slint** | 1.19.1 (2026-11-24) | GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0 | winit (femtovg / Skia / software), Qt backend optional | `accessibility` feature, on by default [V]; AccessKit-based [I] | `SystemTrayIcon` since 1.17 (2026-06-24), feature `system-tray` (on by default in 1.19) [V] | `Image::try_from(wgpu::Texture)` and rendering notifier underlays behind `unstable-wgpu-30`, which "may be removed or changed in future minor releases" [V] | 1.x line since 2023 [V]; formal compatibility promise not checked [U] | Minor release about every 2 months [V] |
| **iced** | 0.14.0 (2025-12-07) | MIT | winit + wgpu / tiny-skia | **None upstream.** Issue #552 still open; AccessKit PRs #1849 and #3111 open as of 2026-12 [V] | None | `shader` widget with custom wgpu primitives [V] | Breaking changes per minor; MSRV 1.88 [V] | Repo active, but no crate release in 12 months [V] |
| **Makepad** | makepad-widgets 1.0.0 (2025-05-13) | MIT OR Apache-2.0 | own platform layer | **Not planned**: issue #196 "On Accessibility" closed as `not_planned` on 2026-11-23 [V] | [U] | Own GPU shader DSL [I] | crates.io 19 months stale while the repo is active [V] | Excluded on accessibility |
| **Freya** | 0.5.4 (2026-11-22); 0.6.0-alpha.5 | MIT | winit + Skia | `accessibility` feature on by default [V] | `tray` feature (0.6 alpha) [V] | `gpu` and `video` features exist (0.6 alpha) [V]; zero-copy path not checked [U] | 0.x, alpha churn | Small team [I] |
| **Dioxus Native (Blitz)** | dioxus-native 0.7.10 (2026-07-30); blitz 0.3.0-beta.7 | MIT OR Apache-2.0 | winit + Vello | AccessKit [V] | muda menus; tray not checked [U] | [U] | README: "currently in a **beta** state ... usable for making apps if you are an early adopter" [V] | Active |
| **Xilem / Masonry** | 0.5.0 (2026-12-03) | Apache-2.0 | winit + Vello | AccessKit [V] | None | [U] | README: "experimental"; MSRV 1.100 [V] | Active research project |
| Tauri (excluded) | 2.13.1 (2026-12-12) | Apache-2.0 OR MIT | webview | n/a | n/a | n/a | n/a | Excluded by brief (webview) |
| **gtk4-rs / relm4** | gtk4 0.11.5 (2026-09-20); relm4 0.11.0 | Bindings MIT / Apache-2.0 OR MIT; **GTK itself is LGPL-2.1-or-later** | Native on Linux; GTK on Windows/macOS is bundled and feels foreign [I] | AT-SPI on Linux; an AccessKit backend merged in GTK 4.18 made GTK apps accessible on Windows/macOS for the first time [V] | Not in GTK4 [I] | GL area / dmabuf paths exist [I] | Stable GTK4 ABI [I] | Active |
| **cxx-qt / Qt** | cxx-qt 0.10.0 (2026-08-24) | Bindings MIT OR Apache-2.0; **Qt is LGPLv3 / GPL / commercial** | Mature native on all 3 [I] | Qt accessibility on all 3 [I] | `QSystemTrayIcon` [I] | Qt RHI / QML scene graph [I] | Qt is stable; cxx-qt is 0.x | KDAB-maintained [V] |

Repository stars and last push on 2026-12-16 [V]: iced 32.3k (pushed 2026-12-16), egui 32.9k (2026-12-15), Slint 25.0k (2026-12-16), Makepad 7.7k (2026-12-16), GPUI 7.3k (2026-12-16), Xilem 5.6k (2026-12-15), Blitz 4.7k (2026-12-16), Freya 3.5k (2026-12-16), cxx-qt 1.6k (2026-12-15).

### A3. Licensing details that affect a closed-source desktop app

**Slint** [V, from slint.dev/pricing and the license text]

- **GPLv3**: only for GPLv3 apps.
- **Royalty-Free License 2.0** (free): grants use "as part of a Desktop, Mobile, or Web Application" ("Desktop" means designed to run on a PC or notebook). Conditions:
  - Attribution: either "Display the AboutSlint widget in an 'About' screen or dialog" or "Display the Slint attribution badge on a public webpage".
  - Not allowed in Embedded Systems.
  - Slint may not be distributed on its own, and you may not distribute an application "that exposes the APIs".
  - License notices in source form may not be removed.
- **Individual** ($0, pricing page): one person, own proprietary projects, no attribution required.
- **Paid tiers** (Micro Enterprise: under 10 people and up to EUR 2M; Small Enterprise: under 50 people and up to EUR 10M; Enterprise): no attribution, perpetual fallback license. The pricing page shows no prices.
- cargo-deny: Slint crates must be allowed through an exception for `LicenseRef-Slint-Royalty-free-2.0` (or the paid `LicenseRef-Slint-Software-3.0`).

**GTK (gtk4-rs, relm4)** [I, standard LGPL reading]: the Rust crates are MIT, but they link GTK, GLib, Pango and others, which are LGPL-2.1-or-later. Closed source is allowed with dynamic linking. You must ship replaceable shared libraries plus license texts and a source offer for the LGPL libraries. On Windows and macOS that means bundling the GTK runtime. Static linking would trigger relinking obligations.

**Qt (cxx-qt)** [V, qt.io]:
- Under LGPLv3, the app can stay closed "as long as all the requirements of LGPLv3 are met". Users must be able to re-link the app against a modified Qt and run the result, and "it is your obligation to provide the user with all necessary tools". Qt also requires a license copy, acknowledgement, and Qt source availability.
- Some modules (for example Qt Charts) are GPLv3-only for open-source users.
- Commercial "Qt for Small Business" Application Development (ADE-SB) is listed at EUR 546/year ($618) for companies with revenue and/or funding at or below EUR 1M. It runs 12 months and does not auto-renew.

**GPUI, egui, iced, Makepad, Freya, Blitz, Xilem**: permissive (Apache-2.0 and/or MIT) [V].

### A4. Tray integration with `tray-icon` 0.28.0 (2026-12-03, MIT OR Apache-2.0)

Platform notes from the tray-icon README [V]:

- Windows and the Linux AppIndicator backend need "an event loop ... running on the thread".
- macOS needs the event loop on the main thread, and the tray icon must be created there.
- Linux backends are `libappindicator`, which is the default and uses GTK 3 (`libgtk-3-dev`, `libappindicator3-dev` or `libayatana-appindicator3-dev`), and `ksni`, which uses StatusNotifierItem over D-Bus and "manages its own worker thread".
- `ksni` 0.3.9 is licensed **Unlicense** [V].

What this means for each framework [I, untested]:

- **GPUI**: the main thread runs a native event loop on Windows (Win32 message loop) and macOS (NSApplication), so creating the tray icon on the main thread should work there. On Linux, GPUI runs its own calloop-based loop rather than GTK's, so use the `ksni` feature and avoid the GTK backend. This needs a prototype.
- **egui/eframe and iced**: winit-based, with the same Linux consideration.
- GNOME shows StatusNotifierItem/AppIndicator icons only with the AppIndicator extension, which many distros preinstall. This is general knowledge I did not re-verify here. [U]

### A5. Recommendation

**Primary: GPUI 0.3.0**, pinned exactly (`gpui = "=0.3.0"`, `gpui_platform = "=0.3.0"`, `gpui-component = "=1.0.0"` if used), conditional on a 1-2 week spike that must pass all of these gates:

1. **Video on Windows and Linux.** Push decoded frames at the product's target resolution and frame rate through `img()`/`RenderImage` on Direct3D 11 (Windows) and wgpu (Linux). Measure CPU, GPU, end-to-end latency and frame pacing. GPU decoders usually output GPU surfaces (D3D11 textures, VA-API dmabufs). Without a surface path on those platforms each frame must be downloaded, converted and re-uploaded, so this is the most likely gate to fail. [I] If it fails, the only GPUI options are writing a D3D11/wgpu `PaintSurface` path (today `PaintSurface.image_buffer` is a macOS `CVPixelBuffer`, and the D3D11 and wgpu renderers skip it) as a fork or upstream contribution, or switching frameworks.
2. **Tray.** `tray-icon` (ksni on Linux) coexists with GPUI's event loop on all three OSes, including menu events delivered back into GPUI.
3. **Screen readers.** Smoke tests with Narrator and NVDA on Windows, VoiceOver on macOS, and Orca on Wayland and X11, using `gpui-component` widgets.
4. **Monitors.** Fullscreen on a chosen `DisplayId` on Windows, macOS, X11 and Wayland, including mixed DPI.
5. **Idle CPU.** Near-zero CPU with a static window and with the tray icon only.
6. **Toolchain.** The latest-stable-Rust policy, the `fxc.exe` dependency and the optional git `[patch]` entries are acceptable in CI.

**Fallback: egui/eframe 0.38.x.** It is the best fit if gate 1 fails:
- `register_native_texture` / `update_egui_texture_from_wgpu_texture` give a GPU-resident video path on Vulkan, D3D12 and Metal via wgpu.
- AccessKit is on by default.
- `ViewportBuilder::with_monitor(index)` gives borderless fullscreen on a chosen monitor ("On Wayland this is the only reliable way to target a specific output").
- Multi-viewport (multiple native windows) is built in, and the license is permissive.
- Trade-offs: immediate-mode UI with a "tool-like" default look, breaking changes on most minor releases, and tray via `tray-icon`. [V] for the APIs, [I] for the trade-offs.

**Second fallback: Slint 1.19.x.** Choose it if a declarative UI language, built-in tray, a stable 1.x API, and optional paid support outweigh the attribution requirement (or the cost of a paid tier) and the fact that the wgpu texture import is behind an `unstable-` feature tied to wgpu 30.

**Not recommended:**
- **iced**: no upstream screen-reader support as of 2026-12, and no release in 12 months.
- **Makepad**: accessibility closed as not planned.
- **Xilem/Masonry**: experimental.
- **Blitz/Dioxus Native**: beta.
- **Freya**: 0.6 still in alpha, small team.
- **GTK**: foreign look on Windows/macOS, LGPL bundling.
- **Qt**: LGPL relinking obligations, or a commercial license, plus a C++ toolchain.

### A6. Trial (2026-12-17)

The trial ran on the gates above that matter now that video is drawn by native
presenters (D26): tray, windows on a chosen monitor, idle CPU, accessibility,
parity, plus the license policy. Results and the decision (GPUI) are in
[DECISIONS.md](../DECISIONS.md) D11. How the numbers were taken:

- Two throwaway apps, `gpui =0.3.0` with `gpui_platform =0.3.0`, and `eframe
  =0.38.1` with `accesskit`, `wgpu`, `wayland`, `x11` and `system_fonts`; both with
  `tray-icon` 0.28 (no default features) on Windows and macOS and `ksni` 0.3.9
  (`blocking`, `async-io`) on Linux. Release profile as in the workspace.
- Idle CPU: `Process.TotalProcessorTime` read 10 s after start and again 60 s
  later, divided by the wall time; working set and thread count at the second
  read. Nothing was clicked or focused during the sample.
- Accessibility: `AutomationElement.FindAll(Descendants)` on each window of the
  process, printing control type, name, keyboard focusability and supported
  patterns. Read only.
- Monitor placement: the windows' bounding rectangles from the same tree, and
  `GetForegroundWindow` before and after start for focus.
- Licenses: `cargo deny check licenses` with the workspace's `deny.toml` and
  `[graph] targets` set to the six desktop triples. Without that setting
  cargo-deny also walks iOS and WebAssembly crates, which the product does not
  ship.
- macOS: `cargo clippy --all-targets --target aarch64-apple-darwin` (and
  `x86_64`) with the stand-in C compilers of `scripts/macos-typecheck`, then
  again after writing an empty `shaders.metallib` into
  `target/.../build/gpui_platform_apple/<hash>/out/`.
- Linux: release builds in WSL (Ubuntu 26.04) with the X11 and Wayland
  development packages already present there.

Answers to the open questions below that the trial settled: 1 and 2 no longer
apply (D26); 3: `ksni`, no GTK; 4: per-crate exceptions for `option-ext`,
`cbindgen`, `dwrote` (MPL-2.0) and `ksni` (Unlicense), approved by the owner; 8:
the workspace keeps pinning `rust-toolchain.toml` and bumps it when GPUI needs a
newer release.

---

## Part B: Phase 1 networking dependencies

### B1. Crate table

"Advisories" lists RustSec entries from `github.com/rustsec/advisory-db/crates/<name>` dated 2025-2026.

| Crate | Latest stable | Released | License | MSRV | Status | Notable concerns |
|---|---|---|---|---|---|---|
| quinn | 0.11.12 | 2026-09-14 | MIT OR Apache-2.0 | 1.85 | Active; main branch is at **0.12.0** (unreleased) | Default features: `log`, `platform-verifier`, `runtime-tokio`, `rustls-ring`, `bloom`. A breaking 0.12 is coming. |
| quinn-proto | 0.11.19 | 2026-09-30 | MIT OR Apache-2.0 | 1.85 | Active | **10 advisories in 2026** (RUSTSEC-2026-0037, -0185, -0338 to -0343, -0523, -0524), all denial-of-service. The newest two (RUSTSEC-2026-0523, -0524) need `>=0.11.19`. |
| rustls | 0.23.49 | 2026-12-11 | Apache-2.0 OR ISC OR MIT | 1.71 | Very active; `0.24.0-dev.3` prerelease exists | RUSTSEC-2026-0285 (`>=0.23.45`), -0346/-0347/-0348/-0349 (`>=0.23.46`). Default provider feature is `aws_lc_rs`. |
| rustls-webpki (transitive) | 0.103.x | n/a | n/a | n/a | n/a | Five 2026 advisories; need `>=0.103.16` (RUSTSEC-2026-0382). |
| aws-lc-rs | 1.20.0 | 2026-12-12 | ISC AND (Apache-2.0 OR ISC) | 1.71 | Active (AWS) | aws-lc-sys 0.48.0 SPDX: `ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0)`. Five aws-lc-sys advisories in March 2026 need `>=0.39.0`. |
| ring | 0.17.14 | 2025-03-11 | Apache-2.0 AND ISC | 1.66 | Maintained: commits as late as 2026-12-15; the "unmaintained" advisory RUSTSEC-2025-0007 was **withdrawn** | No release in 21 months. RUSTSEC-2025-0009 needs `>=0.17.12`. Versions below 0.17 are unmaintained (RUSTSEC-2025-0010). |
| rcgen | 0.14.12 | 2026-12-07 | MIT OR Apache-2.0 | 1.88 | Active (rustls org) | Defaults: `crypto`, `pem`, `ring`. RSA key generation needs aws-lc-rs. Ed25519 works with both backends. |
| mdns-sd | 0.23.0 | 2026-12-14 | Apache-2.0 OR MIT | 1.71 | Very active, roughly weekly releases | README: "This is still beta software." Breaking changes in 0.23.0 (subtype reporting). One main maintainer. |
| postcard | 1.2.0 | 2026-11-21 | MIT OR Apache-2.0 | 1.88 | Active; 2.0.0-rc.5 published 2026-12-13 | Wire format stable since 1.0. 2.0 changes the API, not the wire format. |
| serde | 1.0.230 | 2026-12-08 | MIT OR Apache-2.0 | 1.71 | Active | None. |
| tokio | 1.54.2 | 2026-12-11 | MIT | 1.85 | Active; LTS lines `1.51.x` (to 2027-03) and `1.53.x` (to 2027-09), both MSRV 1.71 | **1.54.0 yanked.** RUSTSEC-2026-0384 (race in `time::Interval` on 1.54.0, fixed in `>=1.54.1`); RUSTSEC-2026-0386 (unsound `AsyncFd::new`, fixed in 1.51.6+ / 1.53.3+). |
| tracing | 0.1.45 | 2026-12-14 | MIT | 1.71 | Active | None. |
| tracing-subscriber | 0.3.24 | 2026-12-14 | MIT | 1.71 | Active | RUSTSEC-2025-0055 (ANSI escape injection in logs) needs `>=0.3.20`. |
| clap | 4.6.10 | 2026-11-24 | MIT OR Apache-2.0 | 1.85 | Active | None. |
| thiserror | 2.0.21 | 2026-09-23 | MIT OR Apache-2.0 | 1.77 | Active | None. |
| anyhow | 1.0.105 | 2026-11-23 | MIT OR Apache-2.0 | 1.68 | Active | None. |
| socket2 | 0.6.7 | 2026-12-11 | MIT OR Apache-2.0 | 1.70 | Active (rust-lang org) | None recent. |
| gethostname | 1.1.0 | 2025-10-14 | **Apache-2.0** (not dual) | 1.71 | Maintained on Codeberg | Apache-2.0-only is fine under this policy. |
| bincode | 3.0.0 | 2025-12-16 | MIT | 1.85 | **Development ceased** | RUSTSEC-2025-0141: "Due to a doxxing and harassment incident, the bincode team has taken the decision to cease development permanently." The team considers 1.3.3 complete. Suggested alternatives: wincode, postcard, bitcode, rkyv. **Do not adopt.** |
| iroh | 1.7.0 | 2026-12-10 | MIT OR Apache-2.0 | 1.91 | Very active; 1.0 shipped 2026-06 | See B3. |
| libp2p | 0.57.1 | 2026-10-15 | MIT | 1.88 | Active | Large dependency graph; uses libp2p-quic 0.14 / libp2p-mdns 0.49 / libp2p-noise 0.47. |
| snow | 0.10.3 | 2026-12-01 | Apache-2.0 OR MIT | 1.87 | Active | RUSTSEC-2026-0626 (handshake rollback, unauthenticated DoS and potential key leak) needs `>=0.10.2` or `^0.9.7`. |

### B2. Details on the core crates

**quinn / quinn-proto** [V, docs.rs 0.11.12 / 0.11.19]

- **Datagrams**: `Connection::send_datagram`, `send_datagram_wait` (waits for buffer space under congestion), `read_datagram`, `max_datagram_size`, `datagram_send_buffer_space`.
- **Connection migration**: the server option `ServerConfig::migration` ("Whether to allow clients to migrate to new addresses ... Enabled by default"). There are also `preferred_address_v4/v6`. On the client side, `Endpoint::rebind` / `rebind_abstract` swaps the UDP socket live ("affecting all active connections"; connections to servers unreachable from the new address are lost). `Connection::stable_id` stays fixed across address changes.
- **`export_keying_material`**: present ("Derive keying material from this connection's TLS session secrets"). Use it for channel binding or deriving app-layer keys.
- Concerns:
  - The 2026 advisory burst means the lockfile must carry quinn-proto 0.11.19. A caret `quinn = "0.11.12"` allows that, but only `cargo update` plus `cargo deny check advisories` in CI enforces it.
  - The main branch's version is 0.12.0. Expect a migration, probably alongside rustls 0.24. [I]
  - Multipath and NAT traversal live in iroh's fork `noq` (MIT OR Apache-2.0, 1.7.0), not in upstream quinn 0.11. [V for noq's existence, I for the feature split]

**rustls and crypto providers** [V]

- rustls 0.23 default features are `aws_lc_rs, logging, prefer-post-quantum, std, tls12`. `ring` is opt-in.
- If both providers are compiled in and no default is installed, rustls panics: "Could not automatically determine the process-level CryptoProvider from Rustls crate features. Call CryptoProvider::install_default() ... or make sure exactly one of the 'aws-lc-rs' and 'ring' features is enabled." (`rustls/src/crypto/mod.rs`, tag `v/0.23.49`). quinn defaults to `rustls-ring`, so a crate that also depends on `rustls` with default features ends up with both providers. Pick one provider for the whole workspace, or call `install_default()` first thing in `main`.
- **ring**:
  - License: `Apache-2.0 AND ISC` since 0.17.10. 0.17.0-0.17.9 declared a non-standard (OpenSSL-style) license that needed a cargo-deny `clarify`. The LICENSE file says new code is ISC and BoringSSL-derived code is Apache-2.0 (some ISC).
  - Windows build: MSVC Build Tools ("Desktop development with C++"). The crates.io package includes precompiled objects for the x86/x86-64 assembly, so no NASM and no Perl are needed. aarch64-pc-windows-msvc additionally needs the "VS 2022 C++ ARM64 build tools" and "clang" components.
- **aws-lc-rs**:
  - License: see the table; all terms are permissive.
  - Windows non-FIPS build: a C/C++ compiler plus NASM on x86-64. NASM can be avoided only if **no NASM is found and** `AWS_LC_SYS_PREBUILT_NASM=1` is set or the `prebuilt-nasm` feature is on. aarch64 needs clang-cl. CMake is not needed for non-FIPS builds.
  - FIPS builds need CMake, Go, Ninja and bindgen (libclang) on Windows.
  - The GitHub `windows-2025` image lists CMake, LLVM and Perl, **but not NASM**, so CI must set `AWS_LC_SYS_PREBUILT_NASM=1` or install NASM. [V for the image README, I for the consequence]
- **Recommendation** [I]: use **ring** for Phase 1. It is the quinn default, has the simplest Windows build (no NASM), and covers Ed25519, ECDSA and ChaCha20/AES-GCM. Switch to aws-lc-rs only if you need FIPS, post-quantum key exchange by default, or RSA key generation.

**rcgen** [V]: `KeyPair::generate_for(&rcgen::PKCS_ED25519)` generates an Ed25519 PKCS#8 key on both backends (`SignAlgo::EdDsa` uses `Ed25519KeyPair::generate_pkcs8`). Combined with `CertificateParams` this produces self-signed Ed25519 certificates. For pinning, verify the peer certificate's public key or hash in a custom `ServerCertVerifier` / `ClientCertVerifier` rather than relying on WebPKI. [I]

**mdns-sd** [V]

- **Architecture**: runs its own daemon thread, uses `flume` channels, and has no async-runtime dependency.
- **Platforms**: README: "supports macOS, Linux and Windows", "supports IPv4 and IPv6". Tested for basic compatibility with Avahi, macOS `dns-sd`, and iOS Bonjour.
- **Port 5353 sharing**: the socket is created with `set_reuse_address(true)` and, where available, `set_reuse_port(true)`. Docs: the daemon fails to start when "the port is held by another process without `SO_REUSEADDR`". If only IPv4 or only IPv6 can be bound, the daemon still runs, and `status()` reports which.
- **Interface changes**: polls for IP changes every 5 s by default (`IP_CHECK_INTERVAL_IN_SECS_DEFAULT = 5`; `set_ip_check_interval`, 0 disables). Interfaces can be filtered with `enable_interface` / `disable_interface(IfKind)`. Apple P2P interfaces (awdl0, llw0) are excluded by default. `monitor()` delivers `DaemonEvent`s.
- **RFC gaps** (README compliance table): no unicast responses (RFC 6762 section 5.4) and no multipacket known-answer suppression on the responder side.
- **Recent fixes**: several interface-related fixes landed in Nov-Dec 2026, for example a macOS bug where leaving a multicast group by a vanished address dropped another interface's membership (#543), and per-interface record caching (#582, open).
- **Coexistence with OS responders**:
  - Windows 10 1703+ has a built-in mDNS stack. Microsoft's networking team says multiple listeners can share UDP 5353 and that the built-in stack "will not stop other first- and third-party mDNS resolvers". Coexistence relies on `SO_REUSEADDR`, which mdns-sd sets. [V Microsoft blog, I applied to mdns-sd]
  - On macOS (mDNSResponder) and Linux (Avahi), SO_REUSEPORT/REUSEADDR sharing is the usual approach. Exact behavior under Avahi with `disallow-other-stacks=yes` was not verified. [U]
  - Alternative: `zeroconf` 0.18.0 wraps the OS responders (Bonjour/Avahi). Its crates.io license field is "non-standard" (the GitHub repo says MIT), and Avahi itself is LGPL. It was last released 2026-04. [V metadata, I licensing]
- **Platform permissions**:
  - macOS 15+ has Local Network Privacy. Apps are added under System Settings > Privacy & Security > Local Network after they first try to access the local network. The multicast entitlement is "neither required nor supported on macOS" (forum quote of TN3179). Developer forums report permission resets after OS updates and flaky multicast on 15.x/26.x. Plan for a first-run prompt and a troubleshooting path. [V Apple forum/TN3179 summary, S for the bug reports]
  - Windows Firewall will prompt for inbound UDP (5353 and the QUIC port) unless the installer adds rules. [I]

**postcard** [V]: "As of v1.0.0, `postcard` has a documented and stable wire format." Wire spec 1.1 (still a pre-release document) "makes no changes to the postcard wire format itself", and "The postcard crate versions 1.x.y and postcard 2.x.y all implement the wire format described by the 1.x specifications." Pin 1.2.0 now. 2.0 is an API migration, not a protocol break. Postcard does not version your messages: put a protocol version field in your handshake. [I]

### B3. Alternatives

| Option | License | Facts | Fit |
|---|---|---|---|
| **iroh** 1.7.0 | MIT OR Apache-2.0 | 1.0 released 2026-06 with wire and API stability: "Any change that affects the wire stability of iroh will always coincide with a major release." Uses its own QUIC stack `noq` (QUIC multipath, NAT traversal), not quinn. `RelayMode::{Disabled, Default, Staging, Custom(RelayMap)}`, where `Default` uses "production relay servers from n0". "Public relays are rate-limited for relayed traffic, which can change at any time." Relay binaries are open source and self-hostable, and hosted relays are sold. Supports "full local-first configurations". The default n0 preset also uses n0-hosted DNS/Pkarr address lookup. Default features include `portmapper` and `tls-ring-ml-kem`. Dependencies include `reqwest`. [V] | **Relays are not mandatory**: use `RelayMode::Disabled` or `Custom` and turn off n0 address lookup for LAN-only use. The defaults phone home to n0 infrastructure, so configure them explicitly. It is a much larger dependency than quinn + mdns-sd. Worth considering if Phase 2 needs NAT traversal across networks. [I] |
| **libp2p** 0.57.1 | MIT | Modular P2P stack (QUIC, mDNS, Noise, Kademlia, and more). [V] | Heavier than needed for a LAN app; peer IDs and multiaddrs add concepts. [I] |
| **snow** 0.10.3 | Apache-2.0 OR MIT | Noise protocol framework; advisory fixed in 0.10.2. [V] | Only needed if you drop TLS for a custom Noise handshake. QUIC requires TLS 1.3, so snow does not fit with quinn. [I] |
| bitcode 0.6.9 / wincode 0.6.3 / rkyv 0.8.18 | MIT OR Apache-2.0 / Apache-2.0 / MIT | Alternatives named in the bincode advisory. [V] | postcard already covers the need. [I] |

### B4. Suggested dependency declarations (Phase 1)

```toml
[dependencies]
quinn = { version = "0.11.12", default-features = false, features = ["runtime-tokio", "rustls-ring", "log"] }
rustls = { version = "0.23.49", default-features = false, features = ["ring", "std", "logging"] }
rcgen = { version = "0.14.12", default-features = false, features = ["crypto", "ring", "pem"] }
mdns-sd = "0.23.0"        # 0.x: caret already limits to 0.23.x; read CHANGELOG before each bump
postcard = { version = "1.2.0", features = ["use-std"] }
serde = { version = "1.0.230", features = ["derive"] }
tokio = { version = "1.54.2", features = ["rt-multi-thread", "macros", "net", "time", "sync"] }  # or "~1.53" for LTS
tracing = "0.1.45"
tracing-subscriber = { version = "0.3.24", features = ["env-filter"] }
clap = { version = "4.6.10", features = ["derive"] }
thiserror = "2.0.21"
anyhow = "1.0.105"
socket2 = "0.6.7"
gethostname = "1.1.0"
```

Notes [I]:

- Disabling quinn's defaults drops `platform-verifier`, which is not needed for pinned self-signed certificates, and `bloom`. Re-add `bloom` if you enable 0-RTT on the server, since it provides the replay-protection token log.
- Commit `Cargo.lock`. Run `cargo deny check advisories` on every PR so the quinn-proto, rustls-webpki and tokio floors are enforced through the lockfile, not just through the manifest.
- Feature names were taken from crates.io metadata [V]. The combination was not compiled for this report. [U]

---

## Part C: License policy (cargo-deny)

### C1. How current cargo-deny works [V]

cargo-deny 0.22.3 (2026-12-03). In the `[licenses]` section, "all licenses are denied unless explicitly allowed". The old keys `deny`, `copyleft`, `unlicensed`, `allow-osi-fsf-free` and `default` were removed and now cause errors. Since 0.18.4, GNU licenses are matched pedantically: `GPL-3.0-only` and `GPL-3.0-or-later` are distinct. Per-crate `exceptions` and hashed `clarify` entries are the escape hatches. `private = { ignore = true }` skips your own unpublished workspace crates.

### C2. Recommended `deny.toml` licenses section

```toml
[graph]
# Check the real shipping targets so platform-only crates are covered
targets = [
  "x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc",
  "x86_64-apple-darwin", "aarch64-apple-darwin",
  "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu",
]

[licenses]
confidence-threshold = 0.93
private = { ignore = true }
allow = [
  "MIT",
  "MIT-0",
  "Apache-2.0",
  "Apache-2.0 WITH LLVM-exception",   # wasi/wasm-related crates
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",                              # ring, aws-lc, libloading
  "Zlib",                             # foldhash, slotmap
  "0BSD",
  "BSL-1.0",                          # clipboard-win, error-code (winit/arboard stacks)
  "Unicode-3.0",                      # unicode-ident and ICU data
  "CC0-1.0",
  "MPL-2.0",                          # file-level copyleft: allowed only if MPL files are used unmodified
]
exceptions = [
  # Add only when the crate actually appears in the graph:
  { crate = "ksni", allow = ["Unlicense"] },                                   # tray-icon Linux SNI backend
  { crate = "webpki-roots", allow = ["CDLA-Permissive-2.0"] },                 # only if bundling Mozilla roots
  { crate = "webpki-root-certs", allow = ["CDLA-Permissive-2.0"] },
  { crate = "epaint_default_fonts", allow = ["OFL-1.1", "Ubuntu-font-1.0"] },  # only if egui is chosen
  # { crate = "slint", allow = ["LicenseRef-Slint-Royalty-free-2.0"] },        # plus every i-slint-* crate, only if Slint is chosen
]
```

Rationale for the edges [I]:

- **MPL-2.0** is allowed globally because common crates such as `option-ext` (via `dirs`) use it. Changes to MPL-covered files must be published. If legal prefers, move it to `exceptions`.
- **Unlicense** is kept as an exception because some legal teams question public-domain dedications.
- Dual-licensed expressions such as `self_cell` (`Apache-2.0 OR GPL-2.0-only`) and `r-efi` (`MIT OR Apache-2.0 OR LGPL-2.1-or-later`) pass because one permissive branch is allowed.

### C3. Denied by omission

Do not add any of these to `allow`:

- `GPL-2.0-only`, `GPL-2.0-or-later`, `GPL-3.0-only`, `GPL-3.0-or-later`
- `AGPL-3.0-only`, `AGPL-3.0-or-later`
- `LGPL-2.0-*`, `LGPL-2.1-*`, `LGPL-3.0-*` (approve case by case through `exceptions`, and only with dynamic linking and a written compliance plan)
- `SSPL-1.0`, `BUSL-1.1`, `Elastic-2.0`, Commons Clause variants, `CC-BY-NC-*`, `CC-BY-SA-*` (for code)
- `OSL-3.0`, `EUPL-1.2`, `CDDL-1.0`/`1.1`, `CPAL-1.0`
- `WTFPL` (legally ambiguous)
- Anything "non-standard" or unlicensed without a reviewed `clarify`

### C4. Copyleft to watch for in this domain

| Item | License | Why it matters |
|---|---|---|
| `slint` | GPL-3.0-only unless you pick the royalty-free or paid LicenseRef [V] | cargo-deny fails until you add an exception, and the exception itself is a decision to accept the Slint terms. |
| GTK4 / GLib / Pango (via gtk4-rs, relm4; also the default `tray-icon` / `muda` Linux backends through GTK 3) | LGPL-2.1-or-later [I] | System library, dynamically linked. cargo-deny cannot see it. |
| Qt (via cxx-qt) | LGPLv3 / GPL / commercial [V] | Relinking obligations; some modules are GPL-only. |
| FFmpeg (e.g. via `ffmpeg-next` / `ffmpeg-sys-next`, whose crates are **WTFPL**) | LGPL-2.1+; becomes GPL with `--enable-gpl` or GPL libraries such as libx264 [V ffmpeg.org] | The LGPL checklist requires dynamic linking, shipping the exact source, and avoiding GPL parts. |
| `x264` crate (MIT) wrapping libx264 | libx264 is GPL [V crate license; libx264 GPL per ffmpeg.org warning] | **cargo-deny passes the MIT wrapper.** The native library is GPL. |
| GStreamer (`gstreamer` crate is MIT OR Apache-2.0) | GStreamer core is LGPL; some plugin sets are GPL [I] | Audit the plugins you ship. |
| Avahi (via `zeroconf` on Linux) | LGPL-2.1 [I] | System daemon/library. Dynamic use is normal, but note it. |

cargo-deny only reads Rust crate metadata. Native libraries pulled in through `pkg-config`, vendored C sources, or runtime-loaded DLLs need a separate audit, for example an SBOM plus manual review of every `-sys` crate. [I]

If GPUI's optional `calloop` / `khronos-egl` git patches are used, add them to `[sources] allow-git` explicitly. [I]

---

## Part D: GitHub Actions for a private repository on a personal Free account

### D1. Billing and runners [V, docs.github.com, fetched 2026-12-16]

| Item | Fact |
|---|---|
| Included usage (GitHub Free, personal) | **$12 USD of included compute per month**, "expressed as a monetary amount, not a fixed number of minutes". Artifact storage 500 MB, shared with GitHub Packages. Cache 10 GB per repository. Without a payment method, usage is blocked once the included amount is used up. GitHub Pro includes $18. |
| Multipliers | The current docs have **no minute multipliers**; they use per-minute SKU rates. Equivalent ratios against Linux x64 2-core are computed in the next row. [I arithmetic] |
| Per-minute rates (standard runners) | Linux 1-core x64 (`ubuntu-slim`) $0.002; **Linux 2-core x64 $0.006** (about 2,000 min/month from $12); **Linux 2-core arm64 $0.005** (about 2,400 min; 0.83x); **Windows 2-core x64 $0.010** (about 1,200 min; 1.67x); Windows 2-core arm64 $0.010; **macOS 3- or 4-core (M1 or Intel) $0.062** (about 193 min; about 10.3x). |
| Public repos / self-hosted | Standard runners in public repos are free. Self-hosted runners "remain free" and do not reduce included usage. |
| arm64 Linux in private repos | **Available.** Changelog 2026-01-29: "Linux and Windows arm64 standard GitHub-hosted runners are now supported in private repositories". Labels `ubuntu-24.04-arm`, `ubuntu-22.04-arm` and `windows-11-arm`; the runners reference also lists `ubuntu-26.04-arm`. Private repos get 2 vCPUs (public repos get 4). Usage counts toward included usage at $0.005/min. |
| macos-13 (Intel) | **Gone.** The changelog of 2025-09-19 announced brownouts in November 2025 and full retirement by 2025-12-04. Intel replacements: `macos-15-intel`. The same changelog said Intel macOS support ends when the macOS 15 image is retired in Fall 2027, yet the current runners reference also lists **`macos-26-intel`** for private repos. Trust the live reference. |
| Branch protection / rulesets on Free private repos | **Not available.** The plans page lists "Protected branches" among the private-repository features that GitHub Pro adds over Free. Docs pages state "Rulesets are available in public repositories with GitHub Free and GitHub Free for organizations, and in public and private repositories with GitHub Pro, GitHub Team, and GitHub Enterprise Cloud." That sentence was seen on the GHES-versioned page and in search snippets; the github.com page's availability banner did not render in fetches. |

Practical budget note [I]: a 3-OS matrix spends most of its budget on macOS. One 10-minute macOS job costs $0.62, so $12 covers about 19 such jobs a month with nothing else. Run macOS jobs only on `main`, tags, or a nightly schedule, and run PR checks on Linux, with Windows on demand.

### D2. Current action versions [V, GitHub releases API, 2026-12-16]

| Action | Latest | Use | Notes |
|---|---|---|---|
| `actions/checkout` | v7.0.1 (2026-07-20) | `@v7` | v7.0.0 blocks checking out fork PRs under `pull_request_target` and `workflow_run`, and moved to ESM. |
| `Swatinem/rust-cache` | v2.9.3 (2026-10-20) | `@v2` | |
| `dtolnay/rust-toolchain` | branch-based, no semver | `@stable` (or `@1.xx.y`; use `@master` when passing a `toolchain:` input) | README example uses `actions/checkout@v7`. |
| `actions/upload-artifact` | v7.0.2 (2026-10-07) | `@v7` | v7 adds direct single-file uploads (`archive: false`); runs on Node 24 since v6. |
| `actions/download-artifact` | v8.0.2 (2026-10-07) | `@v8` | v8: hash mismatches now **error** by default, and non-zip artifacts are not unzipped (`skip-decompress`). |
| `softprops/action-gh-release` | v3.0.6 (2026-12-13) | `@v3` | v3 moved to Node 24; `v2.6.2` is the last Node 20 line. |
| `EmbarkStudios/cargo-deny-action` | v2.1.5 (2026-11-27) | `@v2` | |
| `actions/cache` | v6.1.0 (2026-06-26) | n/a | Not needed if you use rust-cache. |

**Releases:** use `gh release create "$TAG" dist/* --generate-notes` with `permissions: contents: write` and `GH_TOKEN: ${{ github.token }}`. GitHub CLI is preinstalled on the Ubuntu 24.04, Windows 2025 and macOS 15 arm64 images (2.106.x) [V], so it needs no third-party action. If you use any third-party action, pin it to a commit SHA. [I]

**Windows CI and aws-lc-rs:** the `windows-2025` image has CMake, LLVM and Perl but no NASM listed [V]. Only relevant if you choose aws-lc-rs; see B2.

---

## Open questions

1. **Video pipeline**: What frame format does the decoder produce on each OS (D3D11 texture, VA-API dmabuf, `CVPixelBuffer`, or CPU NV12/BGRA), and what are the target resolution and frame rate? This decides whether GPUI's CPU-upload path is acceptable on Windows and Linux.
2. **GPUI fork tolerance**: Is the team willing to write and maintain a D3D11/wgpu surface path (and possibly a Windows child-window `NativeView`) until upstream accepts it?
3. **Linux tray backend**: `ksni` (Unlicense, no GTK, its own thread) or `libappindicator` (GTK 3 in-process)? Does the product need to support GNOME without the AppIndicator extension?
4. **Legal sign-off**: MPL-2.0 globally or by exception, Unlicense (`ksni`), CDLA-Permissive-2.0 (only if bundling WebPKI roots), and Slint attribution if Slint becomes the fallback.
5. **FIPS or post-quantum requirements**: If either is required, aws-lc-rs replaces ring and Windows CI needs NASM (or `AWS_LC_SYS_PREBUILT_NASM=1`). FIPS builds also need CMake, Go, Ninja and libclang.
6. **mDNS coexistence testing**: Avahi configured with `disallow-other-stacks=yes`, Windows with Bonjour installed alongside the built-in stack, and macOS Local Network permission resets after OS updates all need hands-on tests. None were verified here.
7. **Branch protection**: Upgrade to GitHub Pro (or move to an organization on Team) if PR gating with required checks is needed. Free private repos cannot enforce it.
8. **Rust toolchain policy**: GPUI tracks latest stable, and Xilem already requires 1.100. Decide whether the workspace pins `rust-toolchain.toml` and bumps it every 6 weeks.

---

## Sources

### Part A
- GPUI crate metadata: https://crates.io/crates/gpui (API: https://crates.io/api/v1/crates/gpui)
- GPUI repository and README: https://github.com/zed-industries/gpui
- GPUI site: https://gpui.rs
- GPUI Linux platform docs: https://gpui.rs/docs/platforms/linux/
- GPUI Windows platform docs: https://gpui.rs/docs/platforms/windows/
- GPUI accessibility guide: https://gpui.rs/docs/app/accessibility/
- Zed blog, "GPUI Has Its Own Repository" (2026-12-09): https://zed.dev/blog/gpui-own-repository
- AlphaSignal coverage [S]: https://alphasignal.ai/news/zed-spins-off-gpui-0-3-0-as-a-standalone-open-source-rust-ui-framework
- `WindowOptions` docs: https://docs.rs/gpui/0.3.0/gpui/struct.WindowOptions.html
- GPUI surface element (macOS-only): https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/elements/surface.rs
- GPUI scene (`PaintSurface`): https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/scene.rs
- D3D11 renderer (`draw_surfaces` stub): https://github.com/zed-industries/gpui/blob/main/crates/gpui_renderer_d3d11/src/directx_renderer.rs
- wgpu renderer (surfaces not implemented): https://github.com/zed-industries/gpui/blob/main/crates/gpui_renderer_wgpu/src/wgpu_renderer.rs
- wgpu renderer Cargo.toml: https://github.com/zed-industries/gpui/blob/main/crates/gpui_renderer_wgpu/Cargo.toml
- `NativeView` (macOS-only): https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/window/native_view.rs
- Platform trait (displays, fullscreen, appearance): https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/platform.rs
- GPUI examples: https://github.com/zed-industries/gpui/tree/main/crates/gpui/examples
- Blade to wgpu commit (#46758): https://git.secluded.site/zed/commit/af8ea0d6c26192c45f44f473c0d4a7d6f72ed018
- gpui-video-player README: https://docs.rs/crate/gpui-video-player/0.1.2/source/README.md
- gpui-component: https://crates.io/crates/gpui-component, https://github.com/longbridge/gpui-kit
- Slint pricing: https://slint.dev/pricing
- Slint Royalty-free License 2.0: https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md
- Slint 1.17 release (system tray): https://slint.dev/blog/slint-1.17-released
- Slint wgpu_30 module: https://docs.rs/slint/1.19.1/slint/wgpu_30/index.html
- Slint crate: https://crates.io/crates/slint
- iced 0.14.0 release notes: https://github.com/iced-rs/iced/releases/tag/0.14.0
- iced accessibility issue #552: https://github.com/iced-rs/iced/issues/552
- iced PRs #1849 / #3111 / #3577: https://github.com/iced-rs/iced/pull/1849, https://github.com/iced-rs/iced/pull/3111, https://github.com/iced-rs/iced/pull/3577
- eframe crate (features): https://crates.io/crates/eframe
- egui `ViewportBuilder`: https://docs.rs/egui/0.38.1/egui/viewport/struct.ViewportBuilder.html
- egui-wgpu `Renderer`: https://docs.rs/egui-wgpu/latest/egui_wgpu/struct.Renderer.html
- Makepad repository: https://github.com/makepad/makepad
- Makepad accessibility issue #196: https://github.com/makepad/makepad/issues/196
- makepad-widgets crate: https://crates.io/crates/makepad-widgets
- Freya: https://github.com/freya-rs/freya, https://crates.io/crates/freya
- Blitz README: https://github.com/DioxusLabs/blitz
- Xilem README: https://github.com/linebender/xilem
- tray-icon README: https://github.com/tauri-apps/tray-icon
- ksni crate: https://crates.io/crates/ksni
- GTK accessibility update (AccessKit backend in 4.18): https://blog.gtk.org/2025/05/12/an-accessibility-update/
- Qt for Small Business pricing: https://www.qt.io/pricing/qt-for-small-business
- Qt LGPL obligations: https://www.qt.io/development/open-source-lgpl-obligations, https://www.qt.io/faq/3.7.-what-are-my-obligations-when-using-qt-under-the-lgpl
- cxx-qt crate: https://crates.io/crates/cxx-qt
- AccessKit: https://github.com/AccessKit/accesskit

### Part B
- crates.io pages (version, date, license, MSRV, features): https://crates.io/crates/quinn, https://crates.io/crates/quinn-proto, https://crates.io/crates/rustls, https://crates.io/crates/aws-lc-rs, https://crates.io/crates/aws-lc-sys, https://crates.io/crates/ring, https://crates.io/crates/rcgen, https://crates.io/crates/mdns-sd, https://crates.io/crates/postcard, https://crates.io/crates/serde, https://crates.io/crates/tokio, https://crates.io/crates/tracing, https://crates.io/crates/tracing-subscriber, https://crates.io/crates/clap, https://crates.io/crates/thiserror, https://crates.io/crates/anyhow, https://crates.io/crates/socket2, https://crates.io/crates/gethostname, https://crates.io/crates/bincode, https://crates.io/crates/iroh, https://crates.io/crates/noq, https://crates.io/crates/libp2p, https://crates.io/crates/snow, https://crates.io/crates/zeroconf
- quinn `Connection`: https://docs.rs/quinn/0.11.12/quinn/struct.Connection.html
- quinn `Endpoint`: https://docs.rs/quinn/0.11.12/quinn/struct.Endpoint.html
- quinn-proto `ServerConfig`: https://docs.rs/quinn-proto/0.11.19/quinn_proto/struct.ServerConfig.html
- quinn repository (main at 0.12.0): https://github.com/quinn-rs/quinn
- RustSec advisories (directories read): https://github.com/rustsec/advisory-db/tree/main/crates/quinn-proto, https://github.com/rustsec/advisory-db/tree/main/crates/rustls, https://github.com/rustsec/advisory-db/tree/main/crates/rustls-webpki, https://github.com/rustsec/advisory-db/tree/main/crates/aws-lc-sys, https://github.com/rustsec/advisory-db/tree/main/crates/ring, https://github.com/rustsec/advisory-db/tree/main/crates/tokio, https://github.com/rustsec/advisory-db/tree/main/crates/tracing-subscriber, https://github.com/rustsec/advisory-db/tree/main/crates/snow, https://github.com/rustsec/advisory-db/blob/main/crates/bincode/RUSTSEC-2025-0141.md
- bincode cessation README (linked by the advisory): https://git.sr.ht/~stygianentity/bincode/tree/v3.0/item/README.md
- rustls provider selection source: https://github.com/rustls/rustls/blob/v/0.23.49/rustls/src/crypto/mod.rs
- rustls `CryptoProvider` docs: https://docs.rs/rustls/0.23.49/rustls/crypto/struct.CryptoProvider.html
- aws-lc-rs requirements: https://aws.github.io/aws-lc-rs/requirements/index.html, https://aws.github.io/aws-lc-rs/requirements/windows.html, https://github.com/aws/aws-lc-rs/blob/main/book/src/requirements/windows.md
- ring LICENSE and BUILDING: https://github.com/briansmith/ring/blob/main/LICENSE, https://github.com/briansmith/ring/blob/main/BUILDING.md
- rcgen key pair source: https://github.com/rustls/rcgen/blob/main/rcgen/src/key_pair.rs
- rcgen `PKCS_ED25519`: https://docs.rs/rcgen/0.14.12/rcgen/static.PKCS_ED25519.html
- mdns-sd README, CHANGELOG and source: https://github.com/keepsimple1/mdns-sd, https://github.com/keepsimple1/mdns-sd/blob/main/CHANGELOG.md, https://github.com/keepsimple1/mdns-sd/blob/main/src/service_daemon.rs
- mdns-sd `ServiceDaemon`: https://docs.rs/mdns-sd/0.23.0/mdns_sd/struct.ServiceDaemon.html
- Microsoft, "mDNS in the Enterprise": https://techcommunity.microsoft.com/blog/networkingblog/mdns-in-the-enterprise/3275777
- Apple TN3179 (Local Network Privacy): https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy
- Apple forum, multicast on Sequoia: https://developer.apple.com/forums/thread/757824, https://developer.apple.com/forums/thread/809211
- postcard README and wire spec 1.1: https://github.com/jamesmunns/postcard, https://postcard.rs/wire/1.1/spec.html
- tokio README (LTS policy): https://github.com/tokio-rs/tokio
- iroh 1.0 announcement: https://iroh.computer/blog/v1
- iroh `RelayMode`: https://docs.rs/iroh/latest/iroh/endpoint/enum.RelayMode.html
- noq: https://github.com/n0-computer/noq
- gethostname: https://codeberg.org/swsnr/gethostname.rs

### Part C
- cargo-deny licenses config: https://github.com/EmbarkStudios/cargo-deny/blob/main/docs/src/checks/licenses/cfg.md
- cargo-deny crate: https://crates.io/crates/cargo-deny
- FFmpeg legal: https://ffmpeg.org/legal.html
- License fields of transitive crates (crates.io): https://crates.io/crates/unicode-ident, https://crates.io/crates/r-efi, https://crates.io/crates/foldhash, https://crates.io/crates/option-ext, https://crates.io/crates/self_cell, https://crates.io/crates/epaint_default_fonts, https://crates.io/crates/webpki-roots, https://crates.io/crates/clipboard-win, https://crates.io/crates/ffmpeg-next, https://crates.io/crates/x264, https://crates.io/crates/gstreamer

### Part D
- Actions billing: https://docs.github.com/en/billing/concepts/product-billing/github-actions
- Runner pricing: https://docs.github.com/en/billing/reference/actions-runner-pricing
- GitHub-hosted runners reference: https://docs.github.com/en/actions/reference/runners/github-hosted-runners
- arm64 in private repos (2026-01-29): https://github.blog/changelog/2026-01-29-arm64-standard-runners-are-now-available-in-private-repositories
- macOS 13 retirement (2025-09-19): https://github.blog/changelog/2025-09-19-github-actions-macos-13-runner-image-is-closing-down/
- GitHub plans: https://docs.github.com/en/get-started/learning-about-github/githubs-plans
- Protected branches: https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches
- Rulesets (availability sentence on the versioned page): https://docs.github.com/en/enterprise-server@3.21/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets, https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/about-rulesets
- Action releases: https://github.com/actions/checkout/releases, https://github.com/Swatinem/rust-cache/releases, https://github.com/dtolnay/rust-toolchain, https://github.com/actions/upload-artifact/releases, https://github.com/actions/download-artifact/releases, https://github.com/softprops/action-gh-release/releases, https://github.com/EmbarkStudios/cargo-deny-action/releases
- Runner image READMEs (GitHub CLI, CMake, NASM check): https://github.com/actions/runner-images/blob/main/images/ubuntu/Ubuntu2404-Readme.md, https://github.com/actions/runner-images/blob/main/images/windows/Windows2025-VS2026-Readme.md, https://github.com/actions/runner-images/blob/main/images/macos/macos-15-arm64-Readme.md
