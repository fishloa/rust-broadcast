# Changelog

All notable changes to `dvb-vbi` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.2] - 2027-01-01
### Changed

- `DataUnitId` is written with `spec_enum!`: names, codes, labels and `Display` are unchanged; `Reserved` is now declared after `UserDefined`, and `from_u8` is `const`.
- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.10.1] - 2026-12-19
### Changed

- Technically breaking: `PageAssembler::push()` now returns `Option<CompletedPage>`: `Some` when the field is the page header that terminates the tracked page's transmission (EN 300 706 §7.2.1), carrying the decoded header that began it and the page's styled rows as they stood at the end of that transmission (before the terminating header is applied). Callers that only feed fields ignore the result; `push` is still called the same way.
- Technically breaking: page termination follows §7.2.1 rather than the Table 2 wording: in parallel transmission mode (C11 = 0) the next page header of the same magazine ends the page, in serial mode (C11 = 1) any magazine's header does. A header that does not decode still ends a transmission in progress.

### Added

- `PageAssembler::styled_rows()`: the page's displayed rows with the EN 300 706 §12.2 Table 26 Level-1 spacing attributes applied (colours, flash, conceal, double height, box mode, mosaics), as `StyledRow`/`StyledSpan`/`StyledCell`/`TeletextStyle`/`TeletextColour`/`MosaicBlocks`/`MosaicLayout`. `display_text()` is unchanged (#5047).
- `CompletedPage`: the header that began one page transmission plus its styled rows.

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

