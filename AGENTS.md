# Working in this repository

Instructions for anyone, human or tool, who changes this repository.

## Branches

- All new work targets `development`, the only working branch. A fresh clone
  checks out `main` (the GitHub default), so run `git switch development`
  first. Commit finished, locally validated milestones to `development`,
  branch from it, and open pull requests against it, never against `main`.
- `main` is the GitHub default branch and holds released versions only.
  Never commit to it directly, never force-push it, and never merge
  `development` into it without an explicit approval of that specific
  release. See [docs/RELEASING.md](docs/RELEASING.md).
- Short-lived feature branches may branch from `development` and must merge
  back into it. No other long-lived branches.

## CI

GitHub Actions runs only when `main` receives a release. Do not add workflow
triggers for `development`, feature branches, pull requests, tags or
schedules. Validation during development is local.

## Local validation

Run before every significant commit:

```bash
scripts/check.sh
```

It runs `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, a
release build, `cargo deny check`, and checks with `cargo about` that
`THIRD_PARTY_LICENSES.md` matches `Cargo.lock` (regenerate and commit it with
any change to the lock, see [docs/RELEASING.md](docs/RELEASING.md)). Add `--with-ignored` to include tests
that need multicast or real network interfaces; on Windows the mDNS test
then triggers a firewall prompt the first time.

On Windows, `scripts/macos-typecheck/run.sh` type-checks and lints the
workspace for both macOS targets without a Mac (stand-in C compilers, no
linking). It proves the macOS code compiles as Rust, not that it builds or
works on a Mac.

Tests that touch real keyboard, mouse or cursor are ignored and also skip
unless `WSF_LIVE_INPUT_TESTS=1` is set. Never set it on a machine someone is
working on, and never run `wsf run --kvm` or the console `control` command
there. `wsf service`, and the app that starts it, hook the keyboard and mouse
by default on Windows and macOS: before starting either there, write
`{"kvm":false}` to `service.json` in the scratch home. Tests that use the GPU
or open a window over a monitor (names starting with `gpu_`) are ignored too
and need `WSF_LIVE_GPU_TESTS=1`; they take no input and no focus, but ask
whoever uses the machine first. Tests that capture
a real display or add a virtual one need `WSF_LIVE_DISPLAY_TESTS=1`: they
record what is on the screen and rearrange the desktop, so run them only on a
machine nobody is using. Tests that play or record sound through real devices
need `WSF_LIVE_AUDIO_TESTS=1`: they play a quiet tone and record what the
machine plays and its microphone, so ask whoever uses the machine first. Tests that
turn the camera on, or feed the OBS Virtual Camera, need `WSF_LIVE_CAMERA_TESTS=1`: they
store no picture, but light the camera for a few seconds and show test pictures in a
call that has the virtual camera open, so ask first there too.

On Linux, `scripts/linux-pipewire-test.sh` runs the PipeWire tests against
private daemons: one with generated pictures, one for sound with only a null
sink and no devices. It sets `WSF_PIPEWIRE_TESTS=1` itself and
touches neither the desktop nor its PipeWire. `WSF_PIPEWIRE_PREFIX` names a folder
with unpacked packages (`pipewire`, `wireplumber` and their libraries) if they are
not installed.

The identity key moves into the OS credential store only where `wsf` wires
one: tests use temporary homes and keep the key in a file, and tests that start
`wsf` set `WSF_KEY_STORE=file`. The macOS keychain test needs
`WSF_LIVE_KEYCHAIN_TESTS=1` and adds and removes an item of a test-only name in
the login keychain of whoever runs it. On Linux,
`scripts/linux-secret-service-test.sh` runs the Secret Service test against a
private session bus and gnome-keyring in a temporary folder
(`WSF_KEYRING_PREFIX` names unpacked packages); it touches neither the desktop
nor its keyring.

On Linux, `scripts/linux-wlroots-test.sh` runs the wlroots input, capture, window
placement, extra output and clipboard tests against a private headless sway, the
clipboard, the viewer's window, screen capture and (with openbox) placement against
a private X server without a screen and, with `WSF_KWIN_PREFIX`, placement
and the clipboard against a private headless KWin on its own session bus
(`WSF_SWAY_PREFIX`, `WSF_XVFB_PREFIX` and `WSF_KWIN_PREFIX` name unpacked packages).
The clipboard test replaces what is on the clipboard: never set
`WSF_CLIPBOARD_TESTS=1` on a desktop someone uses, nor `WSF_X11_TESTS=1`, whose
tests cover and record the screen. The script sets
`WSF_WLROOTS_TESTS=1`, `WSF_CLIPBOARD_TESTS=1`, `WSF_X11_TESTS=1` and `WSF_KWIN_TESTS=1` itself, unsets the session's display variables, gives each
compositor a runtime folder of its own and stops if the socket it would use is
outside that folder, so it never reaches the desktop's compositor (WSLg's
included).

## Dependencies

- Licenses must be permissive and allowed by [deny.toml](deny.toml). No GPL,
  LGPL or AGPL code in the product without a written approval recorded in
  [docs/DECISIONS.md](docs/DECISIONS.md).
- Prefer the standard library and crates already in the tree. Justify every
  new dependency in the commit message.
- No Electron, embedded browsers, JavaScript front ends, mandatory cloud
  services or LLM dependencies.

## Security rules

- Never commit keys, certificates, tokens, node home directories, captured
  input, video, audio or clipboard data, or diagnostic logs that may contain
  them.
- Never log key material, pairing nonces or pairing codes.
- Treat everything received from the network, including discovery data and
  device names, as untrusted.
- Never add code that bypasses OS security prompts, secure input, protected
  content or anti-cheat systems.

## Documentation

Keep these in step with the code, in the same commit:
[README.md](README.md), [CHANGELOG.md](CHANGELOG.md) and everything under
[docs/](docs/). [docs/PROGRESS.md](docs/PROGRESS.md) and
[docs/PLATFORM_SUPPORT.md](docs/PLATFORM_SUPPORT.md) use these validation
levels and never claim more than was observed:

1. Not started
2. Researched
3. Implemented
4. Compiled
5. Tested in simulation
6. Tested on real hardware
7. Fully validated

Compiling for a platform proves nothing about screen capture, encoding,
virtual displays or input injection on that platform.

## Texts of the app

- A text that a person reads in the app or in a notification goes through `tr!`, `trn!`
  or `msg!` of `crates/wsf-text`; its `src/lib.rs` has the rules. The command line and
  the logs stay in English.
- Add every new text to all files in `crates/wsf-text/texts`. The crate's test names
  what is missing and writes the list into the system's temporary folder.
- A text of the service that the app shows is listed in `crates/wsf-text/src/service.rs`.
  Change it in both places.

## Testing

- Integration tests bind `127.0.0.1` so they never trigger firewall prompts.
- Tests must be deterministic. Fix flakiness at its cause, never with sleeps
  or retries.
- Do not run destructive driver or OS integration tests on a primary
  workstation. Use a spare machine or a VM.

## Commits

Plain imperative subject lines, for example `Add QUIC session reconnection`.
No tool or assistant attribution in commits, branches or pull requests.
