---
status: DRAFT
---

# dvb-vbi 0.10.0

_Released 2026-12-04._

This release follows 0.9.x. Teletext decoding moves into the crate that carries the Teletext data field, under the new `teletext` feature, and two `PageAssembler` faults are fixed: corrupted row-0 headers no longer turn another page's rows into subtitle text, and data fields with the wrong framing code are ignored. The crate also gains an accessor for control codes it renders as spaces, and moves its wire and prefix traits to `broadcast-core` 0.1. This release is breaking for imports of the wire traits and for callers of `DataUnit::parse`.

## Highlights

- **Teletext decoding lives here.** The `teletext` feature (on by default) carries `PageAssembler`, `PageHeader`, `decode_hamming_8_4`/`encode_hamming_8_4`, `decode_packet_address`/`PacketAddress`, `NationalOption` and `latin_g0_char`, moved from `timed-metadata`. A carriage-only consumer can turn the feature off; `TXT_DATA_BLOCK_LEN` keeps its path and meaning.
- **A damaged page header ends the page.** `PageAssembler::push` ends the tracked page when a row-0 header on that magazine has Hamming 8/4 bytes that do not decode, so following rows from another page are no longer shown (#4730).
- **Foreign framing codes are ignored.** A data field whose `framing_code` is not the EBU Teletext one no longer reaches the page assembler (#4730).
- **Unrendered attributes are reported.** `PageAssembler::unrendered_attributes()` counts colour, flash, size and concealment codes inside the displayed area that were rendered as spaces, so a converter can say what it did not carry (#4730).

```rust
use dvb_vbi::PageAssembler;

let mut pages = PageAssembler::new(magazine, page);
let dropped = pages.unrendered_attributes();
```

## Breaking changes and migration

- `DataUnit::parse` is now the `broadcast_core::ParsePrefix::parse_prefix` method. Import `broadcast_core::ParsePrefix` to parse a data unit and obtain the consumed length.
- Import `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`. `OutputBufferTooSmall` carries a `what` name; shared kinds are built with `Kind::new(..)` and need `..` in a pattern. `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`.
- The `teletext` feature is on by default. A consumer that only carries VBI data can disable it to avoid the decoder.

## Fixed

### Teletext page assembly

- A row-0 header that fails Hamming 8/4 decoding ends the tracked page (#4730).
- Data fields without the EBU Teletext framing code are ignored (#4730).

## Full changelog

## [0.10.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `DataUnit::parse` is `broadcast_core::ParsePrefix::parse_prefix`.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `PageAssembler::unrendered_attributes()`: the control codes (colour, flash, size, concealment) inside the displayed area, each rendered as a space, so a converter can report the attributes it did not carry (R12-16, #4730).
- `teletext` (on by default): the ETSI EN 300 706 decode of a carried
  `TeletextDataField`'s `txt_data_block`, moved here from `timed-metadata` so
  the crate that carries a Teletext page also decodes it — `PageAssembler`
  (one `(magazine, page)` composed into display text), `PageHeader`,
  `decode_hamming_8_4` / `encode_hamming_8_4`, `decode_packet_address` /
  `PacketAddress`, `NationalOption` and `latin_g0_char`. `TXT_DATA_BLOCK_LEN`
  keeps its path and meaning. A carriage-only consumer turns the feature off.

### Fixed

- `PageAssembler::push`: a row-0 header on the tracked magazine whose Hamming 8/4 bytes do not decode now ends the tracked page, so the rows that follow it (another page's) are no longer shown as subtitle text (R12-1, #4730).
- `PageAssembler::push` ignores a data field whose `framing_code` is not the EBU Teletext one (R12-15, #4730).

---

Published from tag `dvb-vbi-v0.10.0`.
