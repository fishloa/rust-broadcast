# dvb-vbi

[![Crates.io](https://img.shields.io/crates/v/dvb-vbi.svg)](https://crates.io/crates/dvb-vbi)
[![docs.rs](https://img.shields.io/docsrs/dvb-vbi)](https://docs.rs/dvb-vbi)

VBI (Vertical Blanking Interval) data carriage in DVB: parser and serializer for the
EN 301 775 PES data field, covering VPS, WSS, Closed Captioning, EBU/Inverted
Teletext and monochrome 4:2:2 luminance sample data units, plus the EN 300 706
decode of a carried Teletext page.

Depends on `broadcast-common` and `broadcast-core`; fed from `mpeg-ts` and
`mpeg-pes`, and feeds `caption-convert`. The
[crate-root guide](https://docs.rs/dvb-vbi) has the quickstart, the
`How do I...` task index, the module map, feature flags and spec citations.

## Install

```toml
[dependencies]
dvb-vbi = "0.10"
```

## What it does / what it does not

**Does.** VBI data (analogue lines carrying teletext, widescreen signalling,
line-21 captions, VPS) is carried in a DVB PES packet with
`stream_id = private_stream_1` (`0xBD`). This crate decodes the data field that
follows the PES header into typed data units and serializes it back
byte-for-byte. Users are stream analysers, re-multiplexers and anything
regenerating VBI services from a DVB stream.

**Does not.**
- It does not turn a decoded Teletext page into subtitle cues (see
  `caption-convert`), process enhancement packets, or select among subpages.
- It does not decode CEA-608 characters from the 16-bit closed-caption block, or
  interpret WSS aspect-ratio codes or VPS fields (see `cc-data` and
  `caption-convert` for captions).
- It does not re-insert VBI into analogue video, and does not parse the PES
  header or TS (use `mpeg-ts` and `mpeg-pes`) or the PMT `VBI_data_descriptor`
  (`dvb-si`).

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ETSI EN 301 775 V1.2.1 §4.4.1 | The PES data field: `data_identifier`, data units with their `data_unit_id` and length, stuffing (Tables 1 to 3); trailing stuffing bytes are kept as a count | both | none known (not compared with the text) |
| ETSI EN 301 775 V1.2.1 §4.5 | EBU Teletext (`0x02`, `0x03`) and Inverted Teletext (`0xC0`) data units: line header, framing code and the 42-byte block | both | none known (not compared with the text) |
| ETSI EN 301 775 V1.2.1 §4.6, §4.7 | VPS (`0xC3`) and WSS (`0xC4`) data units: line header, the VPS block as 13 bytes, the WSS block as a 14-bit value plus the reserved tail | both | The fields inside the VPS and WSS blocks (they belong to EN 300 231 and EN 300 294, which are not implemented) |
| ETSI EN 301 775 V1.2.1 §4.8 | Closed captioning (`0xC5`) data unit: line header and the 16-bit block | both | Decoding the block into EIA-608 characters (see `cc-data`) |
| ETSI EN 301 775 V1.2.1 §4.9 | Monochrome 4:2:2 sample (`0xC6`) data unit: segment flags, parity, offset, pixel position, Y values | both | none known (not compared with the text) |
| ETSI EN 301 775 V1.2.1 Table 3 | Reserved and user-defined data units: the id and the payload, as bytes | both | Typing a payload a user defines |
| ETSI EN 300 706 V1.2.1 (feature `teletext`) | Level 1 teletext pages: packet structure (§7.1), Hamming 8/4 and odd parity (§8.1, §8.2), page header (§9.3.1), page termination (§7.2.1), start and end box, spacing attributes as styled rows (§12.2 Table 26), national options (§15.1, §15.2, Tables 35 and 36, Latin G0) | read (Hamming 8/4 also write) | X/26 enhancement packets; ESC (1/B) has no effect; the sub-code is ignored when matching pages |

Not there at all: ETSI EN 300 472, EN 300 231 (VPS) and EN 300 294 (WSS) as standards; only the DVB carriage of their data is read.

Spec ambiguity: Table 1's parse branch routes `data_unit_id` `0xC1` to
`txt_data_field()`, but Table 3 marks `0xC1` as reserved (discard). This crate
follows Table 3, so `0xC1` decodes as `DataUnitId::Reserved`.

## Feature flags

| Feature | Default | Effect |
|---|---|---|
| `std` | yes | Links `std`. Without it the crate is `#![no_std]` + `alloc`. |
| `teletext` | yes | The EN 300 706 page decode (`teletext::PageAssembler`, `teletext::PageHeader`, `teletext::decode_hamming_8_4`, `teletext::latin_g0_char`, `teletext::NationalOption`, the styled-row types). |
| `serde` | no | `serde::Serialize` derives on public types. |

## Quick start

```rust
use dvb_vbi::{DataField, DataUnit, LineHeader, VpsDataField, WssDataField};

let vps = DataUnit::vps(VpsDataField {
    header: LineHeader::new(true, 16),
    vps_data_block: [0u8; 13],
});
let wss = DataUnit::wss(WssDataField::new(LineHeader::new(true, 23), 0x1234));
let field = DataField::new(0x10, vec![vps, wss]);

let mut buf = vec![0u8; field.serialized_len()];
field.serialize_into(&mut buf).unwrap();
assert_eq!(DataField::parse(&buf).unwrap(), field);
```

Runnable examples: `cargo run -p dvb-vbi --example build_data_field`,
`--example parse_data_field` and `--example teletext_page`.

## What is implemented

- `DataField`: `data_identifier` plus a loop of `DataUnit`s.
- `DataUnit` / `DataUnitId` / `DataUnitPayload`: id (Table 3), length, typed
  body, trailing stuffing count, with convenience constructors
  (`DataUnit::vps`, `::wss`, `::teletext`, ...).
- `LineHeader`: the shared first byte (2-bit reserved prefix, field parity,
  5-bit line offset).
- `TeletextDataField`, `VpsDataField`, `WssDataField`,
  `ClosedCaptioningDataField`, `MonochromeDataField`.
- `teletext`: the EN 300 706 decode of a `TeletextDataField`'s block —
  `PageAssembler` (one `(magazine, page)` composed into display text, with
  `display_text()`/`push`/`unrendered_attributes()` and `styled_rows()`;
  `push` returns the `CompletedPage` when a header ends a page transmission),
  `PageHeader` (`parse`), `decode_hamming_8_4` /
  `encode_hamming_8_4`, `decode_packet_address` / `PacketAddress`,
  `NationalOption`, `latin_g0_char`, and the styled-row types `StyledRow`,
  `StyledSpan`, `StyledCell`, `TeletextStyle`, `TeletextColour`,
  `MosaicBlocks`, `MosaicLayout`.
- `Error` (`#[non_exhaustive]`): `BufferTooShort`, `OutputBufferTooSmall`,
  `InvalidDataUnitLength`, `FieldOverflow`, `InvalidField`, `DataUnitIdPayloadMismatch`.

## Design notes

- Symmetric `Parse` / `Serialize`; parse then serialize is byte-identical,
  tested on a committed capture (`subtitles/vbi-data-field.bin` via `test-fixtures`).
- No raw passthrough: reserved bits and stuffing are typed fields, so
  non-conformant input still round-trips; `Opaque`/`Stuffing` units that own
  their whole body reject a non-zero extra stuffing count on serialize.
- Hostile input never panics (`tests/it/hostility.rs`).
- Public enums are `#[non_exhaustive]` with `name()` and `Display`.
- `no_std` + `alloc`.

## Related crates

Depends only on `broadcast-common` and `broadcast-core`. Typical pipeline: `mpeg-ts` -> `mpeg-pes`
-> `dvb-vbi`. `dvb-si` carries the PMT descriptors that signal VBI streams;
`cc-data` and `caption-convert` handle caption content (`caption-convert` turns
a `teletext::PageAssembler`'s display text into WebVTT/SRT cues).

## MSRV and licence

Rust 1.95.0. MIT OR Apache-2.0.
