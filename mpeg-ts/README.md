# mpeg-ts

[![crates.io](https://img.shields.io/crates/v/mpeg-ts.svg)](https://crates.io/crates/mpeg-ts)
[![docs.rs](https://img.shields.io/docsrs/mpeg-ts)](https://docs.rs/mpeg-ts)
[![CI](https://github.com/fishloa/rust-broadcast/actions/workflows/ci.yml/badge.svg)](https://github.com/fishloa/rust-broadcast/actions)

**MPEG-2 Transport Stream framing: TS packets, adaptation fields, PCR, PSI section reassembly and packetisation, byte-stream resync.**

Lowest framing layer of the workspace, above `broadcast-core`/`broadcast-common`
and below `dvb-si`, `mpeg-pes`, `dvb-conformance` and `transmux`. The
[crate-root guide](https://docs.rs/mpeg-ts) has the quickstart, the `How do
I...` task index, the module map, feature flags and spec citations.

## What it does / what it does not

`mpeg-ts` is the lowest layer of the workspace's broadcast stack. It turns a
stream of bytes into typed 188-byte transport packets (and back), and it turns
the payload of PSI/SI PIDs into complete sections (and back). It is for anyone
who needs raw TS framing without the SI/descriptor stack: demuxers, muxers,
stream repair tools, analyzers, embedded firmware.

It does:

- parse and serialize the 4-byte TS header and the adaptation field (every
  bit, including stuffing and reserved bits, so parse -> serialize is
  byte-exact on real streams);
- reassemble PSI/SI sections from TS payloads (`pointer_field`, multi-packet,
  several sections per packet) and packetise sections back, with continuity
  counters and `0xFF` stuffing;
- packetise sections into TS packets (`SectionPacketiser`); table repetition
  scheduling lives in `dvb_si::mux::SiMux`;
- recover packet alignment from a raw byte stream (188-, 192- and 204-byte
  strides);
- reassemble a payload unit across TS packets (`unit::UnitReassembler`,
  PSI, T2-MI, ULE and PES carriers);
- provide an owned, mutable packet type for in-place edits (continuity counter,
  PCR).

It deliberately does not: parse PES (see `mpeg-pes`), interpret PSI/SI table
bodies or descriptors (see `dvb-si`), descramble (see `dvb-csa`), check
stream conformance (see `dvb-conformance`), or do any I/O.

## Standards supported

What you can use of each standard, whether anything of that part is missing, and whether it is read or written.


| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | The 4-byte TS packet header: PID, payload unit start, error flag, scrambling control, adaptation field control, continuity counter (§2.4.3.2, §2.4.3.3) | both | `transport_priority` as a field of `TsHeader`: it is read and written beside it (`TsPacket::transport_priority`, `TsHeader::to_bytes_with_priority`) |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | The adaptation field: flags, PCR, OPCR, splice countdown, transport private data (bytes, private by the standard), and the extension with legal time window, piecewise rate and seamless splice (§2.4.3.4, §2.4.3.5) | both | The `af_descriptor()` loop of the extension is kept as bytes |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | The generic section header (table id, syntax and private indicators, length, table id extension, version, current/next, section numbers, `CRC_32`), the `pointer_field`, section reassembly across packets and packetisation back (§2.4.4) | both | nothing |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | Legal duplicate packets: tell the one repeat the standard allows from a continuity fault (§2.4.3.3) | check | nothing |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | PCR values (base and extension), the byte-time model between PCRs and the bit rate it gives (§2.4.2.3) | both for the value; measure for the timeline | The system clock model beyond PCR (T-STD buffers) |
| ETSI TR 101 290 V1.4.1 | The PCR step test of indicator 2.3b, shared by `dvb-conformance`, `ts-fix` and `ts-remux` | check | The other indicators: crate `dvb-conformance` |
| ETSI EN 300 468 V1.19.1 | The well-known PIDs of Table 1 as constants (§5.1.3) | read | Table bodies and descriptors: crate `dvb-si` |
| 188-byte packets in 192-byte (M2TS, 4-byte extra header) and 204-byte (16 Reed-Solomon parity bytes) strides; no standard text held | Find the packet alignment in a byte stream and cut it into 188-byte packets | read | Checking the parity bytes (they are stripped); the M2TS extra header (timestamp) is stripped, not reported |
| Payload units in other carriers: ETSI TS 102 773 (T2-MI), RFC 4326 (ULE), PES | One reassembler with the rules of each carrier (pointer, stuffing, gaps), every loss reported | read | `emsg` (ISO/IEC 23009-1 §5.10.3.3.5): no code of its own; the box is parsed by `isobmff` |

By design: no PES parsing (crate `mpeg-pes`), no table bodies or descriptors (crate `dvb-si`), no descrambling (crate `dvb-csa`), no I/O.

## Feature flags

| Feature | Default | What it enables |
|---|---|---|
| `std` | yes | `std::error::Error` impls; turn off for `no_std` |
| `serde` | no | `serde::Serialize` on packet/section types (serialize-only) |

`serde` is opt-in and off by default; enable it explicitly:

```toml
mpeg-ts = { version = "0.12", features = ["serde"] }
```

The crate is `#![no_std]` + `alloc` and `#![forbid(unsafe_code)]`;
`default-features = false` builds on bare-metal targets that have a heap.

```toml
[dependencies]
mpeg-ts = "0.12"
# embedded:
# mpeg-ts = { version = "0.11", default-features = false }
```

## Quick start

Parse a real PAT packet (extracted from the committed `m6-single.ts` fixture)
and recover its section:

```rust
use mpeg_ts::ts::{SectionReassembler, TsPacket};
use mpeg_ts::pid::well_known;

// PID 0x0000, PUSI set, payload-only; PAT section: transport_stream_id 1, one program.
let mut raw = [0xFFu8; 188];
raw[..21].copy_from_slice(&[
    0x47, 0x40, 0x00, 0x10, // sync, PUSI + PID 0, payload only, CC 0
    0x00,                   // pointer_field
    0x00, 0xB0, 0x0D, 0x00, 0x01, 0xC1, 0x00, 0x00, 0x04, 0x01, 0xE0, 0x64, // PAT
    0xF9, 0xB4, 0x63, 0xEF, // CRC_32
]);

let pkt = TsPacket::parse(&raw)?;
assert_eq!(pkt.header.pid, well_known::PAT);
assert!(pkt.header.pusi);

let mut reasm = SectionReassembler::default();
reasm.feed(pkt.payload.expect("payload"), pkt.header.pusi);
let section = reasm.pop_section().expect("one complete section");
assert_eq!(section[0], 0x00); // table_id = PAT
assert_eq!(u16::from_be_bytes([section[3], section[4]]), 1); // transport_stream_id
# Ok::<(), mpeg_ts::Error>(())
```

Build and edit packets without manual byte twiddling:

```rust
use mpeg_ts::ts::{ContinuityCounter, Pcr, TsPacket};
use mpeg_ts::{pid::{well_known, Pid}, OwnedTsPacket};

let null = OwnedTsPacket::null_packet(ContinuityCounter::try_new(3).unwrap());
assert_eq!(TsPacket::parse(&null)?.header.pid, well_known::NULL);

let mut raw = OwnedTsPacket::serialize_with_payload(
    Pid::try_new(0x0100).unwrap(),
    false,
    ContinuityCounter::ZERO,
    &[],
)?;
OwnedTsPacket::set_continuity_counter(&mut raw, ContinuityCounter::try_new(7).unwrap());
assert_eq!(TsPacket::parse(&raw)?.header.continuity_counter.value(), 7);

let mut pcr_pkt = [0x47u8; 188];
pcr_pkt[3] = 0x20; // adaptation only
pcr_pkt[4] = 7;    // adaptation_field_length
pcr_pkt[5] = 0x10; // PCR flag
OwnedTsPacket::set_pcr(&mut pcr_pkt, Pcr::from_27mhz(27_000_000)?)?;
let parsed = TsPacket::parse(&pcr_pkt)?;
assert_eq!(parsed.adaptation_field().unwrap()?.pcr.unwrap().as_27mhz(), 27_000_000);
# Ok::<(), mpeg_ts::Error>(())
```

Runnable examples: `cargo run -p mpeg-ts --example demux`, `--example iter_packets`,
`--example edit_packet`.

## What is implemented

| Module | Public API | Purpose |
|---|---|---|
| `ts` | `TsPacket<'a>`, `TsHeader`, `ContinuityCounter`, `AdaptationField<'a>`, `AdaptationFieldExtension<'a>`, `Pcr`, `Ltw`, `LtwOffset`, `PiecewiseRate`, `SeamlessSplice`, `ScramblingControl`, `AdaptationFieldControl`, `SectionReassembler`, `iter_packets`, `extract_ts_payload`, `payload_range`, `TS_PACKET_SIZE`, `TS_SYNC_BYTE`, `TS_PACKETS_PER_DATAGRAM`, `TS_BYTES_PER_DATAGRAM`, `AF_DISCONTINUITY`, `DTS_NEXT_AU_FIELD_LEN` | Zero-copy packet view, bit-exact adaptation field, PCR (27 MHz) and per-PID PSI section reassembly (`SectionReassembler::feed_with_continuity` drops a legally retransmitted same-counter continuation packet, discards a section in progress across a continuity gap (`discarded_partials()`), and processes it when `discontinuity_indicator` is set) |
| `owned` | `OwnedTsPacket` | Owned 188-byte packet: build (`null_packet`, `serialize_with_payload`), mutate (`set_continuity_counter`, `set_pcr`, `set_opcr`, `payload_mut`), inspect |
| `pid` | `Pid` (`try_new`, `from_wire_masked`, `from_const`, decimal or `0x` `FromStr`), `PidOutOfRange`, `ParsePidError`, `well_known::{PAT, CAT, TSDT, IPMP_CIT, NIT, SDT_BAT, EIT, RST, TDT_TOT, NETWORK_SYNC, RNT, SAT, MEASUREMENT, DIT, SIT, ATSC_PSIP, INBAND_SIGNALLING, NULL}` | Typed 13-bit PID newtype |
| `section` | `Section<'a>`, `validate_crc`, `crc_ok` | Generic section header (`table_id`, syntax indicator, length, version, section numbers, CRC validation) |
| `mux` | `SectionPacketiser`, `split_sections` | Sections to TS packets with continuity and stuffing. Repeating SI tables are scheduled by `dvb_si::mux::SiMux`. |
| `descriptor_loop` | `RawDescriptorLoop` (`entries`, `tags`, `parse_with`, `raw`), `DescriptorEntry`, `frame_at`, `DESCRIPTOR_HEADER_LEN` | The one ISO/IEC 13818-1 §2.6 `descriptor()` tag/length walk, zero-copy and byte-verbatim; a truncated entry is a typed error. |
| `resync` | `TsResync`, `ResyncConfig`, `Unlocked`, `PacketStride` (`Ts188`, `M2ts192`, `Rs204`, `ALL`, `TS_ONLY`), `ResyncStats`, `ResyncLoss`, `M2TS_PACKET_SIZE`, `M2TS_EXTRA_HEADER_LEN`, `LOCK_CONFIRMATIONS`; stateless `resync`, `resync_confirmed`, `unconfirmed_candidate` | Alignment recovery from raw bytes; `TsResync::new` takes the caller's `ResyncConfig` and `feed_into` appends to a caller-owned vector. The reader (`reader::PacketReader`, feature `std`) drains the loss list itself while keeping the counts in `ResyncStats`; direct callers drain `take_losses()`. `take_tail_packets` returns the aligned packets `finish` recovered at end of input. |
| `ts_dup` | `is_legal_duplicate_pair`, `check_duplicate`, `DuplicateVerdict` (`NotDuplicate`, `Legal`, `IllegalThirdRepeat`) | One reading of H.222.0 §2.4.3.3 legal duplicate packets, shared by `dvb-conformance`, `media-doctor` and `ts-fix` (moved here from `broadcast-common`) |
| `pcr` | `pcr_step_exceeds`, `PcrDiscDetector` | The TR 101 290 indicator 2.3b PCR step classifier (a step wider than the caller's limit, in either direction and across the wrap), one per-PID PCR memory shared by `dvb-conformance`, `ts-fix` and `ts-remux`; ITU-T H.222.0 clauses 2.4.2.3 and 2.4.3.5 |
| `reader` (feature `std`) | `PacketReader`, `resync_stats` | Yields aligned 188-byte packets from any `std::io::Read`, with a caller-supplied chunk length and `ResyncConfig`. |
| `unit` | `UnitReassembler`, `UnitOptions`, `UnitLength`, `UnitStart`, `AfterContinuation`, `PointerCheck`, `Duplicates`, `OnGap`, `Loss`, `Continuity`, `Fed` | The one caller-bounded payload-unit reassembler across TS packets (PUSI plus `pointer_field`, or pointer-less `UnitStart::Direct` for PES), on which `SectionReassembler` is built; gaps, short units, trailing bytes and the cap are reported through `take_loss`. |
| `bitrate` | `PcrBitrateEstimator`, `PcrBitrate` | Multiplex bitrate from the PCR PID with the most samples, one clock per PID, unwrapped across the PCR wrap. |
| `error` | `Error`, `Result` | Structured `thiserror` errors (`BufferTooShort`, `CrcMismatch`, `InvalidSyncByte`, `OutputBufferTooSmall`, `FieldOverflow`, ...) |

Typed PIDs: `Pid` is used everywhere (`TsHeader::pid`, the mux types,
`OwnedTsPacket`). `Pid::try_new` / `TryFrom<u16>` reject
values above `0x1FFF`; `Pid::new` / `Pid::from_wire_masked` mask bits already
taken from the wire; there is deliberately no `From<u16>`. `Pid` implements
`UpperHex`/`LowerHex` and is `serde(transparent)`.

## Design notes

- **Zero-copy, symmetric.** Parsed types borrow the input; every wire type has
  a matching serializer. `tests/it/fixture_roundtrip.rs` and
  `tests/it/af_extension_roundtrip.rs` re-serialize every adaptation field of
  every committed `.ts` fixture and require byte-identical output.
- **No information dropped.** Adaptation-field stuffing, `pcr_reserved` /
  `opcr_reserved`, splice marker bits and every extension reserved bit are
  carried; the structs are `#[non_exhaustive]` with `new()` / `Default`
  (reserved bits default to `1`, per the spec convention).
- **Checked widths.** Serializers use `broadcast_core::len` checked helpers
  (`FieldOverflow`), never a silent mask.
- **Shared clock arithmetic.** PCR and the marker-bit timestamp come from
  `broadcast_common::clock33`.
- **Label convention.** Public field enums expose `name()` and `Display`
  (`workspace-guards/tests/guards/label.rs` guards it).

## Related crates

Depends on `broadcast-common`, `broadcast-core`, `bytes` and `thiserror`
(optional `serde`). Built on by `dvb-si` (tables/descriptors), `mpeg-pes`,
`dvb-stream`, `dvb-conformance`, `ts-fix`, `media-doctor` and `transmux`.
Module docs cite ISO/IEC 13818-1 (H.222.0 v9, 08/2023) by clause and
ETSI EN 300 468 V1.19.1; verified transcriptions live in
`private/specs-verified/`.
Users migrating from `dvb-si <= 7.x`: `ts`, `mux`, `resync` and `pid` moved here
unchanged in name.

MSRV 1.95.0. Licensed under [MIT](https://github.com/fishloa/rust-broadcast/blob/main/LICENSE-MIT) or
[Apache-2.0](https://github.com/fishloa/rust-broadcast/blob/main/LICENSE-APACHE), at your option.
