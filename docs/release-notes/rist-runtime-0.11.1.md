# rist-runtime 0.11.1

_Released 2026-12-17._

This release adds the **RIST Main Profile** (VSF TR-06-2:2024) tunnel (#4542): the GRE header and packet, the VSF EtherType, Reduced Overhead packets, keep-alives with capability flags and the Future Nonce Announcement, all round-tripping every datagram of librist 0.2.18 captures; a sans-IO `tunnel::endpoint::Tunnel` that interoperates with `ristsender`/`ristreceiver` in both directions, clear and PSK; and `tunnel::psk` (feature `psk`), AES-128/256-CTR under a PBKDF2 key with the TR-06-2:2024 IV layout (the insecure 2020 layout and zero nonces are refused). Nonces come from the caller's `NonceSource`, a counter wrap without a fresh nonce refuses to send rather than reuse a keystream block, and a key only acts once it has decrypted traffic. The module documentation states what PSK, which has no authentication, cannot protect against. Bonding (TR-06-1 §5.4) is verified through the existing `arq::Receiver` on librist's redundant and load-share captures. All additive; a 0.x patch under the workspace policy.

## Changes in detail

### Added

- RIST Main Profile, VSF TR-06-2:2024 (#4542): the `tunnel` module with the GRE header and packet (§5.1, §7.1: `RV`, `H`, Key/Nonce, Sequence Number, reserved bits kept), the VSF EtherType and packet header (§5.2), Reduced Overhead packets in the VSF and legacy encapsulations and full datagrams (§5.3), the keep-alive with its capability flags (§5.6.3) and the Future Nonce Announcement (§7.6), all round-tripping every datagram of librist 0.2.18 captures.
- `tunnel::psk` (feature `psk`): PSK AES-128/256-CTR payload encryption under a PBKDF2-HMAC-SHA-256 key (§7.2, §7.3, Annex B vectors); the insecure TR-06-2:2020 IV layout and a zero nonce are refused. `PskDecryptor` holds the receiving side's keys under the caller's `PskLimits` (validated: no zero count or window): the first verified packet adopts a key when none is adopted; after that a new nonce's key is on trial, decrypting at once, its keep-alives counted once it has verified three packets in a row, its Disconnect honoured only once adopted (§5.6.5), and adopted once the adopted key has been quiet for 10 s; an unverified packet under a key not adopted is refused and costs a derivation or a unit of the same budget; unknown nonces and Future Nonce Announcements have separate budgets. The module documentation states what PSK, which has no authentication, cannot protect against.
- `tunnel::endpoint::Tunnel`: a sans-IO tunnel endpoint (startup burst, keep-alive interval and timeout of §5.6.2, disconnect of §5.6.5, discard rules of §5.1 and RFC 2784 §2.5), interoperating with `ristsender`/`ristreceiver` both ways, clear and PSK. With PSK every nonce, and the first sequence number unless given, is drawn from the caller's `NonceSource`; the key and the sequence counter are one value, so no key and counter block is used twice, and a wrap with no fresh nonce refuses every send (`Error::RekeyRequired`, `TunnelEvent::RekeyRequired`); §7.6 announcements come into use no sooner than a second later, at a rekey and at the wrap; §7.4 passphrase changes are atomic. A received packet acts only by the standing of the key that decrypted it, and only then counts as tunnel traffic.
- Bonding (TR-06-1 §5.4) through the existing `arq::Receiver`: the librist redundant and load-share captures merge back into the sender's sequence through it.
- `Error::InvalidField`, `Error::LimitExceeded` and `Error::RekeyRequired`.

---

Published from tag `rist-runtime-v0.11.1`.
