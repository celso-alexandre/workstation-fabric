# Architecture

Workstation Fabric is a modular monolith: one Rust workspace, one process per
computer, platform code isolated behind small Rust interfaces. This document
describes what exists today and the boundaries later phases build on.

## Principles

- Every computer runs the same node. No device is permanently a server or a
  client. Capabilities (send input, receive input, expose displays, show
  displays, send audio, play audio) are modeled per device and per peer, not
  per role.
- All traffic is local. No cloud service, account or relay is required.
- Discovery never grants access. Trust comes only from explicit pairing.
- Failure is safe: losing a peer releases everything that peer was holding.
- Platform-specific code lives in the `wsf-platform` crate, introduced in
  Phase 2a with the first real adapter (Windows input capture and
  injection). Decision logic stays in `wsf-core`, where it is tested on every
  OS; adapters only translate between the OS and core types. Adapter
  traits are defined in `wsf-core`. `InputInjector` has Windows, macOS and
  Linux implementations and a test recorder. Of the display traits, `Decoder`,
  `Presenter` and `DisplayViewer` have Windows, Linux and macOS implementations, and
  `Capture`, `Encoder`, `VirtualDisplayDriver` and `DisplayHost` one for each
  OS. All but `VirtualDisplayDriver` have synthetic ones for tests and
  `--test-display`. State
  logic of an adapter that needs no OS call (macOS modifier flags, click
  counting, scroll accumulation, screen modes) lives in a cfg-free module of
  `wsf-platform` (`macos_state`) so its tests run on every OS. So do
  `bitstream` (encoded frames to Annex B) and `displays` (a `DisplayPool`
  shared by the streams of a host), and for Linux `spa` (PipeWire's format
  negotiation), `convert` (RGB to NV12) and `h264` (parameter sets and slice
  headers).

## Workspace

| Crate | Kind | Responsibility |
|---|---|---|
| `crates/wsf-core` | library | Identity, trust store, protocol, TLS, pairing, discovery, node and connection lifecycle, platform detection, KVM and display streaming logic (no I/O) |
| `crates/wsf-platform` | library | OS adapters: screens, input capture, input injection, showing remote displays (Windows), streaming displays, capturing and playing audio, the camera and feeding the virtual camera of OBS Studio, the clipboard, turning the display on and keeping it on, whether somebody is there (`Presence`: locked, and since when there was no input), the desktop adapter of contexts' local actions (`desktop`: launching, placing windows, DDC/CI, holding notifications), the transport of the local control channel (`ipc`), the per-user sign-in entry of the app (`autostart`), the install of the macOS virtual microphone's plug-in through the administrator prompt (`mac_microphone`), the Windows service that types on the lock screen and its install (`lock_screen`, D85). With `wsf-microphone`, the only crates with `unsafe` and OS-specific dependencies (`windows`; the `objc2` family with `block2` and `dispatch2` on macOS; `ashpd`, `reis`, `x11rb` on Linux; `libc` on macOS and Linux) |
| `crates/wsf-microphone` | `cdylib`, macOS only | The macOS virtual microphone (D56): an AudioServerPlugIn that `coreaudiod` loads, one loopback device whose output `wsf` plays into and whose input applications record. Its ring, clock and property table (`model`) are tested on every OS; elsewhere the library is empty. Links CoreFoundation only (`objc2-core-foundation`, `objc2-core-audio-types`); the app carries the bundle and installs it |
| `crates/wsf-cli` | binary `wsf` | Command-line front end: the background service (`wsf service`), its client (`wsf console`), the console grammar both share, the interactive test console (`wsf run`) and the update check (`wsf update`) |
| `crates/wsf-text` | library | The texts of the app and of the service's notifications in nine languages, one JSON file each, and the `tr!` macros that look them up (D91) |
| `crates/wsf-app` | binary `wsf-app` and a library | The app: a client of the service with a tray icon or menu bar item and a main window (GPUI, `tray-icon` on Windows and macOS, `ksni` on Linux). Uses `wsf-platform` for the control channel, the sign-in entry and the install of the macOS virtual microphone's plug-in |
| `crates/wsf-update` | library | The updater's trust core and its HTTPS client, the only HTTP client in the workspace (ureq with rustls and `ring`, the OS's root certificates through rustls-native-certs, `minisign-verify` for signatures): the feed, the version decision, the install kind from the package's marker, the release file for this copy, redirects limited to GitHub, size and time caps, signature checks and the download that returns only checked bytes ([SECURITY.md](SECURITY.md), "Updates"), and `install`: `prepare` (place, download, save, unpack) and `apply` (setup, AppImage file, bundle swap, archive swap with rollback) for the CLI and the app. Does not depend on `wsf-core` |
| `crates/xtask` | binary `xtask` | The release tool: versions, release notes, the release plan, the archives and installers and their checks ([RELEASING.md](RELEASING.md)). No third-party dependencies, never shipped |

Outside the Rust workspace, `drivers/windows-display` holds the Windows virtual
display driver, a small C++ program that Windows runs in a host process of its
own. It only creates monitors; capturing, encoding and sending them stays in
`wsf`. It has its own build script and package and is never built or installed
by the Rust build.

`windows`, `objc2` and the Linux portal, EI and X11 crates never leak into
the network core. Platform detection (`PlatformInfo`, standard library only)
stays in `wsf-core`.

## Unsafe code

The workspace forbids `unsafe` (`unsafe_code = "forbid"`). `wsf-platform` and
`wsf-microphone` (the macOS plug-in, D18 as amended by D56) are the
exceptions: they do not inherit the workspace lints (a crate cannot
relax an inherited `forbid`) and set their own, `unsafe_op_in_unsafe_fn =
"deny"` and Clippy's `undocumented_unsafe_blocks = "deny"`. Every unsafe
block states why it is sound in a `// SAFETY:` comment. Unsafe code stays a
thin layer of OS calls; anything that can be decided without the OS lives in
`wsf-core`, or for the plug-in in its `model` module.

On Windows most of it is in the two ends of display streaming
(`src/windows/`): COM calls to Direct3D 11, DXGI and Media Foundation in `gpu`,
`mf`, `decode`, `present`, `viewer`, `convert`, `encode` and `duplicate`, and
requests to the display driver in `virtual_display`. `MfDecoder`, `MfEncoder`,
the encoder's event generator and `Picture` are declared `Send` by hand. They
hold Media Foundation objects, which the bindings do not mark.
Those objects work on any thread of COM's multithreaded apartment. `mf` keeps
that apartment alive for the whole process, and every thread that does not
choose another one is in it. The Direct3D device is multithread protected,
because decoders and encoders use it from their own threads.

`ipc` holds the rest on Windows: the process token, SID and security
descriptor calls of the control pipe. On macOS and Linux its only unsafe call
is `getuid`.

On macOS the types that cross threads by hand are in `src/macos/`: pictures,
encoded samples and the description of a display (handed over once, never
written again), the capture stream and the encoder session (used by one owner
at a time), and the virtual display (only released). Completion handlers run on
threads of the system; `sendable` makes the compiler check what they capture,
which `block2` does not.

## `wsf-core` modules

