---
status: DRAFT
---

# dvb-bbframe 17.0.0

_Released 2026-12-04._

This release follows the published 16.0.0 release and folds in the 16.0.1 fix that was prepared but never published. The major is a family move: the wire contract now lives in `broadcast-core` 0.1 and the `broadcast-common` epoch change is major-class for the whole lockstep set. Within this crate the work is a safety and fidelity pass: every wire field goes through checked reads and writes, and the carried user-packet layout change that could underflow a stride is fixed. This release is breaking only through the moved wire imports and the shared error and damage types.

## Highlights

- **No panic on a changed user-packet layout.** `CarryOverExtractor` records the mode and stride a partial user packet was collected under. If the next frame's UPL, ISSYI or NPD stride differs, or a normal and high-efficiency frame follow one another, it discards the partial packet, counts one `partial_discards` and resynchronises at `SYNCD` instead of underflowing `stride - pos`.
- **Checked wire I/O throughout.** BBHEADER fields now use `broadcast_core::wire::{Reader, Writer, field}`; the local panicking `be_u16_at` reader is gone. Accepted bytes and error values are unchanged, so this is a safety change, not a format change.
- **Named framing constants.** `SYNCD_NO_UP_START` names the `0xFFFF` value meaning no user packet starts in the data field, and the UP-size and sync-byte constants now document their spec basis rather than importing a TS packet constant from another crate's domain.
- **One contract for wire types.** `Parse`, `Serialize`, the shared error kinds, reserved fields and bit I/O come from `broadcast-core`; consumers importing them from `broadcast-common` must change the path.

```rust
use dvb_bbframe::header::Bbheader;
use broadcast_core::Parse;

let header = Bbheader::parse(bytes)?;
```

## Breaking changes and migration

### Wire contract moved to `broadcast-core`

Change `use broadcast_common::{Parse, Serialize};` to `use broadcast_core::{Parse, Serialize};`. The same applies to `len`, `bits`, `error`, `reserved`, `timescale` and `wire`: `broadcast-common` re-exports none of them.

`OutputBufferTooSmall` now carries a `what` name and is built with the shared `Kind::new(..)` constructor; a pattern on a shared error kind needs `..`. `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage uses `broadcast_core::ids::TrackId` with `with_*` builders. Struct-like variants of this crate's public errors are `#[non_exhaustive]`, so match them with `..`.

### No constructor migration in this crate

`CarryOverExtractor`'s public feeding methods are unchanged. Only its behaviour on a changed layout is new: a discarded partial packet is a counted event, not an error or a panic.

## Fixed

### BBFrame framing

- A partial user packet carried across frames no longer underflows when the new frame's stride is not larger than the carried byte count; it is discarded and counted (#4049, folded from 16.0.1).

### Field access

- All BBHEADER multi-byte fields are read and written through their slices using the checked `broadcast_core::wire` family, replacing byte-by-byte offset pairs and the panicking `*_at` reader (owner decision Q5); serialised bytes are unchanged.

## Full changelog

## [17.0.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- the UP-size and sync-byte constants document their spec basis and why they are not imported from `mpeg-ts` (#4411).
- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers (the local `be_u16_at` is gone); accepted input and error values are
  unchanged (owner decision Q5).
- Internal: the BBHEADER's multi-byte fields are read and written through their slices instead of byte-by-byte offset pairs. No output byte change.

### Fixed
- `CarryOverExtractor` no longer panics (debug) or indexes out of bounds (release) when a frame's user-packet layout changes while a partial packet is carried over (#4049). The carry records the mode and stride it was collected under; an NM frame whose `UPL`/ISSYI/NPD stride differs, or a HEM frame after an NM carry (or the reverse), now discards the partial packet, counts one `partial_discards`, and resyncs at `SYNCD`. Before, `stride - pos` underflowed when the new stride was not larger than the carried byte count, against the crate's never-panic-on-malformed-input contract.

### Added
- `SYNCD_NO_UP_START` (`0xFFFF`), the `SYNCD` value meaning no user packet starts in the data field. The extractor, CRC-8, roll-off and ISSY decoders now use named constants in place of bare numeric literals; behaviour is unchanged.

---

Published from tag `v17.0.0`.
