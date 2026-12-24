# Security

Workstation Fabric moves keystrokes, screens, audio, microphone input and
clipboard contents between computers. A compromise means keylogging, screen
surveillance or remote control. Security is a product requirement, not a
feature.

This document covers what is implemented in Phase 1, Phase 2 (software KVM: 2a
core and Windows, 2b macOS, 2c Linux receiver, and the shared clipboard), Phase 3 (display streams), Phase 4 (audio streams, with adapters per OS that no real machine has run), Phase 6 (workstation contexts), Phase 7 (identity keys in the OS credential stores, file transfer, input on wlroots compositors; none of it has run between two real machines) and the update check (R2), and the model later phases must follow. The pairing protocol
has not been audited by a third party.

## Assets

- Device identity keys (whoever holds one can impersonate the device).
- Trust relationships (which devices may connect).
- Live input (Phase 2a), pictures of the screen (Phase 3b), clipboard text
  (shared clipboard), sound and microphone streams (Phase 4), pictures of the
  camera (D87).
- The ability to inject input (Phase 2a) or run actions on a peer (later
  phases).
- The Linux RemoteDesktop portal restore token (Phase 2c), which lets this
  app start a remote desktop session without a dialog, and the ScreenCast
  tokens (Phase 3f), which let it capture a screen without one.

## Trust boundaries

1. The local network. Untrusted. Anyone on it can send packets, advertise
   over mDNS, and attempt connections. Built with the `lan-only` feature, the
   node's socket drops every datagram to or from an address that is not
   loopback, private or link-local (`wsf-core/src/lan.rs`); private addresses
   reached through a VPN still pass. The only connection beyond the local
   network, and only in builds with the default `updates` feature, is an
   update check or download the user asks for (`wsf update`, or Check for
   updates and Install in the app), over HTTPS to GitHub only; what it returns
   is untrusted text until a file's signature
   verified (see "Updates").
   A theme file the user imports is untrusted as well: at most 16 KB, parsed as
   data, every value checked, and nothing in it is a path or an address (D79).
2. A paired peer. Authenticated, but trusted only for what the user granted.
   Pairing establishes identity, not permission. Permissions are per peer:
   control of this device's input (Phase 2a), viewing its screens and extending
   it with virtual displays (Phase 3b), sharing the clipboard, hearing its
   sound and hearing its microphone (Phase 4), switching its contexts (Phase
   6), sending it files (Phase 7) and using its camera (D87).
3. Other local users and processes on the same computer. Protected by OS
   file permissions on the node home directory, and for the running node by
   the local control channel, which only the same OS user can open (see
   "Local control channel").

## Threats and mitigations

