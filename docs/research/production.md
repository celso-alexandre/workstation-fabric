# Production readiness: file transfer, key storage, Linux compositors, peripherals, signing

Research date: 2026-12-21. Scope: Phase 7 of [ROADMAP.md](../ROADMAP.md). The
decisions taken from this are D64 to D70 in [DECISIONS.md](../DECISIONS.md).
Nothing here was tested on hardware; the tests that ran are in
[PROGRESS.md](../PROGRESS.md).

## Conventions

- Sections 1 and 2: **Verified** statements carry a source tag like `[A12]`
  ("verified" means read at that address on 2026-12-21, source code on the
  default branch that day); **Inference:** and **Unverified:** mark the rest.
- Sections 3 to 5: **[V]** verified (read at the tagged address on
  2026-12-21), **[I]** inference from verified facts, **[U]** unverified
  (secondary source or not checked). Tags like `[B12]`.
- Tags resolve in the two source lists at the end. Quotations keep the
  source's own words.

## Summary

- **Receiving files** (section 1): of the tools read, only Mouse Without
  Borders and Syncthing write to a temporary name and rename; LocalSend,
  KDE Connect, Warpinator and Input Leap write in place, and Mouse Without
  Borders and Input Leap overwrite. Path traversal in received names is the
  repeated vulnerability (LocalSend CVE-2025-27142, Warpinator
  CVE-2022-42725 and CVE-2023-29380, Samsung Quick Share CVE-2024-49421,
  GSConnect in 2026). Windows marks downloads with a `Zone.Identifier`
  stream, macOS with `com.apple.quarantine`.
- **Key storage** (section 2): DPAPI survives a user's own password change
  but not an administrator's reset of a local account; the macOS data
  protection keychain needs a provisioning profile, so self-signed and ad
  hoc builds use the file-based keychain, whose access follows the code
  signature; the Secret Service may be missing (`ServiceUnknown`) or locked
  (a prompt). Comparable tools fall back to plain files.
- **Linux compositors** (section 3): the wlroots virtual pointer and
  keyboard work on sway, Hyprland, labwc, niri, river and Wayfire; the
  client must send modifier state itself. Hyprland 0.57 accepts only Lua in
  `dispatch`. KWin loads scripts over D-Bus from any client; GNOME has no
  way without an extension. InputCapture exists on Hyprland 0.56 and later,
  not on sway.
- **Peripherals** (section 4): media keys, extra buttons and horizontal
  scroll need no driver anywhere; virtual gamepads need a driver or a
  restricted entitlement on every OS; webcams and USB over IP need driver
  installs, a machine-wide COM registration or a paid Developer ID.
- **Signing** (section 5): SignPath Foundation is free but asks for public
  traction and declined two small projects in 2026; no certificate skips
  the first SmartScreen warning any more; Apple's Developer Program costs
  99 USD a year and its fee waiver excludes individuals.

---

## 1. Receiving files from a paired device

### 1.1 Summary

| Tool | Consent | Where files land | Name clash | Temp name + rename | Partial file on cancel |
|---|---|---|---|---|---|
| LocalSend (main, after v1.19.1) | Per transfer; quick-save mode `paired` (auto-accept from favorites) is the default value [A6][A7] | Setting `destination`, else a default folder [A5][A7] | `name (2).ext`, counting up [A2][A8] | No: writes the final path directly [A4] | Not found in the code read (Unverified) |
| KDE Connect | No prompt in the receive path (Inference from [A14]); trust is the pairing | `incoming_path`, default Downloads; `%1` = device name [A14] | `KFileUtils::suggestName` [A15] | No [A15] | Deleted on cancel and on a short file [A15] |
| Warpinator | `ask-for-send-permission`, default on [A21]; always asks if space is short [A25] | `receiving-folder`, default `Downloads/Warpinator` [A21][A22] | Ask, then delete the old top-level item before writing [A20][A23] | No (symlinks only) [A20] | Partial top-level file or folder removed [A20][A23] |
| Quick Share (Windows) | Accept prompt; same Google Account auto-accepts [A35] | `Downloads\Quick Share` [A35] | Unverified | Unverified | Unverified |
| AirDrop | Accept prompt; same Apple Account auto-accepts [A37][A38] | Mac: some items to Downloads, or an app such as Photos [A38] | Unverified | Unverified | Unverified |
| Mouse Without Borders | None beyond the shared key (Inference from [A39]) | `Desktop\MouseWithoutBorders\` for drag and drop [A40] | Overwrites (`File.Move(..., overwrite: true)`) [A40] | Yes: `.<guid>.partial`, `FileMode.CreateNew` [A41] | Staging file deleted [A41] |
| Input Leap | Off by default (`--enable-drag-drop`) [A44] | `--drop-dir` [A44] | Overwrites (opens with `ios::out`) [A42] | No [A42] | Unverified |
| Syncthing | Per folder share, not per file | The shared folder | Conflict copy `<name>.sync-conflict-<date>-<time>-<modifiedBy>.<ext>` [A52] | Yes: `~syncthing~<name>.tmp` (Windows), `.syncthing.<name>.tmp` [A55] | Temp removed on completion or after 24 h by default [A51] |

### 1.2 LocalSend

- Protocol v2: the sender POSTs `/api/localsend/v2/prepare-upload` with file entries (`id`, `fileName`, `size`, `fileType`, optional `sha256`, `preview`, `metadata`); the receiver "will decide if this request gets accepted, partially accepted or rejected". The response carries a `sessionId` and one token per accepted file. Codes: 204 nothing to transfer, 401 PIN required or wrong, 403 rejected, 409 blocked by another session, 429 too many requests [A1].
- Upload: `POST /api/localsend/v2/upload?sessionId&fileId&token`, binary body, "can be called in parallel"; the receiver must check `sha256` when given and answer 422 on mismatch. Cancel: the sender calls `POST /api/localsend/v2/cancel?sessionId=` [A1]. The receiver can also cancel; the app then cancels the session in its server and calls `.cancel` on the sender [A5].
- The protocol README says nothing about paths or folders in `fileName` [A1]. The implementation says "Protocol v2 lets a name carry directory components, for folder transfers" [A2].
- `sanitizeRelativeName`: splits the name into components; a `..` component or any root prefix (`/`, `C:\`) throws `'Path traversal detected'` ("refused outright rather than rewritten"); `.` and empty components are dropped; every remaining component goes through the file name sanitizer. A second check requires `p.isWithin(parentDirectory, dir)` before creating directories [A2].
- The sanitizer (Rust, `packages/core/src/util/filename.rs`): NFC-normalizes; replaces every control character and, on Windows, `< > : " / \ | ? *` with `_` (macOS: `/` and `:`; Linux: `/`); on Windows rules, replaces a trailing run of dots and spaces with `_`, and prefixes `_` to reserved stems `con prn aux nul com1-9 lpt1-9` compared case-insensitively before the first dot; truncates to 255 bytes on a character boundary; an empty result, `.` or `..` becomes `untitled` [A3].
- Inference: Rust's `char::is_control` covers only general category Cc, so bidi overrides (U+202E, category Cf) pass through; `COM0`, `LPT0`, `COM¹`-style superscript names [A57] and `CONIN$`/`CONOUT$` are not in the list. Because `:` is replaced on Windows, a name cannot address an alternate data stream.
- Name clashes: the destination path is probed with `FileSystemEntity.type(..., followLinks: false)`; the second candidate is `name (2).ext`, then `(3)`, keeping the extension's case and treating a leading dot as part of the name [A2][A8].
- Writing: the server opens the target with `File::create` ("created or truncated"), streams the body, fails if more bytes arrive than announced or if the total differs, truncates to the written size and then applies sender timestamps [A4]. No temporary name. A retry after a checksum mismatch reuses the same path and overwrites it [A2]. "Save to gallery" writes to a cache directory first and moves the file into the gallery, falling back to the destination folder [A2].
- Inference: the protocol has no permission or mode field [A1], so no executable bit travels; the README describes no size limit and no resume (no offset or range parameter).
- CVE-2025-27142 (GHSA-f7jp-p6j4-3522, High, published 2025-02-25): missing path sanitization in `prepare-upload`/`upload` let a nearby device write anywhere, e.g. the Windows startup folder or shell startup files; with Quick Save on, files were written "without explicit user interaction"; affects ≤ 1.16.1, fixed in 1.17.0 [A9]. The fix added the `p.isWithin` check and moved path computation inside the error handling [A10]. CVE-2025-54792 (CVSS 4.0 9.3): discovery let an attacker on the LAN impersonate devices and read or modify transfers, ≤ 1.16.1, fixed in 1.17.0 [A11]. CVE-2026-25154 (CVSS 6.1): the "Share via Link" web page built its file list HTML from server-supplied file data, ≤ 1.17.0 [A12].
- Releases: v1.19.1 published 2026-12-12 [A13]. Unverified: whether the `paired` quick-save default on main [A6][A7] is in that release.

### 1.3 KDE Connect (share plugin) and GSConnect

- Destination: config key `incoming_path`, default `QStandardPaths::DownloadLocation`; `%1` in the path is replaced by the device name; a failed `mkpath` only logs a warning [A14].
- Name handling: `cleanFilename` keeps the text after the last `/` (no backslash handling, no explicit `..` check); `getFileDestination` then rejects any path that does not start with `dir + "/"` and logs "Directory traversal detected" [A14]. A missing name becomes the current epoch milliseconds [A14].
- Clash: auto-rename via `KFileUtils::suggestName`; without auto-rename the job fails with "Filename already present" [A15].
- Writing: data goes straight to the final path; `doKill()` (cancel) calls `deleteDestinationFile()`; a file shorter than the announced size is deleted with an error; extra bytes beyond the announced size are kept [A15].
- Auto-open: the **sender** sets `open` in the packet; after a successful transfer the receiver calls `QDesktopServices::openUrl` on the file [A14]. No payload size check on receive [A14]. `lastModified` from the sender is applied [A14].
- Advisories: KDE's index lists no share-plugin or path-handling advisory for KDE Connect. The 2020 advisory is CVE-2020-26164, a denial of service by crafted packets (CPU, memory, connections) in kdeconnect ≤ 20.08.1, fixed in 20.08.2 [A16][A17]. Later KDE Connect advisories: device impersonation and authentication bypass (2025-11-28), fingerprint brute force by truncation, unpairing and info-change packets (2025-04-18), and malformed packets that crash the app or flood D-Bus (2026-10-30) [A16]. Unverified: CVE-2025-66270 for the 2025-11-28 issue; a Fedora note about "CVE-2026-110236", command execution through crafted folder names in KDE Connect 26.08.2 (could not read it).
- GSConnect (GNOME client of the same protocol): PR #2163, merged 2026-07-24 (GSConnect 73), fixed an authenticated path traversal: the save path was built from `packet.body.filename`, so `../` or an absolute path wrote outside the download folder, and the `open` flag "made this worse" by launching the file. The fix reduces the name to a basename; the Notification plugin's `payloadHash` cache name had the same bug [A18].

### 1.4 Warpinator (Linux Mint)

- Settings and defaults: `receiving-folder` empty means `Downloads/Warpinator` (home if that fails); `ask-for-send-permission` true; `no-overwrite` true; `keep-permissions` true; `preserve-timestamp` true; `minimum-free-space` 250 MB; ports 42000/42001; `group-code` default `Warpinator` [A21][A22]. Insufficient space always forces a permission prompt [A25].
- Receive path checks: each chunk's `relative_path` must start with one of the announced `top_dir_basenames`; `test_resolved_path_safety` resolves the joined path (following symlinks) and requires a strict child of the save folder [A20][A24]. Files are created with `Gio.FileCreateFlags.NONE` (fails if the name exists); an approved overwrite first deletes the existing top-level items [A20][A23]. If the transfer stops early, the current top-level file or folder is removed [A20][A23]. Symlinks are created under a temporary name and moved into place with `os.replace` [A20].
- Permissions: the sender's mode is applied with `chmod`, masked to `S_IRWXU|S_IRWXG|S_IRWXO`, so executable bits arrive and setuid, setgid and sticky do not [A20].
- CVE-2022-42725: "Warpinator through 1.2.14 allows access outside of an intended directory, as demonstrated by symbolic directory links" [A28]. The oss-security report on 1.2.13 showed `relative_path = "../.bashrc"` landing in `$HOME/.bashrc`; the overwrite-approval check ran before the paths were sent, so it did not help [A26].
- CVE-2023-29380: before 1.6.0, unvalidated `top_dir_basenames` were joined to the save path and deleted with `shutil.rmtree`/`os.remove`; `../` deleted the parent of the download folder, by default the home directory. Fixed in 1.6.0, which also added Bubblewrap or Landlock isolation [A27][A29].

