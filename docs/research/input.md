# Software KVM input: capture, suppression, injection, and layouts

Research date: 2026-12-16. Scope: a closed-source, possibly commercial Rust application that captures the keyboard and mouse on one computer and injects the events on others over a LAN (Windows 11, macOS on Apple Silicon, Linux on X11 and on Wayland with GNOME, KDE Plasma, Sway/wlroots, and Hyprland). Requirement: never bypass OS security.

## How to read this report

- **[V]** Verified. Backed by the cited source (official docs, source code read on 2026-12-16, release notes, or the GitHub/crates.io APIs queried on 2026-12-16).
- **[I]** Inference. My conclusion from verified facts. It needs confirmation on real hardware.
- **[U]** Unverified. I looked and could not confirm it, or the only source was secondary.
- Source tags such as `[S12]` refer to the numbered list at the end.
- This is a technical survey, not legal advice. Check license conclusions with counsel before shipping.

---

## Executive summary

**Recommended approach per platform**

| Platform | Capture and suppress | Inject | Fallback |
|---|---|---|---|
| Windows 11 | `WH_KEYBOARD_LL` + `WH_MOUSE_LL` on a dedicated thread; return nonzero to swallow events while a remote screen is active; compute deltas from the hook point while the cursor is parked | `SendInput` with `KEYEVENTF_SCANCODE` and relative or absolute mouse input | Opt-in signed service (LocalSystem) for UAC, lock and login screens, as Mouse Without Borders does; UIAccess build or elevated mode for elevated windows |
| macOS | Active `CGEventTap` (default option, not listen-only) plus `CGAssociateMouseAndMouseCursorPosition(false)` and cursor hiding | `CGEventPost` at the HID tap location, keycodes translated from HID usages | None that avoids the PostEvent permission. Without it, the app can only listen |
| Linux X11 | XInput2 raw events plus `XGrabKeyboard`/`XGrabPointer` while remote | XTest | uinput |
| GNOME and KDE Wayland | InputCapture portal + libei (receiver context) | RemoteDesktop portal + `ConnectToEIS` (libei sender) | uinput, opt-in |
| Hyprland | InputCapture portal (Hyprland 0.56+ with xdg-desktop-portal-hyprland 1.4.0+) | wlr virtual pointer + virtual keyboard protocols (the RemoteDesktop portal is not merged) | layer-shell edge capture; uinput |
| Sway and other wlroots | layer-shell edge surface (the lan-mouse approach); xdg-desktop-portal-wlr has no InputCapture | wlr virtual pointer + virtual keyboard | uinput |

Wire format: physical key position as a USB HID usage (W3C `code`) plus an optional Unicode hint. Characters are produced by the receiving computer's own layout.

**Biggest risks**

1. **macOS 27.3 permission change.** Apps without an assistive-technology entitlement now ask for the PostEvent right (needed for consuming taps and `CGEventPost`) under "System & App Protection Override". Developers report no system prompt, a full override with five warning confirmations, and a persistent menu bar indicator. One developer reports that the narrower "Choose Apps" grant does not allow a consuming tap. 27.3 was in beta or RC in December 2026. [S30][S31][S32][S33][S34]
2. **Wayland fragmentation.** xdg-desktop-portal-wlr (Sway) implements neither InputCapture nor RemoteDesktop. Hyprland InputCapture shipped in July 2026 and still has open bugs. Persistent InputCapture permission needs GNOME 51+ or Plasma 6.7+. Ubuntu 26.04 LTS ships GNOME 50, so users get a dialog every session there. [S56][S57][S61][S65][S69][S81]
3. **Windows privileged surfaces.** UAC prompts, the lock and login screens, and Ctrl+Alt+Del need a LocalSystem service. That is a security liability, and Microsoft warns about it for Mouse Without Borders. [S11][S14][S17] UIPI drops input to elevated windows without an error. [S6]
4. **Games and anti-cheat** may ignore or flag injected input. [S20][S21][S22]
5. **macOS Secure Event Input** stops keystroke capture on a Mac acting as the source while a password field (or a password manager stuck in secure mode) holds it. [S25][S39][S40]

**License blockers.** These can be studied but not reused in closed source: Deskflow, Synergy, Input Leap, and Barrier (GPL-2.0 with OpenSSL exception), lan-mouse and its `input-capture`/`input-emulation` crates (GPL-3.0-or-later), and Sunshine (GPL-3.0). Avoid libportal (LGPL-3.0); `ashpd` (MIT) covers the same portals. Usable: Mouse Without Borders code (MIT), libei (MIT), `reis` (MIT), `ashpd` (MIT), inputtino (MIT), and the Chromium keycode table (BSD-style). [S28][S79][S85][S88][S73][S74]

---

## Per-platform capability table

