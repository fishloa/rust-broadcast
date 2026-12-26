# st291

[![Crates.io](https://img.shields.io/crates/v/st291.svg)](https://crates.io/crates/st291)
[![docs.rs](https://img.shields.io/docsrs/st291)](https://docs.rs/st291)

SMPTE ST 291-1 ancillary (ANC) data packets, parsed and serialized as typed
Rust structs for their two transports: MPEG-2 Transport Stream carriage
(SMPTE ST 2038:2021) and RTP carriage (RFC 8331 / SMPTE ST 2110-40).
The [crate-root guide](https://docs.rs/st291) has the quickstart, the
`How do I...` task index and feature flags.

> Formerly `smpte2038` (and `dvb-smpte2038` before it); both names are yanked.

## Install

```toml
[dependencies]
st291 = "0.11"
```

## What it does / what it does not

ST 291-1 defines the ANC data packet: the generic carrier for VANC/HANC
payloads (captions, AFD, timecode, audio metadata, ...) multiplexed into a
professional video signal. This crate is about that content, not any one
carriage mechanism. Use it when you need to read or write ANC packets that
travel as a `0xBD` PES stream in a transport stream (broadcast contribution,
SMPTE ST 2038) or as an RTP stream (SMPTE ST 2110-40 IP facilities).

- It parses and serializes the wire structures, byte-exact.
- It exposes the ST 291-1 10-bit word parity rule and the `Checksum_Word`
  computation as explicit helpers (`AncContent::with_parity`,
  `compute_checksum`, `verify_checksum`, `build`).
- It does **not** interpret the payload. `DID`/`SDID` and the user data words
  are opaque; there is no CEA-708 / AFD / ST 12-2 timecode / SCTE 104
  decoding here.
- It does **not** validate word parity on parse: a packet with flipped parity
  bits still parses `Ok`, and the caller opts in with `verify_parity()` /
  `validate()`. `Data_Count` and `Checksum_Word`, being derived values, are
  checked against the fields they derive from (a disagreement is a
  `DataCountMismatch` / `ChecksumMismatch`).
- It does **not** implement the SDI wire (ST 292/424 HANC/VANC word packing),
  the ST 2110-40 SDP/session layer, or the RTP fixed header (that is the
  `rtp-packet` crate's job).

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| SMPTE ST 2038:2021 (ANC data in MPEG-2 TS) | The `anc_data_descriptor` (tag `0xC4`), the `"VANC"` registration descriptor, and the ANC data PES packet: PTS, flags and every ANC packet with line, horizontal offset, DID, SDID and user data words (§4.1 Table 1, §4.2 Table 2); reserved bits are checked, a PTS of 2^33 or more is refused | both | none known (not compared with the text) |
| IETF RFC 8331 (Feb 2018) | The RTP payload: extended sequence number, field sense, and every ANC packet with `C`, line, horizontal offset, `S`, stream number and content; `Length` and `ANC_Count` cross-checked; media type and default 90 kHz clock rate constants (§2, §3.1, §4) | both | The SDP and session layer; an `F` of `0b01` is read and reported as `FieldSense::Invalid` |
| SMPTE ST 2110-40:2023 | The RFC 8331 payload as ST 2110-40 builds on it | both | The code is grounded in RFC 8331 and not compared line by line with the 2023 text; the SDP and session layer |
| SMPTE ST 291-1:2011 | The ANC packet core: DID, SDID, data count, user data words, checksum; opt-in validation of DID, SDID and data count parity, data count against the words, and the checksum (§6.1 to §6.5, §6.7) | check | The word parity of user data words (§6.6 sets no rule for them); parse stays tolerant |

By design: no ANC space formatting in SDI (ST 292, ST 424 HANC and VANC word packing, EDH), no RTP fixed header (crate `rtp-packet`).

## Features

| Feature | Default | Description |
|---------|---------|-------------|
| `std`   | yes     | Link the standard library. Without it the crate is `#![no_std]` + `alloc`. |
| `ts`    | yes     | SMPTE ST 2038:2021 MPEG-2 TS transport (`AncDataDescriptor`, `AncDataPacket`, `AncPacket`). |
| `rtp`   | no      | RFC 8331 / ST 2110-40 RTP transport (`AncRtpPayload`, `RtpAncPacket`, `FieldSense`); pulls in `rtp-packet`. |
| `serde` | no      | `serde::Serialize` derives on public types. |

`AncContent` (the shared DID/SDID/count/words/checksum core) is always compiled.

## Quick start

```rust
# #[cfg(feature = "ts")]
# fn main() {
use st291::{AncDataPacket, AncPacket};

let pkt = AncDataPacket {
    pes_priority: false,
    copyright: false,
    original_or_copy: false,
    pts: 90_000,
    anc_packets: vec![AncPacket {
        c_not_y_channel_flag: false,
        line_number: 9,
        horizontal_offset: 0,
        did: 0x161,
        sdid: 0x101,
        user_data_words: vec![0x2CF, 0x101],
    }],
    stuffing_bytes: 0,
};
let mut bytes = vec![0u8; pkt.serialized_len()];
pkt.serialize_into(&mut bytes).unwrap();
assert_eq!(AncDataPacket::parse(&bytes).unwrap(), pkt);
# }
# #[cfg(not(feature = "ts"))]
# fn main() {}
```

Build an ANC-over-RTP payload from typed fields and round-trip it (feature `rtp`):

```rust
# #[cfg(feature = "rtp")]
# fn main() {
use broadcast_core::{Parse, Serialize};
use st291::{AncContent, AncRtpPayload, ExtendedSequenceNumber, FieldSense, RtpAncPacket};

let payload = AncRtpPayload {
    extended_sequence_number: ExtendedSequenceNumber::new(0),
    field_sense: FieldSense::ProgressiveOrUnspecified,
    anc_packets: vec![RtpAncPacket {
        c: false,
        line_number: 9,
        horizontal_offset: 0,
        s: false,
        stream_num: 0,
        content: AncContent::build(0x61, 0x01, &[0xCF, 0x01]).unwrap(),
    }],
};
let mut bytes = vec![0u8; payload.serialized_len()];
payload.serialize_into(&mut bytes).unwrap();
assert_eq!(AncRtpPayload::parse(&bytes).unwrap(), payload);
# }
# #[cfg(not(feature = "rtp"))]
# fn main() {}
```

More runnable programs: `cargo run -p st291 --example build_anc`,
`parse_anc`, `validate_and_signal`, and (with `--features rtp`) `build_anc_rtp`, `parse_anc_rtp`.

## What is implemented

- **Shared content** (`AncContent`): `DID`, `SDID`, `user_data_words`,
  `data_count`, `checksum`, all as raw 10-bit values (parity bits included).
  `data_count` and `checksum` are derived from the other fields (ST 291-1:2011
  §6.5/§6.7), so `AncPacket` stores neither: they are recomputed on serialize
  and a parsed packet whose stored words disagree is rejected
  (`Error::DataCountMismatch` / `Error::ChecksumMismatch`). Helpers:
  `with_parity`, `compute_checksum`, `verify_checksum`, `build`, and
  `build_words` (raw 10-bit UDW values, which have no parity rule).
- **`ts` transport**: the PES header is parsed and written by the shared
  `mpeg-pes` codec (`mpeg_pes::PesPacket`), then ST 2038's pinned fields are
  validated. `AncDataDescriptor` (PMT ES-loop descriptor, tag
  `0xC4`, with its `"VANC"` format identifier and `ANC_STREAM_TYPE` constants,
  its undefined inner loop typed as a list of `Descriptor`);
  `AncDataPacket` (PES packet, `stream_id` `0xBD`, PTS,
  `PES_header_data_length == 5`) holding a list of `AncPacket` (adds
  `c_not_y_channel_flag`, `line_number`, `horizontal_offset`) plus trailing
  `0xFF` stuffing.
- **`rtp` transport**: `AncRtpPayload` (extended sequence number, `F` as
  `FieldSense`, packet list; `Length` and `ANC_Count` are always recomputed on
  serialize and cross-checked on parse) holding `RtpAncPacket` (`C`, line
  number, horizontal offset, `S`, `StreamNum` + an `AncContent`).
  `AncRtpPayload::parse_rtp_packet` splits a whole RTP datagram via
  `rtp-packet`.

## Design notes

- Every wire structure implements the workspace `Parse` / `Serialize` pair
  with a byte-exact round-trip test, including a committed real-shape fixture
  per transport.
- The content fields are a contiguous MSB-first 10-bit stream walked with
  `broadcast_core::bits`; it is identical across both transports.
- Reserved bits are validated on parse (`ReservedBits`) so
  a corrupt packet cannot parse `Ok` and re-serialize to different bytes.
- Every length/count is written through the checked `fit_*` helpers; an
  over-range value is an error (`FieldOverflow`), never a silent wrap.
- Errors are a single `thiserror` enum, `st291::Error`; public enums are
  `#[non_exhaustive]` and carry `name()` + `Display` labels.
- `#![no_std]` + `alloc`.

## Related crates

Depends on `broadcast-core` (traits, bit reader/writer), `broadcast-common` (33-bit clock
helpers) and, with `rtp`, on `rtp-packet`. `mpeg-ts` supplies the surrounding
TS packetisation for the `ts` transport. Payload (DID/SDID) interpretation is
left to the caller.

## Minimum Supported Rust Version

1.95.0

## Licence

MIT OR Apache-2.0

## MSRV

Rust 1.95.0, shared by the workspace.