| Threat | Phase 1 mitigation |
|---|---|
| Eavesdropping on the LAN | All traffic is QUIC with TLS 1.3. No plaintext mode exists. Key exchange is classical (X25519, P-256, P-384), not post-quantum; see [DECISIONS.md](DECISIONS.md) D12 |
| Impersonating a paired device | Mutual TLS with pinned certificate hashes. The verifier checks the handshake signature, so a copied certificate without its private key fails |
| Man in the middle during pairing | Commit-reveal numeric comparison bound to the TLS exporter and both device IDs. See [PROTOCOL.md](PROTOCOL.md#pairing-wsf-pair1) |
| Brute-forcing the pairing code | The responder admits one attempt per explicitly opened window. Success chance is 10^-6 per user action |
| Rogue mDNS advertisements | Discovery data is display-only and untrusted. It never grants access and never overrides the TLS identity check. `pair <id-prefix>` rejects a device whose certificate does not match the requested ID |
| mDNS flooding | At most 64 discovered devices are kept (paired devices always are) and 8 addresses per device, so a flood cannot grow memory or the dial list without bound. The `mdns-sd` crate keeps its own record cache, which is outside this limit |
| Unpaired device connecting | Authorization runs before any application data. Unknown devices are closed with `UNAUTHORIZED` |
| Malicious packets from an authenticated peer | Length-prefixed frames capped at 64 KiB, checked before allocation. Decode failures close the connection, never panic |
| Pre-authentication resource exhaustion | Timeouts on handshake, `Hello` and each pairing step. Cap on concurrent unauthenticated connections. No unidirectional streams |
| Terminal escape injection through device names | Names from the network are stripped of control and bidi characters and capped at 64 characters |
| Revoked device reconnecting | Revocation removes the trust entry immediately. The next handshake fails authorization |
| Downgrade to an older protocol | The major version is part of the ALPN. There is no fallback negotiation |
| A paired peer taking over the keyboard and mouse | Control needs the per-peer `allow_control` permission, off by default and never granted by pairing. Requests without it are rejected `NotAllowed` |
| Injection loops between nodes | No chains: a controlled node cannot control another, a controlling node rejects controllers. Capture hooks pass injected events (`LLKHF_INJECTED`, `LLMHF_INJECTED`) through untouched, never forwarding or swallowing them. On macOS the tap passes the events this process posted (tagged with a fixed `kCGEventSourceUserData` value) |
| A paired peer watching the screen | Viewing a screen needs the per-peer `allow_view` permission, adding a virtual display and viewing that one `allow_extend`. Both are off by default and never granted by pairing. Requests without them are rejected `NotAllowed`, before anything about the screens is checked |
| A device pushing a picture onto a monitor | Only the viewer starts a stream. A media connection is taken only for a stream number that this device is waiting for, from the peer that it asked, once |
| Hostile media datagrams or feedback from a paired peer | Every header field is checked; memory is bounded (64 frames, 64 MiB) and allocated for bytes received; malformed datagrams are dropped. Replies of the source are checked before use: codec, mode and screen |
| A paired peer exhausting this device with streams | At most 4 streams to a peer and 8 in total; the codec list of a request is cut to 32 entries |
| A paired peer reading what is copied here | The clipboard goes to a peer only while this device allows it (`allow_clipboard`, off by default, never granted by pairing) and the peer announced that it allows this device too. Content that an app marks as private is never sent |
| A paired peer pushing content onto the clipboard | The receiver writes only what comes from a peer it allows at that moment. Every size is checked against its limit before and exactly as announced afterwards; text and HTML must be UTF-8, and an image must decode as PNG, in safe Rust, with its pixel count checked before memory is taken. A clip with files also needs `allow_files`; its files go only into a folder of the clip in the node home. See "Shared clipboard" |
| Clipboard content relayed between devices | What was written here from a peer is never sent on, neither back nor to a third device: this node's own change of the clipboard is not read, a hash of the last clip received or sent is compared, and files in the folder of received ones are never sent |
| A paired peer writing files onto this device | Receiving needs the per-peer `allow_files` permission, off by default and never granted by pairing. Offers without it are refused `NotAllowed` before anything is created. Files go only into the receiving folder, under a leaf name the receiver makes itself, never over an existing file, never executable, marked as downloaded where the OS has a mark, and never opened. See "File transfer" |
| A paired peer filling the disk or lying about a file | A largest file setting (4 GB by default), at least 2 GB left free after the files still arriving, one file at a time per peer and 4 in all, 30 s without data fails; more or fewer bytes than offered fail; partial files are always deleted |
| A peer probing the receiving folder | Replies carry a small reason, never the saved name, a path or an error text |
| A paired peer listening to this device | Hearing its system audio needs the per-peer `allow_audio` permission, its microphone `allow_microphone`. Both are off by default, never granted by pairing and independent of each other and of the rest. Requests without them are rejected `NotAllowed` |
| A paired peer watching through this device's camera | It needs the per-peer `allow_camera` permission, off by default, never granted by pairing and independent of the rest. With it the peer can turn the camera on at any time, without a question on this device. See "Cameras" |
| A paired peer keeping this device unlocked, or learning when it is used | Both need the per-peer `allow_awake` permission, off by default, never granted by pairing, and nothing is sent unless both devices allow each other. A message holds for 60 s; it holds nothing while the screen is locked and stops no lock by hand or policy. See "Staying awake together" |
| A device pushing sound onto a speaker | Only the listener starts a stream; a media connection is taken only for a stream number it waits for, from the peer it asked, once |
| Hostile audio datagrams from a paired peer | Datagrams of at most 2568 bytes, nothing after the message, packets of 1 to 1276 bytes; a packet is decoded only after its TOC byte says one 10 ms frame, and the output is bounded (see "Audio streams") |
| Sound relayed or looping between devices | Received audio is only played, never sent on; system audio capture must leave out what `wsf` plays, and a device that cannot does not offer it |
| Malformed or hostile input from a controlling peer | Key usages outside the table and the twelve Mac functions are ignored; a Mac function does nothing on Windows and Linux; key releases only apply to keys the receiver pressed; clicks and pointer positions are clamped to local screens; scroll is capped; datagrams from another episode, stale sequence numbers and undecodable datagrams are dropped; malformed stream frames close the connection |
| Another local user driving the node | The local control channel admits only the OS user running the service: a 0600 socket with peer uid checks, or a pipe whose DACL grants that user's SID only, with token checks on both ends. See "Local control channel" |

## Pairing caveats

- If a `PairDecision` message is lost (for example one computer crashes at
  that moment), one side can store the pairing while the other does not.
  Unpair and pair again to fix it.
- The pairing code proves the two screens show the same session. The user
  must actually compare both codes.

## Software KVM (Phase 2a)

### Control permission

`allow_control` on a paired peer means "this peer may control this device's
keyboard and mouse". It defaults to off, pairing does not grant it, the
`allow` and `deny` console commands change it, and unpairing removes it with
the peer. Withdrawing it while that peer controls this device ends control
at once (releasing everything first).

The 2a model is this single flag on the receiving side. The finer split in
the rules below (separate "send input" and "receive input" capabilities per
peer) is a later refinement; a device needs no permission to control a peer
that allows it.

With `settings shared-control on`, off at first, up to eight peers that have the permission may
control this device at once. Each keeps its own episode: what it holds is released when it ends.
Withdrawing the permission or unpairing ends the control of that peer, `release` and the
emergency hotkey that of all. The app, the tray and `peers` name every one of them, and a click
is injected in one step with its position, so it cannot land where another peer points.

### Release guarantees

- A receiver tracks every key and button it injected as down. Whenever an
  episode ends (`Stop`, 500 ms input silence, stream or session loss,
  unpair, withdrawn permission, shutdown, `release`, hotkey), it injects the
  matching releases before doing anything else. The same release runs if the
  episode task is dropped. Injectors stay dumb.
- A controller turns local suppression off before it sends anything when an
  episode ends.
- Both sides send keepalives every 100 ms and end the episode after 500 ms
  of silence, so a dead network releases the receiver's keys and restores
  the controller's local input within about half a second.
- On Windows and macOS the service hooks the keyboard and mouse by default
  (D72); a switch in Settings turns that off. While no peer is controlled,
  captured keys are dropped and the pointer only feeds the edge detection;
  neither is sent to a peer or logged.
- Suppression is a lease, not a flag: hooks swallow local input only until a
  deadline the controller renews every 100 ms (750 ms lease). If the
  process's async runtime hangs, local input returns on its own.
- Keys and buttons already held when control starts stay local: their
  repeats and releases go to the local OS and are not forwarded.

### Emergency hotkey

Ctrl+Alt+Shift+F12 always restores local input. The capture hook recognises
it from the key presses and releases it sees itself (swallowed ones
included), not from `GetAsyncKeyState`, which Microsoft documents as not yet
updated inside a low-level keyboard hook. The hook trips the suppression
lease on the spot, without waiting for the rest of the program: it is
cleared and latched, so no renewal can turn suppression back on until a new
controller episode starts. The hook swallows the F12 press and reports the
hotkey; the core then ends control. If that report is lost (the capture
queue drops events when full), the controller's next keepalive tick finds
the lease latched and ends the episode anyway. On a device
that is being controlled and runs capture, the hotkey ends being controlled
(`Revoked { Hotkey }`). The combination is reserved: it is swallowed even
when no control is active.

On a Windows PC that controls a peer, Ctrl+Alt+Del, the lock screen, a UAC
prompt on the secure desktop and fast user switching end control too. The
hooks see nothing on those desktops and miss the key-ups there. So the hook
thread checks every 250 ms which desktop gets input. When it is no longer the
desktop of `wsf`, the thread trips the lease like the hotkey, forgets every
key and button it saw held, and the core ends control with the reason
"secure screen". In the second hardware session Ctrl+Alt+Del and Windows+L each
ended control at once; a UAC prompt and a user switch were not tried. It
does not end being controlled. A Mac that controls a peer does the same when
its screen locks or its session is switched away. It checks every 250 ms, and
while it stays locked its event tap passes every event through and reports
nothing, so the pointer cannot start control from the lock screen. This is
type-checked only, never run on a Mac.

Platform safety nets beyond it: Windows removes the hooks when the process
dies, and silently removes a hook that times out; Ctrl+Alt+Del is always
handled by Windows. macOS removes an event tap when its process dies and
disables a tap whose callback is too slow; the adapter re-enables it (the
lease still bounds suppression) and logs how often that happened.

On a Mac the hotkey is Control+Option+Shift+F12 (the same physical keys).
Laptop keyboards send F12 only with Fn unless "Use F1, F2, etc. keys as
standard function keys" is on; Fn is not forwarded and stays local.

A key map (`keymap`) does not move the hotkey. The map is local to the
controlling device and applies to captured keys after the capture filter, so
the hotkey stays on the physical keys whatever the map sends. On a Mac these
are the keys as a remapper such as Karabiner-Elements delivers them, because
the event tap sees its output; still to be confirmed. The controlled device
cannot tell a mapped key from a pressed one.

### Windows limits (by design, not worked around)

- `SendInput` cannot inject into elevated windows (UIPI) or the secure
  desktop (UAC prompts, lock and login screens). UIPI failures are silent,
  so the injector reports `SendInput` accepting fewer events than sent as an
  error, logged once per episode. On the lock screen's password page it reports
  success and nothing arrives (Windows 11, 26100.1742, in a virtual machine); the
  picture before that page is on the user's desktop, so input reaches it and
  dismisses it. For the password page alone there is a service that a user can
  install ("The Windows lock screen service" below). Elevated windows and the
  questions of Windows for an administrator stay out of reach.
- AltGr arrives as a fake left Ctrl (scan code bit 0x200) plus right Alt.
  The fake Ctrl is never forwarded; its release is swallowed exactly when its
  press was, so AltGr held across the start or end of control cannot leave
  a left Ctrl stuck locally.
- Low-level hooks do not see input on the secure desktop; whether they see
  input while an elevated window has focus is undocumented and on the
  manual test list.
- Anti-cheat systems may ignore or flag injected input.

### macOS permissions and limits (by design, not worked around)

- Being controlled needs the Post Event right; capturing needs Input
  Monitoring and Post Event (an active tap that swallows events counts as
  posting). Post Event appears under Accessibility on macOS 26 and earlier,
  Device Control and Data Access on 27.0 to 27.2, and System & App
  Protection Override on 27.3, where macOS shows a persistent menu bar
  indicator while it is in use.
- `wsf run` reports which of Accessibility, Input Monitoring and Post Event
  are missing. Injection and capture call Apple's request functions once
  (`CGRequestPostEventAccess`, `CGRequestListenEventAccess`,
  `AXIsProcessTrustedWithOptions` with the prompt option); the user grants or
  refuses each. Nothing tries to skip, script or pre-approve a prompt.
- Unsigned or ad-hoc signed builds lose their grants when rebuilt, and when
  `wsf` runs in a terminal macOS attributes the grants to the terminal app.
  Release builds since the updater carry the project's self-signed
  certificate instead (D41, decision 8; RELEASING.md, "The macOS signing
  certificate"), whose designated requirement names the identifier and the
  certificate, not the build, so that macOS can keep the grants across
  updates. Whether it does, and what the first open of a downloaded copy
  shows, is unverified until the first update between two releases; if the
  grants are lost, they have to be given again after each update. Packages
  made locally stay ad hoc.
- Secure Event Input (password fields, some password managers) hides
  keystrokes from the tap, so keyboard forwarding from that Mac stops while
  mouse forwarding continues. It is not detected yet: the maintained
  bindings do not expose `IsSecureEventInputEnabled`, so the adapter cannot
  say which app holds it. Whether posted keys reach secure fields on a
  controlled Mac is untested.
- The lock screen: keys typed by a peer with the `control` permission do reach it,
  by reports of others on macOS 26 and 27. Not tested with `wsf`. They reported too
  that a right password is refused while macOS sees no active user, so `wsf` declares
  one while it injects (`IOPMAssertionDeclareUserActivity`). Whoever may control this
  Mac can then unlock it, if they know the password. Whether anything reaches the
  login window after a start is not known.

### macOS display streaming (Phase 3d)

- Recording a display, also a virtual one, needs the Screen & System Audio
  Recording permission. `wsf run` reports whether it is missing and calls
  `CGRequestScreenCaptureAccess` once; the user grants or refuses. macOS asks
  again about once a month since macOS 15. macOS 27 can list the app under
  Remote Desktop instead, which Apple gives programs no way to check, so the
  report can be wrong there. Nothing tries to skip or script a prompt.
- macOS shows its own indicator in the menu bar while a display is recorded. A
  user who stops the recording there ends the stream, but the viewer asks for
  it again. Only `deny` or `unpair` keeps it off.
- The picture is the whole display: every window, notification and the pointer.
  Protected video is not captured, and nothing works around that.
- Virtual displays use private classes of CoreGraphics (`CGVirtualDisplay`),
  isolated in one file. They run inside the `wsf` process with the rights of
  the user, need no entitlement and no driver, and rule out the Mac App Store.
- A virtual display is a real one for macOS: windows move onto it, and their
  content leaves this Mac while a stream shows it. It goes away a minute after
  its stream, and at once when `wsf` ends or crashes.
- What stays behind: one color profile per virtual display and mode in
  `/Library/ColorSync/Profiles/Displays`, owned by root, and macOS' memory of
  where the display was. Neither holds any content. `wsf` derives the identity
  from the peer's assignment and the mode, so the same view always reuses its
  profile.
- Frames are never written to disk.

### Linux consent and limits (Phase 2c, receiver side)

- On Wayland, being controlled goes through the xdg-desktop-portal
  RemoteDesktop portal: the desktop shows its own dialog naming the app, and
  the user allows or refuses keyboard and pointer. Nothing scripts or skips
  it. The compositor can end the session at any time (GNOME's indicator,
  KDE's notification), and it can filter emulated events.
- `wsf run` asks for persistence until revoked and stores the portal's
  restore token in `<home>/portal-restore-token`, written atomically with
  mode 0600 and replaced after every start (tokens are single use). Whoever
  can read the file as this user can start a remote desktop session for
  this app without a dialog, so it is as sensitive as the user's session.
  An invalid or revoked token makes the portal show the dialog again.
  Never commit or share the node home.
- On sway, Hyprland and other wlroots compositors, which have no
  RemoteDesktop portal, `wsf` injects through their virtual pointer and
  keyboard protocols (D67). They ask nobody: sway and Hyprland give them to
  every client that is not sandboxed, so on these desktops the `control`
  permission a peer needs on this device is the only gate, and nothing on
  the screen says that input arrives. Hyprland's optional permission system
  (`enforce_permissions`) can deny new keyboards by device name; a
  configuration that ends with a deny rule needs an allow rule for `wsf`'s
  virtual keyboard (`hl-virtual-keyboard`, or with
  `misc:name_vk_after_proc` that name and the program's). The virtual
  pointer is never gated there. The portal stays first where it exists,
  because it asks the user. Keys and buttons still held are released when
  the injector goes, and the compositor has to confirm it read them before
  the connection closes.
- On X11 there is no consent step and no isolation between clients: XTest
  injection works for any client of the display, and any other client can
  inject or read input the same way. Injected keys can reach screen lockers.
  This is a property of X11, documented rather than worked around.
- uinput is not used: it would let the process type into any session on the
  seat, including lock screens, without a dialog ([D23](DECISIONS.md)).

### Linux capture (D80, controller side)

- **InputCapture portal** (GNOME, KDE Plasma): the desktop asks the
  user, and only once a peer is placed beside this device. The compositor holds
  the barriers, gives input away only at them, and can take it back by itself:
  its own shortcut (Super+Shift+Escape on GNOME and KDE), the lock screen. The
  restore token is in `<home>/input-capture-token`, as sensitive as the one of
  RemoteDesktop above and kept the same way.
- **Edge strips** (Hyprland, sway, niri, labwc, river, Wayfire): the layer shell, pointer
  lock and the keyboard of a window of its own. Nobody is asked and the
  compositor has no way out of its own. The emergency hotkey is looked for before
  anything else is done with a key, and the lease gives the input back when the
  core stops answering. The strips lie only on edges that lead to a peer.
- **X11**: any client sees all input (XInput 2 raw events) and can grab it. `wsf`
  watches while capture is on, reports nothing of the keys unless a peer is
  controlled, and grabs only then.
- **A picture of a peer** on Wayland: its window gets input like every window.
  While a peer is controlled through it, the compositor is asked not to act on
  its own shortcuts, which some let the user refuse.
- Input goes back when the peer does not accept within two seconds, refuses,
  disconnects or stops answering.
- **The lock screen**: KDE Plasma locks and leaves the input with whoever has
  it, so a password would have gone to the peer. `wsf` listens for the lock on
  the session bus (`ActiveChanged` of the desktop's locker) and at logind
  (`LockedHint`, `Lock`), ends control at once and starts none until the screen
  is unlocked. A locker that tells neither (swaylock or i3lock started by
  hand) is not noticed that way; the compositor or the X server gives it the
  keyboard or refuses to lock.
- **After an unlock** the sessions of the RemoteDesktop and InputCapture portals
  that GNOME ended with the lock are started again, with the permission that was
  stored. One that ended without a lock, for instance with the button in GNOME's
  top bar, stays ended until `wsf` starts again (InputCapture: or until the
  peer's place changes).

### The Windows lock screen service (D85)

Windows gives the password page to the system alone. **Settings > Type on this PC's
lock screen** installs a service that types there what a peer with the `control`
permission types. It is not part of the setup, and nothing installs it unasked.

- **What it adds for a peer**: whoever may control this PC can also unlock it, if
  they know the password or PIN, and use what else is on that page, such as the power
  button. Nothing is stored: the password travels as key presses inside the
  encrypted session, like any other text.
- **What runs as the system**: `wsf.exe lock-screen serve`, a LocalSystem service
  with three privileges (`SeTcb`, `SeAssignPrimaryToken`, `SeIncreaseQuota`), and the
  helper it starts in the session at the PC's own screen while a user is signed in.
  The helper has lost every privilege but the one each process has
  (`SeChangeNotify`) and ends with the service. Neither touches the network,
  the node's home or its keys.
- **What they run from**: a copy in Program Files, where only administrators write.
  The installed app is in the user's own folder, which any program of the user can
  change, so the system never starts that one.
- **Where that ends**: the copy comes from the installed app, through a program that
  starts there with the rights of an administrator. A hostile program that already
  runs as the user can change the app's folder beforehand and wait for somebody to
  click Install, Update or Remove, and would get those rights with that yes. That is so
  for every app installed for one user that asks for an administrator, and nothing
  here changes it. Do not install the service on a PC you do not trust.
- **Who may use it**: the helper reads from a pipe of its session that only the
  system and the user signed in there can open, from that session, on this PC, and not
  from below the user's own integrity level. It takes one client and frames of 9 bytes
  that say key, button, scroll or position; anything else ends the connection.
- **What it can be made to do by other programs of the user**: they can write to that
  pipe as well, so it is made for that. It types only while Windows says that the
  session is locked, its password page has the input, and no `consent.exe` runs in the
  session, asked again for every key and button. So no program answers a question of Windows
  for an administrator through it, neither one shown while the PC is in use nor one
  that waits behind the lock screen. If Windows does not answer one of these, nothing
  is typed. The pointer alone may move while such a question waits behind the lock
  screen. A program can do on that page what a person at the PC could: try passwords,
  within Windows' own limits, choose another user, or turn the PC off.
- **Where the keys go**: `wsf` writes to the pipe only if its owner is the system, which
  a program of the user cannot fake, and only while the PC is locked and its own
  desktop does not have the input. After the unlock it releases what is still down and
  nothing else, so that no program learns there which keys were typed.
- **What it cannot do**: sign in after a start or a sign-out (nobody is signed in), a
  session over Remote Desktop, Ctrl+Alt+Del. While a question for an administrator
  waits behind the lock screen, the password has to be typed at the PC.
- **Updates**: the copy has a version of its own and stays when the app updates. A
  security fix in it raises that version, and the app then offers **Update**, which
  asks for an administrator.
- **Removing**: the same row, `wsf lock-screen remove` in a terminal of an
  administrator, or the app's uninstaller, which asks for one.

Tried in a virtual machine with Windows 11 (26100.1742); see
[PROGRESS.md](PROGRESS.md), "The Windows lock screen service".

## Shared clipboard

### Permission and mutual opt-in

`allow_clipboard` on a paired peer means "copies here go to that peer, and its
copies may land here". It is off by default, pairing does not grant it,
`allow <peer> clipboard` and `deny <peer> clipboard` change it, and unpairing
removes it with the peer. Copies flow between two devices only while both allow
each other: each tells the other with an announcement on the session (see
[PROTOCOL.md](PROTOCOL.md#clipboard)), and each checks its own permission again
before it writes what comes from the other. `deny` on either side stops the next
copy at once, before the other side has heard of it, and a clip on its way.

With `settings clipboard-viewing on`, off at first, a device counts the permission only while a
picture runs between it and the peer, in either direction. When the last one ends it stops
sending and accepting copies and announces that, so one device with the setting is enough.

Files on the clipboard need a second permission on the receiving device,
`allow_files`: they are a peer's files on this disk, which is what that
permission is about. Each device decides that for what it receives. A peer
without it gets a refusal and leaves no trace here (as for files, D65).

The active workstation context may pause sharing with a peer (D60): this
device then announces that it does not share, stops sending and refuses clips
from that peer, while `peers.json` stays as it is. A context only pauses; it
never turns sharing on for a peer that the permission does not allow.

While sharing is on, every copy that no app marked as private leaves this
device within about half a second, whatever window it came from. That includes
the content of copied files, up to 200 MB, whether it is pasted there or not.
That is the feature, and the reason it needs a permission on both ends.

### What stays local

- Content marked as private. On Windows: the registered formats
  `ExcludeClipboardContentFromMonitorProcessing` (any data),
  `CanIncludeInClipboardHistory` and `CanUploadToCloudClipboard` (a DWORD of
  0), from Microsoft Learn, "Clipboard Formats", and `Clipboard Viewer Ignore`,
  which password managers such as KeePass set. On macOS: the pasteboard types
  `org.nspasteboard.ConcealedType`, `TransientType` and `AutoGeneratedType`
  from nspasteboard.org. Data that cannot be checked counts as private. Apps
  that set no mark are not protected; nothing guesses what a password looks
  like.
- What was copied before sharing with a peer started.
- Text over 1 MiB, images over 64 MiB or 64 megapixels, more than 100 files or
  200 MB of them, and folders.
- The address of the page that Windows programs put beside copied HTML, and the
  paths of copied files: only their names go.
- What came from a peer: it is not sent back, and never on to a third device.
  There are no chains, as with control (D15). Copying it again from the history
  makes a text or an image a copy of this device, which is shared; received
  files stay here.

### Files from a peer

The files of a clip go to `clipboard/<n>/` in the node home (mode 0700 on
Unix), under a leaf name this device makes itself, numbered when it is taken,
created new, never executable, marked as downloaded where the OS has a mark,
and never opened by `wsf` (the rules of D66). A name with a path in it is
refused. The volume keeps at least 2 GB free. The folder goes when neither the
history nor the clipboard needs it, when the clip fails, when the node stops,
and at the next start after a crash. Until then other programs of the same user
can read the files, like anything in Downloads.

### Touching the clipboard

The local clipboard is not read at all unless it is shared with at least one
connected peer. Then a thread reads the change counter every 250 ms, and the
content only after a change. The marks of private content are checked before
anything else is read. A device that only receives writes its clipboard and
reads the change counter then, never the content. What comes from a peer
replaces what was on the clipboard, which is lost unless a clipboard history
keeps it, but never a copy made here while the clip was on its way.

On Windows, what comes from a peer is written as an ordinary copy, without the marks
that keep content out of clipboard history and the cloud clipboard. So it
shows in Win+V, and if the user turned on Windows' cloud clipboard, Windows
uploads it to Microsoft and the user's other Windows devices like anything
copied on the PC. Decided on 2026-12-17.

### Visible on both ends

`wsf run` prints `clipboard shared with <peer>` when sharing starts and
`clipboard no longer shared with <peer>` when it stops, also at a disconnect.
`peers` shows the permission and whether it is shared now.

### Logs and storage

Clipboard content and the names of copied files are never logged and never put
into an error, an event line or "Copy report". Logs carry kinds and byte
counts at debug level at most. A type that holds content or names has no `Debug`
output or one without them (tests).

The history (D77) holds the last 50 copies in memory while the service runs,
with up to 96 MiB of content, and is never written to disk, except received
files as above. The control channel gives it to clients of the same user: the
first 200 characters of a text, up to 5 file names, and a thumbnail of an
image. Any program of that user can read the clipboard itself, but the history
reaches further back. "Clear" empties it. Content marked private never enters
it, and nothing is added while no device shares the clipboard.

### macOS

On macOS 15.4 and later a program that reads the general pasteboard without a
paste by the user may cause a question from macOS ("Paste from Other Apps").
`wsf` reads the change count and the types without that, and the content only
after a change while sharing is on. `wsf run` reports the setting as missing
when it is "ask" or "deny"; nothing tries to skip the question. What macOS
shows was not observed yet. macOS may also refuse the background service the
content of files in Desktop, Documents or Downloads; the history then says that
a file could not be read.

### Linux

On KDE Plasma, sway, Hyprland and other compositors with it, `wsf` uses the
data-control protocol, which lets a program without a window read and set the
clipboard; the compositor asks nobody. In X11 sessions it is the `CLIPBOARD`
selection. GNOME offers no data-control; there `wsf` uses the same X11 selection
through Xwayland, which GNOME keeps equal to its own clipboard and which needs no
permission either. The two permissions of the peers are the gate everywhere.

Content with `x-kde-passwordManagerHint` set to `secret`, which KeePassXC and
other password managers set, is not read; a hint that cannot be read counts as
one. Password managers that set no hint cannot be told apart, on any desktop.

What other programs offer is untrusted: every read stops one byte behind its
limit and gives up after 3 s without data or 20 s altogether. Files are taken
only from `file:` addresses of this computer. A program that asks for `wsf`'s
content and does not take it for 3 s gets no more.

## Display streams (Phase 3b)

### Permissions

Two flags on a paired peer, next to `allow_control` and independent of it:

- `allow_view`: the peer may watch the existing screens of this device, with
  everything on them.
- `allow_extend`: the peer may create virtual displays here and watch those. It
  sees what the user puts there, not the other screens. Creating one can make
  the OS rearrange windows.

`allow` and `deny` with `view` or `extend` change them. Withdrawing one ends
that peer's streams of this kind at once: capture stops first, then the viewer
is told. Unpairing, revocation by the peer and shutdown do the same for all
streams of the peer.

A viewer without the control permission only sees. With it, the pointer on the
picture controls this device, with the same episodes, checks and release
guarantees as over an edge. A compromised viewer can keep what it was sent;
nothing here prevents recording on the other side.

### Visible on both ends

`wsf run` prints a line when a stream starts and ends on either device, naming
the peer and whether it views a screen or a virtual display. `displays` lists
what is running. A stream counts as running from the moment its display is
open until the capture is gone. There is no indicator outside the console yet:
that belongs to the GUI. Some systems, such as macOS and GNOME, show their own
while a screen is captured; nothing here relies on it.

### End of a stream

Whatever ends a stream (either user, a withdrawn permission, unpairing,
shutdown, a lost session, 3 s without data at the viewer, an error or a panic
in an adapter), on both devices the threads that capture, send, decode and
present end with it, and the adapter objects they own are dropped. A virtual
display may linger for up to 60 s without a stream, so that an interruption
does not move windows. The viewer takes the picture out of the pointer's path
first, which ends control through it and gives local input back, before it
waits for anything else. An adapter that hangs in the OS cannot be
interrupted: the stream sends and shows nothing any more, but `displays` lists
it as `ending` until the call returns.

### Keeping the display awake

While a stream runs on a device, as viewer or source, or while it controls or
is controlled, `wsf run` asks the OS to keep the display on and the system
awake. Otherwise a screen saver or the display timeout would cover the
picture. The request ends with the last stream and episode, and when `wsf`
quits or dies. It is visible: on Windows `powercfg /requests`, run from an
administrator prompt (it refuses otherwise), lists a display and a system
request of `wsf.exe` with the reason "Workstation Fabric is showing or
streaming a display, or a device is controlled or in use", and on macOS
`pmset -g assertions` lists a `PreventUserIdleDisplaySleep` assertion with
that name. On Linux it is an Inhibit request through the desktop portal
(D46), or on sway, Hyprland and other wlroots compositors an idle inhibitor
(D84), which they do not show anywhere. It does not stop the user from locking the
screen or putting the device to sleep. Compiled on Windows and Linux and
type-checked on macOS; the inhibitor tested on a private sway, the rest not tried
in a session.

### Staying awake together, and waking a display (D84)

- **What a peer can do with `awake`**: keep this device from locking and blanking by
  inactivity for as long as it says that it is in use, and turn its display on. Off
  by default and never granted by pairing. A device that is trusted with it and lies
  can hold this one unlocked while nobody is there, so give it only to devices whose
  user you trust with an open screen.
- **What it cannot do**: nothing stops a lock by hand, by a lid, by a policy, or
  Windows' machine inactivity limit. A device that is locked is not held awake, and
  nothing unlocks one. `deny` and unpairing end it at once; a peer that goes away is
  forgotten within a minute.
- **What this device tells**: a peer it allows `awake` hears every 20 s that this
  device is in use, and nothing while it is not. So it can tell when somebody works
  here. No keys, times or programs are sent. While no peer is allowed, nothing about
  the lock or the idle time is even read.
- **Waking** is also open to peers with `control`, whose input would do it anyway. It
  turns the display on and shows what is there, the lock screen if it is locked. On
  Windows it also ends a screen saver, as a key press would: Windows then asks for the
  password if it is set to, except in its own first seconds of grace.
  Every request is a line in the console and the app's event list.
- On Linux a locker that tells neither its desktop nor logind (swaylock started by
  hand, for instance) is not noticed. What a peer in use holds awake there may be a lock screen.

### Starting a peer's computer

`wake`, and `view` and `listen` once `wol <id-prefix> on` is set, send a wake-on-LAN
packet for a paired peer that is not connected: every 5 seconds, for at most 3 minutes, to
UDP port 9 of the broadcast address of a network that both share. Only ever because the
user asked; a display kept from an earlier run sends none. The packet holds nothing but the
peer's hardware address, which comes from the system (`/proc/net/arp`, `arp` on macOS, `SendARP` on
Windows) while the peer is connected, or from the user, and is kept in `peers.json`. Wake-on-LAN has no authentication: anyone on
that network can send such a packet.

### Screens of X11 sessions, extra outputs (D83)

- X11 gives the picture of the screen to every program and asks nobody. The
  peer's `view` permission is the only gate and nothing on the screen says that
  it is watched, as on Windows. A lock screen is in the picture like anything
  else: what it shows, not what is typed.
- On sway and Hyprland `wsf` captures through wlr-screencopy, which asks nobody
  either, but only the outputs it made for a peer with the `extend` permission.
  For the user's own screens there it uses the portal, which asks.
- Requests to the compositor hold numbers, names `wsf` made up and names the
  compositor reported, the latter only of letters, digits, `-` and `_`.

### Windows display streaming (Phase 3e)

- Windows asks nobody before a program records the screen and shows no sign
  while it does. The `view` and `extend` permissions and the line that
  `wsf run` prints are all there is.
- The picture is the whole monitor: every window, notification and the pointer.
- The secure desktop (lock screen, sign-in, permission prompts) is not
  captured: Windows refuses it to programs of the user. The viewer keeps the
  last picture from before, and the stream ends after 10 s. Nothing here asks
  for the rights that would change this.
- Protected video and windows that exclude themselves from capture are black
  or missing. Nothing works around that.
- A virtual display is a real one for Windows: windows move onto it, and their
  content leaves this PC while a stream shows it. It goes away a minute after
  its stream, and within about 6 s when `wsf` crashes.
- Encoding runs in the `wsf` process, with code of the GPU's vendor that Media
  Foundation loads, like in every program that encodes video.
- Frames are never written to disk.

### Linux source (Phase 3f)

- The ScreenCast portal grants the capture of one monitor, or one new virtual
  monitor, per dialog. The user sees the dialog of the desktop and picks the
  monitor. `wsf` gets a connection to PipeWire that the portal has limited to
  that stream. The permission of the peer (`view` or `extend`) is checked before
  a dialog can appear, so only such a peer can cause one.
- The portal's tokens are in `<home>/screencast-token-*`, mode 0600, replaced
  after every start. Whoever can read one as this user can capture that screen
  without a dialog, until the user revokes the permission in the settings of the
  desktop.
- If the portal says that the user picked another monitor than the one the peer
  asked for, nothing is sent, and the token is deleted. A desktop that does not
  say where the monitor is shows what the user picked.
- The desktop can end a capture at any time. The stream then ends.
- A capture that was started to read the size of a screen ends after 10 s if no
  stream takes it over.
- Formats, offsets, sizes and strides from PipeWire are checked against the
  mapped memory before a byte is read. The memory is shared with the
  compositor. If it writes while `wsf` reads, the picture is torn. If it shrinks
  the file behind the memory, `wsf` crashes.
- VA-API drivers run inside the `wsf` process. They get pictures of the own
  screen only.

### Windows virtual display driver (Phase 3g)

The driver (`drivers/windows-display`) runs in a user-mode host process of
Windows, not in the kernel. Interactive users may open its device, so that `wsf`
needs no elevation. Any of their programs can then add or remove virtual
monitors, also those of `wsf`; the driver hands out no pictures. Requests are
checked for size and range. Installing it needs an administrator and a signature
that Windows accepts; `wsf` never installs it. Not loaded on any machine yet.

### Cameras (D87)

- `allow_camera` lets a peer turn this device's camera on and see through it, whenever
  it likes and without a question here. Give it only to devices whose user you trust
  with that. One peer at a time gets the camera.
- **The camera is off unless a peer uses it.** Whatever ends a stream (the switch on the
  other device, a withdrawn permission, unpairing, a lost session, an error, the end of
  either program) turns it off, and `ending` stays in `displays` until it is. After a
  peer that vanished without a word this takes until the session times out: 8.4 s in the
  one measurement.
- **It does not come on by itself after a restart** of the program that uses it: that a
  camera is used is stored nowhere, neither in `layout.json` nor in a context, and one
  written there by hand is dropped. While the switch is on, the camera does come back
  after an interruption, such as a lost connection.
- Both ends say so: a console line, `displays`, the app's "Sound and camera" page, the
  live activity on Devices with a warning color on the device with the camera, and the
  tray. The light of the camera belongs to its hardware; nothing here touches it.
- The privacy settings of the OS apply: on Windows "Let desktop apps access your
  camera", on macOS the camera permission, asked for when a peer first uses the camera.
  Its text is `NSCameraUsageDescription`. On macOS the program that feeds the virtual
  camera may need the same permission, so it asks before the first use.
- **The virtual camera is OBS Studio's.** While a peer's camera feeds it, every program
  of the user that may use cameras can read it. On Windows it takes pictures through
  shared memory with a fixed name, which any program of the same session could create
  first; `wsf` then says that it is in use and turns no camera on.
- Pictures are decoded like those of a display (see "Decoding video from peers"), at
  most 1920x1088 in what the viewer offers, and drawn into a picture of 1920x1080
  whatever the stream says. They are never written to a file.

### Limits

- A viewed screen is sent as it is, with notifications and whatever window
  comes up. Protected content is left out by the OS.
- `wsf run --test-display` streams generated pictures instead of the screen. It
  still needs the permissions.

## Audio streams (Phase 4)

The core, the node, the console, the app and an adapter per OS exist. The
adapters have not played or recorded a sound on a real machine: Windows is
compiled, macOS type-checked, Linux ran against a private PipeWire daemon
without devices. `--test-audio` makes tones and opens no device. Decisions
D48 to D56 in [DECISIONS.md](DECISIONS.md).

### Permissions and consent

Two flags on a paired peer, independent of each other and of the others:

- `allow_audio`: the peer may hear this device's system audio, everything it
  plays except `wsf`'s own sound.
- `allow_microphone`: the peer may hear this device's microphone.

`allow` and `deny` with `audio` or `microphone` change them, as do the
permission rows of the app's Devices page and the tray. Withdrawing one ends
that peer's streams of that source at once: the capture stops first, then the
listener is told. Unpairing, revocation by the peer and shutdown end all
streams with the peer.

Only the listener starts a stream, and only one it asked for plays: no peer
can push sound onto this device's speakers. A listener decides itself what it
plays and where (`listen`, or the app's "Sound and camera" page and tray) and keeps that in
`layout.json`; the source decides who may hear what. A compromised listener
can record what it was sent; nothing here prevents that.

### Visible on both ends

`wsf run` prints a line when a stream starts and ends on either device, naming
the peer and the source (`<peer> is listening to the microphone of this
device`, `playing the sound of <peer>`). `audio` lists what runs, with
counters. The app's "Sound and camera" page shows each sound played here with its state in
plain words (playing, refused, held back by the echo guard), each stream a
peer hears with its counters, and the gaps of each open destination. There is
no indicator outside the console, the app's pages and the tray yet.
The OS may show its own microphone indicator (the orange dot on macOS) while
a capture adapter records; nothing here relies on it.

### Capture and playback on each OS

No device opens until a stream needs it. Each stream a peer hears opens a
capture of its own, which closes with that stream; the output opens with the
first sound played here and closes with the last. Sounds played here go to a
destination (D51): the speakers, or a virtual microphone that other apps of
this device can pick as an input. The virtual microphone stays open while a
listen plays on it, also between streams, so an app that picked it keeps it;
it closes with the listen. Windows would need a signed audio driver for
one; Linux has one (below), and macOS a plug-in (below). A peer cannot choose the
destination; only this device's user does, and a peer's sound on the virtual
microphone reaches whatever app records from it, such as a call.

The microphone is whatever the OS has as its default input. A default input
that is itself a loopback (Stereo Mix on Windows, a loopback driver such as
BlackHole on macOS, a monitor source on Linux) records what the device plays,
`wsf`'s own sound included, and `wsf` cannot tell. A peer allowed the
microphone then hears that too, and two devices that each play the other's
microphone that way, or through a speaker next to the microphone, would echo;
the echo guard below prevents that between two devices.

- **Windows.** System audio is process loopback of everything except the
  process tree of `wsf` (build 20348 or later; older builds offer none).
  Windows asks for no permission and is not known to show anything while it
  runs, so the `allow_audio` permission is the only gate. The microphone
  follows the privacy setting "Let desktop apps access your microphone";
  whether Windows then refuses the capture or gives silence has not been
  observed. Windows 11 shows its microphone icon in the taskbar while a
  desktop app records.
- **macOS.** System audio is a process tap (14.2 or later; older versions
  offer none) that leaves out `wsf`'s process. The tap and its aggregate
  device are private to `wsf`'s process. macOS is expected to ask for
  System Audio Recording, with the text of `NSAudioCaptureUsageDescription`,
  and the microphone prompt shows `NSMicrophoneUsageDescription`; both texts
  say that only peers the user allows can hear, and only while they listen.
  No prompt has been seen yet. Started from a terminal, macOS asks for the
  terminal app instead. A denied permission gives silence, not an error:
  macOS has no call that tells whether system audio may be recorded, and
  `wsf` does not read the microphone's status (D50). The peer then hears
  silence while the stream runs. Which indicator macOS shows for a tap has
  not been observed; the microphone gets its orange dot.
- **Linux.** System audio is a capture that `wsf` links to each
  application's playback stream (D54). Left out: the streams of `wsf`'s own
  process, known by the `pipewire.sec.pid` that the PipeWire server sets
  from the socket (names and `application.process.id` are the client's own
  words and decide nothing); the streams of loopbacks, filters and echo
  cancellers (a link group), which carry other streams and could carry
  `wsf`'s; and every stream that `wsf`'s sound reaches through links or link
  groups, such as one that plays back the virtual microphone. Not left out:
  an application that records `wsf`'s sound and plays it back itself
  without a link group, since nothing in the graph shows that. The links
  only fan the sound out: what the user hears does not change, and they go
  with the stream or with `wsf`'s connection. The microphone is the default
  source. PipeWire asks nothing of a program running as the user outside a
  sandbox and shows nothing for system audio, so `allow_audio` is the only
  gate there; desktops such as GNOME may show their own microphone
  indicator. The virtual microphone is a PipeWire source node,
  `wsf-virtual-microphone` ("Workstation Fabric microphone"), visible to
  every application of the user while it is open: any of them can record
  what plays on it (D55). Its session priority is the lowest, so the
  session manager makes it the default source only when there is no other;
  a microphone capture that records it ends with "the default microphone is
  this device's virtual microphone" instead of sending a peer its own sound
  back.

### The macOS virtual microphone (D56)

A HAL plug-in, `WorkstationFabricMicrophone.driver` (`crates/wsf-microphone`),
publishes one loopback device: `wsf` plays a peer's sound into its output,
and applications that record its input hear it. Type-checked only; it has
never been loaded.

- **What it can do.** It runs inside `coreaudiod`, as every HAL plug-in, under
  that daemon's user and sandbox. It moves samples from its output to its
  input and answers the HAL's questions; it opens no file, network connection
  or channel to another process. Each entry catches panics, so a bug there
  returns an error instead of ending `coreaudiod`; a fault it cannot catch,
  or a hang, would stop all sound on the Mac until the plug-in is removed.
- **Installing it needs an administrator, through macOS's own prompt.** Only
  the app does it, when the user clicks Install, Update or Remove on the
  Sound page: it runs `osascript` with `do shell script ... with
  administrator privileges`. The command that runs as root is fixed:
  `mkdir -p` of `/Library/Audio/Plug-Ins/HAL`, `rm -rf` of the installed
  bundle, `ditto` of the bundle from the app's own `Contents/Resources`,
  `chown -R root:wheel` and `chmod -R go-w` of the copy (so the plug-in that
  `coreaudiod` loads belongs to root and no user process can change it;
  `ditto` as root keeps the source's owner), and `killall coreaudiod`, which
  launchd starts again. Streams of `wsf` notice the restart and open again. Its only variable part is
  the app's own path, quoted for AppleScript and for the shell; a path with a
  control character is refused. Nothing from a peer or the network reaches
  it. `wsf` and the service never install it and never ask for elevation.
  The command copies whatever the app bundle holds without checking its
  signature: whoever can change the app's files can already change the app.
  Restarting `coreaudiod` interrupts all sound on the Mac for a moment.
- **Who can use the device.** Any local application can record its input,
  which is what peers' sounds played there carry, and write into its output,
  as with any virtual cable; a filter by client is not built. Applications
  that record it need macOS's microphone permission, as for any input;
  `wsf` writes into an output, which needs none. Its output can never be the
  default output, so nothing plays into it by accident.
- **No loop through it.** `wsf`'s microphone capture refuses to record while
  the default input is this device, so a peer that listens to this Mac's
  microphone never hears its own voice back.
- **Signing.** In a release the bundle is signed with the project's own
  certificate (D41, decision 8) under the identifier
  `workstation-fabric.microphone`. `coreaudiod` on the test Mac loads it
  although it does not trust that certificate (2026-12-22). Other macOS versions
  are untested: a report says that `amfid` rejects ad hoc signed HAL plug-ins on
  macOS 15.

### Decoding audio from peers

Frames from a source count as untrusted. The Opus decoder (`opus-pure`, D48)
is pure Rust and runs in the `wsf` process.

- A datagram is at most 2568 bytes and holds at most two packets of 1 to
  1276 bytes; anything after the message, or a datagram that does not decode,
  is dropped without ending the stream. The parser borrows the packets from
  the datagram, so a claimed length allocates nothing.
- A packet reaches the decoder only if its TOC byte says one CELT frame
  (code 0) of 10 ms at 48 kHz, as a source sends; SILK, hybrid and any other
  packet is concealed like a lost one, in a 10 ms step.
- Decoded samples that are not finite become 0, the rest is clamped to ±2
  before the mixer; the resampler clips its input to ±2 as well, and the mix
  is clamped to ±1. A seeded test sends random bytes behind each accepted
  configuration, flipped bits, truncations and wrong TOCs through that path:
  no panic, every sample finite and bounded. Damaged packets did decode to
  samples beyond ±2 in that test.
- A panic in the codec is caught on the output's thread: that frame is
  silence and the track gets a new decoder. Panics in the adapters' callbacks
  are caught too and end their stream, so none crosses into C code, where it
  would end the process.
- A listener lets through at most 200 datagrams a second of a stream, 100 at
  once after a stall, before it takes the mixer's lock: a peer that floods
  loses the rest, and the other sounds keep playing. The target delay is
  computed at most every 100 ms, so the datagrams that pass cost little.
- The jitter buffer holds at most 2 s (200 frames) per stream. A single frame
  far ahead of the others is dropped; only 30 frames out of line in a row
  make the buffer start again from them. A listener plays at most 16 sounds
  (also when `layout.json` was edited by hand); a source sends at most 8
  streams, one per peer and source, also for requests that arrive at once.

### No loops

Received audio goes only to the mixer and the output; it is never captured
from inside `wsf` and never sent on. The adapter for system audio must leave
out what `wsf` itself plays (process loopback excluding its own process on
Windows, a process tap excluding it on macOS, links that leave out its own
streams and everything they reach on Linux). Where it cannot, as on Windows
before build 20348 or macOS before 14.2, the adapter does not offer system
audio.

The echo guard (D53) covers the microphone, which can hear a speaker or be a
loopback input: a device never both plays a peer's microphone, on any
destination, and sends its own microphone to that peer. A listen of a peer's
microphone waits ("would make a loop") while this device sends its microphone
to that peer, and asks again once that stream ends; a source refuses a request
for its microphone (`AudioReject::Loop`) from a peer whose microphone it plays,
or asks for at that moment while its own device ID sorts lower. Whichever came
first wins; of two that ask at once, the lower ID's listen plays and the other
waits. (The first rule refused on any stored listen, so after a dropped stream
two devices could refuse each other for good; changed after a review.) On
macOS an output runs only the device's output streams, so playing into the
virtual microphone or a headset never records. A sound and a microphone in opposite directions stay allowed. Not
detected: loops through three or more devices, and a loop through a default
input that is a loopback device, which records what `wsf` plays.

## Contexts (Phase 6)

A workstation context is a named setup across devices. Decisions D58 to D60
in [DECISIONS.md](DECISIONS.md); the wire format in
[PROTOCOL.md](PROTOCOL.md#contexts).

### Permission

`allow_contexts` on a paired peer means the peer may save, switch, rename and
delete this device's parts of contexts that name it. From Phase 6's actions
on, a switch from that peer also runs the actions this device saved in that
context. It is off by default, pairing does not grant it, `allow <peer>
contexts` and `deny <peer> contexts` change it, and unpairing removes it with
the peer. Withdrawing it ends nothing, because nothing runs on it, and a
request that waits for the context lock is checked again once it gets the
lock: one whose permission or pairing went in the meantime is refused. A
request for a context that does not name the requester is answered as if the
context did not exist.

Changing this device's displays and sound is a different trust from driving
its keyboard, so the `control` permission does not cover it.

### Parts never cross the network

Each device keeps only its own part in `contexts.json` and applies only that.
A request carries a context ID, a name and an operation, never a setup; a
reply carries per item a text and an error. So a peer can only make this
device save or apply what this device's own user set up, through the same
functions and checks as the console commands, and what `wsf` parses from a
peer for this feature is an ID, a name, a list of device IDs and a report.
A device applies only its own part and forwards nothing: no chains (D15).

### What a peer may touch

- Save: replaces only the setup of this device's part with this device's
  current setup, and its name. The devices of a part that exists never
  change, so a peer cannot add another peer that could then switch it; only
  a new part takes the request's list, with the requester first. It never
  creates, changes or removes this device's own settings (the clipboard
  pause, actions, quiet); those are set only on the device itself. A context
  here that does not name the peer is refused.
- Switch: applies this device's part. Views and listens are requests that
  their sources accept or refuse with their own permissions.
- Rename: changes the name only.
- Delete: removes a part that holds no setting of this device's own. One that
  holds some stays, without the peer among its devices, and the report says
  so.

Permissions are never part of a context: no switch grants a right.
`peers.json` never changes because of a context.

### The clipboard pause

A context may name peers the clipboard is not shared with while it is
active. The pause sits on top of the `clipboard` permission: this device
announces that it does not share, stops sending and drops text from those
peers. It cannot turn sharing on for a peer that the permission does not
allow. It holds after a restart while the context stays active.

### Untrusted input and limits

Everything from a peer is untrusted, on both ends: names are sanitized,
capped at 40 characters and become `Unnamed` when empty; device lists lose
repeats and are capped at 16; of a reply at most 64 items are kept, each
capped at 160 characters and 320 bytes, with errors capped at 200 characters
and 400 bytes, and at most 8 KiB of text in all (one last item says how many
more there were). A device sanitizes its own reply the same way before it
sends it. The console lists at most 5 failed items per device, and an event
line is cut at 2 KiB. A device keeps at most 32 contexts. A file edited by hand
is bounded the same way when it loads, with the clipboard pause, placements,
views and key maps bounded too, and so are the clipboard pause and key maps
when they are set. Each request to a peer is bounded by 20 s, and a request
that could no longer finish within that (its wait for the receiver's context
lock, plus 10 s for windows for a switch) is refused there without being
applied. A call to the system that does not return in time is given up;
until it returns, later calls fail at once rather than run late, and
stopping `wsf` does not wait for it.

### Visible on both ends

The device that starts an operation prints one line per device of the
context (`context Work: MacBook: 2 changes, 1 failed: ...`). A device that a
peer switched, saved, renamed or deleted prints a line too (`MacBook switched
this device to context Work: 3 changes`). Refused requests are logged.

### Local actions

A context's part may hold actions that switching runs on this device after
its setup (D62): open a program, place a program's windows on a local
screen, switch a monitor's input (D63). They are typed, made only on this
device (its console or its app) and stored only in its `contexts.json`; at
most 16 per context, each checked when it is added and when the file loads
(a full program path, texts of at most 1024 characters without control
characters, at most 32 arguments, a valid screen, an input from 1 to 255).

- No shell: the program and its arguments go to the OS as they are, with
  standard input and output closed. There is no command line to inject into,
  and a launch is skipped while the program runs. `.bat` and `.cmd` files
  are refused, since Windows would run them through `cmd.exe`.
- Their contents never cross the network. A peer's request names a context,
  never an action; a peer's save never changes them, and a peer's delete
  keeps a part that holds some. A switch from a peer runs them only if this
  device allows that peer `contexts`, which the permission's text says. The
  reply to that peer says per action only its number, its kind and whether
  it failed (`action 2: open a program`, `failed; the details are on this
  device`): no program, argument, monitor or error text. This device's own
  event line lists the failures in full.
- Placing windows moves only windows of processes whose image is the
  program, and cannot move windows of an elevated process on Windows (UIPI);
  on macOS it uses the Accessibility permission `wsf` already holds for
  input.
- On Linux, placing windows goes through the compositor's own interface
  (D68): sway's IPC socket (`$SWAYSOCK`), Hyprland's request socket in
  the user's runtime folder, or on KDE Plasma 6 a KWin script loaded over
  the session bus. In an X11 session it is the window manager, asked with the
  messages every pager sends (`_NET_MOVERESIZE_WINDOW`).
  These are open to every process of the user anyway, and `wsf` adds no
  rights. What goes into a request is numbers and process IDs, and Hyprland
  window addresses only in the form `0x` and hex digits; a window title or
  anything from a peer never does. The KWin script is made from those
  numbers alone, written to a folder of its own (mode 0700, a random name)
  in the user's runtime folder (else the temporary folder), loaded under
  that name, run, unloaded and deleted; a call that timed out unloads it
  with a second, short call. It reports how many windows it placed to
  `wsf`'s own bus name, and only an answer from KWin's own connection
  counts. Replies are read with a 5 s timeout and at most 16 MiB. GNOME has no interface
  and stays without placement. Plasma 6 is recognised by
  `KDE_SESSION_VERSION`: a service started outside the session's
  environment (without that variable) reports placement as unavailable.

### Monitor inputs (DDC/CI)

DDC/CI writes go only to a monitor the user picked: an action holds the key
of a monitor from the user's own `monitors` list (or typed by hand), and
only VCP 0x60 (the input source) is written. Nothing probes monitors at
start or for a snapshot; only `monitors` and a running action open the
channel. `monitors` sends Get VCP and capabilities requests to every
monitor that answers on a connected connector's bus (and NVIDIA's buses, which
have no connector links); no other bus of a graphics card is probed.
Identical monitors without a serial number share a key, and an action
switches the first one found. Every adapter call is bounded (15 s, 30 s for
`monitors`). Everything a monitor sends (EDID, replies, the capabilities string)
is parsed as untrusted: checksums are checked, lengths bounded (35 data
bytes, 32 per capability fragment, 8 KiB of capabilities, 256 fragments) and
malformed input is an error. On Linux `wsf` installs no udev rule; access to
`/dev/i2c-N` is whatever the administrator granted.

### Notifications

A context may hold this device's notifications while it is active and a peer
controls this device (D60 point 2): KDE Plasma through `Inhibit`, which
Plasma lifts when `wsf` leaves the bus, and GNOME through its `show-banners`
setting. GNOME's setting outlives `wsf`, so `wsf` writes `notifications-off`
in its home before turning the banners off and removes it after turning them
on; a `wsf` that starts and finds the file turns them on again, so a crash
does not leave notifications off for good. A setting the user had turned off
is left alone. Windows and macOS have no public interface; nothing
undocumented is used.

## File transfer (Phase 7)

A paired device can send a file to this one. Decisions D65 and D66 in
[DECISIONS.md](DECISIONS.md); the wire format in
[PROTOCOL.md](PROTOCOL.md#files).

### Permission

`allow_files` on a paired peer means the peer may send files, which this
device saves in its receiving folder without asking, as clipboard text is
written without asking. It is off by default, pairing does not grant it,
`allow <peer> files` and `deny <peer> files` change it ("Send files here" in
the app), and unpairing removes it with the peer. It is checked when an offer
arrives and again after the last byte, before the file gets its name: a
`deny` while a file arrives aborts it and deletes what was written.
Sending needs nothing on the sender: the receiver decides alone. A peer
without the permission learns only `NotAllowed`; the receiver checks the
permission before anything else, so such a peer learns nothing about the
folder, the limit or the free space. Such an offer leaves no trace here but
a debug log: no entry in the list and no event line, so a peer without the
permission cannot flood either. Just before the file gets its name, after
the flush and sync, the permission and the stop signal are checked again
under the state lock: a cancel or a deny that arrives meanwhile wins.

### What a peer may do

Offer one file at a time, with a name and a size. Nothing else reaches the
disk: no folders, no paths, no permissions or modes, no timestamps, no
"open it" request. The receiver never opens, runs or previews a received
file; "Show in folder" in the app shows it in the file manager.

### Names

The receiver uses only a leaf name it makes itself from the peer's name
(`files::leaf_name`), the same on every OS: control characters (C0, C1, DEL)
and bidi and other invisible format characters (U+200B to U+200F, U+202A to
U+202E, U+2060 to U+206F, U+061C, U+FEFF) are dropped, and so are every
`Default_Ignorable_Code_Point` of Unicode (soft hyphen, joiners, Hangul
fillers, variation selectors, tags and the rest of their ranges) and the
line and paragraph separators and interlinear annotations; device and context
names lose them too, so a right-to-left
override or padding cannot disguise an extension; `/ \ : * ? " < > |` become `_`, so no
separator, drive, UNC prefix or NTFS stream name survives; leading and
trailing dots and spaces are stripped, so no hidden dot file and no name
Windows would trim; a Windows device name before the first dot, in any case
(`CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM0` to `COM9`, `LPT0` to
`LPT9`, and the superscript forms `COM¹` to `LPT³`), gets a leading `_`; a name
Windows Explorer parses when it only shows the folder gets `.txt` added, on
every OS: an extension `url`, `scf`, `lnk`, `library-ms` or
`searchconnector-ms` (any case), or the whole name `desktop.ini` or
`autorun.inf`. Such a file can carry an icon path to a share on the peer, and
showing the folder (as "Show in folder" does) would make Windows send the
user's sign-in hash there. An empty result becomes `file`; the name is cut to 200 bytes on a character
boundary, keeping an extension of up to 16 bytes. The device-name and
Explorer rules apply again to the cut name, since a cut can end a name in
`.url` or leave a device name as its stem; `.txt` and the `_` stay within
the 200 bytes. Offers with a name over
1024 bytes are refused. Before writing, the receiver checks that the joined
path is one component inside the folder. Names are not NFC-normalized (no
crate for it in the tree): two names that look alike may both be saved.
The window and the event lines show the name the file gets (before its
number), whole: no shorter cut that could hide an extension. Where the tray
must shorten one, it cuts in the middle and keeps the end.

### No overwrite

The final name is reserved by creating an empty file that must not exist
(`create_new`, which also refuses an existing link). A taken name gets
" (1)", " (2)" and so on before its extension, up to " (999)", then the
file is refused. The data goes to `<name>.wsf-part`, created the same way.
When complete it is flushed and synced; the reserved placeholder is removed
if it is still empty, and the part gets its name with a hard link, which
fails when the name exists, so nothing is ever replaced: a file someone put
in the placeholder's place stays, and the received one takes the next
numbered name. On a volume without hard links (FAT, exFAT) the part is
renamed after checking that the name is free; another program could take the
name between the check and the rename there. Any failure, cancel, deny,
unpairing, lost session or stopping service removes the part file and the
reserved one (the latter only while it is still an empty file), whatever ends
the transfer.

### Leftovers after a crash

While a file arrives, the node home lists its reserved and part files in
`files-partial.json`, from before the placeholder is created until the
transfer ends; each transfer removes only its own entry. The file is written
to a temporary name and renamed, without a sync: it changes on the async
runtime when a transfer ends, where a sync could stall every session for as
long as a busy disk takes. A killed or crashed process keeps it; a power loss
may lose its last change. When the part cannot be removed after the file got
its name (a scanner holding it), the entry stays and the next start removes
the part. An entry that outlives a received file of 0 bytes (a crash between
its name and the end of the transfer, or a part left behind) makes the next
start remove that empty file too: it is an empty regular file under the
reserved name, the same as a placeholder. At its next start the node removes what that file lists: the part
always, the reserved file only while it is an empty regular file, and only
pairs whose part is the reserved file's name with `.wsf-part` in the same
folder. A killed or crashed node therefore leaves nothing after it runs
again.

### Marks

A received file is never executable: on Unix both files are created with mode
0644 (less the umask). On Windows it gets the Mark of the Web, a
`Zone.Identifier` stream with zone 3 (Internet), written directly rather than
through `IAttachmentExecute`, which may run the antivirus and change the
file; on macOS the `com.apple.quarantine` attribute. So opening it asks, as
for a browser download. The mark goes on the part file right after it is
created, before any byte, and stays with the data under its final name (a
hard link or a rename keeps it), so the file never shows unmarked, not even
after a crash. A failure to mark is logged,
not fatal: FAT volumes have no streams. Linux has no mark the OS enforces.

### Caps

The receiver takes files up to its largest file setting (1, 4, 16 or 64 GB,
10^9 bytes each; 4 by default) and refuses one that would leave less than
2 GB free on the folder's volume, counting the bytes the files still
arriving will write. One file at a time from each peer and 4 in
all; more are refused as busy. A transfer that is stopping, or whose
connection closed, still counts toward the 4 until it ended, but not for its
peer, so a peer that reconnects can send again at once; an offer on the
peer's active session (or a new session) ends what still arrives on its
older connections. A transfer that moves no byte for 30 s fails.
A sender that sends more or fewer bytes than it offered fails and its partial
file is deleted: the receiver reads at most the offered size and one byte
more. The sender sends one file at a time to each peer and queues at most 32
for all peers together; queued files wait while the peer is offline and go
when its session is back, and a file whose session lost to another one (both
devices dialed at once) goes again, whole, on the session that won. Finished transfers are kept for the window, the last
20, until cleared.

### What the sender learns

Whether the file was saved, refused or failed, and a reason from a small set
(not allowed, too large, disk would get too full, busy, no receiving folder,
name taken, cancelled, stalled, wrong size, write failed). Never the name the
file was saved under, a path or an error text of the receiver: a peer cannot
probe which names exist in the folder. A peer with `files` can tell whether
a size fits (refused as the disk would get too full, or accepted), which
bounds the receiver's free space by probing; the largest file setting caps
what it can measure. The receiver's own window and event
line show the saved name and the full error.

### Visible on both ends

Both ends print an event line when a transfer starts and when it ends, and
list it with its progress on the app's Clipboard page. While one runs the tray
icon carries a dot and its tooltip names the transfer. Either end can cancel;
the other end shows who did.

### Logs and storage

Event lines name the file and the peer, never content. Logs carry transfer
numbers and byte counts. Received files stay where they were saved; `wsf`
keeps no copy. The receiving folder and the limit live in `files.json` in the
node home; a folder that is not absolute or a limit that is not one of the
four falls back to the default when it loads.

The last 100 finished transfers stay in `transfers.json` in the node home over
a restart: names, sizes, times, the peer's ID, where a received file was saved
and this device's own error text, never content. "Clear finished" and `file
clear` empty it. It is read with a bound on its size, and a file that does not
parse counts as empty.

### Limits

- No resume: a transfer that fails starts again from the beginning.
- No folders: one file per transfer.
- A file shares the session's congestion window with input. Its lower stream
  priority puts input first; a test through the impairment simulator keeps
  control running beside a transfer under 2 % loss, but a slow link with a
  large file was not measured.
- The receiving folder defaults to the user's Downloads. On macOS, `wsf` may
  need the Downloads permission (Files and Folders); without it every file
  fails to be written. Never tried on a Mac.

## Decoding video from peers (Phase 3c)

A viewer decodes whatever the source sends. The source is paired and the user
started the stream, but its frames count as untrusted: decoders are large
parsers of complicated formats.

- Parsing is left to the decoders of Windows (Media Foundation and the
  graphics driver), which browsers also use for web video and which Windows
  Update and driver updates fix. They run inside the `wsf` process. A fault in
  one of them is a fault in `wsf`, with the rights of the user. Moving the
  viewer into a process of its own with fewer rights is an option for later.
- A frame that gives no picture, or an error, is dropped, the decoder is
  flushed and the viewer waits for a keyframe. The one exception is a new or
  flushed decoder, which may give its first picture with one of the next four
  frames (D42); frames other than keyframes never reach it before a keyframe.
  Tests feed the H.264 decoder of
  the CPU random bytes, cut and altered frames, altered headers and frames in
  the wrong order. Damaged input to the GPU decoders and to HEVC was not
  tested: a bad frame could reset the graphics driver of the machine that runs
  the test.
- Frames are at most 16 MiB. Pictures wider or higher than 8192 pixels are
  refused. Up to that size the decoder allocates what the stream's header asks
  for, also when it is more than the size agreed for the stream: 415 MiB at
  most for H.264 at 8192x4320 on the CPU (measured), more for HEVC at
  8192x8192.
- Widths, offsets and lengths that come back from the decoder are checked
  before they reach a GPU copy or a pointer.
- The window shows only the picture. It takes no focus and no input, so a
  picture that imitates a local dialog gets no keystrokes from this PC, except
  through the control session that the user started.

### On Linux (D43)

- Parsing is left to NVIDIA's parser in `libnvcuvid` and to the decoder of the
  GPU, both part of NVIDIA's driver and loaded into the `wsf` process. A fault
  in them is a fault in `wsf`, with the rights of the user.
- The parser's callbacks check every sequence before a decoder is made: the
  stream's codec, 8-bit 4:2:0, a coded size within what the GPU reports and
  within 8192 pixels per side, a display area inside it with even sides. The
  decode status of every picture is read after mapping; an error, also a
  concealed one, drops the frame, the parser and the decoder, and the viewer
  waits for a keyframe. After a refused sequence nothing more of that frame
  reaches the decoder, which is dropped. Pitches and sizes are checked before
  a copy. The callbacks never unwind into the driver.
- Frames other than keyframes are refused before they reach a new or reset
  decoder, and an empty frame never reaches it.
- No damaged input was given to NVDEC: on the test PC it runs in the driver
  of the GPU that the desktop uses.
- With VA-API (AMD and Intel GPUs, D47 and D80; never run on a GPU of the
  project) `wsf` parses the parameter sets and slice headers itself, in
  safe Rust in `wsf-platform/src/h264/`: every value is read with its range
  checked and never past the end of a unit; at most 4096 bytes of a slice are
  read for its header, 256 slices a frame, 16 reference frames, 36 memory
  management operations a slice, and as many made-up frames for a gap as the
  sequence keeps; order counts are computed in 64 bits and refused beyond 32;
  coded sizes above what the driver reports or above 8192 pixels are refused.
  Anything not decoded (D47 lists it) is refused, and a refusal forgets the
  stream: the viewer waits for a keyframe with its parameter sets. That part
  is tested on every OS with 1000 streams of seeded damaged, lost and swapped
  frames, without a panic. The slice data itself, which `wsf` does not parse,
  goes to the decoder in the GPU's driver (Mesa or Intel's media driver),
  loaded into the `wsf` process: a fault in it is a fault in `wsf`. Indices
  into the decoder's surfaces come from `wsf`'s own reference handling, and
  the picture is copied out with every row checked against the image the
  driver returns. A P slice may not predict from a frame made up for a gap
  whose surface nothing was decoded into, so no picture shows memory the
  decoder never wrote. After each picture the driver is asked for its
  status; a decoding error it reports drops the frame like any other damage.
  Some drivers conceal errors and report nothing: their pictures are shown
  and predicted from until the next keyframe. No input, damaged or not, has
  reached a VA-API driver.
- The window is a Wayland toplevel. Wayland lets no client refuse the focus,
  so the compositor may give it the keyboard when it opens; it reads no keys
  and passes nothing on. Linux cannot control a peer through the picture
  (no input capture), so the picture only shows.

### On macOS (D45)

Type-checked only; nothing of it has run on a Mac.

- Parsing is left to VideoToolbox inside the `wsf` process. `wsf` only splits
  each frame into its parameter sets and its other units: at most 1024 units,
  one parameter set of each kind of at most 4096 bytes, and a frame must start
  with a start code and hold no empty unit and no sequence that Annex B forbids
  inside one (three zero bytes, or two and a 2); anything else is refused
  before VideoToolbox sees it. One parameter set of each kind keeps the size
  checked below the size decoded. That step is tested on every OS with seeded
  random and damaged frames. No damaged input was given to VideoToolbox.
- The size that Core Media reads from the parameter sets, coded and shown, is
  checked against 8192 pixels before a session is made. If Core Media reports
  a cropped size, a stream could ask for a larger coded picture, bounded only
  by VideoToolbox's own limits.
- A frame without its picture, an error, a dropped frame, more than one
  picture or a picture of another size than the stream drops the session; the
  viewer waits for a keyframe, and frames other than keyframes never reach a
  new session. A keyframe is a frame the peer calls one and whose slices need
  no earlier picture (IDR in H.264, IRAP in HEVC).
- The panel takes no focus and ignores the mouse, as the Windows window does.
  It cannot hide the cursor: while the Mac controls a peer through the
  picture, the Mac's own arrow stays visible in the middle of that monitor.

## Local control channel

The node runs in one process per home (`wsf service`, or `wsf run`); the
command line (`wsf console`) and the app (`wsf-app`) control it over a local
channel. Whoever can talk to it can do everything the console can: pair,
grant permissions, control peers, show their displays, read the pairing code.
So only the OS user who runs the service may reach it (trust boundary 3).

- macOS and Linux: a Unix socket, `<home>/control.sock`. The service creates
  it only after it holds the home lock, so a socket already there is stale and
  removed. It sets mode 0600 right after binding, and refuses every connection
  whose peer uid (`SO_PEERCRED`, `getpeereid`) differs from the socket file's
  owner, which also covers a client that connected before the mode was set.
  The client refuses a socket served by another uid before sending anything,
  so a socket planted by someone else in a shared home is never talked to. A
  home path too long for a Unix socket address fails with an error that names
  it.
- Windows: a named pipe, `\\.\pipe\workstation-fabric-` and 16 hex digits of
  the SHA-256 of the absolute home path, lowercased first because Windows
  paths are case-insensitive (`D:\X` and `d:\x` share one pipe). Its DACL
  (`D:P(A;;GA;;;<SID>)`) grants access to the SID of the user that runs the
  service and nobody else, remote clients are rejected, and the first instance
  is created with `FILE_FLAG_FIRST_PIPE_INSTANCE`: if anyone already holds the
  name, the service fails with an error instead of sharing it. The service
  compares each client's process token user with its own
  (`GetNamedPipeClientProcessId`, `EqualSid`) and closes the others; the
  client does the same for the server (`GetNamedPipeServerProcessId`) before
  sending anything, so a pipe squatted by another user is never talked to.
- A client that fails or leaves while it connects is skipped, on every OS: the
  service keeps accepting. Only failing to create the socket or a new pipe
  instance stops the channel, which the service reports as an event line.
- Same user means the same user. Any process of that user can open the
  channel, as it could read the identity key already (its file, its DPAPI
  blob, or an unlocked keychain or keyring; see "Key storage"). There is no
  further authentication between processes of one user.
- Untrusted input still: every line is capped at 1 MiB while it is read, a
  line over the cap or one that is not a request closes that client only, the
  first request must be `Hello` with the same version, and at most 16 clients
  are connected at once.
- The pairing code travels only in the pairing prompt (snapshot and
  `Pairing` event), never in an event line, the line ring or a log. A prompt
  is answered by its id; an answer for any other id is refused and decides
  nothing, so a stale dialog cannot accept a newer pairing. A prompt nobody
  answers expires after 120 s, the bound of a whole pairing attempt: it is
  rejected and removed, and an event line says `pairing timed out with` the
  device, without the code.
- Peer sessions, control and streams belong to the service. Closing a
  client, or every client, changes none of them; the emergency hotkey and the
  release guarantees work as before.

Limits: the check is by user, not by program. A Windows service running
elevated and a client that is not, or the reverse, may fail the token check
or the pipe's integrity rules; neither has been tried.

### The app

- `wsf-app` is one more client of the same user, with the same checks as
  `wsf console`: it reaches the service only through the control channel and
  can do what the console can, no more. It listens on no network socket of
  its own; nothing new is exposed on the network. Its only outgoing connection
  is to GitHub, through `wsf-update`, when the user clicks Check for updates
  or Install on the Settings page ("Updates"); both run on a thread of their
  own, never at start or in the background.
- When no service answers, it starts `wsf service` with the same user and
  rights, from the app's own directory, never through a shell or a path
  search. It does so only when no node holds the home lock, so it never
  starts a second node beside a running one.
- The service's stderr goes to `<home>/service.log`, cut at each start. It
  holds the service's warnings, which follow the logging rules above: device
  IDs, names, addresses and errors, never key material, pairing codes or
  clipboard text. It stays in the home and is never sent anywhere.
- The pairing code appears only in the pairing dialog, which answers the
  prompt by its id. A device name received from the network is shown as text,
  never interpreted; menu texts escape the characters `muda` and DBusMenu
  read as mnemonics.
- `<home>/app.lock` only keeps a second app for the same home from starting;
  that second app sends `raise` and exits.
- "Copy report" (Diagnostics) puts versions, settings, what runs, the OS
  permissions and the event lines on the clipboard. It never includes keys,
  the pending pairing prompt or its code, or clipboard text; event lines carry
  neither. A unit test checks that a pending code stays out.

### Start when I sign in

- The app adds itself to sign-in only when the user turns the Settings
  switch on, and removes the entry when it is turned off (D40). It is off
  after an install.
- The entry is per user and never needs administrator rights: the value
  `Workstation Fabric` under
  `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run` holding the
  quoted path of `wsf-app.exe` and `--tray`; the LaunchAgent
  `~/Library/LaunchAgents/workstation-fabric.app.plist` that runs `wsf-app`
  once at sign-in, without `KeepAlive`; or
  `$XDG_CONFIG_HOME/autostart/wsf-app.desktop` (by default
  `~/.config/autostart`). It starts the copy that wrote it, with
  `--tray` as its only argument, which keeps the window closed. Under an
  AppImage it starts the AppImage file, and only when the running program lies
  inside that image's mount (`APPDIR`), since other programs inherit
  `APPIMAGE`.
- Versions up to 0.2.0 wrote the entry without `--tray`. At each start the app
  compares the entry with exactly what they wrote for the same program and
  replaces only that; an entry of another copy or one changed by hand stays.
- Whoever can write the user's profile can already change these entries;
  the switch shows only whether the entry exists, not what it starts.
- The Windows uninstaller removes the Run value, except when the setup runs
  it with `/P` to replace an older version. Uninstalling on macOS (deleting
  the app) or Linux (`apt remove`, deleting the AppImage) leaves the
  LaunchAgent or the desktop entry behind, since nothing there reaches the
  user's home; it then starts a program that no longer exists. Turn the
  switch off before uninstalling, or delete the file.

## Updates

`wsf update` and the app's Check for updates button (Settings, R2, D41) ask
GitHub whether a newer release exists and which of its files replaces this
copy. They go online only when the user runs or clicks them: nothing checks at
start or in the background. Installing needs the user's yes (below). The rules
a release file must pass are in `crates/wsf-update`, the only crate with an
HTTP client, each with a unit test:

- **Version.** Only a plain `x.y.z` (digits, no leading zeros) strictly
  greater than the running version is an update. The same version is "up to
  date"; an older or non-plain one means the feed offers nothing newer, and
  nothing is downloaded. A 404 or 410 for the feed means the latest release
  publishes no update information yet (0.1.0 has none).
- **Addresses.** The feed is
  `https://github.com/gabaeba/workstation-fabric/releases/latest/download/latest.json`;
  a file's address is built from fixed parts, the checked version and a file
  name limited to `[A-Za-z0-9._-]` without a leading dot:
  `https://github.com/gabaeba/workstation-fabric/releases/download/v<version>/<name>`.
  The feed carries no addresses; unknown fields in it are ignored.
- **The feed's text.** `latest.json` is read only up to 64 KiB. Each signature
  in it may hold 1 KiB. The notes lose control characters (except newlines)
  and bidi controls and are cut at 8 KiB; the date is kept only as a
  `YYYY-MM-DD` day. Text from the network quoted in an error is cleaned the
  same way and cut at 200 bytes.
- **The file for this copy.** A pure function of the install kind, the target
  the copy was built for and the version gives the exact name the release tool
  publishes. The kind is the word in the `install-kind` marker every release
  package carries, looked for from the folder of the running program, first
  found wins: beside it, in `../lib/wsf-app/`, in `../Resources/`. A copy
  without a marker (any development build) or with an unknown word is "not
  installed from a release" and never updates itself. A `.deb` gets a notice
  with the download address and `sudo apt install ./<file>.deb`: apt owns it.
- **The signature.** The feed's entry for that file name must verify with
  minisign's Ed25519 over the complete downloaded bytes, with the public key
  built into the program (another key id is refused), in the prehashed form
  only (legacy and unknown forms are refused). Its trusted comment, which the
  signature covers too, must be exactly `file:<name>`, checked only after the
  signature verified. The name carries the version, the format and the
  platform, so a signature for another file is refused.
- **Fail closed.** A copy without a built-in key refuses every file ("no
  signing key is built into this copy"). The release key, id D422220B8C9CB51D,
  is built in since 2026-12-19.
- **Order.** Nothing is requested without a key and a signature entry for the
  file, and a download's bytes are returned only after the signature check
  passed on all of them.
- **Transport.** HTTPS only, with the OS's root certificates
  (rustls-native-certs; when none load, the check fails) and rustls with `ring`
  (D12). No proxy: proxy variables of the environment are ignored. No cookies.
  The HTTP library follows no redirect; the updater follows at most 3, only to
  `https://github.com/` and `https://release-assets.githubusercontent.com/`
  (the chain GitHub answered on 2026-12-18), or to a path starting with one
  `/` on the same host. An address with a user name, a port, another scheme or
  host, `//`, spaces or control characters, a redirect without an address and
  a fourth redirect are refused. Caps per request, counted while reading: the
  feed 64 KiB and 30 s, a file 128 MiB and 10 minutes; connecting may take
  10 s.

What GitHub sees: the request, the internet address it comes from and the
user agent `workstation-fabric/<version>`. Nothing about the device, its
name, its peers or its settings is sent.

`latest.json` is not signed. A changed feed can withhold updates or show other
notes; it cannot make the updater accept a file that is unsigned, older, or
meant for another format, version or platform.

What a signature does not protect against: it proves that a file came from
the project's release pipeline, not that the code in it is good. Anyone who
can push to `main` or start the release workflow can get anything signed. The
signature guards against a changed file on GitHub's hosts or on the way, not
against a compromised repository or account.

The release side ([RELEASING.md](RELEASING.md), "The updater's signing
key"; built on 2026-12-18, not run on GitHub yet):

- **The macOS signing job** (`sign-macos`) runs first on a macOS runner: it
  imports the certificate into a temporary keychain with a random password in
  the one step that sees `WSF_MAC_CERTIFICATE` and its password, signs the
  three macOS files again with Apple's `codesign` (no timestamp, never
  online) in a step without secrets, deletes the keychain in a step that
  always runs and must leave no trace of it, and then checks every
  signature, that each designated requirement is exactly the program's
  identifier and the certificate, that each file holds exactly what it held
  before, and that every archive entry is owned by 0 with no AppleDouble
  entry. Only Apple's tools, by absolute path, run while the secrets are
  present. The first release with it is the first time it runs.
- **The sign job** and `sign-macos` are the only jobs that name the GitHub
  environment `release`, which only `main` may use; each reads only its own
  secrets. The sign job reads the password-protected secret key and its
  password. The build jobs, which
  compile and run third-party code, never see them. The release tool is built
  before any secret is read; one step writes the key to the runner's
  temporary folder with mode 0600 and sees only the key, the signing step sees
  only the password, and a step that always runs deletes the key. It signs
  every file with Ubuntu's `minisign`, comment `file:<name>`.
- **The verify job,** without secrets, without the environment and with
  read-only permission, runs the updater's own feed parser and signature check
  with the key built into the updater on every file and on `latest.json`. The
  release job publishes only after it passed, so a release whose files an
  installed copy would refuse is never published, and while the built-in key
  is empty nothing can be.
- **A leaked key and password** let whoever holds them sign any file, which
  every installed copy then accepts once it is served from the release's
  address on GitHub: that also needs control of a release on this repository
  or a way to intercept the HTTPS connection to GitHub. The key alone,
  without its password, signs nothing unless the password is guessed.
  Recovery is the key change in RELEASING.md: a release that trusts a new
  key, signed with the old one, and secrets switched; copies that never
  install it keep trusting the leaked key.

### Installing

Built on 2026-12-18 (`wsf_update::install`); no install step has run on a real
install yet ([PROGRESS.md](PROGRESS.md)). Nothing is written, unpacked or run
before the download passed the checks above on its complete bytes, and the
place each kind replaces is found before anything is downloaded.

- **Consent.** `wsf update` installs after a yes to "Install Workstation
  Fabric X now? This stops the background service. [y/N]" on a terminal, or
  with `--yes`; `--json` and a run without a terminal never ask, install
  nothing and exit non-zero. `--check` only reports. In the app, the Install
  button of the Settings page's Updates card, under the line "Installing stops
  the background service: connections, control and display streams end until
  the new version starts."
- **The app and the CLI never install at once over each other.** `wsf update`
  refuses while the app is open (it holds `<home>/app.lock`): "install from
  its Settings page, or quit it first". It holds the app lock until the files
  are replaced, so no app starts meanwhile; for the setup, until the setup has
  started (see below). While the app installs, the tray's
  Quit is refused with a line saying so, its buttons are disabled, a second
  install cannot start and the stopped-service banner offers no Start button.
  Two app windows of one home cannot exist (the app lock); a `wsf update` of
  another home, or with `--home` pointing elsewhere, is not covered: there is
  no lock between two installs of the same copy (as in steward).
- **The service.** It is stopped before any file changes: `wsf update` asks it
  through the control channel to shut down and waits up to 10 s for the home
  lock, then holds that lock until the files are replaced, so no service
  starts from half-replaced files; a service that does not stop (for example
  `wsf run` in a terminal) refuses the install, with nothing replaced. It stays
  stopped afterwards, with a line saying how to start it. The app asks its
  bridge to stop the service, which does not reconnect; the app then takes the
  home lock for the replacement. On success it releases its app lock, starts
  the new app with the arguments it was started with (`--display`, ...), its
  home given as an absolute `--home` when it was not the default (the new app
  starts in another folder; on macOS also for a home from `WSF_HOME`, which an
  app that `open` starts does not inherit, while elsewhere it is inherited and
  the Windows setup can still start the app itself), which starts the service again, and quits; on a failure
  it shows why and starts the old service again. A new app that does not
  start leaves the old app running with the new service, which the app
  reports as another version with its Restart button (known limit).
- **Downloads** go to `<home>/updates/<version>/` (mode 0700 on unix); the
  version folders of earlier updates are removed first, other files there are
  kept. The version folder, the unpack folder and the saved file are each
  created new: an entry already at that name, a planted link included, is an
  error, never followed.
- **Programs** run by absolute path with argument lists, never through a
  shell or a path search, without a console window or standard input:
  `%SystemRoot%\System32\tar.exe`, `/usr/bin/tar` or `/bin/tar`, the saved
  setup, `/usr/bin/open`. On unix `tar` runs with `PATH` set to
  `/usr/bin:/bin`, so that GNU tar finds the system's `gzip`. Nothing asks for
  administrator rights; a folder the
  user cannot write gets a message saying so, and the user installs by hand.
- **Windows setup (`nsis`).** The verified setup starts detached with `/P`
  (passive: a progress bar, no questions; it closes a running `wsf-app.exe`)
  and `/NS` (no shortcut the user removed comes back), plus `/R` (start the app
  again) only from an app started without arguments: `/R` cannot pass them,
  so an app started with `--home` or other options says that it does not come
  back by itself and to start it again with the same options. The setup runs
  after `wsf update` or the app has released both locks and exited: the
  home lock and the app lock do not cover it. Its own preinstall step
  (`NSIS_PREINSTALL`) stops the service again and waits until `wsf.exe` can
  be replaced; it does not stop an app or a `wsf service` started by hand
  while it copies.
  These flags were read in cargo-packager 0.11.8's template; the setup has not
  run as an update.
- **AppImage.** The file `APPIMAGE` names, which must be an existing regular
  file given by an absolute path. Every program started from an AppImage
  inherits its `APPIMAGE`, so it counts only when the running program lies
  under an absolute `APPDIR`, the folder the AppImage's runtime mounted it on;
  otherwise the install refuses and says to run Workstation Fabric from its own
  AppImage. The new file is written beside it as a new hidden file (whatever
  had that name, a link included, is removed first and never followed), gets
  the old file's permissions and is renamed over it.
- **macOS app (`app`, from the `.dmg` or the `.app.tar.gz`).** The bundle the
  program runs from (`<bundle>/Contents/MacOS/<program>`). The `.app.tar.gz`
  is unpacked with `tar --no-same-owner` into a new hidden folder beside the
  bundle, which must hold `Workstation Fabric.app/Contents/MacOS/wsf` and
  `wsf-app`; the new bundle takes the installed bundle's name, the old one is
  renamed aside, the new one renamed in, the old one deleted. A bundle in a
  folder the user cannot write (an `/Applications` owned by another
  administrator) gets the message above, never an administrator prompt.
  The release bundle carries the project's certificate, so the new bundle
  has the same designated requirement as the old one; whether macOS keeps the
  permission grants of the replaced bundle is unverified until the first
  update (D41, decision 8).
- **Archives (`archive`).** The folder holding the archive's marker (the
  program's folder, or for the app of the macOS archive the folder holding
  `Workstation Fabric.app`). The archive is unpacked with the system's `tar`
  and `--no-same-owner`, so the files belong to whoever runs it, into a new
  hidden folder inside that folder; its top folder
  `workstation-fabric-<version>-<target>/` must hold the target's programs and
  markers. Then for each of its entries, sorted: a `<name>.old` left by the
  last update is removed, the current `<name>` is renamed to `<name>.old`
  (Windows allows that for a running program) and the new one moved in. Any
  failure undoes the steps done, in reverse. Only the archive's own folder is
  updated: its name must still be the archive's top folder,
  `workstation-fabric-<version>-<target>` of any version (with the " 2" Finder
  adds when it unpacks beside an existing folder), checked before
  anything is downloaded and again before the swap. Files moved into a folder
  of another name, a shared one such as Downloads or `~/bin` for all the
  updater knows, are refused ("not the archive's own folder"), since an update
  would take over files of the same names there. Files a later release no
  longer ships stay in the folder. Windows cannot remove a `<name>.old` while a copy
  from before the last update still runs from it; the install then says to
  close every Workstation Fabric window and command and try again.
- **`.deb`.** Never installed by Workstation Fabric; apt and dpkg own it. The
  report and the app show the download address and
  `sudo apt install ./<file>.deb`, then quitting Workstation Fabric from its
  menu and opening it again.
- The hidden unpack folder is removed after the replacement and on every
  failure. Ending the process midway (Task Manager, `kill`, logging off) can
  still stop a replacement half done; the swap's `.old` entries then hold the
  previous version.

## Key storage

The device's Ed25519 private key (PKCS#8) lives in the OS credential store
where one is available (Phase 7, D64); `identity.crt`, the public
certificate whose hash is the device ID, stays a file in the node home.

### Where the key goes

- Windows: data protection (DPAPI), user scope, with
  `CRYPTPROTECT_UI_FORBIDDEN` and a fixed entropy string. The encrypted blob
  is `identity.key.dpapi` in the node home. Nothing global is written, not
  the Credential Manager either.
- macOS: the login keychain (the file-based one), a generic password of the
  service "Workstation Fabric" whose account is the device ID. Not the data
  protection keychain, which needs a team ID and a provisioning profile.
- Linux: the Secret Service (gnome-keyring, KWallet's ksecretd, oo7, KeePassXC)
  over the session bus, in the collection the `default` alias names, with the
  attributes `application=workstation-fabric` and `device=<ID>` and the label
  "Workstation Fabric device key". Available only when a provider owns or can
  start `org.freedesktop.secrets` and a default collection exists: wsf never
  creates a collection, since that asks for a new keyring password. A
  default alias that names gnome-keyring's `session` collection, which lives
  in memory until logout, counts as unavailable ("the default keyring is not
  saved to disk"). Development builds from before that rule could move a key
  there: such a home now stops with "cannot read the identity key"; reset
  it, or move the item into a saved keyring by hand (development installs
  only, no release did this).
- Elsewhere, and where the store is unavailable (a headless Linux machine, no
  provider, no default collection): `identity.key`, a file in the node home,
  as before. On macOS and Linux it has mode 0600; on Windows it inherits the
  ACL of `%LOCALAPPDATA%` (the user, SYSTEM and Administrators) and is not
  encrypted. The app's Diagnostics page and `wsf id` say where the key is and,
  for a file, why.
- Only `wsf run` and `wsf service` use a store. `WSF_KEY_STORE=file` keeps the
  key in its file; the tests that start `wsf` set it so that they never touch
  the store of whoever runs them.

### Moving an existing key

`identity.key.where` in the home, one line, says which store holds the key
(`dpapi`, `keychain`, `secret-service`), with ` pending` while the move is
not confirmed. It exists only for keys that went to a store. The move
happens at node start, under the home lock, over two starts, and keeps the
device ID, so every pairing stays:

1. A key in `identity.key` and a usable store: the key is put into the store,
   the marker says `<store> pending`, and this start still uses the file.
   On Linux the line also holds the boot ID (`<store> pending <boot ID>`).
2. The next start reads the key back; on Linux only once the boot ID
   changed, since a provider that never restarted may hold the key in
   memory only (until then the snapshot says the move finishes after a
   restart of the computer, and the file stays). A marker without a boot ID
   (written before it existed) is read back at the next start. Where the
   boot ID cannot be read, no move starts on Linux (the snapshot says why),
   and a move pending since a boot ID stays pending while it cannot be read.
   The same key: the marker loses `pending` and `identity.key` is deleted.
   Missing or different (a provider that accepts an item without keeping
   it): the key is given again, the marker stays pending, a warning is
   logged, the file stays.
3. A crash between the marker and the deletion leaves both; the next start
   deletes the file once the store's key equals it. A leftover file that does
   not parse or does not belong to `identity.crt` is ignored with a warning:
   the store's key counts, and the file goes once that key checks out.

A store that cannot be used at a step leaves the key in its file. `wsf id`
reads the key the same way but never moves or deletes anything.

### Lost, locked and unreadable keys

- The marker names a store without `pending` and no `identity.key` exists:
  the key must come from that store and belong to `identity.crt`.
- The store has no item for the device: the node refuses to start with "the
  identity key of this device is missing from the ...". The store cannot be
  read (provider gone, keyring locked and the unlock refused, a prompt not
  answered within 60 s, DPAPI cannot decrypt as this user): it refuses with
  "cannot read the identity key from the ...: <reason>". Both exit with
  code 3 and one line on standard error, which lands in `service.log`.
- wsf never makes a new identity on its own in either case. The app shows
  the line with "Try again" and "Make a new identity…", which asks first.
- A locked keychain or Secret Service collection is unlocked through the
  OS's own prompt. Each store call gives up after 60 s.

### `wsf identity reset`

`wsf identity reset --yes` deletes the store's item (errors only logged),
`identity.key`, `identity.key.dpapi`, `identity.key.where`, `identity.crt`
and `peers.json`; the next start makes a new identity. Every pairing named
the old identity, so every paired device must be paired again. It refuses
while a node holds the home lock; without `--yes` it says what it would
delete and does nothing. The app's "Make a new identity…" runs it.

It finds the store's item by the device ID in `identity.crt`, so the item
stays behind when the certificate is already gone or when it runs with
`WSF_KEY_STORE=file`; delete it by hand then (Keychain Access, Seahorse,
`secret-tool clear application workstation-fabric device <ID>`; the DPAPI
blob is in the home and goes anyway). Two homes copied from one home whose
key had moved share one item, since the item is keyed by the device ID: a
reset in either deletes it for both, and the other then stops with "the
identity key of this device is missing". A copied home is the same device
to its peers anyway; reset one of them before using both.

### What each store protects against

- DPAPI encrypts the key for the Windows user: another user of the machine,
  or someone with a copy of the disk or the home and not the user's
  password, cannot decrypt it. Any program running as the user can: the
  entropy string is not secret and only keeps other DPAPI callers from
  decrypting the blob by accident. DPAPI survives the user's own password
  change; it is lost when an administrator resets a local account's
  password (a domain account recovers through the domain's backup key), and
  then the node refuses to start as above.
- The login keychain encrypts the key with the keychain password and lets
  only the program that added it read it without a prompt. Its access list
  follows the code signature: a build signed ad hoc gets the keychain prompt
  again after each rebuild; releases signed with the project's certificate
  keep one designated requirement. Whether "Always Allow" survives an update
  was not checked on a Mac.
- The Secret Service encrypts the key at rest with the keyring password.
  Unlocked, any program on the session bus can read it, as any program of
  the user could read the file.
- None of them stops malware running as the user while the keyring is
  unlocked.
- In memory: the bytes read from a store or from `identity.key` while the
  node loads them are wiped when dropped (`zeroize`), but the copy the node
  keeps for TLS (rustls' `PrivatePkcs8KeyDer`, and what rustls derives from
  it) lives unwiped for as long as the node runs and is not wiped when it
  stops. A process that can read the node's memory or a core dump of it gets
  the key.

### Backups

A backup of the node home alone no longer carries the key once it moved:
restoring the home on another machine or user account ends in the "missing"
or "cannot read" error, and a new identity. The DPAPI blob decrypts only for
the same user (on a roaming profile, on other machines too); a keychain or
keyring travels with the user's own backups. Pairing again is the way back.

### Older releases

A release from before the move (0.1.1 and earlier) knows only
`identity.key`: on a home whose key moved it refuses to start, since it
finds `identity.crt` without its key, and never makes a new identity there.
There is no command that exports the key back into a file, so going back to
such a release needs a new identity: run `wsf identity reset --yes` of the
newer release before going back (older releases lack it), then pair every
device again.

## Privacy

- No telemetry or analytics. Nothing is sent outside the local network,
  except an update check or download that you ask for: it goes to GitHub
  only, which sees your internet address and the installed version.
- No storage of keystrokes, screen content, camera pictures, audio, microphone data or
  clipboard history: the history of copies is in memory only and ends with the
  service, and the files of received clips are deleted with it. Audio frames live in memory for at most 2 s, in the
  listener's jitter buffer, and are never written anywhere.
- Logs contain device IDs, names and addresses, display modes, audio
  configurations and stream statistics, never pictures, sound, clipboard
  content, file contents, key material, pairing nonces or codes.

## Rules for later phases

- Separate device trust from permissions. A paired peer gets nothing beyond
  a session until the user grants a capability.
- Grant permissions per peer and per capability: send input, receive input,
  view displays, create virtual displays, send audio, receive audio,
  microphone, camera, clipboard, switch contexts (implemented in Phase 6, see
  "Contexts"), file transfer (implemented in Phase 7, see "File transfer"),
  automation actions.
- No arbitrary remote command execution. Automation actions are typed,
  inspectable, and individually authorized per machine.
- Show a visible indicator whenever input forwarding, screen capture,
  microphone or camera forwarding or clipboard sync is active, and while a file
  transfer runs (the tray dot, Phase 7).
- Respect OS permission systems. Never bypass secure input, UAC, protected
  content or anti-cheat, and never pass a lock or login screen without its
  password. Typing that password from a peer that the user allows to control the
  device is not a bypass. Where only the system may type it (Windows), an
  administrator has to install that on purpose, and it reaches nothing else on the
  secure desktop (D85).
- Run unprivileged. Isolate anything that needs elevation (drivers,
  installers) in a narrow component.
- An emergency local hotkey must restore local input regardless of network
  state, and losing a peer must release all keys and buttons it held
  (implemented in Phase 2a, see above).

## Reporting

Report security problems privately, never in a public issue.
The repository is public since 2026-12-18, with GitHub's private
vulnerability reporting on since the same day: use "Report a vulnerability"
under the repository's Security tab.
