# Security

Workstation Fabric moves keystrokes, screens, audio, microphone input and
clipboard contents between computers. A compromise means keylogging, screen
surveillance or remote control. Security is a product requirement, not a
feature.

This document covers what is implemented in Phase 1 and the model later
phases must follow. The pairing protocol has not been audited by a third
party.

## Assets

- Device identity keys (whoever holds one can impersonate the device).
- Trust relationships (which devices may connect).
- Live input, video, audio, microphone and clipboard streams (later phases).
- The ability to inject input or run actions on a peer (later phases).

## Trust boundaries

1. The local network. Untrusted. Anyone on it can send packets, advertise
   over mDNS, and attempt connections.
2. A paired peer. Authenticated, but trusted only for what the user granted.
   Pairing establishes identity, not permission. Later phases add per-peer,
   per-capability permissions.
3. Other local users and processes on the same computer. Protected by OS
   file permissions on the node home directory.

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

## Pairing caveats

- If a `PairDecision` message is lost (for example one computer crashes at
  that moment), one side can store the pairing while the other does not.
  Unpair and pair again to fix it.
- The pairing code proves the two screens show the same session. The user
  must actually compare both codes.

## Key storage

- `identity.key` holds the Ed25519 private key as a PKCS#8 file in the node
  home directory.
- On macOS and Linux the file is created with mode 0600.
- On Windows it inherits the ACL of `%LOCALAPPDATA%`, which grants the user,
  SYSTEM and Administrators. It is not encrypted at rest.
- Gap: the OS credential stores (Windows DPAPI or Credential Manager, macOS
  Keychain, Linux Secret Service) are not used yet. Moving the key there is
  planned before the first public release. Until then, anyone who can read
  the user's profile can copy the identity.

## Privacy

- No telemetry or analytics. Nothing is sent outside the local network.
- No storage of keystrokes, screen content, audio, microphone data or
  clipboard history.
- Logs contain device IDs, names and addresses, never key material, pairing
  nonces or codes.

## Rules for later phases

- Separate device trust from permissions. A paired peer gets nothing beyond
  a session until the user grants a capability.
- Grant permissions per peer and per capability: send input, receive input,
  view displays, create virtual displays, send audio, receive audio,
  microphone, clipboard, file transfer, automation actions.
- No arbitrary remote command execution. Automation actions are typed,
  inspectable, and individually authorized per machine.
- Show a visible indicator whenever input forwarding, screen capture,
  microphone forwarding or clipboard sync is active.
- Respect OS permission systems. Never bypass secure input, UAC or the
  secure desktop, login screens, protected content or anti-cheat.
- Run unprivileged. Isolate anything that needs elevation (drivers,
  installers) in a narrow component.
- An emergency local hotkey must restore local input regardless of network
  state, and losing a peer must release all keys and buttons it held.

## Reporting

This is a private repository. Report security problems to the owner
directly.