| Platform | Capture | Suppress local delivery | Inject | Permissions | Main limitations |
|---|---|---|---|---|---|
| **Windows 11** | `WH_KEYBOARD_LL`/`WH_MOUSE_LL` [V S1 S2]; Raw Input (`RIDEV_INPUTSINK`) for unaccelerated deltas [V S9 S10] | LL hook returns nonzero [V S1]; Raw Input cannot suppress for other apps [I S10] | `SendInput` [V S6]; WinRT `InputInjector` (MWB uses it for mouse moves) [V S13 S16] | None for a medium-integrity process. UIAccess (signed, Program Files) or elevation for elevated windows; service for secure desktop [V S6 S11 S14] | Hook silently removed after timeouts [V S1 S3]; UIPI blocks injection into higher-integrity windows with no error [V S6]; Ctrl+Alt+Del cannot be synthesized except via `SendSAS` under policy [V S11]; anti-cheat [V S20 S21] |
| **macOS (Apple Silicon)** | `CGEventTap` [V S36]; listen-only needs Input Monitoring, active tap needs PostEvent [V S30] | Active tap (`kCGEventTapOptionDefault`) returns NULL for an event [I S25 S80] | `CGEventPost` [V S25 S36] | Input Monitoring + PostEvent. PostEvent is shown under Accessibility (26 and earlier), Device Control and Data Access (27.0 to 27.2), or System & App Protection Override (27.3) [V S30 S33 S34] | Secure Event Input hides keystrokes [V S39 S40]; tap disabled on timeout and must be re-enabled [V S38]; cursor hiding from the background relies on an undocumented property [V S37]; ad-hoc signed builds lose grants [V S43 S44] |
| **Linux X11** | XI2 raw events on the root window, delivered even during other clients' grabs (XI 2.1+) [V S50] | `XGrabKeyboard`/`XGrabPointer` [V S51] | XTest [I] | None in a normal X session | A grab fails if another client holds one (screen lockers, some games) [V S51]; any X client can keylog [I] |
| **GNOME (Wayland)** | InputCapture portal since GNOME 45 [V S57] | Compositor stops local delivery while capture is active [V S54] | RemoteDesktop portal + EIS since GNOME 45 [V S57] | Portal dialog; InputCapture persistence from GNOME 51 [V S57] | Barriers only on outer zone edges [V S54 S59]; GNOME 46.0 re-enable bug [V S59]; RemoteDesktop persistence on GNOME unverified [U]; no wlr virtual protocols [V S70 S71] |
| **KDE Plasma (Wayland)** | InputCapture portal since Plasma 6.1 [V S60] | Same | RemoteDesktop + EIS (`ConnectToEIS` committed 2024-03-04; release not mapped, see §3.3) [V/U] | Portal dialog; InputCapture persistence from 6.7.0 [V S61]; notification since 6.3 [V S64] | Stuck-capture bug fixed in 6.6.7 [V S63]; no wlr virtual protocols [V S70 S71] |
| **Hyprland** | InputCapture (Hyprland 0.56.0 + XDPH 1.4.0, July 2026) [V S65 S66] | Same | wlr virtual pointer + virtual keyboard [V S70 S71]; RemoteDesktop portal PR still open [V S67] | Optional `input-capture` permission (ASK) when `enforce_permissions` is on [V S68] | New implementation with open bugs (held keys sent as repeated release+press, issue #483) [V S67] |
| **Sway / wlroots** | No InputCapture in xdg-desktop-portal-wlr (PR #359 open) [V S69]; layer-shell edge surface (lan-mouse) [V S79] | Pointer lock + shortcut inhibit on own surface [I S79] | wlr virtual pointer + virtual keyboard [V S70 S71] | None beyond compositor policy | Modifier problems on some wlroots receivers per lan-mouse [V S79]; no portal consent model [I] |
| **uinput (any Linux, any compositor)** | Not a capture method (evdev grab would be; requires `input` group) [I] | `EVIOCGRAB` on evdev device [I] | `/dev/uinput` [V S75] | Root, or a udev rule (`uaccess` or group) [V S76 S77] | Creates a real kernel input device for every session on the seat; libinput root-exec advisory June 2026 via crafted uinput devices [V S77 S78] |

---

## 1. Windows 11

### 1.1 Capture: low-level hooks vs Raw Input

**Low-level hooks**

- [V] The LL keyboard hook is called in the context of the thread that installed it, by a message sent to that thread, so that thread must run a message loop. [S1]
- [V] Returning nonzero "prevent[s] the system from passing the message to the rest of the hook chain or the target window procedure." This is the suppression mechanism. [S1]
- [V] Timeout: the callback must finish within `LowLevelHooksTimeout` (`HKCU\Control Panel\Desktop`). On Windows 7 and later the hook "is silently removed without being called. There is no way for the application to know whether the hook is removed." From Windows 10 1709 the maximum is 1000 ms. [S1][S2] An archived Microsoft blog says the default was 300 ms and that the hook is removed on the 11th timeout. [S3] The current docs do not mention a count, so treat the count as historical.
- [V] Microsoft recommends running hooks on a dedicated thread that hands work to a worker and returns at once, and says monitoring-only code should use Raw Input instead. [S1]
- [V] `MSLLHOOKSTRUCT.pt` is the cursor position in per-monitor-aware screen coordinates. Flags: `LLMHF_INJECTED` (0x1), `LLMHF_LOWER_IL_INJECTED` (0x2). [S4] Keyboard flags: `LLKHF_INJECTED` (0x10), `LLKHF_LOWER_IL_INJECTED` (0x2). [S5] Use the injected flag to avoid capturing your own injections in loopback or multi-hop setups.
- [V] lan-mouse and Mouse Without Borders both capture with `WH_MOUSE_LL` + `WH_KEYBOARD_LL`. lan-mouse computes motion deltas as `pt` minus the parked position and swallows the move. [S15][S80]

**Raw Input**

- [V] `RAWMOUSE` relative motion "is not subject to the effects of the mouse speed" setting. It reports horizontal wheel (`RI_MOUSE_HWHEEL`) and buttons 4 and 5. Absolute devices (for example remote desktop sessions and tablets) report `MOUSE_MOVE_ABSOLUTE`, optionally with `MOUSE_VIRTUAL_DESKTOP`. [S9]
- [V] `RIDEV_INPUTSINK` lets a background window receive input. `RIDEV_NOLEGACY` stops legacy messages only for the registering app. System hotkeys such as Alt+Tab and Ctrl+Alt+Del are still handled. [S10]
- [I] Raw Input cannot stop other applications from receiving input. It is a monitoring API, so it cannot replace the LL hook for suppression.
- [U] Whether an event swallowed by an LL hook still produces `WM_INPUT` in other processes, or in our own `RIDEV_INPUTSINK` window, is undocumented. Test this on hardware before relying on a "hook for suppression, Raw Input for deltas" design.

**High polling rates**

- [I] At 8000 Hz every mouse report goes through our hook thread. One context switch per event plus a hard timeout means the hook must do nothing beyond copying the struct into a lock-free queue. Coalesce deltas before sending (for example per 1 ms or per network tick) rather than sending one packet per report.
- [U] I found no measurement of `WH_MOUSE_LL` cost at 8 kHz. Measure CPU load and DPC latency with and without the hook.

### 1.2 Suppressing local delivery while forwarding

- [V] Swallow by returning nonzero from the LL hook. Mouse Without Borders returns 1 when the destination machine is not the local one. [S15]
- [I] When the cursor moves to a remote screen, park it (keep it still at the edge, or warp it to a safe spot) and compute deltas from `pt`. Hide it on the local screen.
- [V] The LL hook can block the Windows key. The DirectX guidance notes it does not block Xbox Game Bar hotkeys (Win+G and similar). [S12]
- [V] Ctrl+Alt+Del is the secure attention sequence. It is always handled by the system and cannot be swallowed. [S10][S11] This is also the guaranteed local escape on Windows.

### 1.3 Injection with SendInput

- [V] `KEYEVENTF_SCANCODE` makes `wScan` identify the key and ignores `wVk`. Microsoft calls it "useful for simulating a physical keystroke regardless of which keyboard is currently being used" and notes that the virtual key "can change depending on the current keyboard layout", while the scan code stays the same. Use `KEYEVENTF_EXTENDEDKEY` for E0-prefixed keys. [S7]
- [V] `KEYEVENTF_UNICODE` sends a `VK_PACKET` that becomes `WM_CHAR`. It is a text path, not a key path: shortcuts and games will not see it. [S7]
- [V] Relative mouse input is subject to the pointer speed and the two acceleration thresholds, which can multiply movement up to 4 times. Absolute input uses normalized 0 to 65535 coordinates on the primary monitor, or on the whole virtual desktop with `MOUSEEVENTF_VIRTUALDESK`. Horizontal wheel uses `MOUSEEVENTF_HWHEEL`. X buttons use `MOUSEEVENTF_XDOWN`/`XUP`. [S8]
- [V] Deskflow handles acceleration by temporarily setting 1:1 motion with `SystemParametersInfo`, sending the relative move, and restoring the settings. [S24]
- [V] Mouse Without Borders injects keys with `wVk` plus `MapVirtualKey(vk)` as the scan code, not `KEYEVENTF_SCANCODE`. It moves the mouse with absolute normalized coordinates, and uses WinRT `InputInjector.InjectMouseInput` for moves when available. [S16] The WinRT API is documented as needing the `inputInjectionBrokered` restricted capability. [S13] [U] Whether an unpackaged desktop app needs that capability is undocumented; MWB calls it from a desktop app.
- [V] Microsoft documents that the cursor may be invisible on a target with no physical mouse attached. [S14] lan-mouse documents the same. [S79]

### 1.4 UIPI, elevated windows, secure desktop, UAC, Ctrl+Alt+Del, login screen

- [V] `SendInput` may inject only into processes of equal or lower integrity. When UIPI blocks it, "neither GetLastError nor the return value will indicate the failure was caused by UIPI blocking." [S6]
- [V] UIAccess bypasses UIPI for input. A UIAccess binary must be Authenticode-signed and installed in `\Program Files\` or `\Windows\System32\`. [S11]
- [V] Under Windows Administrator Protection, a UIAccess process runs with the limited user's token at High integrity, and Project Zero treats this as a weakness. UIAccess does not allow window hooks into other processes. [S18]
- [U] Whether a medium-integrity LL hook keeps receiving input while an elevated window has focus. Some secondary reports say it does not; Microsoft does not document it. Test.
- [V] Ctrl+Alt+Del can be simulated only with `SendSAS`, from a service or a UIAccess app, and only when the "Disable or enable software Secure Attention Sequence" policy allows it. [S11]
- [V] Mouse Without Borders handles elevated apps and the lock screen by running a LocalSystem service. The service launches the app on the `winlogon` desktop or the `default` desktop of the active console session (`CreateProcessAsSystemAccountOnSpecificDesktop`). Microsoft warns that service mode adds risk "in case someone wants to use Mouse Without Borders as an attack vector." [S14][S17]
- [V] Deskflow runs a timer that checks which desktop is active and reinstalls its hooks when the desktop changes. [S24]
- [I] Hooks and injection are bound to a desktop. A user-session process sees nothing on the secure desktop (UAC prompt) or the Winlogon desktop. Covering those surfaces needs a LocalSystem helper per session that follows the input desktop. Make this opt-in, signed, and narrowly scoped (accept input only from the local user-session process over an authenticated channel).

### 1.5 Games with raw input and anti-cheat

- [V] Injected input can be detected through `LLKHF_INJECTED`/`LLMHF_INJECTED`. [S4][S5] A secondary source notes that injected raw input carries a null `hDevice`, which lets games filter it. [S22]
- [V] Symless reported BattlEye flagging Synergy because cheats use the same injection mechanism, and concluded Synergy would be incompatible with BattlEye and similar systems. [S20] DS4Windows documents games that ignore `SendInput`. [S21]
- [I] The only route around this is a virtual HID driver, which is out of scope here: it brings kernel-driver signing and looks like an anti-cheat bypass. Document the limitation instead.
- [I] On the source side, a full-screen game holding focus with raw input still has its events seen by the LL hook. Mouse Without Borders offers "Disable easy mouse when an application is in fullscreen" to avoid accidental switches during games. [S14]

### 1.6 Scancodes vs virtual keys

- [V] Virtual keys depend on layout; scan codes do not. [S7]
- [V] Windows reports AltGr as a fake left Ctrl with scan code bit 0x200 set, followed by right Alt. QEMU drops events with that bit. [S19] Without this filter, AltGr leaks a stray Ctrl to the remote side.
- [V] Deskflow restores dead-key state by calling `ToUnicode` twice in its hook, because probing a dead key with `ToUnicode` consumes the state. [S23] With scancode forwarding we do not need `ToUnicode` in the hook at all, which removes this whole class of bugs.

### 1.7 Windows recommendation

1. Capture with LL hooks on a dedicated, high-priority thread that only enqueues. Detect the emergency hotkey in the hook itself, before anything else, so it works even when the network or the worker thread stalls.
2. Watchdog: since hook removal is silent [S1], periodically confirm the hook is alive (for example check that a local injected heartbeat arrives) and reinstall it.
3. Inject with `SendInput` and `KEYEVENTF_SCANCODE`; use absolute virtual-desktop coordinates when the remote pointer position matters, and relative motion for games, with the acceleration caveat.
4. Elevated windows: ship a UIAccess build in Program Files, or document running elevated. Secure desktop and login: opt-in LocalSystem service, as MWB does.

---

## 2. macOS (Apple Silicon)

### 2.1 Capture with CGEventTap and the permission model

- [V] Event taps observe and alter the low-level input stream before delivery to applications. [S36]
- [V] Apple DTS (thread created November 2026): Input Monitoring "lets you see events but not post them. This corresponds to CG's `.listenOnly` option." Active taps that modify events, and event posting, use a separate TCC service, `PostEvent`, which "has never showed up as a separate item in System Settings" and was listed under Accessibility. [S30]
- [V] DTS: "Accessibility is reserved for assistive technology products and other products that use these facilities are listed under System & App Protection Override." DTS also said 27.3 beta 2 had a bug affecting PostEvent. [S30]
- [V] The developer's test table on 27.3 beta 2: `defaultTap` failed in both foreground and background; `listenOnly` with Input Monitoring delivered keyboard and mouse events in the background; without Input Monitoring, only while frontmost. `CGRequestListenEventAccess` showed a prompt on macOS 26.6.2 but none on 27.3 betas or the RC. [S30]
- [V] Another developer on 27.3 beta 3 (consuming tap at `.cghidEventTap`): no prompt from `CGRequestPostEventAccess`, from a tap attempt, or from `AXIsProcessTrustedWithOptions`. Beta 3 adds the app under "Recently Requested". A limited "Choose Apps" grant did not allow the tap; only the full "Override System Protections" grant did, after clicking OK on each of five warning categories. Once granted, the tap worked and a menu bar indicator ("Accessing keyboard and mouse") appeared. [S31]
- [V] Apple's enterprise notes for macOS 27: in 27.3, Accessibility is renamed System & App Protection Override for apps without an assistive-technology entitlement, and "a persistent Live Activity indicator is displayed" for apps using it, including access granted by MDM. In 27.0, apps can no longer access the TCC database directly, and users can disable Accessibility permissions granted by MDM. [S32]
- [V] Pane names by version: Accessibility (macOS 26 and earlier), Device Control and Data Access (macOS 27 public releases up to 27.2.1), and System & App Protection Override plus a separate assistive-only Accessibility list (27.3). [S33][S34] Apple says previously granted permissions remain in effect. [S33] Recall.ai dates Apple's announcement to 27.3 beta 2 on 2026-11-16 and notes that "it's the permission grant that's preserved, not the application itself", and that nested helper bundles needed their own grants in its testing. [S35]
- [V] 27.3 release status: lapcat (2026-12-02) describes it as beta. [S34] TidBITS (2026-12-08) does not say. [S33] The forum thread mentions an RC. [S30] [U] I could not confirm a final release date.

**What this means for the product [I]:**

- A Mac acting as the **source** needs an active tap (to swallow events), so it needs PostEvent as well as Input Monitoring.
- A Mac acting as a **target** needs PostEvent to post events.
- On 27.3, users must add the app manually and accept the full override flow, and the menu bar indicator stays on while the app runs. Onboarding has to walk users through this, and enterprise deployments need a PPPC profile.

### 2.2 Suppression

- [V] Deskflow creates a `kCGHIDEventTap`, `kCGHeadInsertEventTap`, `kCGEventTapOptionDefault` tap for all events, and freezes the cursor with `CGAssociateMouseAndMouseCursorPosition(false)` while the remote screen is active. [S25] lan-mouse uses a session-level default tap. [S80]
- [V] When the callback is too slow, macOS disables the tap and sends `kCGEventTapDisabledByTimeout` (or `...ByUserInput`). The expected handling is to re-enable it with `CGEventTapEnable`. SDL, Deskflow, and lan-mouse all handle both. [S25][S38][S80]
- [I] The timeout is a safety property: a hung app gives local input back. Keep the callback minimal for the same reason as on Windows.
- [U] A forum thread reports system input becoming unresponsive when Accessibility is revoked while a tap is active (thread 844416; I could not read it, HTTP 429). Test revoking permissions during an active session.

### 2.3 Secure Event Input

- [V] Deskflow detects `IsSecureEventInputEnabled()` and finds the holding process to tell the user which app blocks keyboard capture. [S25]
- [V] Espanso documents that Secure Input blocks accessibility-style keystroke handling in password fields and often gets "stuck", most commonly because of a background password manager. [S40]
- [U] Symless's support article says Synergy cannot read keystrokes while another app holds Secure Input. I saw this only in a search summary; the page returned HTTP 403. [S39]
- [I] When Secure Input is on, keyboard forwarding from that Mac stops while mouse forwarding continues. The product must show who holds Secure Input (as Deskflow does) and never try to work around it.
- [U] Whether keystrokes injected with `CGEventPost` reach secure text fields on a target Mac. Test.

### 2.4 Injection

- [V] Deskflow posts keyboard, mouse, and scroll events with `CGEventPost(kCGHIDEventTap, ...)`. [S25] lan-mouse creates events from a `CGEventSource` with `CombinedSessionState`. [S80]
- [V] Quartz exposes `localEventsSuppressionInterval` and its setter: the interval during which local hardware events may be suppressed after posting a synthetic event. [S36] [I] Set it to 0 on the event source, otherwise the target Mac's own keyboard and mouse may feel dead right after remote input. [U] The default value is not stated on the page I read.
- [V] `CGEvent` has `keyboardSetUnicodeString` for text injection. [S36] [I] Use it only for the optional character mode; shortcuts need real keycodes.
- [U] Injection at the login window, lock screen, or FileVault prompt. I found no source; assume it does not work and test.

### 2.5 IOHIDManager

- [V] Opening keyboard HID devices requires the Input Monitoring privilege (DTS, via search summary). [S46]
- [U] Whether `kIOHIDOptionsTypeSeizeDevice` (exclusive device access, which would suppress) works without root on current macOS. Not confirmed. It would also only cover HID devices, not the combined event stream.
- [I] Use IOHIDManager only for diagnostics (for example reading raw device reports to measure polling rate). The event tap is the right capture point.

### 2.6 Hiding and warping the cursor

- [V] Deskflow hides the cursor from the background by setting the undocumented `SetsCursorInBackground` connection property and calling `CGDisplayHideCursor`. [S25]
- [V] Apple DTS (May 2024): the window server lets the Dock keep cursor control, which defeats `SetsCursorInBackground` over the Dock. DTS suggested warping the cursor offscreen with `CGWarpMouseCursorPosition` while the tap blocks mouse events, or a window above the Dock level, or repeatedly hiding via AppKit. [S37]
- [I] Plan for the undocumented property to break in a future release. Fall back to parking the cursor at a screen corner plus a small overlay window.

### 2.7 Key code translation

- [V] Deskflow translates with `TISCopyCurrentKeyboardLayoutInputSource`, `kTISPropertyUnicodeKeyLayoutData`, `UCKeyTranslate`, and `LMGetKbdType()`, keeping dead-key state between calls. [S26]
- [V] macOS swaps the keycodes of `kVK_ANSI_Grave` (50) and `kVK_ISO_Section` (10) when the keyboard is identified as ISO. Mozilla, WebKit, and SDL all correct for it; SDL checks `KBGetLayoutType(LMGetKbdType()) == kKeyboardISO`. [S41][S42]
- [I] With HID-usage forwarding, the source Mac only maps its keycode to a HID usage (fixing the ISO swap) and the target Mac maps HID usage to keycode. `UCKeyTranslate` is needed only for UI labels and the optional character mode.

### 2.8 Signing and permission prompts for unsigned or ad-hoc builds

- [V] TCC identifies code by its designated requirement. Ad-hoc signed code has no stable designated requirement, so macOS cannot tell that a rebuilt binary is the same app (Apple DTS, via search summary). [S43] A developer write-up shows the grant pinned to the cdhash, which changes on every rebuild. [S44]
- [I] Ship a Developer ID-signed, notarized `.app` with a fixed bundle identifier and install path. For development, sign with a stable Apple Development or self-signed identity so grants survive rebuilds.

### 2.9 Universal Control and others

- [V] Continuity features need Wi-Fi and Bluetooth on and the same Apple Account on all devices. [S45]
- [I] Universal Control is Apple-only (Mac and iPad) with no public API. It cannot interoperate with Windows or Linux and offers nothing to reuse.

---

## 3. Linux

### 3.1 X11

- [V] XInput2 raw events (RawMotion, RawKeyPress, ...) "are sent exclusively to all root windows". Clients using XI 2.1+ "receive raw events at all times, even when the device is grabbed by another client". Raw events carry both transformed and untransformed (unaccelerated) valuators. [S50]
- [V] `XGrabKeyboard` fails with `AlreadyGrabbed`, `GrabNotViewable`, `GrabFrozen`, or `GrabInvalidTime`; while held, key events go only to the grabbing client. [S51]
- [I] Pattern: watch raw motion plus pointer position on the root window; at the edge, grab keyboard and pointer, warp the pointer to a safe spot, and forward raw deltas; release the grabs to return. Inject with XTest (`XTestFakeKeyEvent` with keycodes, `XTestFakeRelativeMotionEvent`, button events).
- [I] Grab failures are normal (screen lockers, games, other grabbing apps). Treat them as "cannot switch now" and tell the user.
- [V] Under Xwayland, XTest is forwarded to the compositor over EIS, with a libei connection per X client. [S52] Xwayland keeps that connection open so the portal dialog does not reappear on every XTest request, and does not support restore tokens. [S53] [I] So an X11 build running on a Wayland desktop gets a dialog per session and cannot capture global input. Ship native Wayland support instead.

### 3.2 Wayland: InputCapture portal

**Protocol** [V S54]:

- Version 2 adds `CreateSession2()` + `Start()` (old `CreateSession()` is deprecated) and persistence via `persist_mode` (0 none, 1 while the app runs, 2 until revoked) with single-use restore tokens.
- `GetZones()` returns the screen zones; zones are per session. `SetPointerBarriers()` places barriers that "must be placed at the outside boundary of zones". Setting barriers suspends the session, so the app must call `Enable()` again.
- `ConnectToEIS()` returns the EIS file descriptor (called once, before `Enable()`); events arrive over libei. `Activated`, `Deactivated`, `Disabled`, and `ZonesChanged` signals drive the state machine. `Release()` ends capture, with an optional cursor position hint the compositor may ignore.
- [V] Barriers between two monitors are rejected (they come back as failed barrier IDs). [S59]

**Version history and implementations (as of 2026-12-16)**

| Component | InputCapture | Persistence (restore tokens) | Source |
|---|---|---|---|
| xdg-desktop-portal (frontend) | 1.17.0 (2023-08-04) | 1.21.1 (2026-04-08); latest release 1.22.2 (2026-12-16) | [V S56] |
| GNOME (xdg-desktop-portal-gnome + mutter) | 45 (45.beta) | 51 (51.alpha) | [V S57] |
| KDE (xdg-desktop-portal-kde + KWin) | Plasma 6.1 | Plasma 6.7.0 (commit 2026-05-13, contained in v6.7.0, not in v6.6.5) | [V S60 S61] |
| Hyprland (XDPH + Hyprland) | XDPH 1.4.0 (2026-07-18) + Hyprland 0.56.0 (2026-07-20) | [U] not checked | [V S65 S66] |
| wlroots / Sway (xdg-desktop-portal-wlr) | Not implemented: PR #359 open; latest release 0.9.0 (2026-11-12) | n/a | [V S69] |

Known issues:

- [V] xdg-desktop-portal-gnome 46.0 cannot re-enable a disabled session, so barriers cannot change after enabling on that version. [S59]
- [V] KDE bug 523515: if the portal frontend crashed during capture, KWin kept diverting all input to an ownerless session (reported on 6.6.4, fixed in 6.6.7). [S63] Plasma 6.3+ shows an "Input Capture started" notification, which users can turn off. [S64]
- [V] XDPH open issue #483 (2026-12-09): held keys are sent to the EI receiver as repeated release+press pairs. Earlier issues covered missing modifier events and physical vs logical pixels for barriers on fractional scaling (both closed). [S67]
- [V] Hyprland has an optional permission system; the `input-capture` permission defaults to ASK when `enforce_permissions` is on. [S68]

**Compositor escape hatches (verified in source):**

- GNOME/mutter: `cancel-input-capture`, default `<Super><Shift>Escape`. [S58]
- KWin: default Meta+Shift+Escape. The code keeps the default "Even if the user removed all sequences for this ... to have an escape hatch". [S62]
- [U] Hyprland: not found.

### 3.3 Wayland: RemoteDesktop portal + libei for injection

- [V] RemoteDesktop portal version 2 adds `persist_mode`/`restore_token` (single use) and `ConnectToEIS()`. After `ConnectToEIS()`, the `Notify*` methods return errors, so all input goes through EIS. [S55]
- [V] GNOME implemented EIS for remote desktop in 45.beta. [S57] KDE committed `RemoteDesktop::ConnectToEIS` on 2024-03-04 (found through a commit search on the KDE GitHub mirror; I did not map it to a Plasma release). [U]
- [U] Whether GNOME's backend honors RemoteDesktop persistence: a GNOME merge request "Persistent remote desktop sessions" exists, but I could not confirm its status. KDE persistence exists; KDE bugs mention persistence problems across reboots. Test both.
- [V] libei: client library for emulated input, `libeis` for the server (compositor) side, and `liboeffis` as a helper for the RemoteDesktop portal. The compositor can filter or discard emulated events. [S72] License MIT (Arch package listing; current packaged version 1.6.0). [S73]
- [V] `reis` is a pure-Rust implementation of EI and EIS, MIT, last release 0.7.1 (2026-07-30). Its README warns that "the API is subject to change, and it still lacks some checks that libei does." [S74][S89] `ashpd` (MIT, 0.14.3, 2026-11-21) wraps the InputCapture and RemoteDesktop portals and documents an InputCapture example that uses `reis`. [S59][S89]
- [I] `ashpd` + `reis` gives a pure-Rust, permissively licensed Wayland stack with no libportal (LGPL-3.0) and no C dependency on libei.

### 3.4 wlroots virtual-pointer and virtual-keyboard protocols

- [V] `zwlr_virtual_pointer_manager_v1` version 2 (relative and absolute motion, buttons, axis, axis source, frame) is supported by Sway 1.11, Hyprland 0.57.2, Wayfire, labwc, niri, river, and others. It is not supported by KWin 6.7, Mutter 51, COSMIC, or Weston. [S70]
- [V] `zwp_virtual_keyboard_v1` needs a keymap before key events. It is supported by Sway, Hyprland, COSMIC, niri, labwc, and others, not by KWin or Mutter. The protocol has an `unauthorized` error and says compositors should reject untrusted clients. [S71]
- [V] lan-mouse warns that wlroots receivers without libei mishandle modifier events from senders that do not use the layer-shell backend. [S79]
- [I] With the virtual keyboard, the client supplies the keymap. Load the target's own configured keymap (via xkbcommon) so evdev keycodes produce the characters the target user expects.

### 3.5 layer-shell capture (wlroots fallback)

- [V] lan-mouse's `layer-shell` capture backend "creates a single pixel wide window on the edges of Displays to capture the cursor", supported on wlroots compositors and KDE, not GNOME. For Wayfire it requires the `shortcuts-inhibit` plugin. [S79]
- [I] The pattern: a 1-pixel layer surface at the shared edge; on pointer enter, lock the pointer (pointer-constraints) and take relative motion (relative-pointer); inhibit compositor shortcuts (keyboard-shortcuts-inhibit) so keys reach our surface. Without a portal there is no consent prompt and no compositor escape hatch, so our own emergency hotkey and a timeout carry all the safety.

### 3.6 uinput

- [V] uinput is a kernel module for emulating input devices from userspace; events written to it are "delivered to userspace and in-kernel consumers". [S75]
- [V] `/dev/uinput` is normally `root:root 0660`; some third-party packages make it world-writable, which snapd treats as unsafe (snapcraft docs, via search summary). [S76] On Fedora, steam-devices, antimicrox, and kdeconnectd ship udev rules that tag uinput with `uaccess`, giving the seat user access. [S77]
- [V] A June 2026 libinput advisory: the `libinput-device-group` helper did not escape the device's `phys` attribute, so a crafted uinput or uhid device could inject udev properties and possibly get root code execution. Affected: libinput 1.31.2, 1.30.3, and earlier; fixed in 1.31.3 and 1.30.4. Red Hat tracks it as CVE-2026-50292. [S77][S78]
- [I] uinput works under every compositor and at the login screen and TTYs, and keycodes go through the session's normal keymap. The cost: a process with uinput access can type into any session on the seat, including lock screens and root terminals. This is the weakest consent model of all options. Make it opt-in, installed by an administrator, and preferably a small separate helper holding the device.
- [I] Relative uinput devices go through the compositor's normal pointer acceleration (libinput), so motion feel depends on the target's settings. Absolute uinput devices are treated as tablets or touchscreens and map unpredictably across monitors. Test both.

### 3.7 libinput

- [I] libinput is the compositor-side input stack. An application does not use it for capture on Wayland (it needs direct `/dev/input` access, which is root or `input` group). It matters because uinput devices pass through it.

### 3.8 Linux recommendation

1. GNOME and KDE: InputCapture + RemoteDesktop/EIS via `ashpd` + `reis`. Request `persist_mode=2` and store the restore token; expect a dialog every session on GNOME < 51 and Plasma < 6.7 (this includes Ubuntu 26.04 LTS, which ships GNOME 50 [S81]).
2. Hyprland: InputCapture for capture (with a version check), wlr virtual pointer + virtual keyboard for injection.
3. Sway and other wlroots: layer-shell capture, virtual pointer + virtual keyboard injection.
4. X11: XI2 + grabs + XTest.
5. Everywhere: uinput as an explicit, admin-installed fallback for receivers.

---

## 4. Existing products: approach and license

| Product | License | Approach (verified where cited) | Use in closed source |
|---|---|---|---|
| **Deskflow** (upstream of Synergy) | GPL-2.0 with OpenSSL exception [V S28] | Windows LL hooks with `ToUnicode` dead-key handling [S23]; desk switching and hook reinstall [S24]; macOS HID-level default tap, `SetsCursorInBackground`, `CGEventPost`, Secure Input detection [S25]; Wayland via libei + libportal (needs libei 1.3+, libportal 0.8+) [S28]. Protocol sends KeyID (character), modifier mask, physical KeyButton, and since protocol 1.8 a language code [S27]. Latest release v1.27.0 (2026-10-01) [V] | Study only |
| **Synergy** | The `symless/synergy` repo is a signpost: Synergy is built on Deskflow; "Synergy Stream" takes each Deskflow change [V S84] | Same code base | Study only (GPL parts); Synergy's commercial terms not reviewed |
| **Input Leap** | GPL-2.0 with OpenSSL exemption [V S82] | Barrier fork with libei support | Study only. Repo archived; last release v3.0.3 (2025-06-13) [V] |
| **Barrier** | GPL-2.0 with OpenSSL exemption [V S83] | Synergy 1.x fork | Study only. Last release v2.4.0 (2021-11-01), last push 2024-06 [V] |
| **lan-mouse** (Rust) | GPL-3.0 (repo), crates `lan-mouse`, `input-capture`, `input-emulation` GPL-3.0-or-later [V S79 S89] | Capture: layer-shell, libei, Windows LL hooks, macOS session default tap; emulation: wlroots protocols, libei, RemoteDesktop portal, X11, Windows `SendInput` with `KEYEVENTF_SCANCODE`, macOS `CGEventPost`; wire keys as Linux evdev scancodes; DTLS encryption [S79 S80]. Latest release v0.11.0 (2026-06-12) [V] | Study only. Do not depend on its crates |
| **Mouse Without Borders** (PowerToys) | MIT [V] | LL hooks; `SendInput` with VK + mapped scan code; absolute mouse; WinRT `InputInjector` for moves; optional LocalSystem service on winlogon/default desktops [S14 S15 S16 S17]. Windows-only, up to four machines [S14] | Usable with MIT attribution. It is C#, so mostly a reference |
| **ShareMouse** | Proprietary; free edition except for "power and professional users" (more than two displays counts as power use) [V S86] | Not documented publicly [U] | n/a |
| **Universal Control** | Apple proprietary | Continuity: same Apple Account, Wi-Fi and Bluetooth [S45]; no public API [I] | n/a |
| **Logitech Flow** | Proprietary, part of Logi Options+ | Same Wi-Fi or Ethernet network; Windows and macOS [S87]; mechanism undocumented [U] | n/a |
| **Sunshine** | GPL-3.0 [V S85] | Linux input through inputtino (uinput, evdev, uhid) [S85]; Windows path not verified [U] | Study only. inputtino itself is MIT [V S85] and usable as a reference (C++) |

Libraries:

| Library | License | Note |
|---|---|---|
| libei / libeis / liboeffis | MIT [V S73] | Safe to link or reimplement |
| libportal | LGPL-3.0 [V S88] | Dynamic linking possible with LGPL obligations; avoid by using `ashpd` |
| libxkbcommon, libevdev, libinput | MIT [I, widely packaged as MIT; not re-checked] | Safe |
| Chromium `dom_code_data.inc` (USB HID / evdev / XKB / Windows / macOS key table) | BSD-style (file header) [V S94] | Safe with attribution |

[I] Reading GPL code to learn how a platform API behaves is fine. Copying code or close paraphrases is not. For the keyboard mapping tables and the macOS cursor tricks, derive data from permissive sources (Chromium table, Apple and Microsoft docs, MIT code) and keep notes on provenance.

---

## 5. Rust crates

Dates are the most recently published version on crates.io (queried 2026-12-16). [V S89]

| Crate | Latest / date | License | Scope | Suitability |
|---|---|---|---|---|
| `windows` / `windows-sys` | 0.101.0 / 2026-11-30 | MIT OR Apache-2.0 | All Win32 and WinRT APIs (hooks, Raw Input, `SendInput`, `InputInjector`) | **Use.** Official Microsoft bindings |
| `objc2` | 0.6.5 / 2026-10-05 | MIT | Objective-C runtime | **Use** |
| `objc2-core-graphics`, `objc2-app-kit`, `objc2-carbon` | 0.3.2 / 2025-10-04 | Zlib OR Apache-2.0 OR MIT | Generated bindings: CGEvent, CGEventTap, cursor, TIS | **Use** for the macOS backend |
| `core-graphics` / `core-foundation` (servo) | 0.25.0 / 2025-05-27; 0.10.1 / 2025-05-26 | MIT OR Apache-2.0 | Hand-written CG bindings; lan-mouse uses them; repo active (last push 2026-11-01) [S96] | Workable; fewer APIs than objc2 [I] |
| `x11rb` | 0.14.0 / 2026-07-16 | MIT OR Apache-2.0 | X11 protocol incl. XInput2 and XTest extensions | **Use** for X11 |
| `wayland-client` | 0.31.15 / 2026-07-22 | MIT | Wayland client | **Use** |
| `wayland-protocols-wlr` / `-misc` | 0.3.12 / 2026-03-31 | MIT | wlr virtual pointer, layer-shell / zwp virtual keyboard | **Use** |
| `ashpd` | 0.14.3 / 2026-11-21 | MIT | XDG portals incl. InputCapture and RemoteDesktop | **Use** |
| `reis` | 0.7.1 / 2026-07-30 | MIT | Pure-Rust EI/EIS | **Use**, pin the version (API may change) [S74] |
| `xkbcommon` | 0.9.0 / 2025-08-09 | MIT | libxkbcommon binding (keymaps, keysym lookups) | **Use** on Linux |
| `xkbcommon-dl` | 0.4.2 / 2024-02-11 | MIT | Runtime-loaded libxkbcommon | Alternative to avoid link-time dependency |
| `xkeysym` | 0.2.1 / 2024-06-07 | MIT OR Apache-2.0 OR Zlib | Keysym constants | Optional |
| `keyboard-types` | 0.8.3 / 2025-10-02 | MIT OR Apache-2.0 | W3C `Code` and `Key` enums | **Use** as wire enum |
| `keycode` | 1.0.0 / 2025-03-19 | MIT (data derived from Chromium) | USB / evdev / XKB / Windows / macOS code table | **Use** or regenerate from Chromium; repo last push 2025-03 |
| `evdev` | 0.13.2 / 2025-09-15 | Apache-2.0 OR MIT | evdev read, grab, uinput virtual devices | **Use** for the uinput fallback |
| `input-linux` | 0.7.1 / 2024-08-19 | MIT | evdev/uinput ioctls | Alternative |
| `evdev-rs` | 0.6.3 / 2025-09-14 | MIT/Apache-2.0 | libevdev binding | Alternative (C dependency) |
| `uinput` | 0.1.3 / 2018-01-29 | WTFPL | uinput | Avoid: stale |
| `enigo` | 0.6.1 / 2025-08-28 | MIT | Injection only (Windows, macOS, X11; Wayland and libei experimental) [S90] | Reference only; it targets text and automation, not low-latency KVM |
| `rdev` | 0.5.3 / 2023-06-26 | MIT | Listen + simulate; Linux listen is X11-only [S91] | Avoid: no release since 2023, no Wayland |
| `inputbot` | 0.6.0 / 2023-08-17 | MIT | Hotkeys and simulation | Avoid: stale |
| `device_query` | 4.0.1 / 2025-07-21 | MIT | Polls key and mouse state | Avoid: repo archived [S92], polling cannot suppress |
| `willhook` | 0.6.3 / 2023-12-01 | MIT | Windows LL hook wrapper | Avoid; call `windows` directly |
| `multiinput` | 0.1.0 / 2020-05-11 | MIT | Windows Raw Input | Avoid: stale |
| `mouce` | 0.3.0 / 2025-05-17 | MIT | Mouse simulation and listening | Not suitable for KVM |
| `lan-mouse`, `input-capture`, `input-emulation` | 0.11.0 / 0.4.0, 2026-06-12 | GPL-3.0-or-later | Complete capture and emulation backends | **License blocker** |

[I] No permissive crate covers capture + suppression + injection across all targets at KVM quality. Expect to write thin platform backends directly on `windows`, `objc2-*`, `x11rb`, `wayland-client`, `ashpd` + `reis`, and `evdev`.

---

## 6. Layout strategy

### 6.1 Options

1. **Physical key forwarding (recommended).** Send the USB HID usage (equivalently the W3C `code`), press or release, plus the modifier and lock state. The target maps the usage to its native code (Windows scan code with `KEYEVENTF_SCANCODE`, macOS `CGKeyCode`, evdev keycode for libei, uinput, virtual keyboard, or XTest) and its own layout produces the character.
   - [V] W3C `code` values name physical positions and "do not vary based on the user's current locale"; names follow USB HID usage tables, with `IntlBackslash`, `IntlRo`, `IntlYen`, `Lang1`, `Lang2` for non-US keys. [S95]
   - [V] Chromium's table maps each code to USB, evdev, XKB, Windows, and macOS codes (BSD-style). [S94] The `keycode` crate packages it (MIT). [S93]
   - Dead keys, AltGr, compose, and IMEs work because the target's own text system processes ordinary key presses. [I]
2. **Character forwarding.** Send the produced character (Windows `KEYEVENTF_UNICODE`, macOS `keyboardSetUnicodeString`, Linux keysyms or keymap tricks). Text matches the source layout even when the target layout differs, but shortcuts, games, key repeat, and dead keys break. [V S7] [I]
3. **Hybrid, as Deskflow does.** Send KeyID (character) + modifiers + physical button + language code, and let the client find a local key that produces the character. [V S27] [I] This is the source of much of Synergy-family layout complexity.

### 6.2 Recommendation [I]

- Default: physical forwarding. Tell users that the target's input language decides the characters, and offer per-target "use the same layout on both machines" guidance. Show the target layout name in the UI.
- Optional per-target "type characters" mode for layout mismatch in plain text entry, clearly labeled as breaking shortcuts and games.
- Modifier mapping is a per-target table applied to HID usages: Mac Cmd (Left/Right GUI) to Ctrl on Windows and Linux targets and the reverse, Option and Alt one-to-one, with user overrides. Never remap AltGr (Right Alt on ISO layouts) to Ctrl.
- Platform quirks to normalize at the source: Windows fake LCtrl with AltGr (scan code bit 0x200) [V S19]; macOS ISO swap of keycodes 10 and 50 [V S41 S42]; Windows extended-key flag, which the hook also sets for right Shift although its scan code 0x36 has no E0 prefix (seen in the layout tables of Windows 11); Pause/Break and Print Screen multi-byte scan codes [I]; Japanese and Korean keys (`IntlRo`, `IntlYen`, `Lang1`, `Lang2`) [V S95].
- Lock keys: send Caps Lock and Num Lock as key presses, and resync state on every screen switch (the target owns its lock state). [I]
- Stuck keys: on switch-away, connection loss, or emergency hotkey, release every key and button the target believes is held. [I]

---

## 7. Fundamental limitations, risks, and testing

### 7.1 Fundamental limitations

- **Windows:** no input on the secure desktop, the login screen, or into elevated windows without a LocalSystem service, UIAccess, or elevation [V S6 S11 S14]; Ctrl+Alt+Del only via `SendSAS` under policy [V S11]; UIPI failures are silent [V S6]; anti-cheat [V S20].
- **macOS:** suppression and posting both require PostEvent, now under the full "System & App Protection Override" in 27.3 [V S30 S31]; Secure Event Input stops keyboard capture [V S25 S40]; background cursor hiding is undocumented [V S37]; no access to the login window [U].
- **Wayland:** everything goes through compositor-specific support; no global capture for X11 apps [I]; Sway has no portal path [V S69]; each session start may show a consent dialog [V S54 S57].
- **Linux uinput:** works everywhere, but trades away the consent model [I S77].
- **All platforms:** no reliable way for the target to know which app has focus or whether input was accepted [I].

### 7.2 Highest-risk assumptions

| # | Assumption | Why it is risky | How to retire it |
|---|---|---|---|
| 1 | macOS users will grant PostEvent on 27.3+ | No prompt, five warnings, persistent indicator, limited grant may not work [V S31] | Prototype on 27.3 release; test "Choose Apps" vs full override for both an active tap and `CGEventPost`; test a PPPC profile |
| 2 | LL hooks keep working under load at 8 kHz | Silent removal on timeout [V S1] | Stress test with 8 kHz mouse, CPU load, debugger attached; watchdog |
| 3 | InputCapture behaves the same on GNOME, KDE, Hyprland | Different versions, open bugs [V S59 S63 S67] | Conformance test per compositor version |
| 4 | Restore tokens remove per-session dialogs | Requires GNOME 51 / Plasma 6.7 / portal 1.21.1; RemoteDesktop persistence on GNOME unverified [V S56 S57 S61] [U] | Test reboot and logout cycles on each desktop |
| 5 | Medium-integrity Windows capture works with elevated windows focused | Undocumented [U] | Test with an elevated window focused on the source |
| 6 | Physical-key forwarding satisfies international users | Layout mismatch surprises users [I] | User testing with DE, FR, BR-ABNT2, JP, KO layouts across OS pairs |
| 7 | An LL hook can suppress while Raw Input still supplies deltas | Undocumented [U] | Hardware test |

### 7.3 Emergency local hotkey design [I, built on verified facts]

- Detect it at the very top of the capture callback, before any queueing, on every platform.
- Pick a combination not swallowed by the OS and unlikely in normal use (for example Ctrl+Alt+Shift+Pause, configurable). Avoid Super+Shift+Escape and Meta+Shift+Escape on Linux: those already belong to GNOME and KWin as their own capture escape hatches [V S58 S62], which users should be told about as a second line of defense.
- On trigger: release all remote keys and buttons, stop suppressing, unhide the cursor, release grabs or call InputCapture `Release()`, and only then notify the network.
- Platform safety nets that work even if our process hangs: Ctrl+Alt+Del on Windows [V S10]; hook removal after timeouts on Windows [V S1]; tap disabling on timeout on macOS [V S38]; compositor escape keys on GNOME and KDE [V S58 S62]; process death drops X11 grabs [I]. The layer-shell path on wlroots has no compositor-side escape [I], so add an inactivity timeout there.

### 7.4 What must be tested on real hardware

- Windows 11 (current release): 8 kHz mouse at full speed; hook survival under CPU stress; elevated window focused on source and target; UAC prompt, lock screen, login screen with and without the service; Ctrl+Alt+Del via `SendSAS`; AltGr layouts (DE, FR, PL); dead keys (US-International, FR, PT-BR); high-DPI mixed-scale monitors with absolute positioning; target with no physical mouse (invisible cursor); a few raw-input games with and without anti-cheat.
- macOS on Apple Silicon (26.x, 27.2.x, 27.3): permission onboarding for unsigned, ad-hoc, and Developer ID builds; Secure Input on source and injection into password fields on target; cursor hiding over the Dock and in full-screen apps; local events suppression after injection; ISO, ANSI, and JIS keyboards; Cmd/Ctrl mapping; trackpad and Magic Mouse smooth scrolling vs wheel mice; revoking permissions mid-session.
- Linux: GNOME 50 and 51, Plasma 6.6 and 6.8, Hyprland 0.57, Sway 1.11, an X11 session; restore tokens across reboot; fractional scaling with barriers; multi-monitor zone changes during capture; uinput fallback with a non-US keymap; virtual-keyboard keymap handling on Sway and Hyprland.
- Cross-OS: every source/target pair for modifiers, dead keys, AltGr, horizontal scroll, buttons 4 and 5, key repeat, and stuck-key recovery after Wi-Fi drops.

---

## Open questions

1. Final macOS 27.3 behavior: does a "Choose Apps" grant ever allow a consuming tap or `CGEventPost`, or is the full override mandatory? Does Apple offer an entitlement path for KVM-type apps?
2. Does GNOME honor RemoteDesktop restore tokens for input-only sessions, and from which version?
3. Does a medium-integrity Windows LL hook see input while an elevated window has focus?
4. Does an LL hook swallowing a mouse event stop `WM_INPUT` delivery to other processes and to our own Raw Input window?
5. Can an unpackaged desktop app use WinRT `InputInjector` without the `inputInjectionBrokered` capability, as Mouse Without Borders appears to?
6. Is there a Hyprland compositor-side escape for an active input capture, and does XDPH implement InputCapture persistence?
7. Will xdg-desktop-portal-wlr merge InputCapture (PR #359) or RemoteDesktop in 2027? If not, is layer-shell capture acceptable for a commercial product on Sway?
8. What does `kIOHIDOptionsTypeSeizeDevice` require on macOS 27 (root, Input Monitoring, or neither)?
9. Can `CGEventPost` reach the macOS lock screen or login window at all?
10. What is the actual CPU and latency cost of `WH_MOUSE_LL` and macOS event taps at 8 kHz?

---

## Sources

Windows
- [S1] LowLevelKeyboardProc: https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelkeyboardproc
- [S2] LowLevelMouseProc: https://learn.microsoft.com/windows/win32/winmsg/lowlevelmouseproc
- [S3] Global hooks getting lost on Windows 7 (archived Microsoft blog): https://learn.microsoft.com/en-nz/archive/blogs/alejacma/global-hooks-getting-lost-on-windows-7
- [S4] MSLLHOOKSTRUCT: https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-msllhookstruct
- [S5] KBDLLHOOKSTRUCT: https://learn.microsoft.com/windows/win32/api/winuser/ns-winuser-kbdllhookstruct
- [S6] SendInput: https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-sendinput
- [S7] KEYBDINPUT: https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-keybdinput
- [S8] MOUSEINPUT: https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-mouseinput
- [S9] RAWMOUSE: https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-rawmouse
- [S10] RAWINPUTDEVICE: https://learn.microsoft.com/en-us/windows/desktop/api/winuser/ns-winuser-rawinputdevice
- [S11] SendSAS: https://learn.microsoft.com/en-us/windows/win32/api/sas/nf-sas-sendsas
- [S12] Disabling Shortcut Keys in Games: https://learn.microsoft.com/en-us/windows/win32/dxtecharts/disabling-shortcut-keys-in-games
- [S13] InputInjector class: https://learn.microsoft.com/en-us/uwp/api/windows.ui.input.preview.injection.inputinjector
- [S14] PowerToys Mouse Without Borders docs: https://learn.microsoft.com/en-us/windows/powertoys/mouse-without-borders
- [S15] MWB InputHook.cs: https://github.com/microsoft/PowerToys/blob/main/src/modules/MouseWithoutBorders/App/Class/InputHook.cs
- [S16] MWB InputSimulation.cs and InitAndCleanup.cs: https://github.com/microsoft/PowerToys/blob/main/src/modules/MouseWithoutBorders/App/Class/InputSimulation.cs , https://github.com/microsoft/PowerToys/blob/main/src/modules/MouseWithoutBorders/App/Core/InitAndCleanup.cs
- [S17] MWB service Worker.cs: https://github.com/microsoft/PowerToys/blob/main/src/modules/MouseWithoutBorders/App/Service/Worker.cs
- [S18] Project Zero, Windows Administrator Protection (2026-02): https://projectzero.google/2026/02/windows-administrator-protection.html
- [S19] QEMU win32-kbd-hook.c (AltGr fake Ctrl): https://sources.debian.org/src/qemu/1%3A10.0.3%2Bds-3/ui/win32-kbd-hook.c
- [S20] Symless forum on BattlEye: https://forums.symless.com/topic/2770-feedback-not-problem/
- [S21] DS4Windows keyboard and mouse troubleshooting: https://schmaldeo.github.io/DS4WindowsDocs/docs/troubleshooting/kbm
- [S22] Simulating hardware keyboard input on Windows (AutoPTT): https://fooqux.com/article/1912
- [S23] Deskflow MSWindowsHook.cpp: https://github.com/deskflow/deskflow/blob/master/src/lib/platform/MSWindowsHook.cpp
- [S24] Deskflow MSWindowsDesks.cpp: https://github.com/deskflow/deskflow/blob/master/src/lib/platform/MSWindowsDesks.cpp

macOS
- [S25] Deskflow OSXComputer.mm: https://github.com/deskflow/deskflow/blob/master/src/lib/platform/OSXComputer.mm
- [S26] Deskflow OSXKeyState.cpp: https://github.com/deskflow/deskflow/blob/master/src/lib/platform/OSXKeyState.cpp
- [S30] Apple Developer Forums, "Reading Mouse Events with CGEvent tap from a background app in macOS 27.3": https://developer.apple.com/forums/thread/857997
- [S31] Apple Developer Forums, "macOS 27.3: sandboxed app that only blocks key events (PostEvent) has no prompt...": https://developer.apple.com/forums/thread/860768
- [S32] Apple, What's new for enterprise in macOS 27: https://support.apple.com/en-us/148830
- [S33] TidBITS, macOS 27.3 permissions (2026-12-08): https://tidbits.com/2026/12/08/macos-27-3-makes-powerful-app-permissions-scarier-and-more-confusing/
- [S34] lapcat, Past and future of macOS Privacy & Security settings (2026-12-02): https://lapcatsoftware.com/articles/2026/12/2.html
- [S35] Recall.ai, macOS 27.3 Accessibility API changes: https://www.recall.ai/blog/ax-app-access
- [S36] Apple, Quartz Event Services: https://developer.apple.com/documentation/coregraphics/quartz-event-services
- [S37] Apple Developer Forums, hiding the cursor over the Dock: https://developer.apple.com/forums/thread/756199
- [S38] SDL cocoamousetap (tap re-enable): https://hg.libsdl.org/SDL/file/f67cf37e9cd4/src/video/cocoa/SDL_cocoamousetap.m
- [S39] Symless support, keyboard not working on macOS client (read via search summary only; HTTP 403): https://support.symless.com/hc/en-us/articles/35742455628945-Keyboard-not-working-on-macOS-client-but-mouse-works
- [S40] Espanso, Secure Input: https://espanso.org/docs/troubleshooting/secure-input
- [S41] WebKit bug 244202 (ISO keycode swap): https://bugs.webkit.org/show_bug.cgi?id=244202
- [S42] SDL ISO key fix: https://discourse.libsdl.org/t/sdl-fix-key-code-names-for-iso-keyboard-layouts/43491
- [S43] Apple Developer Forums, ad-hoc signature and TCC (via search summary; HTTP 429): https://developer.apple.com/forums/thread/795739
- [S44] TCC cdhash trap write-up: https://nickboy-github-io.pages.dev/posts/tcc-cdhash-trap/
- [S45] Apple, Continuity system requirements: https://support.apple.com/en-gb/guide/platform-support/sup60beac13c/web
- [S46] Apple Developer Forums, IOHIDDeviceOpen and TCC (via search summary): https://developer.apple.com/forums/thread/724608

Linux
- [S50] XI2 protocol specification: https://xorg.freedesktop.org/archive/X11R7.7/doc/inputproto/XI2proto.txt
- [S51] XGrabKeyboard man page: https://xorg.freedesktop.org/archive/current/doc/man/man3/XGrabKeyboard.3.xhtml
- [S52] Xwayland XTEST via EIS commit: https://git.canithesis.org/XLibre/xserver/src/commit/a13333427072dfb27792c5c9ff22ed145ede0f0a
- [S53] OpenJDK wakefield-dev, XTEST and libei (2025-03): https://mail.openjdk.org/pipermail/wakefield-dev/2025-March/000200.html
- [S54] InputCapture portal: https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html
- [S55] RemoteDesktop portal: https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html
- [S56] xdg-desktop-portal NEWS and releases: https://github.com/flatpak/xdg-desktop-portal/blob/main/NEWS.md , https://github.com/flatpak/xdg-desktop-portal/releases
- [S57] xdg-desktop-portal-gnome NEWS: https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/blob/main/NEWS
- [S58] mutter gschema (cancel-input-capture): https://github.com/GNOME/mutter/blob/main/data/org.gnome.mutter.gschema.xml.in
- [S59] ashpd InputCapture module docs: https://docs.rs/crate/ashpd/latest/source/src/desktop/input_capture.rs
- [S60] KDE Plasma 6.1 Beta announcement: https://kde.org/announcements/plasma/6/6.0.90/
- [S61] xdg-desktop-portal-kde "Add support for inputcapture persistence": https://github.com/KDE/xdg-desktop-portal-kde/commit/f7e33aeea2732a02b4ff2100c516a5a1b0f98160
- [S62] KWin eisinputcapturemanager.cpp: https://github.com/KDE/kwin/blob/master/src/plugins/eis/eisinputcapturemanager.cpp
- [S63] KDE bug 523515: https://bugs.kde.org/show_bug.cgi?id=523515
- [S64] KDE Discuss, "Input Capture started" notification: https://discuss.kde.org/t/portal-input-capture-started-notification/30265
- [S65] XDPH PR #268 and v1.4.0 release: https://github.com/hyprwm/xdg-desktop-portal-hyprland/pull/268 , https://github.com/hyprwm/xdg-desktop-portal-hyprland/releases/tag/v1.4.0
- [S66] Hyprland PR #7919 and v0.56.0 release: https://github.com/hyprwm/Hyprland/pull/7919 , https://github.com/hyprwm/Hyprland/releases/tag/v0.56.0
- [S67] XDPH issue #483 and RemoteDesktop PR #428: https://github.com/hyprwm/xdg-desktop-portal-hyprland/issues/483 , https://github.com/hyprwm/xdg-desktop-portal-hyprland/pull/428
- [S68] Hyprland permissions wiki: https://wiki.hypr.land/Configuring/Advanced-and-Cool/Permissions/
- [S69] xdg-desktop-portal-wlr InputCapture PR #359, issue #278, RemoteDesktop PRs, releases: https://github.com/emersion/xdg-desktop-portal-wlr/pull/359 , https://github.com/emersion/xdg-desktop-portal-wlr/issues/278 , https://github.com/emersion/xdg-desktop-portal-wlr/pull/422 , https://github.com/emersion/xdg-desktop-portal-wlr/releases
- [S70] wlr-virtual-pointer-unstable-v1: https://wayland.app/protocols/wlr-virtual-pointer-unstable-v1
- [S71] virtual-keyboard-unstable-v1: https://wayland.app/protocols/virtual-keyboard-unstable-v1
- [S72] libei documentation: https://libinput.pages.freedesktop.org/libei/
- [S73] Arch Linux libei package (license, version): https://archlinux.org/packages/extra/x86_64/libei/
- [S74] reis: https://github.com/ids1024/reis
- [S75] Linux kernel uinput documentation: https://www.kernel.org/doc/html/latest/input/uinput.html
- [S76] Snapcraft uinput interface (via search summary): https://snapcraft.io/docs/uinput-interface
- [S77] libinput advisory, oss-security 2026-06-04: https://openwall.com/lists/oss-security/2026/06/04/5
- [S78] Red Hat Bugzilla, CVE-2026-50292: https://bugzilla.redhat.com/show_bug.cgi?id=2485390
- [S79] lan-mouse README: https://github.com/feschber/lan-mouse
- [S80] lan-mouse backends: https://github.com/feschber/lan-mouse/blob/main/input-capture/src/windows/event_thread.rs , https://github.com/feschber/lan-mouse/blob/main/input-capture/src/macos.rs , https://github.com/feschber/lan-mouse/blob/main/input-emulation/src/windows.rs , https://github.com/feschber/lan-mouse/blob/main/input-emulation/src/macos.rs
- [S81] The Register, Ubuntu 26.04 "Resolute Raccoon" with GNOME 50: https://www.theregister.com/2026/04/24/ubuntu_resolute_raccoon/

Products and licenses
- [S27] Deskflow ProtocolTypes.h: https://github.com/deskflow/deskflow/blob/master/src/lib/deskflow/ProtocolTypes.h
- [S28] Deskflow repository, README, LICENSES, releases: https://github.com/deskflow/deskflow
- [S82] Input Leap: https://github.com/input-leap/input-leap
- [S83] Barrier: https://github.com/debauchee/barrier
- [S84] symless/synergy README: https://github.com/symless/synergy
- [S85] Sunshine and inputtino: https://github.com/LizardByte/Sunshine , https://github.com/games-on-whales/inputtino
- [S86] ShareMouse freeware policy and license: https://www.sharemouse.com/shop/freeware/ , https://sharemouse.com/doc/license
- [S87] Logitech Flow: https://logitech.com/en-ca/software/features/flow
- [S88] libportal: https://github.com/flatpak/libportal

Rust crates and keyboard data
- [S89] crates.io API, one page per crate: https://crates.io/crates/<name> (rdev, enigo, inputbot, device_query, evdev, input-linux, evdev-rs, uinput, keyboard-types, keycode, xkbcommon, xkbcommon-dl, xkeysym, windows, windows-sys, objc2, objc2-core-graphics, objc2-app-kit, objc2-carbon, core-graphics, core-foundation, reis, ashpd, lan-mouse, input-capture, input-emulation, wayland-client, wayland-protocols-wlr, wayland-protocols-misc, x11rb, willhook, multiinput, mouce)
- [S90] enigo README: https://github.com/enigo-rs/enigo
- [S91] rdev README: https://github.com/Narsil/rdev
- [S92] device_query (archived): https://github.com/ostrosco/device_query
- [S93] keycode crate: https://github.com/dfrankland/keycode
- [S94] Chromium dom_code_data.inc: https://chromium.googlesource.com/chromium/src/+/main/ui/events/keycodes/dom/dom_code_data.inc
- [S95] W3C UI Events KeyboardEvent code Values: https://www.w3.org/TR/uievents-code/
- [S96] servo core-foundation-rs: https://github.com/servo/core-foundation-rs
