# dvb-si

[![crates.io](https://img.shields.io/crates/v/dvb-si.svg)](https://crates.io/crates/dvb-si)
[![docs.rs](https://img.shields.io/docsrs/dvb-si)](https://docs.rs/dvb-si)
[![CI](https://github.com/fishloa/rust-broadcast/actions/workflows/ci.yml/badge.svg)](https://github.com/fishloa/rust-broadcast/actions)

**DVB Service Information and MPEG-2 PSI for Rust — a typed parser _and_ builder for every
table and descriptor a DVB transport stream carries, cited clause-by-clause to the specs.**

`dvb-si` turns the signalling inside an MPEG transport stream — the PAT/PMT that say what
programmes exist, the NIT/SDT/BAT that name networks and services, the EIT that carries the
programme guide, the TDT/TOT clock, the AIT that launches HbbTV apps, the DSM-CC carousels that
deliver files and software updates — into typed Rust values, and turns those values back into
byte-identical wire sections. It also ships the receiver and head-end pieces built on those
types: `SiDemux` (sections from TS packets), multi-section collection, a service list with
logical channel numbers, a bounded EPG store, DSM-CC module reassembly and `SiMux` (PSI/SI
repetition and packetisation). Built on `broadcast-core`, `broadcast-common` and `mpeg-ts`;
`no_std` + `alloc` without the default `std` feature, and no I/O. The
[crate-root guide](https://docs.rs/dvb-si) has the quickstart, the `How do I...` task index,
the module map, feature flags and spec citations.

## What is typed

<!-- BEGIN GENERATED: dvb-si-types-readme (tools/gen-dvbsi-types-doc.py) -->
**31** table sections and **246** descriptors are typed: each parses into a struct whose fields are the syntax elements of the standard and writes back byte for byte; a field kept as bytes is marked in the pages. A tag the crate does not parse comes back as an `Unknown` variant with its bytes. Rust type, fields and standard clause for each, generated from the source: [TYPES.md](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TYPES.md).

| Area | Types | Fields, types, standards |
|---|---|---|
| Tables: every `table_id` the crate parses | 31 | [TABLES.md](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/TABLES.md) |
| Descriptors: `descriptor_tag`, `descriptor_tag_extension` and MPEG-2 extension descriptors | 172 | [DESCRIPTORS.md](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/DESCRIPTORS.md) |
| Scoped descriptors: AIT, INT, UNT, RNT and data-carousel descriptor namespaces | 63 | [SCOPED-DESCRIPTORS.md](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/SCOPED-DESCRIPTORS.md) |
| Private descriptors: descriptors valid only under a `private_data_specifier` | 11 | [PRIVATE-DESCRIPTORS.md](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/PRIVATE-DESCRIPTORS.md) |
| Data carousel: DSM-CC and BIOP messages | 12 | [CAROUSEL.md](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CAROUSEL.md) |
| Coded values: enums with spec labels | 129 | [CODED-VALUES.md](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/CODED-VALUES.md) |

Tables: `0x00` Program association table · `0x01` Conditional access table · `0x02` Program map table · `0x03` Transport stream description table · `0x04–0x05, 0x08` ISO/IEC 14496 section · `0x06` Metadata section · `0x09` Green access unit section message · `0x3A–0x3F` DSM-CC sections · `0x3E` MPE datagram section · `0x40–0x41` Network information table · `0x42, 0x46` Service description table · `0x4A` Bouquet association table · `0x4B` Update notification table · `0x4C` IP/MAC notification table · `0x4D` Satellite access table · `0x4E–0x6F` Event information table · `0x70` Time and date table · `0x71` Running status table · `0x72` Stuffing table · `0x73` Time offset table · `0x74` Application information table · `0x75` Container table section · `0x76` Related content table · `0x77` Content identifier table · `0x78` MPE-FEC section · `0x79` Resolution provider notification table · `0x7A` MPE-IFEC section · `0x7B` Protection message sections · `0x7C` Downloadable font information section · `0x7E` Discontinuity information table · `0x7F` Selection information table.
<!-- END GENERATED: dvb-si-types-readme -->

## What it does — and what it does not

**It does**

- Parse and serialize every DVB SI table (NIT, BAT, SDT, EIT p/f + schedule, TDT, TOT, RST, ST,
  SAT, DIT, SIT), the MPEG-2 PSI tables (PAT, CAT, PMT, TSDT), and the DVB companion tables
  (AIT, UNT, INT, MPE / MPE-FEC / MPE-IFEC, container, RCT, CIT, RNT, protection message, DFIS).
- Type every descriptor those tables carry: all of EN 300 468 Table 12, the MPEG-2 systems
  descriptors, every EN 300 468 extension descriptor, the MPEG-H 3D audio descriptors, the AIT
  descriptor namespace, and opt-in regional descriptors (NorDig, EACEM/D-Book, China GY/T and
  T/AI AVS2/AVS3, T/UWA).
- Decode DVB text (EN 300 468 Annex A: default Latin, ISO 8859-n, UCS-2, KS X 1001, GB-2312,
  Big5, UTF-8) and DVB time (MJD + BCD, including the 2038 wrap rule).
- Pump sections out of a TS (`SiDemux`: PID filtering, CRC check, version gating), collect
  multi-section tables (`collect`), build an EPG (`epg::EpgStore`), and reassemble DSM-CC data and
  object carousels into modules and files (`carousel`).

**Who uses it**: TS analysers and monitoring probes, set-top-box and middleware stacks, playout
and multiplexers that must *emit* SI, EPG and channel-list tools, test-stream generators, and
anything that needs to reason about a broadcast stream's signalling.

**It deliberately does not**

- Frame TS packets or reassemble/packetise sections itself — that is
  [`mpeg-ts`](https://crates.io/crates/mpeg-ts), which `dvb-si` uses.
- Touch elementary-stream payloads (video/audio/subtitles) — see
  [`mpeg-pes`](https://crates.io/crates/mpeg-pes), [`dvb-subtitle`](https://crates.io/crates/dvb-subtitle),
  [`dvb-vbi`](https://crates.io/crates/dvb-vbi).
- Descramble, talk to a CAM, or interpret CA-system-private ECM/EMM payloads — see
  [`dvb-csa`](https://crates.io/crates/dvb-csa), [`dvb-ci`](https://crates.io/crates/dvb-ci).
- Measure stream conformance (TR 101 290) — that is
  [`dvb-conformance`](https://crates.io/crates/dvb-conformance).
- Guess. A field whose syntax lives in a standard that is not vendored stays a byte slice and is
  documented as such; codes a standard allocates but the crate does not type are listed as
  **Not implemented** in `private/specs-verified/dvb/dvb-si/COVERAGE.md`,
  never silently half-decoded.

## Quick start

```toml
[dependencies]
dvb-si = "17"
```

### Parse one section, walk it, serialize it back

The bytes below are the PAT of a real French TNT capture (5°W, 12 732 MHz V) committed in this
repository.

```rust
use broadcast_core::{Parse, Serialize};
use dvb_si::tables::pat::PatSection;
use dvb_si::tables::AnyTableSection;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let section: [u8; 36] = [
        0x00, 0xB0, 0x21, 0x00, 0x06, 0xE5, 0x00, 0x00, 0x00, 0x00, 0xE0, 0x10,
        0x06, 0x01, 0xE0, 0x64, 0x06, 0x06, 0xE2, 0x58, 0x06, 0x08, 0xE1, 0xF4,
        0x06, 0x09, 0xE2, 0xBC, 0x06, 0x0A, 0xE0, 0xC8, 0x98, 0xF3, 0xCC, 0x2D,
    ];

    // Typed parse of a section you already know the type of …
    let pat = PatSection::parse(&section)?;
    assert_eq!(pat.transport_stream_id, 6);
    for entry in &pat.entries {
        // program_number 0 points at the NIT, the others at PMTs.
        println!("program {:#06x} -> PID {}", entry.program_number, entry.pid);
    }

    // … or dispatch on table_id when you don't.
    assert!(matches!(AnyTableSection::parse(&section)?, AnyTableSection::PatSection(_)));

    // Every parser has a symmetric serializer: the round trip is byte-identical.
    let mut out = vec![0u8; pat.serialized_len()];
    pat.serialize_into(&mut out)?;
    assert_eq!(out, section);
    Ok(())
}
```

## More

- [Guide](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/GUIDE.md): which API to use for what, a whole-capture example, private descriptors in their scope.
- [Standards](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/STANDARDS.md): the editions implemented and counts per area; [codes not typed](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/NOT-TYPED.md).
- [Design notes](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/docs/DESIGN.md): zero-copy parse, reserved bits, checked serializers, dispatch lists.
- The same pages are in the crate's documentation as `dvb_si::pages`.

## Feature flags

| Feature | Default | Enables |
|---|---|---|
| `std` | yes | Links `std`. Off → `#![no_std]` + `alloc`. Wall-clock time needs it. |
| `legacy-charsets` | yes | KS X 1001 / GB-2312 / Big5 text (Annex A selectors 0x12–0x14) via `encoding_rs` (implies `std`). Off → `DvbText::try_decode` returns `Error::CharsetNotEnabled` for those three and `decode()` yields U+FFFD; every other Annex A charset, ISO 8859 included, decodes without it. |
| `jiff` | yes | MJD + BCD fields also as `jiff::Timestamp` (EIT `start_time_utc()`, TDT/TOT `utc_time()`), local time offsets as `jiff::SignedDuration`; the `epg` module (`EpgStore`, `PresentEventTracker`). Off → `MjdBcdDateTime` and raw bytes only. |
| `ts` | yes | `demux::SiDemux` over 188-byte packets (framing from [`mpeg-ts`](https://crates.io/crates/mpeg-ts)). Off → bring your own section bytes. |
| `serde` | no | `Serialize` on every table, descriptor and text type (`DvbText` as its decoded string). Serialize-only by design. |
| `yoke` | no | `Yokeable` on the zero-copy views + `owned::Owned<T>`. |
| `flate2` | no | zlib-decompress `compressed_module_descriptor` modules in object carousels (implies `std`). |

## Related crates

| Crate | Relationship |
|---|---|
| [`broadcast-common`](https://crates.io/crates/broadcast-common) | the `Parse` / `Serialize` traits, CRC-32/MPEG-2, MJD/BCD time, `impl_spec_display!` |
| [`mpeg-ts`](https://crates.io/crates/mpeg-ts) | TS packets, section reassembly + packetisation, PIDs — `SiDemux` sits on it, and it turns serialized sections back into packets |
| [`mpeg-pes`](https://crates.io/crates/mpeg-pes) | PES depacketisation for the elementary streams the PMT points at |
| [`dvb-t2mi`](https://crates.io/crates/dvb-t2mi), [`dvb-bbframe`](https://crates.io/crates/dvb-bbframe) | the layers *below* the TS on DVB-T2 / S2 / S2X (lockstep releases with `dvb-si`) |
| [`dvb-conformance`](https://crates.io/crates/dvb-conformance) | ETSI TR 101 290 monitoring; uses `dvb-si` for its SI checks |
| [`dvb-tools`](https://crates.io/crates/dvb-tools) | CLI analyser: `dump` / `services` / `epg` / `pids` / `t2mi` |
| [`dvb-ci`](https://crates.io/crates/dvb-ci) | EN 50221 Common Interface; builds CA_PMT from a `dvb-si` PMT |
| [`scte35-splice`](https://crates.io/crates/scte35-splice) | SCTE 35 splice_info sections (ad cueing), carried alongside SI |
| `dvb-si-py` (`bindings/python/`) | Python bindings: `parse_section(bytes) -> dict`, `Demux` |

## Upgrading

[`MIGRATION-4.0.md`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/MIGRATION-4.0.md) (3.x → 4.0: `*Section` names, `AnyTableSection`,
`table_section()`, multi-section collection), [`MIGRATION-3.1.md`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/MIGRATION-3.1.md),
[`MIGRATION-2.0.md`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/MIGRATION-2.0.md); per-release detail in [`CHANGELOG.md`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/CHANGELOG.md).

## MSRV and licence

MSRV **1.95.0** (the workspace `rust-version`; CI tests it). Licensed under either of MIT or
Apache-2.0, at your option. The vendored TSDuck registry data in `registries/` is BSD-2-Clause
(see [`registries/README.md`](https://github.com/fishloa/rust-broadcast/blob/main/dvb-si/registries/README.md)).
