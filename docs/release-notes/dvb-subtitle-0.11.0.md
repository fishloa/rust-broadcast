---
status: DRAFT
---

# dvb-subtitle 0.11.0

_Released 2026-12-04._

This release follows 0.10.x and concentrates on byte-exact DVB bitmap subtitle segments. Several structs gain fields that their serialisers previously dropped, so a parsed segment now writes back the bytes it came from. The wire contract moves to `broadcast-core` 0.1, the segment dispatch trait is sealed, and a CLUT access helper moves in from the demo. This release is breaking for struct literals and patterns on the affected segment types and for imports of the wire traits.

## Highlights

- **Round trips keep trailing and reserved bytes.** `DisparityShiftUpdateSequence::trailing`, `ObjectDataSegment::reserved`, `ObjectDataPayload::Characters { trailing, .. }`, `ProgressivePixelBlock::trailing`, `RegionObjectEntry::reserved` and `DisplayDefinitionSegment::trailing` are new public fields. Bytes inside a segment's declared length that were previously dropped are now retained (R12-6, R12-10, R12-12, #4730).
- **Bad disparity updates are refused.** A `disparity_shift_update_sequence_length` too short for the fixed fields and its claimed intervals is rejected instead of reading into following bytes and fabricating regions; the excess bytes are kept for serialization (#4730).
- **CLUT entries as RGBA.** `ClutEntry::rgba`, `ClutEntry::applies_to` and `ClutDefinitionSegment::rgba` report a non-premultiplied RGBA8 value using ITU-R BT.601 reduced-range scaling, with `Y_value` 0 transparent; the helper moved from the demo (#4240). `PixelDepth` is public and `PixelDataSubBlock::depth` exposes a block's depth.
- **Checked wire I/O.** Every field uses `broadcast_core::wire::{Reader, Writer, field}` instead of the panicking `*_at` readers, with unchanged accepted input and error values (owner decision Q5).

```rust
use broadcast_core::Parse;
use dvb_subtitle::{ClutDefinitionSegment, PixelDepth};

let segment = ClutDefinitionSegment::parse(bytes)?;
let rgba = segment.rgba(0, PixelDepth::Four);
```

## Breaking changes and migration

### New fields on segment types

Add the new field to any struct literal of `DisparityShiftUpdateSequence`, `ObjectDataSegment`, `ProgressivePixelBlock`, `RegionObjectEntry` or `DisplayDefinitionSegment`. Patterns on `ObjectDataPayload::Characters` need `..` for its new `trailing` field. The added fields hold bytes already present on the wire, so a parser's serialised output becomes byte-identical rather than shorter.

### Wire contract and sealed trait

Import `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`. `OutputBufferTooSmall` carries a `what` name; shared kinds are built with `Kind::new(..)` and need `..` in a pattern. `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`.

`traits::SegmentDef` is sealed because it is implemented only by this crate's own segments. A downstream implementation has no replacement: build values through the public segment types.

## Fixed

### Segment lengths and reserved fields

- A too-short disparity update is refused; bytes past its intervals are kept (#4730).
- The reserved bit of an object data segment's flags byte and the reserved nibble of a region composition object entry are written back as received (#4730).
- Trailing bytes inside a segment's declared length are kept for object characters, compressed data and display definitions (#4730).

## Full changelog

## [0.11.0] - 2026-12-04
### Breaking

- A byte-exact round trip needs fields these types dropped: `DisparityShiftUpdateSequence::trailing`, `ObjectDataSegment::reserved`, `ObjectDataPayload::Characters { trailing, .. }` (a pattern needs `..`), `ProgressivePixelBlock::trailing`, `RegionObjectEntry::reserved` and `DisplayDefinitionSegment::trailing` are new public fields, so a struct literal of any of them needs the new field (R12-6, R12-10, R12-12, #4730).
- `traits::SegmentDef` is sealed: it is dispatch plumbing implemented by this crate's own segments only, so an associated item can be added later without breaking an implementor.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `ClutEntry::rgba` / `ClutEntry::applies_to` and `ClutDefinitionSegment::rgba`: a CLUT entry as non-premultiplied RGBA8 (ITU-R BT.601, reduced-range scaling, `Y_value` 0 transparent), moved from the demo (#4240).
- `PixelDepth` (now public) and `PixelDataSubBlock::depth`.

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).

### Fixed

- `disparity_shift_update_sequence`: a `disparity_shift_update_sequence_length` too short for the fixed fields and the `division_period_count` intervals it claims is refused instead of read past (which fabricated regions from the bytes that followed), and bytes the length counts beyond the intervals are kept, so the segment serializes back byte-identically (R12-6, #4730).
- The reserved bit of an object data segment's flags byte and the reserved nibble of a region composition object entry are written back as received (R12-10, #4730).
- Bytes inside `segment_length` after the character codes of an object data segment, after its `compressed_data`, and after the fields of a display definition segment are kept and written back, so `segment_length` survives a round trip (R12-12, #4730).

---

Published from tag `dvb-subtitle-v0.11.0`.