## [0.9.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- `DataUnit::validate`'s generation rules are pinned one deviation at a time: Teletext line offsets 0/7/22 pass and 6/23 fail, WSS requires first-field line 23, Closed Captioning requires line 21, monochrome `first_pixel_position` 719 passes and 720 fails, `n_pixels` 1/251 pass and 0/252 fail, and `padded_to` accepts exactly the current length (#3226).
- Every monochrome `first_segment`/`last_segment`/`field_parity` combination decodes and re-encodes byte-exact, the `Serialize` trait impl of `DataUnitPayload` is exercised through the trait (not just the inherent methods), and a 255-byte stuffing body passes while 256 is rejected (#3227).

## [0.8.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [0.7.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.6.0] - 2026-11-07
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
- `broadcast_common::Parse` / `Serialize` implemented for the crate's wire types, delegating to the existing inherent methods (which stay); each type is round-trip tested through the traits (c6 C6-06).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidField` now wrap `broadcast_common::error` types (tuple variants; `InvalidField` field `what` is now `field`); `FieldTooWide { what, value, bits }` is replaced by `FieldOverflow(broadcast_common::error::FieldOverflow)`. Hand-written `From` impls removed.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.5.0] - 2026-10-17
### Documentation
- README and crate-root docs rewritten to the workspace documentation standard: what the crate does and does not do, a standards-supported table (edition, scope, status), feature flags, a doctested quick start, and related crates.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed (adversarial review of signalling/captions)
- **BREAKING (behavioural):** `DataUnit::serialize_into` and `DataUnit::padded_to` reject a non-zero `stuffing` on an `Opaque` or `Stuffing` payload (which own their whole `data_unit_length` body): `Opaque([DE, AD])` with stuffing 3 used to re-parse as `Opaque([DE, AD, FF, FF, FF])` with stuffing 0.

### Changed (BREAKING)
- `LineHeader` gains `reserved: u8` (the 2-bit `reserved_future_use` prefix),
  `WssDataField` gains `reserved_tail: u8` (its trailing 2 bits) and
  `DataUnit` gains `stuffing: u8` (trailing `stuffing_byte` count): reserved
  and stuffing data are now preserved typed fields, so parse -> serialize is
  byte-exact for non-conformant input too (#1106). `LineHeader::new` /
  `WssDataField::new` default the reserved bits to `11`; `DataUnit`'s
  convenience constructors default `stuffing` to 0.
- A data unit whose `data_unit_length` exceeds its typed field (the EN 301 775
  Table 1 trailing `stuffing_byte`s, e.g. a VPS/WSS/CC unit in a
  `data_identifier` 0x10-0x1F field padded to the mandated 0x2C) now parses,
  instead of being rejected as a length mismatch (#1106 W3). The stuffing bytes
  must be `0xFF` (also for a bare `0xFF` stuffing unit), else
  `Error::InvalidField`.

### Added
- `DataUnit::padded_to`, and `DataUnit::validate` / `DataField::validate`:
  the strict EN 301 775 §4.1 / §4.4.2 and Table 4/6/8/10/12 generation
  constraints (fixed 0x2C unit length for `data_identifier` 0x10-0x1F,
  per-unit line_offset / parity / framing_code / sample ranges, `11` reserved
  bits). Parsing stays tolerant; validate is opt-in (#1106 W3).

## [0.4.2] - 2026-10-13
### Fixed
- `DataUnit::serialize_into` now validates that `id` is a valid Table 3
  `data_unit_id` for the payload kind and returns the new
  `Error::DataUnitIdPayloadMismatch` instead of writing a mislabelled unit
  (e.g. `{ id: Vps, payload: Teletext }`). Added
  `DataUnitPayload::is_consistent_with`. Fields stay public; `parse` always
  yields consistent pairs. Non-breaking (`Error` is `#[non_exhaustive]`).

## [0.4.1] - 2026-10-05
### Added
- `TeletextDataField::txt_data_block_logical()` (issue #1106): a typed
  accessor returning `txt_data_block` bit-reversed into EN 300 706's own
  logical byte order (§7.1.2/§8.1/§8.2), promoting the doc-only note added
  for issue #1041 into a real, tested method — raw wire access via
  `txt_data_block` is unchanged. `VpsDataField`/`WssDataField`/
  `ClosedCaptioningDataField` gained doc notes on the same question: EN 301
  775 §4.7.2/§4.8.2 state WSS/CC bits are already in logical order (no
  reversal), and this crate does not vendor EN 300 231 so makes no bit-order
  claim for VPS.

### Fixed
- Documented (issue #1041) that `TeletextDataField::txt_data_block` bytes
  are carried in ordinary (MSB-first) byte order, which is the
  bit-reversal of the EN 300 706 byte values any Teletext decoder (e.g.
  `timed-metadata`) runs Hamming-8/4 / odd-parity against — no code change,
  this crate never decodes EN 300 706 itself.

## [0.4.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

## [0.3.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9.** No functional or API change of this
  crate's own; the bump exists solely to carry the new requirement.
  `broadcast-common` 9.0.0 changed `Encrypt::encrypt` to take `&mut self` (so a
  stateful implementor can own a running per-key IV counter — it fixes a
  duplicate-IV/two-time-pad defect), and its `Parse`/`Serialize` traits appear
  in this crate's public API, so a consumer cannot mix a `broadcast-common` 8
  build with this one. That makes it a breaking release even though no line of
  logic here moved.

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.1] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.1.0] — 2026-06-21

### Fixed

- `MonochromeDataField::parse` now rejects `n_pixels == 0` with
  `Error::InvalidField` (ETSI EN 301 775 §4.9.2: "n_pixels shall be > 0");
  previously a zero-n_pixels unit was silently accepted and re-serialized as
  non-conformant.

### Changed

- `WSS_FIELD_LEN` and `CC_FIELD_LEN` now derive from `LINE_HEADER_LEN + 2`
  instead of bare `3`, matching the self-documenting style of the other
  field-length constants.
- Named `WSS_BYTE2_DATA_MASK: u8 = 0x3F` replaces the bare `0x3F` literal in
  `WssDataField::serialize_into`.
- New `Error::InvalidField { what, reason }` variant for spec-constraint
  violations (e.g. `n_pixels > 0`).

### Tests

- `tests/label_coverage.rs` added: drift-guard that fails CI if any `pub enum`
  in `src/` lacks a `Display` impl (issue #204 convention). `Error` and
  `DataUnitPayload` are documented SKIP entries.
- Mutation-bite tests added for `TeletextDataField` (framing_code, txt_data_block),
  `WssDataField` (wss_data_block), `ClosedCaptioningDataField`
  (closed_captioning_data_block), and `MonochromeDataField` (first_segment flag,
  Y sample), so a raw-passthrough serializer cannot fake the suite.
- `every_non_opaque_data_unit_id_has_a_typed_payload` cross-check: asserts
  every non-opaque `DataUnitId` variant produces a typed `DataUnitPayload` arm
  (not `Opaque`), so a future variant added to `DataUnitId` without a dispatch
  arm fails CI.


### Added

- `DataField` — parser+serializer for the EN 301 775 §4.4.1 (Table 1) PES data
  field: a `data_identifier` byte (Table 2) followed by a loop of data units,
  walked until the buffer is exhausted and re-emitted back-to-back.
- `DataUnit` / `DataUnitId` — each data unit's `data_unit_id` (Table 3) + 8-bit
  `data_unit_length` + typed body. `data_unit_length` is recomputed from the
  typed body on serialize (no raw passthrough); parse rejects a length that does
  not match the typed payload size. `DataUnitId` carries `name()` +
  `impl_spec_display!`. ⚠ Per Table 3 (authoritative), `0xC1` is reserved, not
  Teletext (resolving the Table 1 / Table 3 conflict; see `private/specs-verified/dvb/dvb-vbi/vbi.md`).
- Typed data-unit payloads (`DataUnitPayload`):
  - `TeletextDataField` — EBU (`0x02`/`0x03`) and Inverted (`0xC0`) Teletext
    (§4.5, Table 4): shared `LineHeader` + 8-bit `framing_code`
    (`FRAMING_CODE_EBU` / `FRAMING_CODE_INVERTED`) + 42-byte opaque
    `txt_data_block` (EN 300 706 out of scope).
  - `VpsDataField` — VPS (`0xC3`, §4.6, Table 6): shared header + 13-byte block.
  - `WssDataField` — WSS (`0xC4`, §4.7, Table 8): shared header + 14-bit
    `wss_data_block` + 2-bit `reserved_future_use` `11` tail (3 bytes total).
  - `ClosedCaptioningDataField` — Closed Captioning (`0xC5`, §4.8, Table 10):
    shared header + 16-bit data block.
  - `MonochromeDataField` — monochrome 4:2:2 samples (`0xC6`, §4.9, Table 12):
    first/last segment flags + field_parity + line_offset (own first-byte
    packing, no RFU prefix), `first_pixel_position`, `n_pixels` (derived from
    `samples.len()`), and the luminance `Y_value` bytes.
  - Stuffing (`0xFF`, §4.4.1) and an `Opaque` catch-all for reserved /
    user-defined ids — both round-trip verbatim.
- `LineHeader` — the shared Teletext/VPS/WSS/CC first byte
  (reserved_future_use `11` | field_parity | 5-bit line_offset, §4.5.1 et al.).
- Length/value constants: `TXT_DATA_BLOCK_LEN`, `TELETEXT_FIELD_LEN`,
  `TELETEXT_DATA_UNIT_LENGTH` (`0x2C`), `VPS_DATA_BLOCK_LEN`, `VPS_FIELD_LEN`,
  `WSS_FIELD_LEN`, `WSS_DATA_BLOCK_MASK`, `WSS_RESERVED_TAIL`, `CC_FIELD_LEN`,
  `MONO_HEADER_LEN`, and the `ID_*` `data_unit_id` constants.
- Committed `fixtures/dvb-vbi/vbi_data_field.bin` fixture (a `data_identifier`
  `0x10` data field carrying one of every typed unit) exercised by
  `tests/fixture_data_field.rs` (decoded fields + byte-exact round-trip +
  truncation rejection + serde).
- Two runnable examples: `build_data_field` (construct + serialize from typed
  fields) and `parse_data_field` (parse the committed fixture + round-trip).
- `#![no_std]` + `alloc`; builds with `--no-default-features`.
- `serde` support behind the `serde` feature.