| Module | Contents |
|---|---|
| `identity` | Ed25519 key and self-signed certificate, `DeviceId`, base32 text form, persistence, the `KeyStore` trait and the move of the key into an OS credential store over two starts (D64) |
| `trust` | Trust store of paired peers, atomic JSON persistence |
| `protocol` | Message types, length-prefixed `postcard` framing, close codes, ALPN constants |
| `tls` | rustls client and server configs, signature-only certificate verifiers |
| `pairing` | Commit-reveal numeric comparison (both roles), SAS derivation |
| `discovery` | mDNS / DNS-SD advertisement and browsing |
| `control` | The local control protocol: requests, replies, events and snapshot types (serde), newline-delimited JSON framing with a 1 MiB line cap, the per-connection server loop over any `AsyncRead + AsyncWrite` that calls a `Handler`, the client, `service.json` (`ServiceSettings`) and the Windows pipe name |
| `context` | Workstation contexts without network I/O: `ContextId`, this device's parts in `contexts.json` (`ContextStore`, with the bounds of a file edited by hand and name lookup), `changes` (the steps from one setup to another), the reports and the plain-word descriptions of their items |
| `ddc` | DDC/CI and EDID without I/O (D63): the Get VCP, Set VCP and capabilities requests, replies with their checksum, capability fragments, the `vcp(...)` list of a capabilities string, MCCS input names, the EDID base block and the monitor key made from it |
| `desktop` | The `Desktop` adapter trait for the local actions of contexts and their notification policy (launch, place, monitors, set an input, hold notifications), what an OS can do (`DesktopAbilities`) and the monitor type |
| `node` | `Node`: endpoint, accept loop, dialing, reconnection, sessions, events; `node/input.rs`: control episodes; `node/display.rs`: display streams and assignments, and cameras; `node/audio.rs`: audio streams, listens, destinations with their mixers and outputs, captures, the echo guard; `node/clipboard.rs`: the shared clipboard and its `Clipboard` adapter trait; `node/history.rs`: the clipboard history; `node/context.rs`: workstation contexts, applying this device's part through the per-item functions, the requests to the devices of a context and the handler of a peer's request; `node/awake.rs`: staying awake together, whether this device is in use, and waking a peer |
| `platform` | `PlatformInfo` detection |
| `keymap` | USB HID usage to Windows scan code, macOS `kVK` and Linux evdev tables, generated once from Chromium, with W3C key names; the twelve Mac functions as HID usages; `keymap/map.rs`: the key map a controller applies per peer (`KeyMap`, presets, name parsing, the per-episode `Mapping`) |
| `kvm` | Input types, the `InputInjector` trait, the suppression lease, the capture filter run inside hooks, held-input tracking, the ownership state machine, the persisted layout |
| `topology` | `KvmController`: edge crossing, entry mapping, pointer conversion between screens and scales, and the pointer on monitors that show a peer (`Projection`) |
| `video` | Display streaming without I/O: `packet` (datagrams, Reed-Solomon parity), `send` and `receive` (the two state machines), `long_term` (which long-term references of an encoder the viewer has), `rate` (bitrate and parity), `playout` (presentation time), `negotiate` (codec and chroma), `pipeline` (adapter traits, `Pipeline`, `Player`), `pool` (virtual displays), `stats` (counters), `synthetic` (adapters without hardware) |
| `audio` | Audio streaming without I/O: `codec` (Opus through `opus-pure`, the TOC check, bounded output), `packet` (datagrams), `send` (capture to frames and datagrams, the feedback rule), `jitter` (the jitter buffer, target and delay), `drift` (the PI controller), `resample` (the windowed-sinc resampler), `mixer` (tracks, volume, mute, channels), `ring` and `play` (the lock-free ring and the playback thread), `gaps` (silence for a capture that gives nothing), the `AudioHost` adapter trait, `synthetic` (a host without devices) |

## Node runtime

- One node per home runs in one process, `wsf service` or `wsf run`; the
  command line and the app are clients of it over the local control channel
  (see "CLI").
- Tokio multi-threaded runtime. One `quinn::Endpoint` per node, used for both
  directions. Node tasks run on the runtime that started the node.
- Shared state sits behind a `std::sync::Mutex` held only for short,
  non-`await` critical sections.
- Tasks:
  - accept loop: handshake, authorization, then a session or pairing task;
  - one session task per connection: control stream, `Hello`, ping and
    goodbye handling;
  - one dial supervisor per paired peer: dials while disconnected, with
    backoff, and sleeps on a notification while connected;
  - discovery task: advertises this node and records address hints for
    peers;
  - per session connection, an input stream acceptor and a datagram reader;
  - one task per control episode (controller or receiver side), with a
    reader task for its stream;
  - with local capture attached, one task feeding captured events to the
    `KvmController`;
  - one supervisor per display assignment, which is also the viewer's end of
    its stream, with a reader task for the replies;
  - one task per display request of a peer, the source's end of the stream;
  - one supervisor per listen, which is also the listener's end of its stream,
    with a reader task for the replies, and one task per audio request of a
    peer, the source's end;
  - one task per clip received, and one per clip sent to a peer.
- Display adapters may block, so they never run on the async threads: opening a
  display or a window and dropping what is left of one run on tokio's blocking
  pool, the rest on three kinds of `std` threads that live as long as a stream
  (see "Display streams"). The clipboard adapter is called from one `std`
  thread that lives while the clipboard is shared, and from the blocking pool
  for clips received and copied again (see "Shared clipboard"). Audio adapters call back on
  their own threads; opening and dropping a capture or the output run on the
  blocking pool (see "Audio streams").
- Observers subscribe to a broadcast channel of `NodeEvent`s (discovered,
  connected, disconnected, unpaired). The service turns them into event lines
  for its clients and the `wsf run` console; the GUI will
  render them. `Connected` fires whenever a session becomes the active one
  for a peer, including when it replaces a duplicate during a dialing race
  or a stale session after a crash, so it can repeat without a
  `Disconnected` in between. Consumers treat it as "connected now".
- Idle cost: no busy polling. Tasks wait on sockets, timers or notifications.
  The exception is the clipboard's change counter, read every 250 ms while the
  clipboard is shared with a connected peer.

## Persistence

Each node has a home directory: `--home`, else `WSF_HOME`, else the platform
data directory (`%LOCALAPPDATA%\workstation-fabric`,
`~/Library/Application Support/workstation-fabric`,
`$XDG_DATA_HOME/workstation-fabric` or `~/.local/share/workstation-fabric`).