### 1.5 Quick Share (Google, Windows and Android)

- Windows: received files go to a "Quick Share" folder in Downloads; the user selects Accept; transfers between devices on the same Google Account are accepted automatically; visibility Everyone, Contacts, Your devices, No one; folders can be sent [A35]. Unverified: "Everyone" being time-limited on Android.
- QuickShell (SafeBreach, DEF CON 32, August 2024): ten bugs. Files could be written without the accept step; a forced file with the same name as one the victim was downloading replaced it in Downloads; the code that stripped traversal strings was flawed, so a name beginning with "Downloads" escaped the folder (into the profile); a name with invalid UTF-8 crashed the app; a specially named file caused an endless open/close loop [A30].
- CVE-2024-38272: accept-dialog bypass on Windows, fixed in Quick Share 1.0.1724.0 [A31]. CVE-2024-10668, an auth bypass: the file in a FILE payload frame "is written to disk in the Downloads folder"; Quick Share "normally deletes unknown files", but two payload frames defeat that [A32]. CVE-2024-49421 (ZDI-25-229, Pwn2Own): path traversal in Samsung's Quick Share Agent allowing writes anywhere, fixed in the December 2024 Samsung update [A33][A34].

### 1.6 AirDrop

- Default "Contacts Only"; with "Everyone" the device answers without a contact match; the receiving user is asked to accept; the connection is TLS with iCloud identity certificates checked against Contacts [A36]. iPhone and iPad offer "Everyone for 10 Minutes"; Mac offers Contacts Only or Everyone [A37][A38].
- Same Apple Account: "the item is automatically accepted and saved"; on a Mac "some items are automatically saved in the Downloads folder", others can be opened in an app such as Photos [A37][A38].
- Unverified: whether AirDrop sets the quarantine attribute on received files, and its clash naming.

### 1.7 Mouse Without Borders (PowerToys)

- "Copy/Paste between machines only works with a single file and the size limit is 100MB"; drag and drop is single file only; folders and multiple files are unsupported ("zip them first") [A39]. Code: `MAX_CLIPBOARD_FILE_SIZE_CAN_BE_SENT = 100 * 1024 * 1024` [A40].
- A dropped file goes to `Environment.SpecialFolder.Desktop + "\\MouseWithoutBorders\\" + Path.GetFileName(fileName)`, created while impersonating the logged-on user, and the folder is then opened in Explorer; clipboard files go to the app's storage folder [A40].
- `ReceivedDestinationFile` writes to `.<guid>.partial` in the destination folder with `FileMode.CreateNew`, commits on completion, and deletes the staging file if disposed incomplete [A41]. Commit uses `File.Move(source, destination, overwrite: true)` [A40], so an existing file with the same name is replaced.
- No CVE for MWB file transfer was found (search only).

### 1.8 Input Leap, Barrier, Synergy, Deskflow

- Input Leap: `--enable-drag-drop` (ignored on Linux: "not supported on linux") and `--drop-dir <path>` [A44]. `DropHelper::writeToDir` writes only the first file of the list to `destination + separator + filename`, opened with `std::ios::out` (truncate) [A42]. `parseDragInfo` uses `/` as the separator if the data contains any `/`, else `\`, and takes the text after the last separator as the name [A43].
- Inference: on a Windows receiver, a file list containing a `/` anywhere leaves `\` inside names, so `..\` segments would survive; not tested. The whole file is held in one `std::string` before writing (memory use equals file size).
- Deskflow (the upstream Synergy now builds on): DDRG and DFTR messages are deprecated: "File drag and drop is no longer implemented." [A45]
- Barrier CVEs (all 2021-11-08): CVE-2021-42072 weak client identity checks; CVE-2021-42073 session entered by guessing a client label; CVE-2021-42074 segfault by rapid connections; CVE-2021-42075 file descriptor exhaustion; CVE-2021-42076 memory exhaustion "by sending long TCP messages"; fixed in 2.3.4 or 2.4.0 [A46][A47][A48][A49][A50].

### 1.9 Syncthing (name rules)

- `WindowsInvalidFilename` rejects `< > : " | ? *` and bytes 0x00 to 0x1F, any component ending in a space or a period, and reserved stems `CON PRN AUX NUL COM0-9 LPT0-9` before the first dot ("nul.txt.jpg is also disallowed"; COM0 and LPT0 added because Explorer rejects them) [A54]. Inference: Syncthing reports such names as errors rather than renaming, and the 3-or-4-byte length check skips superscript names like `COM¹`.
- Case: `caseSensitiveFS` defaults to false, which keeps checks that "detect and prevent case-only file name collisions" on Windows and macOS (since 1.9.0) [A53].
- Data: blocks are SHA-256 checked and written to a temporary copy [A52]; temp names are `~syncthing~<name>.tmp` on Windows and `.syncthing.<name>.tmp` elsewhere, or prefix + SHA-256 hex + `.tmp` when the name is too long [A55]; temp files are removed when the transfer completes or after 24 hours by default [A51]. Symlinks are synced (not on Windows) but never followed; on Windows only the read-only bit of permissions syncs [A51].
- CVE-2017-1000420: Syncthing ≤ 0.14.33 "symlink traversal resulting in arbitrary file overwrite" [A56].

### 1.10 Windows naming rules (Microsoft)

- Reserved characters `< > : " / \ | ? *`, NUL, and 1 to 31 "except for alternate data streams where these characters are allowed" [A57].
- Reserved names: `CON, PRN, AUX, NUL, COM1-COM9, COM¹, COM², COM³, LPT1-LPT9, LPT¹, LPT², LPT³`; also with any extension ("NUL.txt and NUL.tar.gz are both equivalent to NUL"); superscript digits count as digits [A57].
- "Do not end a file or directory name with a space or a period"; do not assume case sensitivity ("NTFS supports POSIX semantics for case sensitivity but this is not the default behavior") [A57].
- MAX_PATH is 260 characters; since Windows 10 1607, long paths need both `LongPathsEnabled=1` under `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem` and a `longPathAware` manifest; `\\?\` paths reach about 32,767 characters with components usually ≤ 255 (`lpMaximumComponentLength`); a created directory must leave room for an 8.3 name (MAX_PATH − 12); the file system does no Unicode normalization [A58]. Unverified: Rust's `std::fs` adds the `\\?\` prefix to long absolute paths on its own.
- Streams: the full name is `filename:stream name:stream type`, e.g. `myfile.dat:stream1:$DATA` [A59]. A received name containing `:` can therefore write a hidden stream on NTFS (Inference).

### 1.11 Mark of the Web and the Attachment Execution Service (Windows)

- Format: an NTFS stream `<file>:Zone.Identifier:$DATA` containing `[ZoneTransfer]` and `ZoneId=3` [A60]. Zones: 0 My Computer, 1 Local intranet, 2 Trusted sites, 3 Internet, 4 Restricted sites. Windows adds the mark by default only for Internet or Restricted files; it applies only on NTFS, not FAT32; Properties > Unblock or `Unblock-File` removes it [A64].
- Effect: Attachment Manager uses the mark to warn before opening, block automatic opening, or apply extra protection; Office opens such files in Protected View [A63]; Office blocks VBA macros for ZoneId 3 by default (since Current Channel 2206, July 2022) [A64]; SmartScreen checks marked executables; files inside ISO or VHD containers may not inherit the mark [A66]. Smart App Control (when enforced) blocks unknown unsigned code regardless [A65].
- API: `IAttachmentExecute` (XP SP2+) with `SetClientGuid`, `SetLocalPath`, `SetFileName`, `SetSource`, `SetReferrer`, `CheckPolicy`, `Prompt`, `Save`, `Execute` [A61]. `Save` must follow `SetLocalPath`; it "may run virus scanners or other trust services ... these services can delete or alter the file" and "may attach evidence ... in its NTFS alternate data stream" [A62]. Inference: writing the `Zone.Identifier` stream directly is the simpler route; `Save` also triggers the antivirus check.

### 1.12 Quarantine (macOS)

- `LSFileQuarantineEnabled` (Info.plist): "whether the files this app creates are quarantined by default" [A67]. Apple DTS: with the key set, a script the app writes and `chmod 755`s is stopped by a Gatekeeper alert when opened in Terminal; without it, it runs; setting quarantine per file through `quarantinePropertiesKey` "gives you more control" [A70].
- `URLResourceValues.quarantineProperties` holds the properties from `LSQuarantine.h`; setting nil removes them [A68]. Keys include `kLSQuarantineTypeKey` (`kLSQuarantineTypeWebDownload`, `kLSQuarantineTypeOtherDownload`) and `kLSQuarantineAgentNameKey`, which defaults to the process name [A69].
- The extended attribute is `com.apple.quarantine`; the downloading app sets it (opt-in); Gatekeeper checks it on first launch and asks the user; curl, USB drives and network shares may not set it; malware strips it with `xattr -d` [A72]. Gatekeeper asks before first opening downloaded apps and requires notarization; users override in Privacy & Security > Open Anyway [A71].
- Linux has no enforced equivalent (Inference). freedesktop proposes `user.xdg.origin.url` for downloaded files [A74].

### 1.13 Bidi tricks

- MITRE T1036.002: U+202E (RLO) makes `March 25 \u202Excod.scr` display as `March 25 rcs.docx`; preventive controls are hard; detect U+202E in names [A73]. Inference: strip or replace U+200E, U+200F, U+202A to U+202E and U+2066 to U+2069 in received names, and show the true extension in any prompt.

---

## 2. OS stores for a long-lived device key

### 2.1 Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`)

- "Typically, only a user with the same logon credential as the user who encrypted the data can decrypt the data", usually on the same computer; a roaming profile can decrypt elsewhere; a MAC guards integrity [A75].
- `CRYPTPROTECT_UI_FORBIDDEN`: if UI would be needed, the call fails with `ERROR_PASSWORD_RESTRICTION`. `CRYPTPROTECT_LOCAL_MACHINE` lets any user on the machine decrypt. `pOptionalEntropy` must be passed again on decrypt. The prompt structure flow "is deprecated and will be removed in April 2027" (page updated 2026-11-02) [A75].
- Mechanism (2001 Windows XP paper): a 512-bit MasterKey, protected by a key derived from the user's logon credential, lives in the profile; a session key is derived from the MasterKey, random data stored in the blob and the optional entropy; MasterKeys expire every three months and old ones are kept; any process of the same user can call DPAPI, and entropy only "increase[s] the difficulty" for other same-user apps [A76]. Unverified: the algorithms of current Windows (the paper describes 3DES, SHA-1, PBKDF2 at 4000 iterations).
- Password change by the user: DPAPI re-encrypts all MasterKeys and keeps a "Credential History" of old passwords [A76].
- Administrator reset of a local account: data "can no longer be decrypted"; Microsoft's own list of losses includes saved internet passwords and encrypted files; avoid resets, use a password reset disk [A78][A79]. Setting the last pre-reset password again restores access; Credential Manager is a DPAPI caller [A77].
- Domain accounts: MasterKeys are also encrypted to the domain's DPAPI backup key, generated once at domain creation with no supported rotation, so a reset user regains access [A79]. Roaming profiles work if the user is logged on to one computer at a time [A77].
- Unverified: behavior for Microsoft accounts after an online password reset, and inside OpenSSH sessions authenticated by key (no password in the logon session).

### 2.2 Windows Credential Manager (`CredWriteW`, `CRED_TYPE_GENERIC`)

- `CredentialBlobSize` ≤ `CRED_MAX_CREDENTIAL_BLOB_SIZE` (5*512 = 2560 bytes); generic `TargetName` ≤ 32767 characters; `CRED_TYPE_GENERIC` "will be stored securely" [A80]. An 83-byte key fits (Inference).
- Persistence: `CRED_PERSIST_SESSION` (this logon session), `CRED_PERSIST_LOCAL_MACHINE` (this computer), `CRED_PERSIST_ENTERPRISE` (also other computers via the roaming profile; local if none) [A80].
- Protected by DPAPI (Credential Manager calls it) [A77], so it shares DPAPI's reset behavior (Inference).
- Git Credential Manager: its `wincredman` store does not work over a network or SSH session; Remote Desktop is fine [A81].
- Who uses what: Git Credential Manager defaults to Credential Manager and offers a DPAPI file store (`%USERPROFILE%\.gcm\dpapi_store`) [A81]; Docker defaults to `wincred` [A116]; the `windows-native-keyring-store` crate (keyring ecosystem) uses generic credentials with **Enterprise** persistence by default [A82]; Tailscale can seal its state file with the TPM (opt-in on Windows since 1.92.5) [A117].

### 2.3 macOS keychain

