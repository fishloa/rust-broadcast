# ule

[![Crates.io](https://img.shields.io/crates/v/ule.svg)](https://crates.io/crates/ule)
[![docs.rs](https://img.shields.io/docsrs/ule)](https://docs.rs/ule)

ULE (Unidirectional Lightweight Encapsulation, RFC 4326) with Extension Headers (RFC 5163): parse, build and reassemble IP (and other network-layer) datagrams carried over MPEG-2 Transport Streams.

The [crate-root guide](https://docs.rs/ule) has the quickstart, the `How do I...` task index, the module map, feature flags and spec citations.

## Install

```toml
[dependencies]
ule = "0.11"
```

## What it does / what it does not

ULE is the IETF's lightweight alternative to MPE (multi-protocol encapsulation) for sending IP over DVB-S/-T/-C MPEG-2 TS links. This crate gives you:

- the SNDU (SubNetwork Data Unit) wire format, parsed and serialized symmetrically from typed fields;
- the extension-header chain model (Optional and Mandatory headers);
- a stateful TS-payload receiver that de-fragments SNDUs spanning TS packets.

It is a framing library. It does **not**:

- parse the PDU itself (IPv4/IPv6/Ethernet bytes are returned opaque; use an IP stack for that);
- open or demultiplex a Transport Stream (you pick the ULE PID and hand over TS payloads; use `mpeg-ts` for TS framing);
- decode the inner structure of Mandatory extension headers (Test-SNDU, Bridged-Frame, TS-Concat, PDU-Concat bodies are kept as opaque bytes);
- perform IP/MAC filtering or address resolution; continuity-counter handling is optional (`push_with_continuity` discards a legal duplicate and reports it, `push` stays payload-only);
- implement ULE over anything other than MPEG-2 TS (for example the generic-stream/GSE encapsulation of DVB-S2 is a different standard and is not covered).

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| IETF RFC 4326 (December 2005), ULE | SNDU: D bit, length, type, optional 6-byte destination address, CRC-32 checked against the Appendix B example (§4); the type field split at `0x0600` (§4.4); the extension header chain (§5) | both | none known (not compared with the text) |
| IETF RFC 4326 §6, §7 | Receiver for ULE in TS payloads: cuts SNDUs that span TS packets, optional continuity counter check | read | Putting SNDUs into TS packets (no sender); the SNDU's PDU is returned as bytes |
| IETF RFC 4326 §5.1 to §5.3 | Test-SNDU, Bridged-Frame and Extension-Padding: the header type and length | both | The bodies of Test-SNDU and Bridged-Frame are bytes |
| IETF RFC 5163 (April 2008) | TS-Concat, PDU-Concat and TimeStamp extension headers: the header type and length (§3.1 to §3.3) | both | The bodies of the three headers are bytes |

By design: no IP or Ethernet parsing of the PDU, no TS demultiplexing (use `mpeg-ts`), no filtering; GSE of DVB-S2 is another standard.

## Feature flags

| Feature | Default | Enables |
|---------|---------|---------|
| `std`   | yes     | Links the standard library. Without it the crate is `#![no_std]` + `alloc`. |
| `serde` | no      | `serde::Serialize` derives on the public types (serialize-only). |

## Quick start

```rust
use ule::{Sndu, TypeField};

let pdu = [0x45u8, 0x00, 0x00, 0x14]; // start of an IPv4 header
let sndu = Sndu::new(
    TypeField::EtherType(0x0800),
    Some([0x00, 0x01, 0x02, 0x03, 0x04, 0x05]),
    &pdu,
);
let mut buf = vec![0u8; sndu.serialized_len()];
sndu.serialize_into(&mut buf).unwrap();
assert_eq!(Sndu::parse(&buf).unwrap(), sndu);
```

Runnable examples live in `examples/`:

```sh
cargo run -p ule --example build_sndu
cargo run -p ule --example receive_sndu
cargo run -p ule --example receive_ts_packets
cargo run -p ule --example extension_chain
```

## What is implemented

- `Sndu` — the SNDU wire structure (RFC 4326 §4): the `D` bit, 15-bit `Length` and 16-bit `Type`, an optional 6-byte Destination NPA address (present iff `D = 0`), the PDU, and the 4-byte CRC-32 trailer. `Length` and the CRC are **recomputed on serialize** from the typed fields. `is_end_indicator` recognises the `0xFFFF` End Indicator.
- `TypeField` — the §4.4 split at `0x0600`: a Next-Header (`H-LEN`/`H-Type`) below, an EtherType at or above (`ETHERTYPE_IPV4`, `ETHERTYPE_IPV6` helpers).
- `ExtensionHeader` / `PayloadChain` — chained extension headers: Optional headers (`H-LEN = 1..=5`, total `2*H-LEN` bytes) terminated by an EtherType or a Mandatory header. `MandatoryHType` names Test-SNDU `0x00`, Bridged-Frame `0x01`, TS-Concat `0x02`, PDU-Concat `0x03`; `OptionalHType` names Extension-Padding `0x00` and TimeStamp `0x01`. `ExtensionHeader::validate` rejects an Optional header whose body length is not `2*H-LEN - 2`.
- `UleReceiver` — TS-payload de-fragmentation (RFC 4326 §6, §7): PUSI plus 1-byte Payload Pointer handling, fragmentation across packets, several SNDUs packed in one packet, End-Indicator and `0xFF` padding. `push` returns the completed SNDUs as owned byte vectors (header through CRC) that you then feed to `Sndu::parse`; `push_with_continuity(payload, pusi, counter, discontinuity)` also drops a legal repeated TS packet and reports it as `mpeg_ts::unit::Fed::Duplicate`.

## Design notes

- **Zero-copy, symmetric.** `Sndu` and `PayloadChain` borrow from the input (`Parse`/`Serialize` style) and every parser has a serializer; round-trip is tested, including against the real RFC 4326 Appendix B vector committed as a fixture.
- **No raw passthrough.** Length and CRC are always recomputed on serialize; a wrong length or CRC on the wire is a parse error (`Error::CrcMismatch`, `Error::InvalidLength`).
- **Error model.** One `thiserror` enum, `Error`, with context-carrying variants (`BufferTooShort`, `OutputBufferTooSmall`, `InvalidLength`, `CrcMismatch`, `FieldOverflow`, `InvalidExtensionHeader`); serializers check output space before writing.
- Public enums are `#[non_exhaustive]` and carry `name()` / `Display` labels; `#![no_std]` + `alloc`.

## Related crates

Depends only on `broadcast-common`, `broadcast-core` and `mpeg-ts` (CRC-32/MPEG-2, `Parse`/`Serialize` traits). TS packet framing and PSI live in `mpeg-ts`; ULE sits above it and is consumed by whatever extracts the IP payload.

## MSRV and licence

Minimum supported Rust version 1.95.0. Licensed under MIT OR Apache-2.0.
