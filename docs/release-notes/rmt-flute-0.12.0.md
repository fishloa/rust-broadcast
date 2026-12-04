# rmt-flute 0.12.0

_Released 2026-12-04._

### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `LctHeader::parse` and `HeaderExtension::parse` (the `(value, used)` forms)
  are `broadcast_core::ParsePrefix::parse_prefix`; their `Parse` impls are
  unchanged.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it; `UnsupportedVersion::found` is `u32`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `EXT_CONTENT_LEN` (the fixed-length EXT_FDT/EXT_CENC content width, RFC 6726 §3.4.1/§3.4.3) and `SUBTYPE_TRAILING_LEN` (the reserved trailing bytes of a NORM_CMD sub-type word, RFC 5740 §4.2.3): the lengths those crates' public accessors name, so the signatures resolve to documented constants.

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).
- dependencies only tests/examples use moved to dev-dependencies (#4414).

---

Published from tag `rmt-flute-v0.12.0`.