- Two implementations: the file-based keychain and the data protection keychain. `SecItem` targets the file-based one unless `kSecUseDataProtectionKeychain` (or `kSecAttrSynchronizable`) is true. The file-based keychain "is on the road to deprecation" (`SecKeychainCreate` deprecated in the macOS 12 SDK). Apple recommends the data protection keychain [A83][A84].
- Data protection keychain: "only available in a user login context. You can't use it, for example, from a launchd daemon." Access groups come from entitlements that "must be authorized by a provisioning profile"; a command-line tool needs an app-like bundle to carry the profile [A83]. A missing entitlement gives `errSecMissingEntitlement` (-34018) [A86]. The keyring ecosystem's Apple store says apps "not code-signed by a provisioning profile (e.g., command-line apps)" must use its file-based `keychain` module; `protected` without a profile fails with -34018 [A95].
- Inference: ad hoc and self-signed builds cannot carry a provisioning profile, so they are limited to the file-based keychain. A Developer ID certificate plus a provisioning profile in an app bundle is needed for the data protection keychain.
- File-based keychain access control uses ACLs (`SecAccess`) [A83]. Code identity is the designated requirement (DR); "Ad hoc signed code ... has a DR but it's tied to that specific version of the code", so macOS repeats permission prompts after each rebuild [A85]. The keychain dialog offers Allow, Always Allow, Deny, and "Always Allow" "may not be available" when identity "cannot be securely established" [A89]. Inference: every ad hoc rebuild triggers the "wants to use your confidential information" prompt again; a stable self-signed certificate gives a stable DR (Unverified, test on a Mac).
- LaunchAgent and no UI: a LaunchAgent runs in the user's login context, so both keychains are reachable (Inference from [A83]). With no way to show UI, calls fail with `errSecInteractionNotAllowed` ("Interaction with the Security Server is not allowed") [A87]; `kSecUseAuthenticationUI` defaults to allow [A88]. Inference: a locked login keychain or an ACL prompt in a session with no window server yields that error.
- Reset and mismatch: "Resetting the default keychain deletes all the passwords saved in the keychain" and needs a logout; if the keychain password differs from the login password the keychain does not unlock at login, the user should enter the previous password, and otherwise "the keychain automatically resets" [A90]. After an administrator reset (Mojave-era article), Keychain Access "creates an empty login keychain" [A91]. Since macOS 26.4 a keychain file may depend on a "protected entropy file" in `/var/db/SystemKeys`, so copying the keychain file alone may not restore it [A83].
- `security-framework` 3.7.0 (2026-02-20, MIT OR Apache-2.0) [A94], module `passwords` [A92]:
  - `set_generic_password(service: &str, account: &str, password: &[u8]) -> Result<()>` creates or updates.
  - `get_generic_password(service, account) -> Result<Vec<u8>>` still exists but is `#[doc(hidden)]`; the documented reader is `generic_password(PasswordOptions) -> Result<Vec<u8>>`; missing items give `errSecItemNotFound`.
  - `delete_generic_password(service, account) -> Result<()>`, plus `set_generic_password_options` and `delete_generic_password_options`.
  - `PasswordOptions::new_generic_password`, `use_protected_keychain()` (sets `kSecUseDataProtectionKeychain`, needs feature `OSX_10_15` on macOS), `set_access_group`, `set_access_synchronized`, `set_access_control_options`, `set_label` [A93].

### 2.4 Linux Secret Service

