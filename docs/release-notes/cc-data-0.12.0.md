# cc-data 0.12.0

_Released 2026-12-04._

### Breaking

- Follows the broadcast-core 1.0 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.

### Added

- `Cea708Decoder::delay_commands_ignored(service)`: how many `DLY` and `DLC` commands a service has carried, which the decoder reads past without applying a delay (R12-16, #4730).
- `CcData::consumed_len`: the byte length of one structure on the wire (header,
  `cc_count` triplets, marker byte), the same length `Serialize` writes, so a
  caller walking a buffer of concatenated `cc_data()` structures advances by
  the structure's own length instead of recomputing the layout.
- `decode::NUM_WINDOWS` and `decode::SCREEN_ROWS`, the window and row counts their public accessors return, so a caller can size its own arrays from them.

### Changed

- dependencies only tests/examples use moved to dev-dependencies (#4414).

### Fixed

- CEA-608 roll-up honours ANSI/CTA-608-E S-2019 Annex C.10/C.15/C.4: entering roll-up from pop-on or paint-on erases both caption memories, an RU command inside roll-up keeps the displayed base row, and a PAC whose base row is above the roll-up depth moves the base row down to the depth instead of clipping the window (R12-5, #4730).
- CEA-708: `DefineWindow` on an existing window with another row count keeps the text on screen and leaves the pen writable; the grid grows with blank rows or shrinks keeping the rows the pen needs, and the pen is clamped into it (R12-4, #4730).
- CEA-708: `BS` erases the one cell it backs over instead of truncating the rest of the row (R12-9, #4730).
- CEA-708: an extended service block header carrying a number below 7, which §6.2.2 does not permit, is ignored instead of being routed to service 1-6 (R12-14, #4730).
- CEA-708: `SetPenAttributes` with a non-zero text tag leaves the other pen attributes unchanged, as §8.10.5.9 (corrected by the May 2023 errata) requires; a zero text tag still applies them.
- CEA-708: an identical repeated `DefineWindow` is ignored, so it no longer reapplies preset styles over attributes changed by `SetWindowAttributes` or `SetPenAttributes` (§8.10.5.2).
- CEA-708: out-of-range `DefineWindow` row and column counts are clamped to the §8.10.5.2 maxima (12 rows, 42 columns) instead of being exposed as 16 and 64.
- CEA-708: G2 box-drawing codes `0x7A`–`0x7F` decode to their Table 17 glyphs instead of the undefined-character underscore fallback.

---

Published from tag `cc-data-v0.12.0`.
