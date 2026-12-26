# rist-runtime

[![crates.io](https://img.shields.io/crates/v/rist-runtime.svg)](https://crates.io/crates/rist-runtime)
[![docs.rs](https://docs.rs/rist-runtime/badge.svg)](https://docs.rs/rist-runtime)

RIST Simple Profile (VSF TR-06-1:2020) RTCP message codecs plus a sans-IO NACK-based ARQ engine, the RIST Main Profile (VSF TR-06-2:2024) GRE tunnel with Pre-Shared Key encryption.

The [crate-root guide](https://docs.rs/rist-runtime) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

## Install

```toml
[dependencies]
rist-runtime = "0.11"
```

## What it does / what it does not

**Does:** parse and build the RIST-specific RTCP messages that make retransmission work (Range NACK, RTT Echo, and the sender/receiver compound packets, with `rtp-packet`'s Generic NACK where RFC 4585 asks for it), and provide a small, clock-free ARQ state machine (`arq::Receiver`, `arq::Sender`) that decides *when* to request a retransmission and *which* buffered packets to resend. Every wire type round-trips byte-for-byte.

It also carries the Main Profile tunnel: the GRE header with the `RV`, `H`, Key/Nonce and Sequence Number fields, the VSF EtherType and its packet header, Reduced Overhead packets (VSF and legacy encapsulations), full datagrams, the keep-alive with its capability flags, the Future Nonce Announcement, PSK AES-128/256-CTR encryption under a PBKDF2 key with odd/even passphrases (feature `psk`), a sans-IO tunnel endpoint (`tunnel::endpoint::Tunnel`: startup burst, keep-alive interval, timeout, disconnect, discard rules, nonce rotation). Bonding (TR-06-1 §5.4, the `B` and `E` capabilities) is the ARQ receiver fed with every connection's packets: it already reorders, drops duplicate copies and asks for what no connection delivered.

**Does not:** open sockets, read a clock, build RTP media packets, DTLS (TR-06-2 §6), EAP-SRP authentication (§7.5, Annex D), the JSON IP-address negotiation and Reconnect exchange of the keep-alive (§5.6.4, §5.6.6), routing of full datagrams, GRE-level reordering across paths (§5.5), or null-packet deletion and extended sequence numbers (§8). The engines are driven by the caller, who passes the time and moves bytes. Use it with `rtp-packet` for the media packets and your own UDP sockets (for example `tokio`).

Typical users: a RIST sender/receiver built on `tokio` UDP, a RIST proxy or monitor, or a test harness replaying captured RTCP.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| VSF TR-06-1:2020, Simple Profile | RTT Echo request and response, bitmask NACK and range NACK, the sender and receiver compound packets (§5.2, §5.3.2) | both | The report rules are not checked (no report block in a sender report, one in a receiver report); the send interval and bandwidth limit (§5.2.1) are the caller's |
| VSF TR-06-1:2020, Simple Profile | Retransmission engine: when to ask for a packet and which buffered packets to resend (§5.3.3, §5.3.4; `arq::Receiver`, `arq::Sender`). The text leaves most of the timing open; it follows librist, and the `arq` module docs say which numbers are policy | client and server | The RTP header of a resent packet, with the low bit of the SSRC set, is the caller's; so is matching a NACK to its stream by SSRC, and spreading a burst of resent packets |
| VSF TR-06-1:2020, Simple Profile | Bonding (§5.4): packets of all connections go into one receive buffer, which reorders, drops duplicates and asks for what no connection delivered. Checked on librist's redundant and load-share captures | client | Sending RTCP on every connection, NACKs on any, and how a sender spreads packets are the caller's |
| VSF TR-06-2:2024, Main Profile | GRE header, VSF EtherType and packet header, Reduced Overhead and full-datagram packets, keep-alive with its capability flags, Future Nonce Announcement (§5.1 to §5.4, §5.6.3, §7.6) | both | The keep-alive JSON is kept as text (§5.6.4); the IP packet in a full datagram is kept as bytes; a GRE checksum is kept, not calculated or checked |
| VSF TR-06-2:2024, Main Profile | Tunnel endpoint: startup burst, keep-alive interval, timeout, disconnect, discard rules, nonce rotation (§5.6.2 to §5.6.5); checked against librist 0.2.18 captures and interop in both directions, clear and with a key | client and server | Sending full datagrams (they are received); the JSON address negotiation (§5.6.4) and Reconnect (§5.6.6); GRE-level reordering across paths (§5.5); null-packet deletion and extended sequence numbers (§8) |
| VSF TR-06-2:2024, Main Profile | Pre-shared key: AES-128 and AES-256 CTR with a PBKDF2 key, odd and even passphrases (§7.1 to §7.4, §7.6; RFC 8018 §5.2, RFC 3686 §2.1), feature `psk` | both | nothing; by design: only SHA-256 with 1024 iterations, and the insecure counter layout of the 2020 edition is refused and reported |
| IETF RFC 8086, RFC 2784, RFC 2890 | The GRE-over-UDP header layout that TR-06-2 uses | both | none known (not compared with the text) |

Not there at all: DTLS (TR-06-2 §6) and EAP-SRP authentication (§7.5, Annex D); the baseline port pairs and RTP framing of TR-06-1 §5.1 (the caller owns sockets and RTP).

Rules used: the RTP/RTCP packet types and Generic NACK (RFC 4585 §6.1, §6.2.1) come from `rtp-packet`; the padding bit (RFC 3550 §6.4.1) is checked and kept.

By design: no sockets and no clock; the caller passes the time and moves bytes.

## Features

| Feature | Default | Description |
|---|---|---|
| `std` | yes | Links the standard library. Without it the crate is `#![no_std]` and needs only `alloc`. |
| `psk` | no | TR-06-2 §7 Pre-Shared Key payload encryption (`tunnel::psk`, PSK settings on the tunnel endpoint). |

## Quick start

A loopback of the whole recovery path: a sender buffers four packets, the receiver misses two, asks for them with a Range NACK, and the sender answers.

```rust
use broadcast_core::{Parse, Serialize};
use core::time::Duration;
use rist_runtime::arq::{ArqConfig, Receiver, Sender};
use rist_runtime::RangeNack;

let ms = Duration::from_millis;

// Sender side: remember what was sent (packet count cap, not time).
let mut tx = Sender::new(64, ms(20));
for seq in 100u16..=103 {
    tx.on_sent(seq, u32::from(seq) * 90, &[seq as u8; 4]);
}

// Receiver side: 101 and 102 never arrive.
let mut rx = Receiver::new(ArqConfig::appendix_b_defaults());
rx.feed(100, ms(0));
rx.feed(103, ms(1));

// After the 70 ms reorder section the gap is a confirmed loss.
let mut due = Vec::new();
let mut now = 80;
while due.is_empty() && now < 2_000 {
    due = rx.tick(ms(now)).due;
    now += 10;
}
assert_eq!(due.len(), 1);
assert_eq!((due[0].start, due[0].additional), (101, 1));

// Put the request on the wire and parse it back at the sender.
let nack = RangeNack { ssrc_media: 0x1234_5678, ranges: due, padding: vec![] };
let wire = nack.try_to_bytes().unwrap();
let received = RangeNack::parse(&wire).unwrap();

let resent = tx.on_range_nack(&received, ms(now));
let seqs: Vec<u16> = resent.iter().map(|r| r.seq).collect();
assert_eq!(seqs, [101, 102]);
```

## What is implemented

- **Wire codecs** (`RangeNack`, `RttEcho`, and `rtp_packet::rtcp::GenericNack`): RIST range NACK (APP, name `RIST`, subtype 0, at most 16 ranges), RTT Echo request/response (APP subtype 2/3), and RFC 4585 §6.2.1 bitmask NACK (PT 205 FMT 1) from `rtp-packet`. Padding (`P` bit) is validated and preserved.
- **Compound packets** (`RistSenderCompound`, `RistReceiverCompound`): the §5.2.1 structure (sender: SR or empty RR + SDES CNAME + optional RTT Echo; receiver: RR + SDES CNAME + optional Generic/Range NACKs + optional RTT Echo). They are checked layouts over `rtp-packet`'s `RtcpPacket` values in wire order (each keeping its own padding); a sub-packet the crate does not type is `RtcpPacket::Unknown`, so a compound round-trips byte-identically. `RangeNack` and `RttEcho` are views of the APP packets that carry them.
- **`arq::Receiver`**: sequence tracking with 16-bit wraparound, two-stage (reorder then reassembly) loss detection, RTT-driven retry scheduling, give-up on retry exhaustion or buffer age, and `ranges_to_fci`/`seqs_to_fci` helpers to choose the range or bitmask wire form.
- **`arq::Sender`**: bounded retransmission lookup buffer, per-sequence rate limit, NACK-amplification cap (a 65 536-packet range expansion limit).
- **`arq::rtt`**: `RttEstimator` (8-sample EWMA in integer ticks, after librist) and `rtt_sample` from an RTT Echo response.
- **Main Profile tunnel** (`tunnel`): `GreHeader`/`GrePacket` keep every reserved bit and optional word; `TunnelPayload` reads the payload of each Protocol Type (`VsfPacket` with Reduced Overhead, keep-alive, Future Nonce and reserved subtypes; legacy `0x88B5`/`0x88B6`; full IPv4 datagrams; anything else, EAPoL included, as `Unsupported`). Every librist capture datagram re-serializes byte for byte.
- **PSK** (`tunnel::psk`, feature `psk`): `PskKey::derive` (Annex B vectors pass) holding the expanded AES key, and `PskDecryptor`, the receiving side's keys under the caller's `PskLimits`. A payload is *verified* when it decrypts to a VSF message of a defined subtype, or to a legacy keep-alive carrying the MAC address the same key decrypted before. With no key adopted, the first verified packet adopts its key (§5.6.2). With one adopted, a new nonce's key is on trial: it decrypts at once, its keep-alives count once it has verified three packets in a row with none under the adopted key between them, its Disconnect only once it is adopted, and it is adopted once the adopted key has verified nothing for 10 s (the longest keep-alive interval of §5.6.2). A packet that is not verified under a key not adopted is refused; its key is dropped, or, under a key already on trial, it costs a unit of the derivation budget when it could have been verified (a payload with nothing to check, such as legacy Reduced Overhead data, costs nothing and is refused). Announced nonces (§7.6) get up to two keys derived ahead, from a budget of their own. The TR-06-2:2020 IV layout (`RV = 000`) and a zero nonce are refused.
- **`tunnel::endpoint::Tunnel`**: the sans-IO endpoint, client or server, with `TunnelTimings::for_profile` and the caller's interval, timeout, startup burst and disconnect attempts. A PSK endpoint (`Tunnel::with_psk`) draws every nonce from the caller's `NonceSource` (a CSPRNG), keeps its key and sequence counter as one value and installs a key only for a nonce it has never drawn, so it never encrypts twice under one key and counter block; when the counter wraps and no fresh nonce can be drawn it refuses every send (`Error::RekeyRequired`, `TunnelEvent::RekeyRequired`). It keeps the §7.4 `B` bit, follows §7.6's announce-then-use order and lets a received packet act only by the standing of the key that decrypted it.

### What PSK does not protect

TR-06-2 §7 encrypts without authenticating (the note closing §7.3: no origin authentication, "susceptible to replay and data injection attacks"), and AES-CTR is malleable. This crate cannot change that:

- Whoever is on the path can drop, delay, reorder, corrupt or repeat packets.
- Whoever can read the traffic and send to the receiver can replay recorded packets and alter known plaintext without the passphrase: inject data, forge a Disconnect (the `D` bit of a recorded keep-alive), or keep a dead tunnel looking alive.
- A replay of traffic recorded under an earlier nonce looks like a sender holding the passphrase: it can bring an idle server up, have its recorded keep-alives reported once three of its packets arrive with none of the peer's between them (a Disconnect is honoured only under the adopted key, §5.6.5, so only one recorded under the nonce the peer is using now closes the tunnel), and while it lasts it competes with the peer's next nonce for the one key on trial, which delays that nonce's adoption and, when the derivation budget is also spent, the decryption of its packets.
- A flood of packets or announcements under fresh nonces needs neither the passphrase nor sight of the traffic. It spends the derivation budget, so the first packets under a nonce the peer has not used before (at first contact, or after a rotation) are refused until one of them finds the budget open. The nonce in use is never affected.
- The same blind flood is also a guess at a verified payload: under 3 in 2^32 for each unit of the budget, so on the Server preset (8 a second) about one forged packet in six years of flooding. One such packet injects a datagram of noise; on an endpoint with no key adopted it adopts the attacker's key, the tunnel comes up, and unverified payloads under that key are then processed.
- Announcements are in the clear (§7.6), so anyone can send one. Two spoofed announcements displace the key prepared for the peer's, whose rotation then costs a derivation like an unannounced one, and `TunnelEvent::FutureNonceUnverified` may report an announcement that is not the peer's.
- A spoofed legacy keep-alive under a fresh nonce (accepted one time in eight) can displace a legacy-encapsulation peer's not-yet-verified key, delaying its start; blocking it would let a planted key lock the peer out.
- Two endpoints, or two runs of one, that share a passphrase and draw the same 31 random nonce bits share a key. The first sequence number is drawn too, which shortens the overlap.

What the crate does guarantee: one endpoint never uses a key and counter block twice, whatever the caller does and however the nonce generator fails; and a party without the passphrase cannot change which keys a receiver holds, bring a tunnel up or down, or keep it alive, except by a wrong key decrypting to a recognised message, and every attempt at that costs a unit of the derivation budget (at most `max_derivations + 1` attempts a window, under 3 in 2^32 each). Where authentication matters, use DTLS (§6, not implemented here) or protect the tunnel below it.

- **Constants** `RIST_APP_NAME`, `RIST_APP_NAME_U32` and the three `SUBTYPE_*` values are public; PT/FMT constants come from `rtp_packet::rtcp`. `name()` plus `Display` on the enums follows the workspace label convention.

## Design notes

- **Sans-IO and clock-free.** No sockets, no wall clock; the caller supplies `now: Duration` since an epoch it owns.
- **Round-trip invariant.** Every codec has a symmetric `Serialize`; unknown content is preserved, never dropped.
- **Errors.** `Error` is `#[non_exhaustive]` and carries context (`BufferTooShort`, `InvalidPaddingCount`, `PaddingBitSet`, ...).
- **Spec vs policy.** Where TR-06-1 leaves timing to the implementer, the code says so and cites librist (BSD-2-Clause, read directly) rather than presenting policy as spec.
- **`no_std` + `alloc`** without the `std` feature.

## Related crates

Depends on `broadcast-core` (traits), `broadcast-common` and `rtp-packet` (generic RTCP, via its `rtcp` module; also the media packets). `srt-runtime::arq` is the architectural sibling for SRT.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
