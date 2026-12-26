# dvb-subtitle

DVB bitmap subtitling segment parser and serializer, per ETSI EN 300 743 V1.6.1.

[![crates.io](https://img.shields.io/crates/v/dvb-subtitle.svg)](https://crates.io/crates/dvb-subtitle)
[![docs.rs](https://docs.rs/dvb-subtitle/badge.svg)](https://docs.rs/dvb-subtitle)
[![licence](https://img.shields.io/crates/l/dvb-subtitle.svg)](#msrv-and-licence)

Depends only on `broadcast-core`; fed from `mpeg-ts` and `mpeg-pes`. The
[crate-root guide](https://docs.rs/dvb-subtitle) has the quickstart, the
`How do I...` task index, the module map, feature flags and spec citations.

## Install

```toml
[dependencies]
dvb-subtitle = "0.11"
```

## What it does / what it does not

**Does.** Takes the reassembled PES data field of a DVB subtitle stream (the
payload of a PES packet carrying `data_identifier` 0x20) and returns typed
segments: page, region, CLUT, object, display definition, disparity
signalling, alternative CLUT, end of display set and stuffing. Every segment
serializes back to the same bytes. Typical users are subtitle extractors,
stream analysers and head-end tooling.

**Does not.**
- It is not a player. The `decoder` module groups a service's segments into
  display sets and composes a page into straight RGBA8 region bitmaps (with
  the `std` feature it also inflates a progressive pixel block); it draws no
  text from character codes (they are reported as damage and omitted), applies
  no disparity, and reads no clock.
- It does not convert DVB bitmap subtitles to text or WebVTT/SRT (no OCR);
  `caption-convert` documents that as a gap.
- It does not demultiplex TS or reassemble PES; use `mpeg-ts` and `mpeg-pes`.
- It does not parse the PMT `subtitling_descriptor`; that lives in `dvb-si`.

## Standards supported

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| ETSI EN 300 743, Digital Video Broadcasting (DVB); Subtitling systems | V1.6.1 (2018-10), checked against `private/specs-md/INDEX.md` | §6.2 PES data field (Table 3: `data_identifier` 0x20, `subtitle_stream_id` 0x00, end marker 0xFF) | Full | Trailing bytes after the last segment are kept for byte-exact round-trip; a truncated segment is reported, not refused |
| | | §7.2.0 generic segment, Table 7 `SegmentType`; §7.2.1 display definition (0x14) with `DisplayWindow`; §7.2.2 page composition (0x10) with `PageState`; §7.2.3 region composition (0x11) with `CharacterPixelCodes`; §7.2.4 CLUT definition (0x12) (Y/Cr/Cb per ITU-R BT.601 studio range, T max + 1 transparent); §7.2.6 end of display set (0x80); stuffing (0xFF) | Full | `conformance()` reports the EN 300 743 shall rules as `broadcast_core::damage::Damage` |
| | | §7.2.5 object data (0x13): 2/4/8-bit pixel-data sub-blocks, map tables, character strings, progressive pixel block header | Partial | Progressive pixel data is typed-opaque (compressed bytes); pixel runs are decoded on request, no rendering |
| | | §7.2.7 disparity signalling (0x15), §7.2.8 alternative CLUT (0x16) with typed `ClutParameters` | Full | |
| | | §5 decoder model (§5.1 page state machine, §5.2 memory, §5.3 cumulative, §5.4 rendering), §9 depth reductions, §10 defaults, §7.2.5 progressive pixel block | Partial | `decoder` module: display-set collection, epoch state machine and RGBA region output; progressive blocks inflate behind `std`; disparity signalling is parsed but not applied. PMT subtitling descriptor is in `dvb-si` |

Segment types with no typed implementation parse as `AnySegment::Unknown`;
a recognised type whose typed parse fails becomes `AnySegment::Malformed`.
Both re-serialize their body verbatim, so a capture never fails to round-trip
because of one bad segment.

**Refuse or report.** Parse returns `Err` only when framing is lost (a bad
`sync_byte`, a sub-block whose length cannot be determined, a reserved
`output_bit_depth`, a `data_identifier` other than 0x20). Everything else is
kept verbatim so `serialize(parse(x)) == x` (a partial trailing entry, extra
bytes, a truncated trailing segment, reserved enum values as `Reserved(v)`),
and `conformance()` reports each EN 300 743 shall rule the input breaks as
`broadcast_core::damage::Damage`.

## Feature flags

| Feature | Default | Effect |
|---|---|---|
| `std` | yes | Links `std` (`broadcast-common/std`, `thiserror/std`). Without it the crate is `#![no_std]` + `alloc`. |
| `serde` | no | `serde::Serialize` on segments (serialize-only, camelCase external tagging). |

## Quick start

```rust
use broadcast_core::Parse;
use dvb_subtitle::{PesDataField, DATA_IDENTIFIER, SYNC_BYTE, END_OF_PES_MARKER};

let bytes = [
    DATA_IDENTIFIER,               // 0x20
    0x00,                         // subtitle_stream_id
    SYNC_BYTE,                     // 0x0F
    0x80, 0x00, 0x01, 0x00, 0x00, // end_of_display_set
    END_OF_PES_MARKER,               // 0xFF
];
let field = PesDataField::parse(&bytes).unwrap();
assert_eq!(field.segments.len(), 1);
```

Three runnable examples ship in `examples/` (`parse_segment`, `parse_full_pes`, `roundtrip`);
run with `cargo run -p dvb-subtitle --example <name>`.

## What is implemented

- **Container:** `PesDataField` (data identifier, stream id, segment list, end
  marker) and the dispatch enum `AnySegment` (9 typed variants plus `Unknown`
  and `Malformed`; `AnySegment::DISPATCHED_SEGMENT_TYPES` lists the codes).
- **Composition:** `PageCompositionSegment` (with `PageState`),
  `RegionCompositionSegment` (`RegionDepth`, `RegionLevelOfCompatibility`,
  `ObjectType`, `ObjectProviderFlag`), `DisplayDefinitionSegment`,
  `EndOfDisplaySetSegment`, `StuffingSegment`.
- **Colour:** `ClutDefinitionSegment`/`ClutEntry` (full and reduced-range
  entries, `applies_to(PixelDepth)` and `rgba()` accessors), `AlternativeClutSegment`
  (`DynamicRangeAndColourGamut`, `OutputBitDepth`, `ColourComponentType`).
- **Objects:** `ObjectDataSegment` with `ObjectDataPayload` (interlaced pixel
  sub-blocks, character codes, progressive block, reserved), `PixelDataSubBlock`,
  `PixelDepth`, `PixelRun` iterator.
- **3D:** `DisparitySignallingSegment` (regions, subregions, shift update
  sequences).
- **Errors:** `Error` (`#[non_exhaustive]`), including `FieldOverflow` for a
  value wider than its wire field.

## Design notes

- Zero-copy: parsed structs borrow `&'a [u8]` from the input.
- Symmetric `Parse` / `Serialize`; parse then serialize is byte-identical, and
  serialize then parse compares equal. Tested against real subtitle PES from
  the committed captures, intact PES only (m6, tnt-5w and, when checked out,
  the private French TNT captures; `tests/it/fixture_subtitle.rs`).
- Serializers reject a value wider than its bit-field (`Error::FieldOverflow`)
  instead of masking; reserved code values are carried verbatim as `Reserved(v)`.
- Hostile input never panics (`tests/it/hostility.rs`: truncation at every length,
  mutation of every byte).
- Public enums are `#[non_exhaustive]` and carry `name()` + `Display`.
- `no_std` + `alloc`; MSRV 1.95.0.

## Related crates

Depends on `broadcast-core` only at runtime (`mpeg-pes` is a dev-dependency
for the fixture test). Feed it from `mpeg-ts` -> `mpeg-pes`. `dvb-si` parses the
PMT/SDT descriptors that locate the subtitle PID. `caption-convert` does
text-caption conversion and documents bitmap subtitles as unsupported.

## MSRV and licence

Rust 1.95.0. MIT OR Apache-2.0.
