# dvb-subtitle 0.11.0

_Released 2026-12-04._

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