| File | Contents |
|---|---|
| `identity.key` | Ed25519 private key, PKCS#8 DER, mode 0600 on Unix: where no OS credential store is usable, and until a later start has read the key back from one (D64) |
| `identity.key.where` | Where the key went: one line, the store (`dpapi`, `keychain`, `secret-service`) and `pending` until the move is checked. Missing while the key is only in `identity.key` |
| `identity.key.dpapi` | Windows only: the key encrypted with DPAPI for the signed-in user |
| `identity.crt` | Self-signed certificate, DER |
| `node.json` | Device name (`wsf run --name` changes it) |
| `peers.json` | Paired peers: id, name, paired time, last addresses, the permissions to control, view, extend, share the clipboard, hear the sound, hear the microphone and use the camera, and save, switch, rename and delete this device's parts of contexts (`allow_contexts`) |
| `layout.json` | Where peers sit relative to this device (left, right, above, below), and what local monitors show: slot, peer, monitor, and a virtual display mode or a screen of the peer; the key map for keys sent to each peer, by key name (`keys`); the sounds of peers played here, with volume and mute (`listens`) |
| `contexts.json` | This device's parts of workstation contexts: per context its ID (32 hex digits), name, the other devices it names, the setup switching sets (what `layout.json` holds), the peers the clipboard is paused with while it is active (`clipboard_off`) and when it was saved; and the active context (`active`). Never another device's part |
| `appearance.json` | The app's look: the mode, a theme for dark and one for light, the user's own themes, text and layout (D79), and the language if one was picked (D91). Only `wsf-app` writes it; `wsf service` reads the language, for its notifications. What cannot be read in it is reported, and the file copied to `appearance.invalid.json` first |
| `transfers.json` | The last 100 finished file transfers, sent and received, without the files: what the Clipboard page lists. Written without a sync after each one ends; a damaged one is ignored (D74) |
| `clipboard/<n>/` | Files of received clips, one folder each, while they can still be pasted or copied again (D76). Deleted when the node stops, and at the next start after a crash. Mode 0700 on Unix |
| `wsf.lock` | Exclusive lock held by the running node (`std::fs::File::try_lock`) |
| `service.json` | What `wsf service` starts with: `kvm`, `inject`, `discovery`, `notices`, `shared_control`, `clipboard_viewing` (`settings` changes it). Missing: all on but the last two. `wsf run` ignores it |
| `control.sock` | macOS and Linux only: the local control socket of the running node, mode 0600, removed when it stops and replaced when a node starts. On Windows the channel is a named pipe instead (see [SECURITY.md](SECURITY.md#local-control-channel)) |
| `portal-restore-token` | Linux on Wayland only: the RemoteDesktop portal restore token, replaced after every session start. Mode 0600 |
| `input-capture-token` | Linux on Wayland only: the InputCapture portal restore token (D80), replaced after every session start. Mode 0600 |
| `screencast-token-*` | Linux on Wayland only: one ScreenCast portal restore token per shared screen and per virtual display, replaced after every start. Mode 0600 |
| `notifications-off` | Linux on GNOME only: present while `wsf` holds GNOME's notification banners off for a quiet context (D60 point 2); a start that finds it turns them on again and removes it |

Writes go to a temporary file in the same directory followed by a rename.
SQLite is not used: the data is a handful of small records. See
[DECISIONS.md](DECISIONS.md).

## CLI

`wsf service` runs the node in the background, without a console, until a
client asks it to stop (`shutdown`) or it gets Ctrl+C. `wsf run` is the same
service in the foreground plus a console on standard input, which calls the
command dispatcher directly and prints event lines and pairing prompts as
they come. Both serve the local control channel, so `wsf console` works with
either. One process per home owns the node: the home lock decides, and every
state change (pair, accept, unpair, permissions, placement, key maps,
contexts) happens inside it, so a single writer owns the trust store. `id`,
`discover`, `peers` and `unpair` stay offline commands; `wsf unpair` takes the
same lock and refuses while a node runs, pointing to `wsf console unpair <id>`.

`wsf console` connects to the service of its home. With words it runs one
command line, prints the reply, waits for how the command ends (`wait`, D89)
and exits with 1 on an error; `pair` and `accept` ask about the code there.
Without words it is an interactive client that prints events and answers
pairing prompts with y/N. `quit` leaves it; `shutdown` stops the service. With
no service running it says to start one. `help` needs none: its texts, and the
list in [COMMAND_LINE.md](COMMAND_LINE.md), come from `help.rs`, and tests fail
if a command has no help or the list is out of date.

`wsf restart` stops the service of the home, if one runs, and starts `wsf
service` detached with the options it was given, as the app does
(`wsf_platform::start_service`), then waits until it answers. An app that was
connected looks for a service again every second and connects.

Settings: `wsf run` takes them from its flags only. `wsf service` reads
`service.json` (`{"kvm":true,"inject":true,"discovery":true,"notices":true,
"shared_control":false,"clipboard_viewing":false}`, these values when the file or one of them is missing; D72, D80); its
`--kvm` can only turn capture on, `--no-inject` and `--no-discovery` only turn
those off. The `settings` command prints the
file and what is in effect, and `settings kvm|inject|discovery|notices|shared-control|clipboard-viewing
on|off` rewrites the file atomically for the next start of `wsf service`.

`--kvm` (or `"kvm": true`) installs local input capture; without either
nothing hooks local input. Injection is on wherever an
injector exists; `--no-inject` turns it off. The screen layout is re-read
every 2 s and announced to peers when it changes, if anything needs it: input
or displays. `view`, `unview` and `displays` assign what local monitors show
and print the streams with their counters; `--test-display` replaces the
display adapters by the synthetic ones, so that the connection between two
machines can be tested without codecs or windows. `listen`, `unlisten`,
`volume`, `mute`, `unmute` and `audio` do the same for sounds of peers
(`listen` with a destination: `speakers` or `virtual-mic`), and `camera` for the camera
of one peer, whose real adapters `--test-display` keeps;
`--test-audio` replaces the audio host by the synthetic one, which sends tones
and only counts what it plays. `contexts` lists the workstation contexts and
`context save|update|switch|rename|delete|show` works on one, named by ID, ID
prefix or name; `context <ctx> clipboard <id> on|off` and `context <ctx>
forget <id>` change this device's part only. Save, update, switch, rename and
delete return at once and run on a task of their own: this device's part
first, then every device of the context in parallel; the report arrives as
`contexts` event lines, one per device. On Wayland the injector
starts the RemoteDesktop portal session before the node, waiting for the
permission dialog, because the screens come from that session.

The local actions of a context are this device's own: `context <ctx> launch`,
`place`, `input`, `quiet on|off` and `remove <n>` change only its part, and
`monitors` asks the desktop adapter for the monitors that answer DDC/CI
(seconds; kept for the snapshot until the next `monitors`). Words in double
quotes are one word, for paths with spaces.

`wsf update [--check] [--yes] [--json]` reads the latest release's
`latest.json` from GitHub through `wsf-update` and prints the installed
version and install kind, or why this copy cannot update itself; a newer
version with its day and notes and the release file that replaces this copy,
or for a `.deb` its address and the apt command; or "no update information
yet" for a release without a feed. `--check` stops there. Otherwise, for a
release this copy can install, it refuses while the app holds `app.lock`,
asks on a terminal (`--yes` skips the question; `--json` and no terminal
refuse), then `install::prepare` (place, download, check, unpack), stops the
service through the control channel and waits up to 10 s for the home lock,
and `install::apply` with both locks held; the service stays stopped. The
blocking steps run on tokio's blocking threads. `--json` prints the report
with what installing did. It exits non-zero when the check failed or an
install was refused or failed, not when there is nothing to install.

Inside the process (`crates/wsf-cli`):

- `commands`: the console grammar, one line in and the text it prints out.
  Results that arrive later (pairing, unpairing, ping, contexts) are published
  as event lines instead of printed.
- `service`: the `Service` that both `run` and `service` build around the
  node. It turns node events into event lines (and `Changed`), keeps the last
  200 lines, holds the one pending pairing prompt with its id, builds
  snapshots, and implements `wsf_core::control::Handler`. An accept loop takes
  clients from `wsf_platform::ipc` and hands them to `control::Server`, which
  serves at most 16 at a time.
- `update`: `wsf update`: the report as text or JSON, the consent, the
  service stop and the install.
- `main`: flags, adapters, startup and shutdown, and the two consoles.

  Two tasks there look after the display. `keep_awake` ticks every second: it holds
  the OS's request while a stream runs, a device is controlled, or a peer that is in
  use keeps this device awake and its screen is not locked; every 5 s it reads
  `Presence` on a blocking thread, if any peer is allowed `awake`, and lets the node
  say when this device is in use. `wake_display` turns the display on when a peer
  takes control or asks for it, one at a time on a blocking thread. The rules are in
  the node (`Node::in_use`, `Node::kept_awake`) and run on every OS in tests (D84).

Established peer sessions, control and streams belong to the node, not to a
client: they keep running while no client is connected.

## App (Phase 5b)

`wsf-app` is a client of the service (D38). It runs in the tray (Windows,
Linux) or the menu bar (macOS) with GPUI's `QuitMode::Explicit`, so it keeps
running with no window open; the main window opens at start and on demand, and is
closed, not hidden, when the user closes it. Started with `--tray`, which only
the sign-in entries pass, the app opens it only when a pairing prompt waits or
the service cannot be reached.

Threads:

- GPUI's main thread draws the window, owns the tray icon and handles both
  channels below.
- The bridge thread (`bridge.rs`) runs a single-threaded tokio runtime with
  the control client. It connects with `wsf_platform::ipc::connect`; if
  nothing listens (not found, or refused) and no node holds the home lock, it
  starts `wsf service` from the app's own directory (`wsf.exe` on Windows)
  with stdin and stdout closed, stderr in `<home>/service.log` (truncated at
  each start), no console window on Windows and its own process group on
  Unix, then retries for up to 10 s. Once connected it subscribes, fetches a
  snapshot, and fetches another after every `changed`. The counters of
  running displays change without `changed`, so while the window shows the
  Displays page and a display runs, GPUI sends `Poll(true)` and the bridge
  fetches a snapshot every second on its own timer; `Poll(false)` comes when
  the page changes, nothing runs any more or the window closes. Nothing polls
  otherwise. Snapshots, event lines, pairing prompts, `raise` and the replies
  to console lines go to GPUI over an `async-channel`; GPUI sends console
  lines, pairing answers, polling, reconnect, restart and quit the other way. A dropped connection shows "The
  background service stopped" with a Start button; a `Hello` refused for its
  version shows the service's message with Restart the service.
- Update threads: Check for updates and Install on the Settings page run
  `wsf_update::report`, `install::prepare` and then, with the home lock held,
  `install::apply` on plain threads of their own (`std::thread`), never on
  GPUI's; the result comes back through a one-message channel. Between
  prepare and apply GPUI sends `StopForUpdate`: the bridge asks the service to
  shut down, waits for the connection to close and the home lock to be free,
  answers `StoppedForUpdate`, and does not reconnect until `Reconnect`. On
  success the app releases its `app.lock`, starts the new app
  (`install::start`) and quits; on a failure it shows why and sends
  `Reconnect`.
- Linux only: `ksni` serves the StatusNotifierItem on threads of its own.

Inside the crate:

- `model`: everything the app shows, computed from a `Snapshot` without GPUI
  types: the tray menu, labels, list order, the pairing texts, the settings
  rows, the Arrangement canvas (monitors to scale, placed devices beside the
  edge of the monitors' bounding box) and the pointer sentences, the display
  rows and the chooser's `view` lines, the preset and key rows of a key map,
  the abilities, the event filter and the text of "Copy report" (local
  times through `jiff`), the Contexts page (context cards with their items'
  live states, clipboard switches and devices, the report rows, the line
  shown while an operation waits for devices, the typed name's checks, the
  action rows and what this OS cannot run, the quoted lines of chosen
  programs and monitors, the monitors and their inputs, the quiet switch), and
  `Command`, the console line behind every action (full device IDs and
  context IDs). The unit tests are here.
- `field`: the text of the Contexts page's name field without GPUI types:
  at most 40 characters, the caret at the end, the UTF-16 offsets and the
  marked (composing) range that input methods use, adapted from GPUI's
  `examples/input.rs`.
- `appearance`: the themes and the look, without GPUI types: the 19 built-in
  themes, the roles derived from a theme's seven colors, the checks that text
  can be read, the user's own copies, `appearance.json` and theme files (D79).
- `ui/kit`: the design system. `Theme` has the colors by what they are for,
  `Type` the text sizes, and `Ui` builds every control: buttons, switches,
  sliders, segmented controls, rows, groups, notices, the focus ring. A page
  names a role and sets no color or text size of its own. `px` multiplies by
  the zoom, so every length of a page follows it. GPUI draws no scroll bars:
  whatever scrolls goes through `Ui::scrolls`, which adds one while the content
  does not fit.
- `ui/shell`: what is around a page: the sidebar, the banners above the
  scrolling page (the service, another device in control, errors), the messages
  at the foot, dialogs, menus and the parts that fold. `ui/icons` and `ui/art`
  hold the line icons and the picture of the two screens as SVG in the code.
- `ui/devices`, `clipboard`, `arrangement`, `displays`, `sound`, `keymaps`,
  `contexts`, `diagnostics`, `settings`, `look` (Settings > Appearance): a page
  each. `ui/dialogs` has the dialogs and the pairing question, `ui/text` the
  one-line text field.
- `ui/guide`: the Guide page, a table of topics. Its pictures are drawn from the
  looks the controls themselves use (`Ui::face`, `track`, `option`), without
  roles or clicks, so they follow the theme. A control named in a text stands in
  curly quotes; a test fails when the app has none of that name.
- `ui`: the `Store` entity (the last snapshot, the connection state, the
  bridge, the open window, at most 200 event lines, the files sent from here
  until their result was shown, the look, and the lines of access, control and
  sound changes no snapshot confirmed yet), and the state of the `MainWindow`
  view. A switch whose line waits is dimmed and shows what the last snapshot
  said; the wait ends with the first snapshot after the reply, with an error, or
  3 s after the reply. Only the volume slider shows the new value at once. The
  one-line field (a context's name, a program's arguments, a theme's name, a
  color)
  is a focusable element whose canvas registers `MainWindow` as GPUI's input
  handler during paint, so typing, dead keys and input methods arrive through
  the platform's text input; a key-down handler takes Backspace, Enter (send)
  and Escape (cancel). The store keeps the label of the last context
  operation the window or the tray sent, with the report there was then; the
  page shows it while the snapshot says an operation waits and the report has
  not changed, else a general line, and the operation buttons are off. The
  tray's "Save current setup…" sets a flag in the store that the window takes
  when it opens or is already open. What a context sets is folded under its
  card; what the last switch did stands above it. "Open an app…" and "Other app…" ask GPUI's `prompt_for_paths`
  for one file (on macOS also a folder, so an app bundle can be chosen;
  on Linux it goes through the portal); the chosen path becomes one quoted
  console line. "Find monitors" sends `monitors`; the store marks it as
  finding until its reply, keeps the reply's error for the input chooser and
  shows no notice for it. A service event when an operation starts waiting
  (`ContextWaiting`) brings a new snapshot, so the busy line shows for
  operations started anywhere. Choices are segmented controls exposed as radio groups, presets as
  switches. The Arrangement canvas is drawn, not dragged: placement is
  chosen per device with Left, Right, Above, Below or Nowhere. In the
  Displays chooser a size is the size the display looks like: "Sharp text
  (HiDPI)" doubles the pixels in each direction and adds `x2` (2560×1440 at
  60 Hz becomes `5120x2880@60x2`), while the console's own `x2` keeps the
  pixels and only doubles the scale. Dark or light
  comes from the look, or from `window.appearance()` when it follows the system.
  Reduced motion and high contrast come from `wsf_platform::accessibility`, read
  when the window opens, gets the focus or changes its appearance. One 1 s timer runs while something on screen changes with time alone:
  the pairing countdown on the Devices page, the speed of a file on the
  Clipboard page, a message that goes away after 8 s. The store never shows the
  reply of `file send`; it takes the transfer's number from it
  (`files::queued_id`) and `model::SentFiles` makes the message from the
  snapshots (D74). It asks for each thumbnail of the clipboard history once and
  drops those of copies that are gone. The pages share one scrolling element, and opening a
  page puts it back at the top. Every control has a role, an accessible name, a
  tab stop, and Enter and Space activate it; Tab and Shift+Tab are bound to
  `focus_next` and `focus_prev`. The views need only a `Store`, so they can be
  drawn without a service.
- `tray` (binary only): the native menu built from the model. Windows and
  macOS: `tray-icon` with `muda` menus, created on GPUI's main thread after
  start; the menu is replaced only when its entries change, so a menu the
  user has open stays. A Contexts submenu has a check per context (the
  active one ticked, each sends `context switch <id>`, off while an operation
  waits) and "Save current setup…". Menu events reach GPUI through a channel, mapped by
  item id to the menu shown when it was built. A left click on the Windows
  icon opens the window. The icon is drawn in code
  (`icon::tray`), simpler than the app icon: at 16 pixels times the scaling of
  the primary display on Windows, looked up again with each status from the
  service, and at five sizes on Linux. On macOS it is a template image of the
  app icon. Linux: a `ksni` tray with the same menu, updated through its
  handle; without a StatusNotifierWatcher the app logs it
  and opens its window instead.
- `main`: arguments (`--home`, `--display`, `--tray`, `--no-focus`), the
  single-instance lock `<home>/app.lock` (a second app sends `raise` through
  the service and exits; with `--tray` it only exits), and the glue between the
  bridge, the store and the tray.

On Windows `build.rs` puts `icons/workstation-fabric.ico` into `wsf-app.exe`
as icon 1. GPUI loads that one for its windows, and Windows shows it on the
taskbar and the shortcuts.

`examples/render_pages.rs` (feature `render`, Linux) draws every page, light and
dark, in several states (offline, idle, controlled, many devices, long names, no
device), with every dialog, other themes and large text, from a fixture snapshot
into PNG files with GPUI's headless renderer, for review without a window or a
screen. `--size` sets the window, `--only` picks files by name.

## Software KVM (Phase 2a)

```text
 controller                                           receiver
 hooks (wsf-platform, hook thread)                    InputInjector
   CaptureFilter: lease, held keys, hotkey              ^
   | bounded queue (drops when full)                    | releases on every end
 KvmController (sans-IO) -> actions                   Held tracker
   | Forward / Pointer / StopControl                    ^
 episode task --- input stream (Open, Key, Button, Scroll, Keepalive, Stop)
              --- QUIC datagrams (Pointer, absolute)
              <-- input stream (Accepted, Rejected, Revoked, Keepalive)
```

- Hooks decide synchronously, on their own thread, whether to swallow an
  event. They swallow only while the suppression lease is active; the
  controller's episode task renews it every keepalive tick, so a hung runtime
  returns local input within the lease (750 ms).
- The emergency hotkey (Ctrl+Alt+Shift+F12) is recognised inside the hook
  from modifier state the hook tracks itself, and trips the lease there:
  cleared and latched, so renewals are refused until a new controller
  episode begins. The next refused renewal ends the episode, even if the
  hook's report to the core was dropped.
- On Windows the hook thread also checks every 250 ms, with a thread timer,
  which desktop gets input. When input leaves its desktop (Ctrl+Alt+Del, lock
  screen, secure prompt) the filter trips the lease the same way, forgets what
  was held and reports `Captured::Interrupted`; the controller stops with the
  reason "secure screen".
- On macOS the "hook" is an active event tap at the HID level on its own
  thread and `CFRunLoop`, feeding the same `CaptureFilter` and lease.
  Modifier keys arrive as flags-changed events; the adapter turns them into
  presses and releases before the filter sees them. Events the process
  posts itself carry a fixed `kCGEventSourceUserData` tag and pass the tap
  untouched. The thread runs its run loop in 250 ms slices and reads the
  session dictionary (`CGSessionCopyCurrentDictionary`) after each one. When
  the screen locks or the session is switched away, the filter trips the lease
  as on Windows, and the tap passes every event through unreported until the
  session returns. Type-checked only.
- On Linux only the receiver side exists (Phase 2c). The injector picks a
  path by session type. On Wayland a dedicated thread with its own tokio
  runtime runs the RemoteDesktop portal session and the EI sender;
  `inject` hands events to it over a bounded channel and fails when the
  channel is full or the session ended. The thread publishes the EI
  absolute pointer regions, which `screens` returns. On X11 the injector
  writes XTest requests on its own pure-Rust X connection, synchronously.
  Pure helpers live in the cfg-free `linux_state` module.
- The ownership state machine, edge crossing, held-key tracking and the
  capture filter have no I/O and are unit-tested exhaustively; integration
  tests drive two or three nodes on loopback with a recording injector and a
  fake capture that runs the real filter.

## Display streams (Phase 3)

```text
 source                                              viewer
 Pipeline = Capture + Encoder                        Player = Decoder + Presenter
   ^ EncodeRequest      | SourceFrame                  ^ ReadyFrame   | decode_failed
   | bitrate, refresh   v                              | present_at   v
 Sender: split, parity, pacing, resends  --media-->  Receiver: reassembly, NACK,
   RateController                        <-feedback-   order, give up, Playout
```

- `Sender` and `Receiver` are state machines like `KvmController`: they take
  the time as an argument, return datagrams, frames and the time they want to
  be called again, and never touch a clock, a thread or a socket. The node
  drives them (`node/display.rs`).
- Source: the capture thread waits until the `Sender` has room, captures and
  encodes a frame and pushes it. The sender thread sends what is due, sleeping
  in between. Both share the `Sender` behind a mutex and a condition variable.
  The request's task feeds in the feedback, sends the statistics and waits for
  whatever ends the stream.
- Viewer: the assignment's supervisor asks for the display, opens the window,
  and then runs the `Receiver` in its own task. Frames go through a queue of 32
  to the play thread, which decodes and presents them. When the queue is full
  the frame counts as not decodable, so that the source sends a keyframe.
- The end is the same path for every reason. The source stops both threads,
  tells the viewer, closes the media connection and waits until the capture is
  dropped. The viewer takes the projection away, finishes the request, closes
  the media connection and waits until the window is dropped. A thread that
  panicked counts as ended with an error. Guards do the same if the task itself
  is dropped.
- A projection (the monitor, the peer, the rectangle of its screen) exists from
  the first frame of a stream to its end. `KvmController` gets all of them after
  every change and returns what to do, such as ending control.
- `DisplayStarted` and `DisplayEnded` come from both ends. On the source the
  latter means that the capture is gone.
- Frames are surfaces that only an adapter knows. `Pipeline` and `Player` join
  two adapters with the same frame type; the node sees the object-safe
  halves `VideoSource` and `VideoSink` and the factories `DisplayHost` and
  `DisplayViewer` ([DECISIONS.md](DECISIONS.md) D30).
- `DisplayPool` keeps a virtual display for 60 s after its stream ended, so a
  network blip does not move the source's windows.
- The synthetic adapters implement capture, codec, presenter and both
  factories with generated, checksummed bytes. Tests run `Sender`,
  `Receiver` and the synthetic codec over a simulated link in virtual time
  (`video/sim.rs`).

### Cameras (D87)

A camera is the third `DisplayTarget` and takes the same way through `node/display.rs`:
request, media connection, `Sender`, `Receiver`, `play` and the threads of both ends.
`Showing` says what the viewer shows and on what (`On`): a monitor, from a stored
assignment, or the virtual camera, from `Node::use_camera`, which stores nothing and has
no projection. Two factories stand beside those of displays: `CameraHost` (the format
without turning the camera on, then a `VideoSource`) and `VirtualCamera` (whether it is
there, whether it can be opened now, then a `VideoSink`).

- `camera.rs` in `wsf-platform` holds what both OSes share and is tested on every one:
  the choice of the format, the waiting times, the size limit.
- Every picture of a camera is new, so its capture waits at least 100 ms for the next
  one instead of one frame interval: `Pipeline` would encode the last one again.
- Windows, camera (`windows/camera.rs`): a Media Foundation source reader on a thread
  of its own, which keeps the newest picture as RGB; then the converter and the encoder
  of a captured screen. `mf.dll` and `mfreadwrite.dll` are loaded at run time, like
  `mfplat.dll`.
- Windows, virtual camera (`windows/virtual_camera.rs`): the decoder and renderer of the
  viewer draw into a texture instead of a window, the converter makes NV12 of it, and
  that goes into the shared memory that the DirectShow filter of OBS reads.
- macOS, camera (`macos/camera.rs`): an `AVCaptureSession` whose pictures go to the
  encoder with the color description of the camera.
- macOS, virtual camera (`macos/virtual_camera.rs`): the decoder's pictures, scaled onto
  black where their size differs, go into the queue of the sink stream of OBS's camera
  extension (Core Media I/O). `system_profiler` tells first whether the camera is there,
  because a process never sees one that comes after its first look.

### Windows viewer (Phase 3c)

`wsf_platform::display_viewer` opens a `Player` made of `MfDecoder` and
`WindowPresenter` on one Direct3D 11 device, that of the adapter which drives
the monitor.

- `mf`: the functions of `mfplat.dll`, looked up at run time. Windows N and
  Windows Server without the media feature lack that library, and an import
  would keep `wsf` from starting there.
- `decode`: a synchronous decoder transform in low latency mode. One access
  unit goes in and its picture comes out of the same call; a frame without a
  picture is an error, after which the decoder is flushed. Only a new or
  flushed decoder may give its first picture with one of the next four
  frames, and it gets no frame but a keyframe first (D42). On the GPU the
  picture is a slice of the decoder's own texture array, held until the next
  picture. Without a GPU decoder the CPU decodes and the picture is uploaded.
- `present`: the shader (NV12 to RGB by the matrix and range of the stream)
  and the window. The window belongs to its own thread, which runs the message
  loop: Windows delivers messages only to the thread that made the window, and
  the playing thread is busy decoding or asleep until the next presentation
  time. That thread only draws and presents. Closing hides the window at once
  and sets a flag that the next `present` reports; dropping the sink destroys
  it.
- `viewer`: what this device decodes, probed once, and the factory.

The decoder returns before the GPU is done. Nothing waits for it: Direct3D
orders decoding, drawing and presenting on the GPU.

`picture` (compiled on every OS) holds what both renderers share: the color
description, the crop, `to_rgb` (the matrix and range as shader constants)
and `fit` (the largest area with the picture's aspect).

### Linux viewer (2026-12-20)

`wsf_platform::display_viewer` on a Wayland session with an NVIDIA GPU opens a
`Player` made of `NvDecoder` and `WindowPresenter` (D43).

- `cuda`: CUDA through `libcuda.so.1`, shared with NVENC; a context made, then
  popped, and pushed around each call.
- `nvdec`: NVIDIA's parser and decoder through `libnvcuvid.so.1`. The parser
  calls back inside `cuvidParseVideoData`: on a new sequence (sizes checked
  against the GPU's limits and `MAX_SIDE`, then the decoder made), to decode,
  and to show, where the picture is mapped, its decode status read and both
  planes copied into host memory. A frame whose picture did not come during
  its own call is an error; the parser and the decoder are then dropped and the
  next keyframe starts anew. The callbacks never unwind into the driver.
- `present`: the renderer (the Windows shader in WGSL, on wgpu) and the
  presenter, which uploads both planes, draws and presents on the playing
  thread and reads the compositor's events there without waiting.
- `wayland`: the outputs (logical place from xdg-output, size in pixels from
  the current mode) and the window: a fullscreen xdg-shell toplevel on the
  output that shows the monitor, the cursor hidden over it. A close that the
  desktop asks for ends the display until the next start, because a Plasma
  session closes every window when it ends.
- `bar`: the bar on that window, a subsurface with an event queue and a thread
  of its own. Its close button ends the display like `unview`.
- `viewer`: the factory, and the monitor's size in pixels for
  `DisplayViewer::native_mode`.

### macOS viewer (2026-12-20)

`wsf_platform::display_viewer` on a Mac whose `wsf` runs AppKit's loop opens
a `Player` made of `VtDecoder` and `PanelPresenter` (D45). Type-checked only.

- `bitstream::split`: a frame in Annex B as its parameter sets and its other
  units behind 4-byte lengths, the inverse of `annex_b`, with limits.
- `decode`: a `VTDecompressionSession` made from the stream's parameter sets,
  decoding synchronously into BGRA IOSurfaces; a new session on a keyframe
  whose parameter sets the session cannot take.
- `present`: `with_app`, which `wsf run` and `wsf service` call from `main`:
  AppKit's loop on the main thread as an accessory app, the work (the tokio
  runtime) on another thread, the loop stopped when the work returns or
  panics. The panel of each monitor and its layer live on the main thread;
  `present` hands the newest picture over without waiting, and a picture not
  yet taken is replaced by a newer one.
- `viewer`: the factory, what VideoToolbox decodes in hardware, and the
  monitor's size in pixels.

### macOS source (Phase 3d)

`wsf_platform::display_host` opens a `Pipeline` made of `ScreenCapture` and
`VideoToolbox`, for an existing display or a virtual one. Only virtual ones have run.

```text
 window server -> ScreenCaptureKit -> Output (queue "wsf-frames") -> Slot: newest only
   420f surface, sRGB, BT.709                                          | next_frame
 Vec<u8>, Annex B <- annex_b <- CMSampleBuffer <- VTCompressionSession <- Pipeline thread
```

- `virtual_display`: the only code that uses private API. Every class and
  selector is looked up with its argument types before the first message;
  without them `can_extend` is false. A new display counts once
  `CGGetActiveDisplayList` has it at the size asked for. Asking for that list
  is also what refreshes CoreGraphics' knowledge in a process without an event
  loop, so nothing here needs `NSApplication` or a run loop.
- `capture`: ScreenCaptureKit delivers on a dispatch queue. A picture that
  nobody took is released when the next one comes. Three surfaces are in use at
  most.
- `encode`: one picture in, `CompleteFrames`, one frame out, on the thread of
  the pipeline. Low latency rate control where the encoder has it. Every refresh
  is a P frame from a long-term reference if the encoder has one that the
  viewer is known to have (`LongTerm` in `wsf-core`), else a keyframe. Each
  picture carries its arrival time from `capture`, so the encoder can log
  delivery, wait and encode call apart (see [PERFORMANCE.md](PERFORMANCE.md)).
- `host`: the factory. A stream holds its virtual display; after the stream the
  display stays for a minute. One thread removes it, asleep the rest of the
  time.

ScreenCaptureKit is linked as a normal framework, so `wsf` needs macOS 12.3 or
later to start at all.

### Windows source (Phase 3e)

`wsf_platform::display_host` opens a `Pipeline` made of `DesktopCapture` and
`MfEncoder` on one Direct3D 11 device, that of the adapter which drives the
monitor.

```text
 desktop -> Desktop Duplication -> own copy, BGRA --+-> Converter -> NV12 -> MfEncoder -> Vec<u8>
            pointer place and shape ----------------+   (GPU)        ring    (GPU)       Annex B
```

- `duplicate`: waits for a change of the desktop or the pointer, copies the
  desktop on the GPU and keeps the last pointer shape. While Windows shows
  something else (a mode change, the lock screen, a permission prompt) it
  reports nothing new and tries again every 200 ms; after 10 s the stream ends
  and the viewer asks for a new one. A new size ends it at once. The viewer's
  assignment still names the screen as it was, so a screen that changed must be
  viewed again. A mouse reports far more often than a display
  refreshes, so pictures are held to about the refresh rate.
- `convert`: one shader draws the pointer into the picture and turns it into
  NV12. The pipeline keeps the last picture for still refinement; three
  textures are enough.
- `encode`: one picture in, one frame out, on the thread of the pipeline. The
  transforms on GPUs work asynchronously and say by events when they want a
  picture and have a frame. One more thread asks for these events, because
  that call cannot be interrupted. An encoder that gives nothing for a second
  ends the stream. Every refresh is a keyframe. The encoder of the GPU's vendor
  is used if a first picture came out of it at once; that test runs once per
  process, over all adapters that drive a monitor. Without one, Microsoft's
  H.264 encoder runs on the CPU.
- The pictures are BT.709 in limited range, unlike those of a Mac. NVIDIA's HEVC
  transform writes limited range into the stream even when it is told full
  range, and both standards read a stream that says nothing as limited. So
  limited range is right whatever an encoder writes. The viewer draws both.
- `virtual_display`: asks the project's driver for a monitor, waits until
  Windows uses it, and tells the driver once a second that it is still wanted.
  It never changes the display configuration: if Windows keeps the new monitor
  off, the stream fails and the log says to choose Extend.
- `host`: the factory, with the same pool of virtual displays as on macOS.

Desktop Duplication, GDI and the display configuration each list the monitors
in their own way. The name that GDI gives a monitor (`\\.\DISPLAY1`) joins
them.

### Linux source (Phase 3f)

`wsf_platform::display_host` opens a `Pipeline` made of `SlotCapture` and
an encoder, for an existing screen or a virtual one, in a Wayland session. The
encoder is `NvEncoder` where NVENC can encode the stream, else `VaEncoder`
(`linux_state::pick_encoder`).

```text
 compositor -> PipeWire -> loop thread "wsf-pipewire": check, to NV12 -> Slot: newest only
   BGRx and the like, shared memory                                     | next_frame
 Vec<u8>, Annex B <- coded buffer <- VA-API <- surface <- image <- Pipeline thread
                  <- bitstream buffer <- NVENC <- input buffer <-
```

- `library`: opens libpipewire-0.3, libva, libva-drm, libcuda and
  libnvidia-encode at run time ([DECISIONS.md](DECISIONS.md) D34). Nothing but
  the libraries of the GPU in use is needed on the machine, and nothing at all
  to build.
- `host`: one thread with its own tokio runtime per portal session, on a D-Bus
  connection of its own. `ashpd` runs zbus on `async-io` with zbus's own
  executor thread (GPUI's Linux backend needs that, D38); on zbus's tokio
  runtime, which it used before, its one shared connection stopped answering
  when the runtime that opened it ended. The thread ends the
  stream when the desktop closes the session, and closes the session when its
  stream is dropped. A virtual display owns its session and its PipeWire stream:
  the compositor removes the monitor with them. Streams borrow its slot.
- The size of an existing screen is known only once its capture runs. `mode`
  starts it, `open` takes it over, and after 10 s without one it ends.
- `pipewire`: the process callback takes every waiting buffer, converts the
  newest usable one and gives all of them back. It runs on the thread of the
  loop, never on PipeWire's real-time thread. The last picture stays in the
  slot, so that the next stream of a virtual display starts with it.
- `vaapi`: one picture in, `vaSyncSurface`, one frame out. Two surfaces are
  predicted from in turn. The first use encodes one gray picture: a driver
  that writes no parameter sets and takes none is not used. Every refresh is a
  keyframe.
- `nvenc`: one CUDA context per encoder, popped so that it is current on no
  thread. One picture is copied into the input buffer, encoded, and its frame
  read at once. The first look for encoders opens a session to read the
  codecs and the largest sizes; it runs only where a stream may follow (the
  host, or `wsf run` once the ScreenCast portal is there), so tests without
  the GPU gate never start CUDA. Every refresh is a forced IDR picture with
  parameter sets.
- The pointer region of a stream is the region of the remote desktop session
  with the same `mapping_id`, else the one at the same place, else, for a virtual
  display, the one that appeared. Without any, the screen reported to the
  viewer is the place that the portal names, else one to the right of all known
  screens. The viewer needs some screen for its projection. The picture works
  with it. A pointer on it would stop at the right edge of the known screens,
  since the node keeps it on those; without a remote desktop session control is
  refused anyway.

## Audio streams (Phase 4)

```text
 source                                     listener
 AudioHost::capture (adapter thread)        AudioHost::output or
   | chunks, device format                    open_virtual_microphone (adapter
   v                                          thread): copies from a Ring
 Ring -> capture thread of wsf (polls)        ^ Playback thread (polls 5 ms)
   v                                          | per destination: Mixer (one lock)
 AudioSender: remix, resample to 48 kHz,      per track a JitterBuffer, Decoder
   10 ms frames, Opus, datagram with          (TOC check), Resampler +
   the previous frame   --media-->            DriftController, volume, mute;
   pause without reports <-feedback--         sum, clamp
```

- The core is in `wsf-core::audio` and takes the time as an argument, like the
  video core. Times are `Duration`s on a monotonic clock of the local device.
  `audio/sim.rs` joins an `AudioSender` and a `Mixer` over a simulated link in
  virtual time, with the source's clock running fast or slow.
- Source: the request's task checks the permission, creates the sender and
  opens the capture on the blocking pool. The capture's callback runs on the
  adapter's thread, pushes each chunk through the `AudioSender` and sends the
  resulting datagrams on the media connection, once it is there. The task
  feeds in the reports and waits for whatever ends the stream, then drops the
  capture on the blocking pool and sends `Ended`.
- Listener: the listen's supervisor asks for the sound, adds a track to the
  mixer of the listen's destination and opens that destination with the
  first track, both on the blocking pool. Before it asks for a peer's
  microphone it checks the echo guard (D53): while this device sends its
  microphone to that peer it waits, and an ended outgoing stream wakes it.
  Its task puts the arrived frames into the track's jitter buffer, at most
  200 datagrams a second (`ArrivalLimit`, before the mixer's lock), and sends
  a report every 100 ms. Each open destination has a playback thread
  (`audio::Playback`, D52) that every 5 ms tops up a ring (`audio::Ring`) to
  two of the device's requests and two polls, at least 20 ms: each track
  decodes the frames needed, resamples them with the current drift
  correction and adds them, for the time of the refill: a frame that comes
  later is late, whatever the ring still holds (D73). The device's callback only copies from the ring and counts a
  gap when it is short. The thread asks for its resampler table
  (`Mixer::prepare`, kept per pair of rates) before it takes the mixer's
  lock, and a panic in a decoder costs that track one frame and its decoder.
  The speakers close, on the blocking pool, when the last track is gone; the
  virtual microphone when no listen plays on it any more. A failing output ends every stream, also one that failed
  before its stream looked (the count of failures when it opened is kept);
  their supervisors try again.
- Each stream gets a new track number, so that a track removed late never
  takes the next stream's.
- `AudioStarted` and `AudioEnded` come from both ends. A capture's failure
  ends its stream with `Failed`; the listener asks again.
- Received audio only goes to the mixers: nothing a listener plays is sent on.
- Source side of the echo guard: a request for the microphone from a peer
  whose microphone this device has a stored listen for is refused (`Loop`).
- The synthetic host makes a 440 Hz tone in stereo at 48 kHz (system audio)
  and 1 kHz in mono at 44.1 kHz (microphone), and an output at 44.1 kHz that
  counts samples and audible samples, and a ready virtual microphone that
  counts the same on its own counters, all paced in real time on their own
  threads. No device is opened.
- Adapters (D50), from `wsf_platform::audio_host()`:
  `src/windows/audio.rs` (WASAPI: process loopback for system audio, the
  default capture and render endpoints; one thread per stream in COM's
  multithreaded apartment and MMCSS's "Pro Audio" task, woken by the
  client's event), `src/macos/audio.rs` (Core Audio: a process tap in a
  private aggregate device, the default input and output devices, each read
  or filled by an IOProc on Core Audio's thread) and `src/linux/audio.rs`
  (PipeWire streams on a thread loop; the output's callback on PipeWire's
  real-time thread). Pure helpers sit in `src/macos_state.rs` and
  `src/spa.rs`, tested on every OS. Elsewhere `audio_host()` says
  `Unsupported`. No adapter has a virtual microphone yet (D51).
- A capture never pauses: when its device gives nothing for longer than a
  period, it delivers silence for the time that passed (`audio::Gaps`). The
  Windows thread does that itself when its event wait times out, and hands
  every chunk to a thread per capture through a ring (`src/steady.rs`,
  passthrough). On macOS and Linux the device's callback only copies its
  samples into that ring; the thread looks every 5 ms and hands them on,
  encoding with them, or silence when 20 ms pass without any. No callback
  wakes a thread. macOS listens to device changes with blocks on a serial
  dispatch queue that its teardown drains. A panic in a callback or on these
  threads is caught and fails the stream (`Failure`), as no panic may cross
  into C.

## Shared clipboard

- `clip.rs` holds `Clip` (a text with its HTML and RTF, or a PNG, or paths of
  files), the limits, the check of an offer, the PNG code (`png`, safe Rust)
  with the thumbnail, and `ClipInfo`, what a client sees of a copy. `Clip` has no
  `Debug`, and those of the others leave out content and names.
- `node/clipboard.rs` holds the `Clipboard` adapter trait (`changes`, `read`,
  `write`), the announcements, the streams and the watcher. The node keeps
  the adapter behind a mutex and calls it from one thread at a time, never
  from the async threads.
- Per peer the node keeps the peer's latest announcement. A peer counts as
  shared while it announced `share: true`, the session is up, this device
  allows it and has an adapter, and the active workstation context does not
  pause it (`clipboard_off`, D60). Peers that stop qualifying are dropped at once
  and reported; new ones are handed to the watcher.
- The watcher is a `std` thread that runs only while at least one peer is
  shared. It reads the change counter, reports the new peers after that read
  (the baseline), then polls every 250 ms. A change that held still for one
  tick is read, checked against the hash of the last clip received or sent,
  added to the history and pushed to every shared peer on a new stream. The
  counter right after a write of the node itself counts as read. A watcher that is no longer
  the current one stops at its next tick and reports nothing.
- A clip that starts to arrive and a new local copy each raise a generation
  number. A clip is put on the clipboard only if the number is still the one it
  started with and the change counter is one the watcher knows, both checked
  under the adapter's lock together with the permissions and the pause; else it
  stays in the history (`Kept`). The adapter's lock is always taken before the
  state lock.
- `node/history.rs` keeps the last 50 copies in memory, with up to 96 MiB of
  content and 1 GB of received files; the oldest contents go first, and the
  newest stays whatever its size. A received clip's content owns its folder in
  the home (an `Arc`): the history, a send that runs and the clip on the
  clipboard hold it, and the last to drop it deletes the folder. What the
  history drops is dropped after the state lock.
- The bytes of a clip go through the same functions as those of a file
  (`node/files.rs`: `copy_out`, `take_bytes`, `take_end`), with its stop signals,
  stall time and progress events.
- Adapters: `wsf-platform/src/windows/clipboard.rs` (a thread with a
  message-only window does every open, read and write, and only copies bytes;
  the caller's thread converts them; the sequence number is read directly),
  `src/macos/clipboard.rs` (the general pasteboard, an autorelease pool per
  call). Each gives the first of files, text and image that is there. The marks
  of private content and the line ends (`src/clipboard_marks.rs`) and Windows'
  layouts for HTML, files and bitmaps (`src/clip_formats.rs`) are pure functions,
  tested on every OS. Linux has none yet. `tests/windows_clipboard.rs` runs the
  Windows adapter in a window station of its own, whose clipboard is not the
  user's.

## Local actions of contexts (Phase 6)

- A context's part holds `actions` (`context::Action`: `Launch`, `Place`,
  `MonitorInput`, at most 16, checked by `Action::validate`) and `quiet`.
  Both are this device's own: a peer's save keeps them and a peer's delete
  keeps the part.
- `node/desktop.rs` runs them. A switch, local or from a peer allowed
  `contexts`, applies the setup, then runs the actions in order, each an
  item of the report. Every adapter call runs on tokio's blocking pool with
  the adapter behind a mutex, within `Timeouts::desktop_call` (15 s, twice
  that for the monitors). Until a call that timed out returns, new calls fail
  at once and calls already waiting give up without calling the adapter
  (`desktop_stuck`); `shutdown` waits for the notification policy at most
  `desktop_call`. A peer's reply carries per action only its number,
  kind and whether it failed; the full items go to this device's
  `ContextApplied` event. A placement of a program that the same switch
  started tries every `Timeouts::window_retry` (250 ms) while the adapter
  answers `NoWindow`, until one deadline for the whole switch: `window_wait`
  (10 s) after the first program it started; otherwise once.
- Quiet: the node wants notifications held while the active context has
  `quiet`, a peer controls this device and the node is not stopping
  (`refresh_quiet`, called when control starts or ends and when contexts
  change). Only a change spawns `sync_quiet`, which brings the adapter to
  the latest wish, so changes that race end in the last one; a failure is a
  `QuietFailed` event, once per change. `shutdown` lets them show again
  before it returns.
- `NodeConfig::desktop` is `None` by default: every action then fails with
  what this device cannot do. `wsf` passes `wsf_platform::desktop(home)` for
  `run` and `service`; it touches nothing until an action runs or `monitors`
  asks, except that on Linux a leftover `notifications-off` turns GNOME's
  banners on again.
- `wsf_core::ddc` holds the DDC/CI packets and parsers; the adapters only
  move bytes. Windows (`windows/desktop.rs`): `std::process::Command` with
  `DETACHED_PROCESS`, the running check through a process snapshot and
  `QueryFullProcessImageNameW`, `EnumWindows` with PowerToys' filter and
  `SetWindowPos` (async, no activation), `QueryDisplayConfig` and the
  Monitor Configuration API (`dxva2`). Linux (`linux/desktop.rs`): a process
  group of its own and `/proc/<pid>/exe`; buses from sysfs (`display_buses`,
  `connector_edids`, tested on a folder tree) and `/dev/i2c-N` with
  `I2C_SLAVE`; `Inhibit` on the session bus (KDE) or `gsettings` (GNOME);
  no placement. macOS (`macos/desktop.rs`): `open -a` for apps,
  `proc_listallpids` and `proc_pidpath`, the Accessibility API, and
  `IOAVService` looked up with `dlsym` over `DCPAVServiceProxy` services.

## Planned layers

Later phases add, each behind its own module and permission:

- input capture on Linux (after Phase 2c), the clipboard on Linux;
- display: VA-API decoding for AMD and Intel GPUs on Linux;
- audio: system audio on Linux, virtual microphones on Linux and macOS;
- topology: physical and virtual displays and which machine each shows;
- contexts and automation: typed, inspectable actions with per-machine
  permissions.

See [ROADMAP.md](ROADMAP.md) and [FEASIBILITY.md](FEASIBILITY.md).
