# mpeg-pes

[![crates.io](https://img.shields.io/crates/v/mpeg-pes.svg)](https://crates.io/crates/mpeg-pes)
[![docs.rs](https://img.shields.io/docsrs/mpeg-pes)](https://docs.rs/mpeg-pes)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](https://blog.rust-lang.org/)
[![license](https://img.shields.io/crates/l/mpeg-pes.svg)](#related-crates-and-licence)

**PES (Packetized Elementary Stream) packet parse/serialize with PTS/DTS: the layer between MPEG-TS/PS packets and an elementary-stream consumer.**

## What it does / what it does not

Feed it the payload bytes of one PID (split on `payload_unit_start_indicator`)
and it yields typed PES packets: `stream_id`, the optional PES header (flags,
PTS/DTS, ESCR, ES rate, DSM trick mode, CRC, PES extension) and the
elementary-stream payload. Every field of the PES header syntax is kept (the pack header field and the `tref` sub-fields as bytes) so a
packet re-serializes byte-for-byte. It is used by demuxers, analyzers and
repair tools, and underlies `mpeg-ps` and `transmux`.

It does not parse the elementary stream itself (H.264/AAC/... bitstreams are the
consumer's job), does not do TS framing (see `mpeg-ts`) or network transport
(see `dvb-stream`, which frames TS, not PES), and does not parse MPEG-1 PES (rejected with
`Error::BadHeaderMarker`).

## Standards supported

What you can use of each standard, what is still missing from that part, and whether it is read or written.

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | The PES packet: stream id, length (including 0 for unbounded video), and the optional header with scrambling, priority, alignment, copyright flags, PTS, DTS, ESCR, ES rate, DSM trick mode, additional copy info, PES CRC (§2.4.3.6, §2.4.3.7, Table 2-21) | both | nothing |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | The PES extension: private data, program packet sequence counter, P-STD buffer, `stream_id_extension` | both | The pack header field and the `tref` sub-fields of the extension are kept as bytes |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | 33-bit PTS and DTS at 90 kHz | both | nothing |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | Stream ids: the number, whether it is audio or video, whether a header follows, and names for five of them | both | names for the others (ECM, EMM, DSM-CC, metadata, MPEG-4 streams) |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | `PesAssembler`: cut a PES packet out of TS payloads, with a limit set by the caller, gaps reported | read | nothing |
| ETSI TS 101 154 V2.10.1 §4.1.8, T/AI 109.7-2024 clause 8.1.2 | The `stream_id_extension` values for AVS3 video (0x41) and AVS3 audio (0x4F) and the accessor | read | The AVS3 carriage rules themselves |

By design: no parsing of the elementary stream; MPEG-1 PES is refused.

## Feature flags

| Feature | Default | What it enables |
|---|---|---|
| `std` | yes | Links `std` (`std::error::Error`); off gives `#![no_std]` + `alloc` |
| `serde` | no | `serde::Serialize` on the public types |

Depends on `broadcast-common`, `broadcast-core`, `mpeg-ts` and `thiserror`
(optional `serde`); WASM-clean.

```toml
[dependencies]
mpeg-pes = "0.11"
```

## Quick start

```rust
use mpeg_pes::{PesAssembler, PesPacket, StreamId};

// start code, stream_id 0xE0 (video), length, header (PTS only), payload
let bytes = [
    0x00, 0x00, 0x01, 0xE0, 0x00, 0x0A, 0x80, 0x80, 0x05,
    0x21, 0x00, 0x01, 0x00, 0x01, // PTS = 0
    0xAA, 0xBB,                   // ES payload
];
let pkt = PesPacket::parse(&bytes)?;
assert_eq!(pkt.stream_id, StreamId::new(0xE0));
assert!(pkt.stream_id.is_video());
assert_eq!(pkt.header.as_ref().unwrap().pts.unwrap().ticks(), 0);
assert_eq!(pkt.payload, &[0xAA, 0xBB]);

// Byte-exact re-serialization.
let mut out = vec![0u8; pkt.serialized_len()];
pkt.serialize_into(&mut out)?;
assert_eq!(out, bytes);

// Reassemble from TS payload chunks: `true` marks a payload_unit_start packet,
// `None` is a packet with no continuity information to check.
// The cap on one buffered PES is the caller's; there is no default.
let mut asm = PesAssembler::new(1 << 20);
asm.feed(true, &bytes[..8], None);
asm.feed(false, &bytes[8..], None);
let unit = asm.pop().expect("bounded PES completes at its stated length");
assert_eq!(unit, bytes);
assert!(asm.take_damage().is_empty());
# Ok::<(), mpeg_pes::Error>(())
```

Examples (`cargo run -p mpeg-pes --example <name>`): `parse_pes_packet`,
`extract_pts` (depacketize a real capture and print the PTS timeline),
`build_pes_header` (typed PTS+DTS/ESCR/DSM trick mode, serialize, re-parse).

## What is implemented

| Area | Public API |
|---|---|
| Packet | `PesPacket<'a>` (`parse`, `serialized_len`, `serialize_into`), `PesHeader<'a>`, `PACKET_START_CODE_PREFIX` |
| Header fields | `Escr` (`ESCR_FIELD_LEN`), `TrickMode`, `AdditionalCopyInfo`, `ProgramPacketSequenceCounter`, `PStdBuffer`, `PesExtension<'a>`, `PesExtensionField<'a>`, `EsRate`, `ScramblingControl`, `Truncation`, `FREEZE_FRAME_RESERVED_VALUE` |
| Timestamps | `Pts`, `Dts` (33-bit @ 90 kHz; `ticks()`, `seconds()`, `to_field_bytes`/`from_field_bytes`) |
| Stream ids | `StreamId` (`PROGRAM_STREAM_MAP`, `PADDING_STREAM`, `PRIVATE_STREAM_1`, `PRIVATE_STREAM_2`, `EXTENDED_STREAM_ID`, `has_optional_header`, `is_audio`, `is_video`, `is_padding_stream`, `unbounded_length_allowed`), `STREAM_ID_EXTENSION_AVS3_VIDEO`, `STREAM_ID_EXTENSION_AVS3_AUDIO` |
| Reassembly | `PesAssembler` (`new(max_unit_size)`, `feed(pusi, payload, continuity)`, `pop`, `flush`, `take_damage`, `capacity`, `len`, `is_empty`, `is_started`, `max_unit_size`): PES packets from TS payloads with continuity-gap discard, legal-duplicate discard, bounded close at `6 + PES_packet_length`, unbounded close at the next PUSI or flush, and every loss as a `broadcast_core::damage::Damage`; the caller's size cap, no default. `PesPacket::announces_pts(bytes)` answers on a first transport packet whose header runs past it. |
| Length form | `PesLength` (`Exact`/`Unbounded`), `PesPacket::length` and `set_unbounded_length`: the form the wire field carries, read from a parsed packet and written back unchanged |
| Errors | `Error`, `Result` |

## Design notes

- **Zero-copy and symmetric.** Parsed packets borrow the input; every type has
  `serialize_into`; `tests/it/pes_header_roundtrip_exhaustive.rs` re-serializes
  every PES packet of every committed `.ts` fixture.
- **Nothing dropped.** `header_stuffing` (the bytes, not a length),
  `es_rate_marker_bits` and `PesExtension::reserved_bits` are preserved
  (`#[non_exhaustive]` types with `new()`/`Default`).
- **Strict where it matters.** A first flag byte other than `'10'` is
  `Error::BadHeaderMarker`; a `PES_header_data_length` that overruns a bounded
  `PES_packet_length` is an error; a buffer shorter than the declared
  `PES_packet_length` is `Error::BufferTooShort` (a truncated packet); a
  `P-STD_buffer_size` over 13 bits is `Error::FieldOverflow`, never masked.
- **`PES_packet_length` preserves the wire form.** `PesPacket::length` is
  `Exact` or `Unbounded` as parsed; `serialize_into` writes `0` for the
  unbounded form and the derived content length otherwise (a video packet can
  also be built with `set_unbounded_length`, ISO/IEC 13818-1 §2.4.3.7).
- **Shared clock code.** Marker-bit PTS/DTS/ESCR packing is
  `broadcast_common::clock33`.
- `no_std` + `alloc`, `#![warn(missing_docs)]`; label convention
  (`name()`/`Display`) guarded by `workspace-guards/tests/guards/label.rs`.

## Related crates and licence

Depends on `broadcast-common`, `broadcast-core`, `mpeg-ts` and `thiserror`. Used with `mpeg-ts` (TS payloads in) and
`mpeg-ps` (program-stream PES), and consumed by `transmux`, `ts-fix`, `media-doctor`, `caption-convert` and `dvb-subtitle`.
MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
