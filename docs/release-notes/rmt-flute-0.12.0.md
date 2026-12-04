---
status: DRAFT
---

# rmt-flute 0.12.0

_Released 2026-12-04._

This release follows 0.11.x and aligns with the shared `broadcast-core` 0.1 wire contract. The LCT header and header extension prefix parsers move to `ParsePrefix`, two fixed lengths that appear in public accessors become named constants, and every field access now goes through the checked `broadcast_core::wire` family. Dependencies used only by tests and examples are dev-dependencies, so a consumer no longer builds them. This release is breaking for callers of the `(value, used)` prefix helpers and for imports of the wire traits.

## Highlights

- **Prefix parsing is explicit.** `LctHeader::parse` and `HeaderExtension::parse` no longer return the consumed length; their `ParsePrefix` implementations are `parse_prefix`, returning `(header, used)`. The ordinary `Parse` implementations are unchanged.
- **Named fixed lengths.** `EXT_CONTENT_LEN` names the three-byte fixed content of EXT_FDT and EXT_CENC (RFC 6726 §3.4.1 and §3.4.3), and `SUBTYPE_TRAILING_LEN` names the trailing reserved bytes of a NORM_CMD sub-type word (RFC 5740 §4.2.3). The accessors that return them now have documented constants behind their signatures.
- **Checked field I/O.** All wire fields use `broadcast_core::wire::{Reader, Writer, field}` instead of the panicking `*_at` readers; accepted bytes and error values are unchanged (owner decision Q5).
- **Leaner dependency set.** Dependencies used only by tests and examples moved to dev-dependencies (#4414).

```rust
use broadcast_core::ParsePrefix;
use rmt_flute::LctHeader;

let (header, used) = LctHeader::parse_prefix(bytes)?;
```

## Breaking changes and migration

- Replace `LctHeader::parse(bytes)?` and `HeaderExtension::parse(bytes)?` with `LctHeader::parse_prefix(bytes)?` and `HeaderExtension::parse_prefix(bytes)?` where the consumed length is needed. Import `broadcast_core::ParsePrefix`. The `Parse` implementations remain for callers that only need the value.
- Import `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`. `OutputBufferTooSmall` carries a `what` name, shared kinds are built with `Kind::new(..)` and need `..` in a pattern, and `UnsupportedVersion::found` is a `u32`.
- `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`. Struct-like variants of this crate's errors are `#[non_exhaustive]`.

## Fixed

No functional fixes in this release. The format, accepted input and error values are unchanged by the checked I/O migration.

## Full changelog

## [0.12.0] - 2026-12-04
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