- Specification "Secret Service 0.2 DRAFT", page dated 2026-11-20 [A96]. The service runs "in the user's login session"; lookup attributes are not secret and may be stored unencrypted [A119]. The spec pages read here do not name the bus name; the provider error in [A106] shows it is `org.freedesktop.secrets`.
- Sessions: `plain` "does no encryption whatsoever" and services should support it [A97]; `dh-ietf1024-sha256-aes128-cbc-pkcs7` uses 1024-bit DH (IETF Second Oakley Group), HKDF-SHA-256 with null salt to a 128-bit AES key, AES-CBC with PKCS#7 padding and a 16-byte IV per secret [A98]. Transfer encryption "is not envisioned to withstand man in the middle attacks"; it limits plaintext copies in memory and swap [A99].
- Locking: secrets of locked items cannot be read or changed; a service may unlock per item or per collection and per client or for all; clients "must not assume that an item is already unlocked" [A100]. Prompts: an operation returns a prompt object; the client calls `Prompt(window-id)`; `Completed` signals the result; dismissing cancels [A101]. Errors include `org.freedesktop.Secret.Error.IsLocked`, `NoSession`, `NoSuchObject` [A104].
- Default collection: `/org/freedesktop/secrets/aliases/default` [A102]; `CreateCollection` with an alias is race-free and returns the existing collection [A103].
- No bus or no provider: the session bus address comes from `DBUS_SESSION_BUS_ADDRESS` (or `autolaunch:`); the bus offers `NameHasOwner`, `ListActivatableNames` and `StartServiceByName` [A105]. Without a provider the call fails with `org.freedesktop.DBus.Error.ServiceUnknown: The name org.freedesktop.secrets was not provided by any .service files` [A106]. Git Credential Manager's notes: Secret Service needs a D-Bus session bus; creating or unlocking may need a graphical prompt; over SSH an already unlocked collection works if the same bus is reachable [A81].
- Providers: gnome-keyring; KWallet gained Secret Service support in kwallet-kf5 5.97.0 (Debian bug #910782 closed by that release) [A107]; in 2025 KWallet was split into `ksecretd` (Secret Service API) and a KWallet-API wrapper over it, with an experimental option to hand storage to KeePassXC, gnome-keyring or oo7 [A108]; Fedora 45 proposes oo7 as the default provider in place of GNOME Keyring, with automatic migration [A109]. oo7 (MIT) ships an `org.freedesktop.secrets` server, client library, `secret-tool` replacement, portal backend, PAM module and KWallet migration [A110]. Unverified: KeePassXC's support version (2.5.0 recalled); how gnome-keyring behaves after an administrator password reset.
- `oo7` crate 0.7.3 (2026-11-21) [A112]: async only; picks the D-Bus backend or a libsecret-compatible encrypted file backend "based on whether the application is sandboxed"; the sandboxed file key comes from the `org.freedesktop.portal.Secret` portal; `oo7::migrate` moves items into the file backend; features `tokio` (default), `async-std`, `native_crypto` (default), `openssl_crypto` [A111].
- `keyring` crate 4.2.0 (2026-08-29, MIT OR Apache-2.0): feature `v1` keeps the old cross-platform API; apps that choose stores should depend on `keyring-core` plus store crates [A113][A114].

### 2.5 Comparable tools

| Tool | Store | Fallback or note |
|---|---|---|
| GitHub CLI | "system credential store" | "fallback to writing the token to a plain text file"; `--insecure-storage` forces it [A115] |
| Docker | `credsStore`: `osxkeychain`, `wincred`, `pass`, then `secretservice` | Without a helper: base64 in `config.json` [A116] |
| Git Credential Manager | Windows `wincredman`, macOS `keychain`, Linux none by default | `dpapi`, `secretservice`, `gpg` (pass), `cache`, `plaintext` (700 dirs), `none` [A81] |
| Tailscale | macOS Keychain (App Store all versions; standalone since 1.86); Windows and Linux TPM | TPM default on in 1.90.2 to 1.92.4, opt-in since 1.92.5; without TPM 2.0 it fails to start; a reset TPM means re-registering the node [A117] |
| Syncthing | `cert.pem` + `key.pem` (ECDSA) in the config folder; they form the device ID [A118] | Plain files |
| KDE Connect | `privateKey.pem` + `certificate.pem` in its config folder, owner read/write permissions [A19] | Plain files |

### 2.6 What survives what

| Event | DPAPI blob / Credential Manager | macOS file-based keychain | Secret Service | Plain 0600 file |
|---|---|---|---|---|
| User changes own password | Survives [A76] | Survives (keychain password follows) [A90] | Unverified (gnome-keyring re-encrypts via PAM) | Survives |
| Admin resets password | Lost on local accounts [A78]; recovered on domain [A79] | New empty keychain; old one locked [A90][A91] | Unverified | Survives |
| Store locked, no UI | DPAPI has no lock while logged on (Inference) | `errSecInteractionNotAllowed` [A87] | `IsLocked`; unlock needs a prompt [A100][A101] | n/a |
| Store missing | n/a | n/a | `ServiceUnknown` [A106] | n/a |
| Profile copied to new PC | Roaming profile only [A75] | Needs entropy file since 26.4 [A83] | Provider-specific | Copies with the folder |

---

## 3. Linux input and window placement (wlroots and others)

### 3.1 `zwlr_virtual_pointer_manager_v1` (wlr-protocols)

- [V] Both interfaces are version 2. `zwlr_virtual_pointer_v1` requests: `motion(time, dx fixed, dy fixed)` ("in the global compositor space"), `motion_absolute(time, x uint, y uint, x_extent uint, y_extent uint)` ("x can range from 0 to x_extent"), `button(time, button, state)` (`wl_pointer.button_state`), `axis(time, axis, value fixed)`, `frame`, `axis_source(axis_source)`, `axis_stop(time, axis)`, `axis_discrete(time, axis, value fixed, discrete int)`, `destroy`. Errors: `invalid_axis`=0, `invalid_axis_source`=1. [B1]
- [V] Manager: `create_virtual_pointer(seat nullable)` (seat "is a suggestion"), `destroy`, and since v2 `create_virtual_pointer_with_output(seat nullable, output nullable)`: "the compositor should map the input device to the requested output". [B1]
- [V] Support per wayland.app: v2 in Sway 1.11, Hyprland 0.57.2, Labwc 0.20.2, niri 26.04, river 0.5.0, Wayfire 0.9.0, Cage, Jay, Mango, Mir 2.26, phoc, Qtile. Not in COSMIC 1.11.0, KWin 6.7, Mutter 51, Weston 15, GameScope, Treeland. [B3]
- [V] Sway maps a virtual pointer to `suggested_output` with `wlr_cursor_map_input_to_output` when the client used `create_virtual_pointer_with_output`. [B10]
- [V] wayvnc creates its pointer with `create_virtual_pointer_with_output` when available, sends `motion_absolute(x*INT32_MAX, y*INT32_MAX, INT32_MAX, INT32_MAX)` per output, buttons `BTN_LEFT/MIDDLE/RIGHT/BACK/FORWARD`, scroll as `axis_discrete(value=±15, discrete=±1)` on vertical and horizontal axes, then `frame`. [B34]
- [V] Hyprland fixes: 0.56.0 "fix wheel scroll events from virtual pointers being dropped (#15319)"; 0.57.0 "protocols/virtualPointer: fix axis check for protocol erroring (#16438)". [B15][B16]
- [I] Without an output, absolute coordinates map onto the whole layout bounding box, so per-monitor targeting needs v2 with an output (or relative motion). Hyprland < 0.56 can drop wheel events: gate on version.

### 3.2 `zwp_virtual_keyboard_manager_v1` (misc protocol, shipped in wlroots)

- [V] Version 1. `keymap(format, fd, size)` where `format` is `wl_keyboard.keymap_format` (`xkb_v1`=1); `key(time, key, state)` ("Keymap must be set before"); `modifiers(mods_depressed, mods_latched, mods_locked, group)` ("The client should use wl_keyboard.modifiers event to synchronize its internal state with seat state"); `destroy`. Errors: `no_keymap`=0, `invalid_keymap_format`=1; manager error `unauthorized`=0; `create_virtual_keyboard(seat, id)`: "If the compositor enables a keyboard to perform arbitrary actions, it should present an error when an untrusted client requests a new keyboard." [B2]
- [V] Support: Sway, Hyprland, COSMIC 1.11.0, niri, labwc, river, Wayfire, Cage, Jay, Mir, phoc, Qtile, Treeland; not KWin 6.7, Mutter 51, Weston, GameScope. [B4]
- [V] **Modifiers must be sent by the client on wlroots.** `virtual_keyboard_key()` builds `wlr_keyboard_key_event{ .update_state = false }`; `wlr_keyboard_notify_key()` only calls `xkb_state_update_key()` when `update_state` is true; the header comments the field "if backend doesn't update modifiers on its own". Modifier state changes only through `modifiers` → `wlr_keyboard_notify_modifiers()`. [B5][B6][B7]
- [V] Hyprland 0.57.2 behaves the same: the key handler emits key events; only the `modifiers` request emits a modifiers event. Device name is `hl-virtual-keyboard` or `hl-virtual-keyboard-<binary>` with `misc:name_vk_after_proc`; options `input:virtualkeyboard:share_states` and `release_pressed_on_close`. [B14]
- [V] Sway 1.12: virtual devices are not put in keyboard groups ("Virtual devices should not be grouped") and sway does not apply `xkb_layout` config to them; the client's keymap is used. [B11]
- [V] How tools do it:
  - lan-mouse (wlroots backend): binds `wl_seat` 7..8, waits for the `wl_keyboard.keymap` event, passes that fd unchanged to `zwp_virtual_keyboard_v1.keymap` ("TODO: use server side keymap"), tracks Shift/Ctrl/Alt/Super and Caps/Num/Scroll lock itself from key events using X modifier masks, and sends `modifiers` after each modifier key. Uses relative `motion`, `axis`+`axis_source(Continuous)` and `axis_discrete(value/8, value/120)`+`axis_source(Wheel)`. [B29]
  - wtype (v0.5, 2026-10-20): writes its own minimal XKB keymap (one keycode per needed keysym, `include "complete"` types/compat) to a temp file, uploads it with `WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1`, and calls `modifiers(mod_status & ~CAPS, 0, mod_status & CAPS, 0)` on every modifier press/release. [B32]
  - wayvnc (v0.10.2, 2026-09-25): compiles a keymap from `xkb_rule_names` (config `xkb_layout` etc.), keeps an `xkb_state`, runs `xkb_state_update_key`, serializes depressed/latched/locked mods and sends `modifiers` alongside `key`. [B33]
  - ydotool: uses uinput via the `ydotoold` daemon, which "requires access to /dev/uinput. This usually requires root permissions." Latest release v1.0.4 (2023-01-30). [B35]
  - Deskflow/Input Leap: Deskflow's Wayland support is libei + libportal only ("Linux requires libei 1.3+ and libportal 0.8+"); no wlroots protocol path. [B36]
- [V] lan-mouse README caveat: "Wlroots based compositors without libei support on the receiving end currently do not handle modifier events on the client side", so Ctrl/Shift/Alt/Super fail from senders not using the layer-shell backend. [B28]
- [I] Reusing the seat keymap from `wl_keyboard.keymap` works (lan-mouse ships it), but: (a) the keymap a client receives is that of the seat's currently active keyboard, so once the injected virtual keyboard types, the seat keymap becomes the injected one; take it once at start; (b) with multi-layout keymaps the active layout is the `group` argument of `modifiers`, which must mirror `wl_keyboard.modifiers` from the seat; (c) map from the sender's evdev keycodes, not keysyms, so the target's own layout applies. Send `modifiers` after every key that changes modifier or lock state (compute with xkbcommon `xkb_state_update_key` on the same keymap, as wayvnc does).

### 3.3 Access control

- [V] Sway 1.12 has no allow-list for these protocols; `is_privileged()` includes the virtual keyboard and virtual pointer globals, and `filter_global()` hides privileged globals only from clients that connected through a `wp_security_context_v1` (sandboxed clients). Unsandboxed clients get them. [B9]
- [V] Hyprland permissions (wiki updated 2026-12-19, Lua syntax): disabled by default, enable with `hl.config({ ecosystem = { enforce_permissions = true } })`; rules `hl.permission({ binary, type, mode })`, modes `allow`/`ask`/`deny`; config rules need a Hyprland restart. Types and defaults: `screencopy` ASK, `plugin` ASK, `keyboard` ALLOW ("Access to connecting a new keyboard. Regex of the device name"; "Why deny? Rubber duckies, malicious virtual/USB keyboards"), `cursorpos` ASK, `input-capture` ASK. [B12] Source enum: SCREENCOPY, PLUGIN, KEYBOARD, CURSOR_POS, INPUT_CAPTURE; there is no virtual-pointer type. [B13]
- [I] On Hyprland with permissions enforced and a final `.*` deny keyboard rule, the injected virtual keyboard (`hl-virtual-keyboard-<binary>` when `misc:name_vk_after_proc` is on) needs an allow rule; the virtual pointer is never gated. Document the rule for users.

### 3.4 Input capture on wlroots

- [V] xdg-desktop-portal-hyprland v1.4.0 (2026-07-18) "Implement Input Capture Desktop Portal" (#268). [B25] Hyprland 0.56.0 (2026-07-20) "input-capture: impl protocol (#7919)" and "input-capture: permission type not in lua config"; 0.57.0 (2026-10-28) "implement the session destroy request (#16204)" and "don't leak the eis fd (#16453)". Dispatcher `release_input_capture()` exists. [B15][B16][B21]
- [I] InputCapture on Hyprland needs Hyprland ≥ 0.56.0 and xdph ≥ 1.4.0; prefer ≥ 0.57.0 (session destroy). With `enforce_permissions`, the `input-capture` type defaults to ASK.
- [V] xdg-desktop-portal-wlr: InputCapture PR #359 is open, mergeable state "dirty" (needs rebase), last updated 2026-10-28; design: invisible layer-shell surface + pointer constraints + keyboard shortcuts inhibitor + libei; a maintainer noted code style problems; a tester reported the barrier not activating on Sway. RemoteDesktop keyboard PR #325 open (rebase requested 2026-12-17), pointer part split into #422. Latest release v0.9.0 (2026-11-12). [B26][B27]
- [I] On Sway, labwc, niri, river, Wayfire there is no InputCapture portal today; a layer-shell capture is the only option.
- [V] lan-mouse layer-shell capture: `zwlr_layer_shell_v1` surface sized to an edge, `set_exclusive_zone(-1)`, `KeyboardInteractivity::Exclusive` while captured, `zwp_pointer_constraints_v1.lock_pointer(..., Lifetime::Persistent)`, `zwp_relative_pointer_manager_v1`, `zwp_keyboard_shortcuts_inhibit_manager_v1.inhibit_shortcuts`. [B30] Wayfire needs the `shortcuts-inhibit` plugin. [B28]
- [V] Open lan-mouse issues on that path include: panic on Hyprland "wayland protocol violation from inhibit_shortcuts during rapid enter/leave" (#554, 2026-11-12), unusable touchpad sensitivity (#351), cannot hold several keys from niri/layer-shell to macOS (#365), edge bounce and lost keys with Hyprland input capture (#578 PR), return-barrier bounce (#569 PR). [B31]
- [V] keyboard-shortcuts-inhibit v1: compositor may keep combinations, may offer a user escape, and an inactive inhibitor cannot be reactivated by the client; supported by Sway, Hyprland, niri, Wayfire, COSMIC, KWin, Mutter; **not** by labwc 0.20.2, river 0.5.0, Cage, Jay, Mir, Weston. [B37] pointer-constraints v1: supported by all listed except Cage and Treeland. [B38] wlr-layer-shell: v5 Hyprland, niri, COSMIC, KWin; v4 Sway, labwc, river, Wayfire; absent in Mutter, Weston, Cage. [B39]
- [I] On labwc and river, layer-shell capture cannot stop compositor shortcuts; the emergency hotkey must avoid compositor bindings there.

### 3.5 Window placement: sway IPC

- [V] Socket path in `$SWAYSOCK` (also `$I3SOCK`, or `sway --get-socketpath`). Message: `"i3-ipc"` (6 bytes) + payload length (u32, native byte order) + payload type (u32, native byte order) + payload; replies are JSON. Types: 0 RUN_COMMAND, 1 GET_WORKSPACES, 2 SUBSCRIBE, 3 GET_OUTPUTS, 4 GET_TREE, … 12 GET_BINDING_STATE. RUN_COMMAND replies with an array of `{success, error?, parse_error?}`. [B40]
- [V] GET_OUTPUTS: each output has `name`, `scale`, `current_mode{width,height,refresh}`, `rect{x,y,width,height}` ("bounds for the output"). GET_TREE nodes: `rect` ("absolute geometry … decorations excluded, borders included"), `window_rect` (relative to the node), `deco_rect`, and for windows `app_id` (null for XWayland) and `pid`. [B40]
- [V] Commands: `floating enable|disable|toggle`; `move [absolute] position <x> [px|ppt] <y> [px|ppt]` ("relative to the workspace"; with `absolute` "relative to all outputs", not with ppt); `move [container|window] [to] output <name-or-id>|current|up|right|down|left`; `resize set [width] <w> [px|ppt] [height] <h> [px|ppt]` (floating containers default to px); `fullscreen [enable|disable|toggle] [global]`. Criteria `[pid=1234]` ("Must be numeric"), `[app_id="regex"]`, `[con_id=…]`, `[shell=…]`; "Criteria is retained across commands separated by a `,`" but reset at `;`. [B41]
- [I] Example payload for type 0: `[pid=1234] floating enable, move to output DP-2, resize set 1280 720, move absolute position 2560 0`. Output `rect` and `move absolute position` use logical layout coordinates (scaled), so convert from pixels with `scale`.

### 3.6 Window placement: Hyprland IPC (changed in 0.55 to 0.57)

- [V] Request socket `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock`; event socket `.socket2.sock` (`EVENT>>DATA\n`). Requests are handled synchronously: "any unclosed connections will cause Hyprland to freeze until the five-second timeout"; open, write, read, close per request. [B19]
- [V] Request format `[flags]/command args`; flags parsed before `/`: `j` JSON, `r` refresh, `a` all, `c` include config, `f` follow. Batch: payload starts with `[[BATCH]]`, commands split on `;` (escape `\;` and `\\`), replies joined with `"\n\n\n"`. [B23]
- [V] Hyprland 0.55.0 (2026-05-09) moved configuration to Lua; the news post (2026-04-26) promised hyprlang for "1 - 2 releases starting from 0.55"; 0.57.0 (2026-10-28) "config: remove legacy config support (#15539)" and "ipc: refactor socket1 and socket2 (#15624)". Latest 0.57.2 (2026-11-09). [B17][B18][B16]
- [V] In 0.57.2, `dispatch` is Lua only: `dispatchRequest` wraps the argument as `return hl.dispatch(<arg>)`; old syntax gets the note "dispatch in lua is a shorthand for hl.dispatch(...), your syntax might need to be updated"; there is also `eval <lua>`. `clients` and `monitors` remain. [B24][B20]
- [V] Window dispatchers (namespace `hl.dsp.window`): `float({ window?, action? })`, `move({ window?, x, y, relative? })`, `move({ window?, monitor, follow? })`, `resize({ window?, x, y, relative? })`, `fullscreen({ window?, action?, mode?, layout_aware? })` (mode "maximized"/"fullscreen"), `fullscreen_state(...)`; focus via `hl.dsp.focus({ window })`. Window selectors: `pid:…`, `stableid:…`, `address:0x…`, regex `class:`/`title:`/`initialclass:`/`initialtitle:`/`tag:`. [B21][B22]
- [V] `j/clients` entries carry `address`, `at`, `size`, `workspace`, `floating`, `monitor`, `class`, `title`, `pid`, `xwayland`, `fullscreen`, `fullscreenClient`, `stableId`; `j/monitors` carry `id`, `name`, `width`/`height` (pixels), `x`/`y`, `scale`, reserved area. [B24]
- [I] 0.57+ request for one window: `[[BATCH]]dispatch hl.dsp.window.float({ window = "pid:1234", action = "set" });dispatch hl.dsp.window.move({ window = "pid:1234", x = 0, y = 0 });dispatch hl.dsp.window.resize({ window = "pid:1234", x = 1280, y = 720 })` (action value names `set`/`toggle`/`unset` per the fullscreen entry; check `float`). For 0.54 and older the legacy form `dispatch movewindowpixel exact X Y,pid:N` / `resizewindowpixel` / `setfloating` applies; for 0.55 and 0.56 it depends on whether the user's config is `.conf` or `.lua`. Detect with `j/version`, prefer `stableid:`/`address:` over `pid:` when a process has several windows, and keep Lua strings escaped (`;` and `\` in batches).

### 3.7 Window placement: KWin scripting over D-Bus

- [V] `org.kde.KWin` object `/Scripting`, interface `org.kde.kwin.Scripting`: `int loadScript(QString filePath, QString pluginName = "")`, `loadDeclarativeScript`, `bool isScriptLoaded(pluginName)`, `bool unloadScript(pluginName)`, `start()`. Each script registers `/Scripting/Script<id>` (exported adaptor) with `run()`; `run()` called over D-Bus gets a delayed reply. No caller check appears in `scripting.cpp` (KWin master). [B43][B44]
- [V] JS API (Plasma 6): global `workspace`; `workspace.windowList()` (QtScript wrapper), `stackingOrder`, `screens`, `activeScreen`, `activeWindow`, `screenAt(pos)`, `sendClientToScreen(window, output)`, `clientArea(option, output, desktop)`; Window `pid` (since 5.20), `frameGeometry` (writable, `moveResize`), `fullScreen` (writable), `output`, `resourceClass`, `desktopFileName`, `setMaximize(vertically, horizontally, restore?)`; `callDBus(service, path, interface, method, …)` and `print()`. In master `screens` is `QList<KWin::LogicalOutput *>` (the 6.0 page says `KWin::Output`). [B42][B45][B46]
- [V] kdotool (v0.3.0, 2026-09-09; Plasma 6 only) works this way: generates a script, loads it, runs it, deletes it, over KWin's D-Bus interface. [B47]
- [I] Any process on the session bus can load scripts; KWin does not restrict it. Results come back through `callDBus` to a bus name the caller owns, or via `print` in the journal. Use `pid` plus `resourceClass` to pick the window, set `frameGeometry` in logical coordinates, `unloadScript` afterwards.

### 3.8 GNOME

- [V] `org.gnome.Shell.Eval` runs only when `global.context.unsafe_mode` is true (gnome-shell commit 2021-06-17), otherwise returns `[false, '']`. [B48]
- [I] No supported way to place another app's window on GNOME Wayland without a Shell extension; Mutter has no window-management IPC and xdg-toplevel gives clients no global position. Confirmed absence, not a found API.

### 3.9 uinput since 2026-06

- [V] CVE-2026-50292 (published 2026-06-04): "In libinput before 1.30.4 and 1.31.x before 1.31.3, libinput-device-group unescaped phys output can inject udev properties leading to arbitrary root code execution." Red Hat: "A local attacker with access to /dev/uinput can inject arbitrary udev properties"; rated Moderate "since /dev/uinput permissions are restricted to root by default"; mitigation "Restrict access to /dev/uinput to trusted users only." [B49][B50] Already in input.md 3.6.
- [V] Earlier 2026 context: Valve closed steam-devices issue #71 (uinput `uaccess` rule enables sandbox escape) as "not planned" on 2026-01-01; the rule is `KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"`. [B51][B56] Fedora Workstation removed steam-devices from its default package set on 2025-03-18 for the same reason. [B52] CVE-2026-31667 (2026-04-24) is a uinput force-feedback lock-order fix, not an access issue. [B53]
- [U] Nothing newer than the June advisory turned up (one search, no hits).
- [V] Access patterns: `uaccess` udev tag (steam-devices; logind ACL for the active seat user) [B56]; a root daemon (input-remapper's `input-remapper-service`, started by systemd or `sudo`) [B54]; ydotool's `ydotoold` daemon run as root or a user with uinput access [B35].

---

## 4. Extra peripherals without a driver of the project's own, signing, or third-party drivers

### 4.1 Virtual gamepads

- [V] Windows: ViGEmBus (kernel-mode driver emulating Xbox 360 and DualShock 4) is archived and "THIS PROJECT HAS BEEN RETIRED"; last release v1.22.0 (2023-11-02). [B57]
- [V] Windows `Windows.UI.Input.Preview.Injection.InputInjector` has `InitializeGamepadInjection`/`InjectGamepadInput` (since 1709), pen and touch too, and requires the restricted capability `inputInjectionBrokered` in a package manifest. [B58]
- [U] Whether InputInjector gamepads work from a desktop app and are visible to XInput/GameInput consumers is undocumented; no source found. Treat as unavailable until tested.
- [V] macOS: `com.apple.developer.hid.virtual.device` (macOS 10.15+) gates virtual HID. Apple DTS (2026-03): "Both DriverKit and Core HID require restricted entitlements"; Core HID has no development variant yet; "the entitlement requirement is intentional"; the only alternatives are disabling SIP/AMFI or CGEventTap keyboard/mouse. `GCVirtualController` is iOS/iPadOS/Catalyst only. `HIDVirtualDevice` (Core HID) is macOS 15+. [B60][B61][B62][B64]
- [I] Linux without uinput/uhid: no virtual gamepad (libei, RemoteDesktop and wlroots protocols have no gamepad device).

### 4.2 Reading gamepads

- [V] GameInput v4 removed `SetFocusPolicy`; background input uses `IGameInput::EnableBackgroundInput`. [B59]
- [V] macOS `GCController.shouldMonitorBackgroundEvents` (macOS 11.3+), default false: input from a controller is not forwarded while the app is in the background. [B63]
- [V] Linux: systemd tags `SUBSYSTEM=="input", ENV{ID_INPUT_JOYSTICK}=="?*"` with `uaccess`, so the seat user can open joystick evdev nodes. [B55]
- [I] All three work without drivers. Forwarding a gamepad still needs a virtual gamepad on the target, which 2.1 rules out.

### 4.3 Media and consumer-control keys

- [V] Windows virtual-key codes: `VK_VOLUME_MUTE` 0xAD, `VK_VOLUME_DOWN` 0xAE, `VK_VOLUME_UP` 0xAF, `VK_MEDIA_NEXT_TRACK` 0xB0, `VK_MEDIA_PREV_TRACK` 0xB1, `VK_MEDIA_STOP` 0xB2, `VK_MEDIA_PLAY_PAUSE` 0xB3. [B65] No brightness VK exists in that table.
- [V] macOS: Hammerspoon builds `[NSEvent otherEventWithType:NSEventTypeSystemDefined … modifierFlags:(down ? NX_KEYDOWN : NX_KEYUP) … subtype:NX_SUBTYPE_AUX_CONTROL_BUTTONS data1:(keyVal << 16 | (down ? NX_KEYDOWN : NX_KEYUP) << 8) data2:-1]` with `NX_KEYTYPE_PLAY/NEXT/PREVIOUS/SOUND_UP/SOUND_DOWN/MUTE/BRIGHTNESS_UP/BRIGHTNESS_DOWN/ILLUMINATION_*` and posts `.CGEvent` with `CGEventPost(kCGSessionEventTap, …)`. [B67]
- [I] Posting system-defined events uses the same post-event permission (Accessibility) as other CGEvents. Capture: a CGEventTap whose mask includes `NX_SYSDEFINED` (14) sees media keys; Input Monitoring covers listen-only taps.
- [V] Linux keycodes (xkeyboard-config evdev): `KEY_MUTE` 113, `KEY_VOLUMEDOWN` 114, `KEY_VOLUMEUP` 115, `KEY_NEXTSONG` 163, `KEY_PLAYPAUSE` 164, `KEY_PREVIOUSSONG` 165 (XKB codes +8). [B68]
- [I] Linux injection: EI keyboard, RemoteDesktop `NotifyKeyboardKeycode`, and a wlroots virtual keyboard whose keymap is the seat's evdev-based keymap all carry these keycodes; compositors and their media-key daemons see them like a physical key. X11: XTest with the keycode for `XF86AudioPlay` etc. Brightness (`KEY_BRIGHTNESSUP` 225/`DOWN` 224) reaches the desktop's handler the same way, but is a property of the target's display.
- [U] Windows capture: whether `WH_KEYBOARD_LL` sees `VK_MEDIA_*` from all keyboards (consumer-page HID devices vs keyboard-page) is untested; Raw Input on usage page 0x0C is the fallback. Linux InputCapture delivers keyboard keycodes, so media keys should arrive, untested.

### 4.4 Extra mouse buttons and horizontal scroll

- [V] Windows `MOUSEINPUT`: `XBUTTON1` 0x0001, `XBUTTON2` 0x0002 in `mouseData` with `MOUSEEVENTF_XDOWN/XUP`; `MOUSEEVENTF_HWHEEL` with `mouseData` positive = right, one click = `WHEEL_DELTA` 120. [B66]
- [V] macOS: "Quartz supports up to 32 mouse buttons … Additional buttons are specified in USB order using the integers 3 to 31" (`CGMouseButton`); `CGEvent(scrollWheelEvent2Source:units:wheelCount:wheel1:wheel2:wheel3:)` (macOS 10.13+) has a second wheel. [B75][B76]
- [V] Linux: RemoteDesktop has `NotifyPointerButton`, `NotifyPointerAxis`, `NotifyPointerAxisDiscrete`; libei has `BUTTON` and `SCROLL` capabilities; wlr virtual pointer `button` + `axis` on `wl_pointer.axis` horizontal. [B70][B69][B1]
- [I] Back/forward: macOS buttons 3/4; Linux `BTN_SIDE`/`BTN_EXTRA` (what physical mice send; wayvnc's `BTN_BACK`/`BTN_FORWARD` choice may not map in every toolkit). No driver needed anywhere.

### 4.5 Pen and touch injection

- [V] Windows: `CreateSyntheticPointerDevice(pointerType, maxCount, mode)`, type `PT_TOUCH` or `PT_PEN`; `maxCount` ≤ `MAX_TOUCH_COUNT` (256) for touch, exactly 1 for pen; `InjectSyntheticPointerInput(device, POINTER_TYPE_INFO*, count)`, coordinates relative to the virtual screen's top left; Windows 10 1809+, desktop apps only. [B71][B72][B73]
- [V] macOS: `CGEventField.tabletEventPointPressure` (0.0–1.0), `mouseEventSubtype`, `CGEventType.tabletProximity`. [B74] [I] Tablet data rides on mouse events; only apps that read tablet fields get pressure/tilt. No touch input on macOS.
- [V] libei releases: latest tag 1.6.0 (2026-05-15) adds `EI_DEVICE_CAP_TEXT`; `main` has `EI_DEVICE_CAP_GESTURES` and `EI_DEVICE_CAP_STYLUS` marked "@since 1.7" (unreleased). `EI_DEVICE_CAP_TOUCH` exists. RemoteDesktop device type `4`: TOUCHSCREEN, with `NotifyTouchDown/Motion/Up`; no pen type. [B69][B70]
- [I] Linux pen injection needs libei 1.7 plus compositor support, not available today. Touch works through EI/RemoteDesktop on GNOME and KDE; the wlroots protocols have no virtual touch device.

### 4.6 Virtual webcams

- [V] Windows `MFCreateVirtualCamera(type, lifetime, access, friendlyName, sourceId, categories, count, out)`: Windows build 22000+; only `MFVirtualCameraType_SoftwareCameraSource`; `MFVirtualCameraLifetime_Session` (removed when the object is disposed) or `_System` (persists across reboots); `MFVirtualCameraAccess_AllUsers` requires administrator, `_CurrentUser` does not; `sourceId` is the CLSID of a custom media source; Windows appends "Windows Virtual Camera" to the name; subject to camera privacy settings (`E_ACCESSDENIED`). [B77]
- [V] Microsoft's sample registers the media-source DLL under `HKLM\software\classes\CLSID\{…}\InProcServer32` through an MSI; the source is loaded in the FrameServerMonitor and FrameServer services. [B78]
- [I] Windows virtual camera needs no kernel driver, but needs an in-process COM DLL registered machine-wide (admin install) and loaded into a system service; the project's administrator installer could register it. [U] Whether FrameServer refuses unsigned DLLs: not documented in the pages read.
- [V] macOS Camera Extensions (CMIOExtension, macOS 12.3+) are system extensions shipped in `Contents/Library/SystemExtensions` and activated with `OSSystemExtensionRequest`; the app must be in an Applications folder; extensions must be "distribute[d] … through the Mac App Store, or notarize[d]"; activation needs `com.apple.developer.system-extension.install`. [B79][B80][B81][B84]
- [I] A Camera Extension requires the paid Developer Program (Developer ID + notarization); impossible with the self-signed certificate.
- [V] Linux: a PipeWire stream with `media.class=Video/Source,media.role=Camera` (GStreamer `pipewiresink mode=provide`) gives a virtual camera in Firefox (a post on the Linux kernel mailing list, 2026-02-03); Chromium reported working in the same thread. [B82] [U] A forum comment says the Camera portal filters out software nodes (not checked). v4l2loopback is an out-of-tree kernel module (excluded by the constraints).

### 4.7 USB over IP

- [V] Windows: usbip-win2 (v0.9.8.1, 2026-09-27) is a UDE kernel driver plus filter driver, "WHLK certified (or attestation signed)", signing via the Open Source Codesigning Initiative; Windows 10 1903+. [B83]
- [I] Linux: in-kernel `usbip-host`/`vhci-hcd` but attach needs root (module load, sysfs). macOS: nothing in the box; would need a DriverKit extension with restricted entitlements. Excluded on all three.

### 4.8 Conclusion [I]

| Feature | Windows 11 | macOS (Apple silicon) | Linux Wayland, no uinput |
|---|---|---|---|
| Media/volume keys | Yes (SendInput VK) | Yes (system-defined CGEvent, Accessibility) | Yes (EI, RemoteDesktop, wlr virtual keyboard) |
| Back/forward, horizontal scroll | Yes | Yes | Yes |
| Touch | Yes (1809+) | n/a | GNOME/KDE only (EI, portal) |
| Pen | Yes (1809+, 1 contact) | Partial (tablet fields) | No (libei 1.7 unreleased) |
| Read gamepads | Yes | Yes | Yes (uaccess) |
| Virtual gamepad | No (ViGEm retired; InputInjector untested) | No (restricted entitlement) | No |
| Virtual webcam | Yes, no driver, admin install of a COM DLL | No without paid Developer ID | PipeWire node for apps reading PipeWire; portal unclear |
| USB/IP | No | No | No |

---

## 5. Code signing and notarization

### 5.1 SignPath Foundation

- [V] Conditions (signpath.org/terms): no malware/PUP; OSI-approved license "without commercial dual-licensing"; no proprietary components (system libraries allowed); actively maintained; "already be released in the form that should be signed"; functionality described on the download page. [B85]
- [V] Certificate is issued to SignPath Foundation: "SignPath Foundation is the publisher of the OSS project"; violations allow pausing the subscription and revoking the certificate "effective immediately or retroactively". [B85]
- [V] Rules: sign only your own project and binaries built from your source; unsigned upstream binaries may be bundled in signed installers; no hacking tools; software sending user data elsewhere needs a privacy policy shown at install with an opt-out; "must not modify the user's system configuration without proper warnings"; must provide uninstallation. [B85]
- [V] Team: MFA on SignPath and GitHub for all members; roles Authors, Reviewers (each change by non-committers reviewed), Approvers ("each signing request must be approved"); "Every release needs manual approval for signing"; binaries "built from source code in a verifiable way". [B85]
- [V] Website/README: section or link titled "Code signing policy" on the home page and download/release pages, containing "Free code signing provided by SignPath.io, certificate by SignPath Foundation", team roles with members, and a privacy statement (or the stock sentence "This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it"). Artifact configuration must enforce product name = project name and one product version per build. [B85]
- [V] Reputation: "For executable programs that may be downloaded and executed based on our signature, we require a certain verifiable reputation"; "We're under no obligation to accept your project, and there is no independent arbitration mechanism." [B85] Private key is generated and held in SignPath's HSM. [B86]
- [V] GitHub integration: `signpath/github-action-submit-signing-request@v3` with `api-token`, `organization-id`, `project-slug`, `signing-policy-slug`, optional `artifact-configuration-slug`, `github-artifact-id` (from `actions/upload-artifact` v4+), `wait-for-completion` (timeout default 600 s), `output-artifact-directory`, `parameters`. Checks: build performed by a GitHub workflow, origin metadata from GitHub, artifact stored as a workflow artifact, and "For OSS projects: All jobs of the GitHub workflow leading up to the signing request were executed on GitHub-hosted agents". Optional pipeline policies (`github-build-policies`: `disallow_reruns`, `runners.require_github_hosted`; `github-scm-policies`: ruleset constraints such as required PR approvals). [B88][B118]
- [V] Formats: `<pe-file>` (.exe, .dll, .sys …), `<msi-file>` (.msi/.msm/.msp), `<cab-file>`, `<catalog-file>`, `<appx-file>`, `<msix-file>`, `<powershell-file>`, `<nupkg-file>`, `<jar-file>`, `<rpm-file>`, `<deb-file>`, `<zip-file>`, Office macros, XML/JSON, OCI images. An NSIS or Inno setup .exe is a PE file. [B89]
- [V] The public project list has 388 entries (Flameshot, Git Extensions, Stellarium, "SunshineFoundation" fork …); none of Deskflow, Input Leap, LocalSend, Syncthing, KeePassXC, OBS, lan-mouse, RustDesk appear. [B87]
- [V] Reported outcomes in 2026: dictus-desktop applied 2026-08-16, was asked on 2026-09-16 for public references, rejected 2026-10-07 for lacking "established public visibility" (1,356 downloads, 24 stars were not enough); a paid SignPath subscription was offered. Docent was declined (reported 2026-06-04) for insufficient "external verification / public-traction signals", invited to reapply. [B90][B91]
- [I] Workstation Fabric (public since 2026-12-18, few external references) is likely to be declined now; apply once there are external mentions. Constraints fit the release process: signing runs only in the GitHub-hosted release workflow, with one manual approval per release. Windows would show publisher "SignPath Foundation", not the project.

### 5.2 Windows SmartScreen, Artifact Signing, alternatives

- [V] Microsoft (updated 2026-08-17): OV/EV signed files warn "unrecognized until reputation accumulates; verified publisher name is displayed"; unsigned files show "Windows protected your PC" and need "Run anyway", which enterprise policy can block; self-signed = unsigned. "EV certificates no longer bypass SmartScreen." Reputation "can take several weeks and hundreds of clean installs"; unsigned files restart from zero on every version; signed files can inherit certificate reputation; no manual submission for consumers. Smart App Control on Windows 11 "will block execution of unsigned files unless the file has a positive reputation". [B92]
- [V] Code signing options (updated 2026-11-10): EV bypass "was removed in 2024"; Azure Artifact Signing (formerly Trusted Signing) ≈ 9.99 USD/month, identity validation "a few business days", organizations in USA, Canada, EU, UK, **individuals only in USA and Canada**; OV 150–300 USD/year with HSM-stored keys since June 2023; Microsoft Store MSIX is free (Microsoft re-signs, no SmartScreen) with a free developer account, while Store MSI/EXE submissions must be signed by the publisher. [B93]
- [U] The exact 2024 date (often cited as March, or the EV OID removal in August 2024) is not given on the Microsoft pages read.
- [V] Certum "Open Source Code Signing in the Cloud": 49 EUR, SimplySign cloud key (phone app for access codes), certificate holds natural-person data prefixed with "Open Source Developer". [B94] [U] Unattended CI signing with SimplySign is unclear (interactive mobile codes).

### 5.3 Apple

- [V] Developer Program 99 USD/year. Fee waiver only for a legal entity that is a nonprofit, accredited educational institution or government entity, "Not be an individual, sole proprietor, or single-person business", no paid apps or digital sales. [B95]
- [V] Notarization requires a Developer ID certificate (not ad hoc or development), Hardened Runtime, secure timestamp, no `get-task-allow`, macOS 10.9+ SDK; altool stopped 2023-11-01. [B96]
- [V] `notarytool` accepts UDIF disk images, signed flat packages and ZIP archives (not .app directly; use `ditto -c -k --keepParent`); auth by `--apple-id/--team-id/--password` (app-specific password, 2FA required on the account), a `--keychain-profile` from `notarytool store-credentials`, or an App Store Connect API key (the notary REST API uses the same JWT key). `stapler staple` works on apps, bundles, disk images and flat packages; "you can't staple to [a ZIP] directly … run stapler against each item … then create a new ZIP"; standalone binaries cannot be stapled; limit 75 notarizations/day; typically under an hour. [B97][B98]
- [I] For `.app.tar.gz`: zip the signed .app, notarize, staple the .app, then tar it. For .dmg: notarize and staple the dmg (tickets are made for nested items too). Stapling adds data inside the bundle, which the repo's `mac-sign` "exact contents" check must allow. [U] where exactly the ticket is stored.
- [V] Syncthing uses `xcrun notarytool submit -k AuthKey.p8 -d <key id> -i <issuer>` in GitHub Actions. [B111]
- [V] Hardened Runtime entitlements are only exceptions (`allow-jit`, `allow-unsigned-executable-memory`, `allow-dyld-environment-variables`, `disable-library-validation`, `disable-executable-page-protection`, `debugger`) and resource access (`device.audio-input`: "record audio using the built-in microphone and access audio input using Core Audio", camera, …). [B99][B100] `NSAudioCaptureUsageDescription` (macOS 14.2+) is the Info.plist string for system-audio capture with Core Audio taps. [B101]
- [I] Likely needs: no exception entitlements for screen capture, CGEventTap/CGEventPost (TCC grants: Screen Recording, Accessibility, Input Monitoring); `com.apple.security.device.audio-input` only if the app records the microphone; `NSAudioCaptureUsageDescription` for process taps. The AudioServerPlugIn is loaded by coreaudiod, not by the app, so its own signature matters: sign it with the same identity; Apple's plug-in doc only says to install into `/Library/Audio/Plug-Ins/HAL` and reboot [B108]. [V] "apps can load quarantined plug-ins … only if the plug-in is notarized" [B96]: install it without the quarantine attribute (a pkg or the project's own helper).
- [V] Gatekeeper: "In macOS Sequoia, users will no longer be able to Control-click to override Gatekeeper when opening software that isn't signed correctly or notarized. They'll need to visit System Settings > Privacy & Security" (2024-08-06). Current macOS 27 guide: Privacy & Security → Open → "Open Anyway", available "about an hour after you try to open the app", login password required, then the app is an exception. [B102][B103][B104]
- [V] Designated requirement (TN3127): "Ad hoc signed code … has a DR but it's tied to that specific version of the code … macOS can't track this authorization across versions"; Developer ID DR = `anchor apple generic` + Developer ID OIDs + `certificate leaf[subject.OU] = <Team ID>`. [B105] TN2206: for checks that use the DR, stability "does not depend on the nature of the certificate authority used … Self-signed identities and homemade certificate authorities (CA) work by default for this case." [B106]
- [I] TCC grants should persist across updates with the self-signed certificate (DR pins identifier + that certificate) and with Developer ID (DR pins Team ID, survives certificate renewal). Switching self-signed → Developer ID changes the DR: one re-grant of Screen Recording, Accessibility, Input Monitoring on every Mac.
- [U] Cap issue #1722 [B107] (closed 2026-04-09) claims Sequoia ScreenCaptureKit rejects grants for ad-hoc apps with no Team ID; their test used ad hoc, not a self-signed certificate. The project's first update between two self-signed releases is the real test (RELEASING.md already says so).

### 5.4 What comparable projects do

- [V] LocalSend: Windows exe/dll and MSIX helper signed with `azure/trusted-signing-action@v2` (the maintainer's Azure account); macOS with the maintainer's `Developer ID Application` certificate, `notarytool submit --apple-id … --password …`, `stapler staple` on the dmg. [B109][B110]
- [V] Syncthing: `azure/artifact-signing-action` v2.0.0 for Windows; macOS Developer ID from a p12 in a temporary keychain; notarization with an App Store Connect API key. [B111]
- [V] Sunshine (LizardByte): Azure Artifact Signing inputs in `ci-windows.yml`; macOS notarytool with an app-specific password and `Developer ID Application`. [B115][B116]
- [V] OBS: `notarytool store-credentials` + `submit … --keychain-profile` + `stapler staple` on the dmg. [B113] KeePassXC: release tool signs macOS with a chosen Developer ID identity and notarizes with `--keychain-profile`. [B112] Moonlight: signtool in its Windows bundle scripts (own certificate via `SIGNTOOL_PARAMS`). [B114] [U] Who signs OBS's and KeePassXC's Windows builds: not checked.
- [V] Deskflow: README "macOS reports unsigned apps as damaged … we do not use an Apple certificate for notarization. … `xattr -c Deskflow.app`"; CI has notarization steps that only run with secrets present; no Windows signing step found in `continuous-integration.yml`. [B36][B117]
- [V] lan-mouse: README tells macOS users to run `xattr -rd com.apple.quarantine "Lan Mouse.app"`. [B28] [U] Input Leap: README has no signing notes.

### 5.5 Comparison

| Option | Cost | Accounts needed | First open for a downloaded copy | macOS permission grants |
|---|---|---|---|---|
| Windows unsigned (today) | 0 | none | "Windows protected your PC" → Run anyway, every new version; Smart App Control blocks | n/a |
| SignPath Foundation | 0 | SignPath, GitHub with MFA, approver per release | "Unrecognized app", publisher "SignPath Foundation"; reputation carries across releases | n/a |
| Certum Open Source | 49 EUR/yr | Certum, ID documents, SimplySign phone app | "Unrecognized", publisher "Open Source Developer, <name>" | n/a |
| Azure Artifact Signing | ~9.99 USD/month | Azure subscription; individuals US/Canada only | "Unrecognized", publisher = validated identity | n/a |
| Microsoft Store MSIX | 0 | Store developer account | no SmartScreen | n/a |
| macOS self-signed (today) | 0 | none | "Not Opened" → Privacy & Security → Open Anyway + password (within ~1 h), or `xattr` | expected to persist across updates [I], unproven |
| macOS Developer ID + notarization | 99 USD/yr | Apple Developer Program (individual OK) | normal first-launch dialog | persist; one-time re-grant when switching from self-signed |

### 5.6 Recommendation [I]

1. Windows: add the "Code signing policy" section and privacy sentence now (cheap, needed later), apply to SignPath Foundation once the project has some independent mentions, and expect several weeks and possible rejection. Until then stay unsigned; Certum Open Source (49 EUR) is the fallback if the cloud key can be driven from CI; Artifact Signing only for an individual in the USA or Canada. No option removes the first SmartScreen prompt; signing changes it to "unrecognized" with a publisher name and lets reputation carry across versions.
2. macOS: keep the self-signed certificate and verify TCC persistence at the next update. Pay the 99 USD only when wanted for the normal first-launch dialog, a Camera Extension, or a Core HID gamepad (which also needs Apple's approval). If paying: Developer ID + `notarytool` with an App Store Connect API key in the release environment, notarize a zip of the .app and the dmg, staple both, and announce the one-time permission re-grant.
3. Do not count on the Apple fee waiver (individuals excluded) or EV certificates.

---

## 6. Recommendations for sections 1 and 2 (all Inference)

1. Receive into a configurable folder (default `Downloads/<app>`), write each file as `.<random>.partial` with create-new semantics in the target folder, check exact size (and hash), then rename without overwriting; delete the partial file on cancel, error or disconnect. MWB and Syncthing do this; LocalSend, KDE Connect and Warpinator write in place.
2. Treat names as untrusted per component: refuse `..`, roots and drive prefixes (LocalSend's rule); apply Windows rules on every OS (LocalSend `Universal`, Syncthing); replace Cc and the bidi controls; refuse or rename reserved stems including `COM0`, `LPT0`, superscripts, `CONIN$`, `CONOUT$`; replace `:` everywhere; NFC-normalize; cap 255 bytes per component; verify the final path stays inside the folder after joining; never follow or create symlinks.
3. Resolve clashes with ` (2)` numbering, probing without following links; never overwrite (Input Leap and MWB overwrite; Warpinator deletes).
4. Ask per transfer by default, show sender device, name (with bidi escaped) and size; allow "accept automatically from this device" as an explicit per-device option. Never let the sender ask to open the file (KDE Connect's `open` flag, GSConnect's bug).
5. Send no permission bits; create files 0644/0600 and folders 0755/0700 under the receiver's rules.
6. Mark received files: Windows `Zone.Identifier` with `ZoneId=3` (via `IAttachmentExecute::Save` for an antivirus pass, or written directly); macOS `quarantineProperties` per file (works for a binary without an Info.plist); Linux optionally `user.xdg.origin.url`.
7. Check free space and a configurable size limit at accept time; bound memory per transfer (Barrier CVE-2021-42076, Input Leap buffering).
8. Key on Windows: DPAPI user scope with `CRYPTPROTECT_UI_FORBIDDEN` into a file in the app's local data folder. Credential Manager adds nothing (also DPAPI) and some wrappers default to roaming `Enterprise` persistence.
9. Key on macOS: the data protection keychain needs Developer ID signing plus a provisioning profile in the app bundle. Until then use the file-based keychain only with a stable signing identity; with ad hoc builds, a 0600 file in `~/Library/Application Support` avoids a prompt per rebuild. Pick one per build type and record which.
10. Key on Linux: Secret Service (`default` alias) when `org.freedesktop.secrets` is owned or activatable, else a 0600 file under `$XDG_STATE_HOME` (Syncthing, KDE Connect, `gh` fallback). Store a marker of where the key lives.
11. Never generate a new identity because the store was locked, missing or refused access; only on a confirmed "not found" in the recorded store, and tell the user that paired devices must pair again. Report the store in use and its state in the app.

---

## 7. Open questions

- DPAPI for Microsoft accounts after an online reset, and from OpenSSH key-authenticated sessions.
- Whether a self-signed certificate keeps the keychain ACL valid across rebuilds; whether `LSFileQuarantineEnabled` covers files written by a helper binary inside the bundle.
- Whether LocalSend v1.19.1 ships the `paired` quick-save default and deletes partial files on cancel.
- Whether AirDrop and Quick Share set quarantine or MOTW on received files; their clash naming.
- Existence and content of "CVE-2026-110236" (KDE Connect folder names).
- Does `InjectGamepadInput` work from an unpackaged desktop app, and do XInput/GameInput see it?
- Does FrameServer load an unsigned media-source DLL registered in HKLM?
- Does macOS 27 keep Screen Recording grants across updates for a self-signed app (Cap's ad-hoc report)?
- Hyprland `float` dispatcher `action` values and whether 0.55/0.56 with a `.conf` config still accept legacy `dispatch` syntax: check on a machine.
- Does the xdg-desktop-portal Camera portal list a user PipeWire `Video/Source` node?

---

## Sources for sections 1 and 2

- [A1] https://raw.githubusercontent.com/localsend/protocol/main/README.md
- [A2] https://github.com/localsend/localsend/blob/main/packages/localsend_isolates/lib/src/task/server/file_saver.dart
- [A3] https://github.com/localsend/localsend/blob/main/packages/core/src/util/filename.rs
- [A4] https://github.com/localsend/localsend/blob/main/packages/core/src/http/server/common/save.rs
- [A5] https://github.com/localsend/localsend/blob/main/app/lib/provider/network/server/controller/receive_controller.dart
- [A6] https://github.com/localsend/localsend/blob/main/app/lib/model/persistence/quick_save_mode.dart
- [A7] https://github.com/localsend/localsend/blob/main/app/lib/provider/persistence_provider.dart
- [A8] https://github.com/localsend/localsend/blob/main/packages/localsend_isolates/lib/util/file_path_helper.dart
- [A9] https://github.com/localsend/localsend/security/advisories/GHSA-f7jp-p6j4-3522
- [A10] https://github.com/localsend/localsend/commit/e8635204ec782ded45bc7d698deb60f3c4105687
- [A11] https://osv.dev/vulnerability/CVE-2025-54792
- [A12] https://www.tenable.com/cve/CVE-2026-25154
- [A13] https://github.com/localsend/localsend/releases/latest
- [A14] https://invent.kde.org/network/kdeconnect-kde/-/raw/master/plugins/share/shareplugin.cpp
- [A15] https://invent.kde.org/network/kdeconnect-kde/-/raw/master/core/filetransferjob.cpp
- [A16] https://kde.org/info/security/
- [A17] https://kde.org/info/security/advisory-20201002-1.txt
- [A18] https://github.com/GSConnect/gnome-shell-extension-gsconnect/pull/2163
- [A19] https://invent.kde.org/network/kdeconnect-kde/-/raw/master/core/kdeconnectconfig.cpp
- [A20] https://github.com/linuxmint/warpinator/blob/master/src/transfers.py
- [A21] https://github.com/linuxmint/warpinator/blob/master/data/org.x.Warpinator.gschema.xml
- [A22] https://github.com/linuxmint/warpinator/blob/master/src/prefs.py
- [A23] https://github.com/linuxmint/warpinator/blob/master/src/remote.py
- [A24] https://github.com/linuxmint/warpinator/blob/master/src/util.py
- [A25] https://github.com/linuxmint/warpinator/blob/master/src/ops.py
- [A26] https://openwall.com/lists/oss-security/2022/10/24/1
- [A27] https://openwall.com/lists/oss-security/2023/04/26/1
- [A28] https://cveawg.mitre.org/api/cve/CVE-2022-42725
- [A29] https://cveawg.mitre.org/api/cve/CVE-2023-29380
- [A30] https://www.theregister.com/2024/08/10/google_quick_share_rce/
- [A31] https://cveawg.mitre.org/api/cve/CVE-2024-38272
- [A32] https://cveawg.mitre.org/api/cve/CVE-2024-10668
- [A33] https://zerodayinitiative.com/advisories/ZDI-25-229
- [A34] https://cveawg.mitre.org/api/cve/CVE-2024-49421
- [A35] https://support.google.com/android/answer/13801258?hl=en
- [A36] https://support.apple.com/guide/security/airdrop-security-sec2261183f4/web
- [A37] https://support.apple.com/en-us/102538
- [A38] https://support.apple.com/guide/mac-help/mh35868/mac
- [A39] https://learn.microsoft.com/en-us/windows/powertoys/mouse-without-borders
- [A40] https://github.com/microsoft/PowerToys/blob/main/src/modules/MouseWithoutBorders/App/Core/Clipboard.cs
- [A41] https://github.com/microsoft/PowerToys/blob/main/src/modules/MouseWithoutBorders/App/Core/ReceivedDestinationFile.cs
- [A42] https://github.com/input-leap/input-leap/blob/master/src/lib/inputleap/DropHelper.cpp
- [A43] https://github.com/input-leap/input-leap/blob/master/src/lib/inputleap/DragInformation.cpp
- [A44] https://github.com/input-leap/input-leap/blob/master/src/lib/inputleap/ArgParser.cpp
- [A45] https://deskflow.github.io/deskflow/group__protocol__files.html
- [A46] https://cveawg.mitre.org/api/cve/CVE-2021-42072
- [A47] https://cveawg.mitre.org/api/cve/CVE-2021-42073
- [A48] https://cveawg.mitre.org/api/cve/CVE-2021-42074
- [A49] https://cveawg.mitre.org/api/cve/CVE-2021-42075
- [A50] https://cveawg.mitre.org/api/cve/CVE-2021-42076
- [A51] https://docs.syncthing.net/users/faq.html
- [A52] https://docs.syncthing.net/users/syncing.html
- [A53] https://docs.syncthing.net/advanced/folder-caseSensitiveFS.html
- [A54] https://github.com/syncthing/syncthing/blob/main/lib/fs/util.go
- [A55] https://github.com/syncthing/syncthing/blob/main/lib/fs/tempname.go
- [A56] https://cveawg.mitre.org/api/cve/CVE-2017-1000420
- [A57] https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file
- [A58] https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation
- [A59] https://learn.microsoft.com/en-us/windows/win32/fileio/file-streams
- [A60] https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-fscc/6e3f7352-d11c-4d76-8c39-2516a9df36e8
- [A61] https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-iattachmentexecute
- [A62] https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-iattachmentexecute-save
- [A63] https://support.microsoft.com/en-us/topic/information-about-the-attachment-manager-in-microsoft-windows-c48a4dcd-8de5-2af5-ee9b-cd795ae42738
- [A64] https://learn.microsoft.com/en-us/microsoft-365-apps/security/internet-macros-blocked
- [A65] https://learn.microsoft.com/en-us/windows/apps/develop/smart-app-control/overview
- [A66] https://attack.mitre.org/techniques/T1553/005/
- [A67] https://developer.apple.com/documentation/bundleresources/information-property-list/lsfilequarantineenabled
- [A68] https://developer.apple.com/documentation/foundation/urlresourcevalues/quarantineproperties
- [A69] https://developer.apple.com/documentation/coreservices/klsquarantinetypekey
- [A70] https://developer.apple.com/forums/thread/725487
- [A71] https://support.apple.com/en-us/102445
- [A72] https://attack.mitre.org/techniques/T1553/001/
- [A73] https://attack.mitre.org/techniques/T1036/002/
- [A74] https://wiki.freedesktop.org/CommonExtendedAttributes/
- [A75] https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata
- [A76] https://learn.microsoft.com/en-us/previous-versions/ms995355(v=msdn.10)
- [A77] https://mskb.pkisolutions.com/kb/309408
- [A78] https://learn.microsoft.com/en-us/previous-versions/windows/it-pro/windows-server-2008-r2-and-2008/cc742463(v=ws.11)
- [A79] https://learn.microsoft.com/en-us/windows/win32/seccng/cng-dpapi-backup-keys-on-ad-domain-controllers
- [A80] https://learn.microsoft.com/en-us/windows/win32/api/wincred/ns-wincred-credentialw
- [A81] https://raw.githubusercontent.com/git-ecosystem/git-credential-manager/main/docs/credstores.md
- [A82] https://github.com/open-source-cooperative/windows-native-keyring-store/blob/main/src/lib.rs
- [A83] https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains
- [A84] https://developer.apple.com/documentation/security/ksecusedataprotectionkeychain
- [A85] https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements
- [A86] https://developer.apple.com/documentation/security/errsecmissingentitlement
- [A87] https://developer.apple.com/documentation/security/errsecinteractionnotallowed
- [A88] https://developer.apple.com/documentation/security/ksecuseauthenticationui
- [A89] https://support.apple.com/en-us/guide/keychain-access/kyca17141/11.0/mac/15.0
- [A90] https://support.apple.com/guide/keychain-access/kyca2429/mac
- [A91] https://support.apple.com/en-us/HT211672
- [A92] https://github.com/kornelski/rust-security-framework/blob/main/security-framework/src/passwords.rs
- [A93] https://github.com/kornelski/rust-security-framework/blob/main/security-framework/src/passwords_options.rs
- [A94] https://crates.io/crates/security-framework
- [A95] https://github.com/open-source-cooperative/apple-native-keyring-store
- [A96] https://specifications.freedesktop.org/secret-service/latest/
- [A97] https://specifications.freedesktop.org/secret-service/latest/ch07s02.html
- [A98] https://specifications.freedesktop.org/secret-service/latest/ch07s03.html
- [A99] https://specifications.freedesktop.org/secret-service/latest/transfer-secrets.html
- [A100] https://specifications.freedesktop.org/secret-service/latest/unlocking.html
- [A101] https://specifications.freedesktop.org/secret-service/latest/prompts.html
- [A102] https://specifications.freedesktop.org/secret-service/latest/object-paths.html
- [A103] https://specifications.freedesktop.org/secret-service/latest/aliases.html
- [A104] https://specifications.freedesktop.org/secret-service/latest/errors.html
- [A105] https://dbus.freedesktop.org/doc/dbus-specification.html
- [A106] https://bugs.archlinux.org/task/67062.html
- [A107] https://lists.debian.org/debian-qt-kde/2022/08/msg00376.html
- [A108] https://planet.kde.org/marco-martin-2025-04-14-towards-a-transition-from-kwallet-to-secret-service/
- [A109] https://fedoraproject.org/wiki/Changes/oo7_Secrets_Service_Provider
- [A110] https://github.com/linux-credentials/oo7
- [A111] https://docs.rs/oo7/latest/oo7/
- [A112] https://crates.io/crates/oo7
- [A113] https://docs.rs/keyring/latest/keyring/
- [A114] https://github.com/open-source-cooperative/keyring-rs
- [A115] https://cli.github.com/manual/gh_auth_login
- [A116] https://docs.docker.com/reference/cli/docker/login/
- [A117] https://tailscale.com/docs/features/secure-node-state-storage
- [A118] https://docs.syncthing.net/users/config.html
- [A119] https://specifications.freedesktop.org/secret-service/latest/ch01.html

## Sources for sections 3 to 5

- [B1] https://gitlab.freedesktop.org/wlroots/wlr-protocols/-/raw/master/unstable/wlr-virtual-pointer-unstable-v1.xml
- [B2] https://gitlab.freedesktop.org/wlroots/wlroots/-/raw/master/protocol/virtual-keyboard-unstable-v1.xml
- [B3] https://wayland.app/protocols/wlr-virtual-pointer-unstable-v1
- [B4] https://wayland.app/protocols/virtual-keyboard-unstable-v1
- [B5] https://gitlab.freedesktop.org/wlroots/wlroots/-/raw/master/types/wlr_virtual_keyboard_v1.c
- [B6] https://gitlab.freedesktop.org/wlroots/wlroots/-/raw/master/types/wlr_keyboard.c
- [B7] https://gitlab.freedesktop.org/wlroots/wlroots/-/raw/master/include/wlr/types/wlr_keyboard.h
- [B8] https://github.com/swaywm/sway/releases/tag/1.12
- [B9] https://github.com/swaywm/sway/blob/master/sway/server.c
- [B10] https://github.com/swaywm/sway/blob/master/sway/input/input-manager.c
- [B11] https://github.com/swaywm/sway/blob/1.12/sway/input/keyboard.c
- [B12] https://wiki.hypr.land/configuring/core/advanced-configuration/permissions/
- [B13] https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/managers/permissions/DynamicPermissionManager.hpp
- [B14] https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/protocols/VirtualKeyboard.cpp
- [B15] https://github.com/hyprwm/Hyprland/releases/tag/v0.56.0
- [B16] https://github.com/hyprwm/Hyprland/releases/tag/v0.57.0
- [B17] https://github.com/hyprwm/Hyprland/releases/tag/v0.55.0
- [B18] https://hypr.land/news/26_lua/
- [B19] https://wiki.hypr.land/ipc/
- [B20] https://wiki.hypr.land/configuring/core/advanced-configuration/using-hyprctl/
- [B21] https://wiki.hypr.land/configuring/core/dispatchers/
- [B22] https://wiki.hypr.land/configuring/selectors/
- [B23] https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/ipc/s1/S1.cpp
- [B24] https://github.com/hyprwm/Hyprland/blob/v0.57.2/src/ipc/s1/Commands.cpp
- [B25] https://github.com/hyprwm/xdg-desktop-portal-hyprland/releases/tag/v1.4.0
- [B26] https://github.com/emersion/xdg-desktop-portal-wlr/pull/359
- [B27] https://github.com/emersion/xdg-desktop-portal-wlr/pull/325
- [B28] https://github.com/feschber/lan-mouse/blob/main/README.md
- [B29] https://github.com/feschber/lan-mouse/blob/main/input-emulation/src/wlroots.rs
- [B30] https://github.com/feschber/lan-mouse/blob/main/input-capture/src/layer_shell.rs
- [B31] https://github.com/feschber/lan-mouse/issues?q=is%3Aopen+layer-shell (issues #351, #365, #554, #569, #578)
- [B32] https://github.com/atx/wtype/blob/master/main.c (release v0.5: https://github.com/atx/wtype/releases/tag/v0.5)
- [B33] https://github.com/any1/wayvnc/blob/master/src/keyboard.c (release v0.10.2: https://github.com/any1/wayvnc/releases/tag/v0.10.2)
- [B34] https://github.com/any1/wayvnc/blob/master/src/pointer.c and https://github.com/any1/wayvnc/blob/master/src/main.c
- [B35] https://github.com/ReimuNotMoe/ydotool/blob/master/README.md
- [B36] https://github.com/deskflow/deskflow/blob/master/.github/README.md
- [B37] https://wayland.app/protocols/keyboard-shortcuts-inhibit-unstable-v1
- [B38] https://wayland.app/protocols/pointer-constraints-unstable-v1
- [B39] https://wayland.app/protocols/wlr-layer-shell-unstable-v1
- [B40] https://github.com/swaywm/sway/blob/1.12/sway/sway-ipc.7.scd
- [B41] https://github.com/swaywm/sway/blob/1.12/sway/sway.5.scd
- [B42] https://develop.kde.org/docs/plasma/kwin/api/
- [B43] https://invent.kde.org/plasma/kwin/-/blob/master/src/scripting/scripting.h
- [B44] https://invent.kde.org/plasma/kwin/-/blob/master/src/scripting/scripting.cpp
- [B45] https://invent.kde.org/plasma/kwin/-/blob/master/src/scripting/workspace_wrapper.h
- [B46] https://invent.kde.org/plasma/kwin/-/blob/master/src/window.h
- [B47] https://github.com/jinliu/kdotool
- [B48] https://lists.gnome.org/archives/commits-list/2021-September/msg01051.html
- [B49] https://cveawg.mitre.org/api/cve/CVE-2026-50292
- [B50] https://access.redhat.com/security/cve/cve-2026-50292
- [B51] https://github.com/ValveSoftware/steam-devices/issues/71
- [B52] https://pagure.io/fedora-workstation/issue/473
- [B53] https://cveawg.mitre.org/api/cve/CVE-2026-31667
- [B54] https://github.com/sezanzeb/input-remapper/blob/main/readme/usage.md
- [B55] https://github.com/systemd/systemd/blob/main/rules.d/70-uaccess.rules.in
- [B56] https://github.com/ValveSoftware/steam-devices/blob/master/60-steam-input.rules
- [B57] https://github.com/nefarius/ViGEmBus
- [B58] https://learn.microsoft.com/en-us/uwp/api/windows.ui.input.preview.injection.inputinjector
- [B59] https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/input/gameinput/interfaces/igameinput/methods/igameinput_setfocuspolicy
- [B60] https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.hid.virtual.device
- [B61] https://developer.apple.com/forums/thread/820708
- [B62] https://developer.apple.com/documentation/corehid/hidvirtualdevice
- [B63] https://developer.apple.com/documentation/gamecontroller/gccontroller/shouldmonitorbackgroundevents
- [B64] https://developer.apple.com/documentation/gamecontroller/gcvirtualcontroller
- [B65] https://learn.microsoft.com/en-us/windows/win32/inputdev/virtual-key-codes
- [B66] https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-mouseinput
- [B67] https://github.com/Hammerspoon/hammerspoon/blob/master/extensions/eventtap/libeventtap_event.m
- [B68] https://gitlab.freedesktop.org/xkeyboard-config/xkeyboard-config/-/blob/master/keycodes/evdev
- [B69] https://gitlab.freedesktop.org/libinput/libei/-/blob/main/src/libei.h (tag 1.6.0: https://gitlab.freedesktop.org/libinput/libei/-/blob/1.6.0/src/libei.h)
- [B70] https://github.com/flatpak/xdg-desktop-portal/blob/main/data/org.freedesktop.portal.RemoteDesktop.xml
- [B71] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-createsyntheticpointerdevice
- [B72] https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-injectsyntheticpointerinput
- [B73] https://learn.microsoft.com/en-us/previous-versions/windows/desktop/input_touchinjection/constants
- [B74] https://developer.apple.com/documentation/coregraphics/cgeventfield/tableteventpointpressure and https://developer.apple.com/documentation/coregraphics/cgeventtype/tabletproximity
- [B75] https://developer.apple.com/documentation/coregraphics/cgmousebutton
- [B76] https://developer.apple.com/documentation/coregraphics/cgevent/init(scrollwheelevent2source:units:wheelcount:wheel1:wheel2:wheel3:)
- [B77] https://learn.microsoft.com/en-us/windows/win32/api/mfvirtualcamera/nf-mfvirtualcamera-mfcreatevirtualcamera
- [B78] https://github.com/microsoft/Windows-Camera/blob/master/Samples/VirtualCamera/README.md
- [B79] https://developer.apple.com/documentation/coremediaio/creating-a-camera-extension-with-core-media-i-o
- [B80] https://developer.apple.com/documentation/systemextensions
- [B81] https://developer.apple.com/documentation/systemextensions/installing-system-extensions-and-drivers
- [B82] https://lkml.iu.edu/2602.0/03466.html
- [B83] https://github.com/vadimgrn/usbip-win2
- [B84] https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.developer.system-extension.install
- [B85] https://signpath.org/terms
- [B86] https://signpath.org/
- [B87] https://signpath.org/projects
- [B88] https://docs.signpath.io/trusted-build-systems/github
- [B89] https://docs.signpath.io/artifact-configuration/reference
- [B90] https://github.com/getdictus/dictus-desktop/issues/38#issuecomment-6084270238
- [B91] https://github.com/Arsarneq/docent/issues/72#issuecomment-4620254348
- [B92] https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation
- [B93] https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options
- [B94] https://shop.certum.eu/open-source-code-signing-on-simplysign.html
- [B95] https://developer.apple.com/help/account/membership/fee-waivers/
- [B96] https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution
- [B97] https://developer.apple.com/documentation/security/customizing-the-notarization-workflow
- [B98] https://developer.apple.com/documentation/notaryapi/submitting-software-for-notarization-over-the-web
- [B99] https://developer.apple.com/documentation/security/hardened-runtime
- [B100] https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.device.audio-input
- [B101] https://developer.apple.com/documentation/bundleresources/information-property-list/nsaudiocaptureusagedescription
- [B102] https://developer.apple.com/news/?id=saqachfa
- [B103] https://support.apple.com/en-us/guide/mac-help/mh40617/mac
- [B104] https://support.apple.com/en-us/102445
- [B105] https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements
- [B106] https://developer.apple.com/library/archive/technotes/tn2206/_index.html
- [B107] https://github.com/CapSoftware/Cap/issues/1722
- [B108] https://developer.apple.com/documentation/coreaudio/creating-an-audio-server-driver-plug-in
- [B109] https://github.com/localsend/localsend/blob/main/.github/workflows/build_windows_exe.yml
- [B110] https://github.com/localsend/localsend/blob/main/support/scripts/compile_mac_dmg.sh
- [B111] https://github.com/syncthing/syncthing/blob/main/.github/workflows/build-syncthing.yaml
- [B112] https://github.com/keepassxreboot/keepassxc/blob/develop/release-tool.py
- [B113] https://github.com/obsproject/obs-studio/blob/master/.github/scripts/.package.zsh
- [B114] https://github.com/moonlight-stream/moonlight-qt/blob/master/scripts/generate-bundle.bat
- [B115] https://github.com/LizardByte/Sunshine/blob/master/.github/workflows/ci-windows.yml
- [B116] https://github.com/LizardByte/Sunshine/blob/master/.github/workflows/ci-macos.yml
- [B117] https://github.com/deskflow/deskflow/blob/master/.github/workflows/continuous-integration.yml
- [B118] https://github.com/SignPath/github-action-submit-signing-request
