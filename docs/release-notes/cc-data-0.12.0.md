# cc-data 0.12.0

_Released 2026-12-04._

This release follows `cc-data-v0.11.0`. It concentrates on CEA-608 and CEA-708 decoder fidelity against ANSI/CTA-608-E S-2019 and follows the workspace's move to the frozen `broadcast-core` wire contract. It is breaking: the shared parse, error, bit and stage types now come from `broadcast-core` 0.1, and struct-like error variants are non-exhaustive. Captions that previously lost rows on a roll-up command, kept stale text when a window changed shape, or decoded a backspace as a truncated row now follow the standard's rules. Callers walking a buffer also get the consumed length of one `cc_data()` structure from the structure itself.

## Highlights

- CEA-608 roll-up now erases both caption memories when entered, keeps the displayed base row for an RU command inside roll-up, and moves a PAC above the roll-up depth down instead of clipping it (R12-5, #4730). A live decoder therefore shows the rows a caption editor intended.
- CEA-708 window changes keep text on screen: `DefineWindow` on an existing window grows the grid with blank rows or shrinks it to the rows in use, and clamps the pen into the result (R12-4, #4730). An identical repeated `DefineWindow` no longer overwrites attributes changed with `SetWindowAttributes` or `SetPenAttributes` (§8.10.5.2).
- A CEA-708 backspace erases only the cell it backs over (R12-9, #4730), and G2 box-drawing codes `0x7A`–`0x7F` decode to their Table 17 glyphs instead of an underscore fallback.
- `Cea708Decoder::delay_commands_ignored(service)` reports the `DLY` and `DLC` commands the decoder read past without delaying (R12-16, #4730), so an application can tell viewers why text appeared at packet time.

```rust
use cc_data::decode::Cea708Decoder;

let decoder = Cea708Decoder::new();
let ignored = decoder.delay_commands_ignored(1);
```

- `CcData::consumed_len` is the exact wire length of one structure, header, triplets and marker byte included, matching what `Serialize` writes. A reader of concatenated structures advances by that length instead of recomputing the layout.
- `decode::NUM_WINDOWS` and `decode::SCREEN_ROWS` name the counts the public accessors return, so callers can size their own arrays from them instead of repeating the standard's numbers.
- Dependencies used only by tests and examples moved to dev-dependencies (#4414); the published dependency surface is smaller.

## Breaking changes and migration

### The wire contract moved to `broadcast-core`

`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire` and `impl_spec_display!` are no longer re-exported by `broadcast-common`. Name `broadcast_core::{Parse, Serialize}` where the traits must be in scope.

```rust
// before
use broadcast_common::{Parse, Serialize};
// after
use broadcast_core::{Parse, Serialize};
```

The contract is `broadcast-core` 0.1, not 1.0. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; a pattern on one keeps `..`. `BitError` now carries the shared kinds, and a bit write past the end is `OutputBufferTooSmall`; `broadcast_core::len::need_out` takes a `what` naming the structure being written. `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum, and a damage report's track is `broadcast_core::ids::TrackId` with `with_*` builders. Any public item here taking or returning those types follows them. Struct-like variants of this crate's public error enums are `#[non_exhaustive]`; match with `..`, and build one from another crate through the error type's constructor.

## Fixed

- **CEA-608 roll-up** (R12-5, #4730): entering roll-up from pop-on or paint-on erases both caption memories; an RU command inside roll-up keeps the displayed base row; a PAC whose base row is above the roll-up depth moves the base row to the depth rather than clipping the window.
- **CEA-708 windows and pen** (R12-4, R12-9, #4730): resize preserves visible text and pen writability; backspace erases one cell only; an extended service block header below 7 is ignored as §6.2.2 does not permit it (R12-14); a non-zero text tag on `SetPenAttributes` leaves other pen attributes unchanged per §8.10.5.9 as corrected by the May 2023 errata; row and column counts are clamped to the §8.10.5.2 maxima instead of being exposed as 16 and 64.
- **CEA-708 glyphs** (R12-10, #4730): G2 box-drawing codes `0x7A`–`0x7F` use their Table 17 glyphs instead of the undefined-character fallback.

## Full changelog

## [0.12.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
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

Published from tag cc-data-v0.12.0.
