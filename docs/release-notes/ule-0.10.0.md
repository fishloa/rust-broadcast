# ule 0.10.0

_Released 2026-12-04._

### Breaking

- Follows the broadcast-core 1.0 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- `UleReceiver` is built on `mpeg_ts::unit::UnitReassembler` (SNDU framing, `DiscardRest`, `MatchRemaining`); new dependency on `mpeg-ts` (#4402).
- The CRC-32 trailer is written and checked through `broadcast_common::crc32_mpeg2::{seal, verify, verify_trailer}`; the local copies are gone, with no change in behaviour (#4408).

### Fixed

- `UleReceiver::push_with_continuity` discards a legally repeated TS packet (same counter, identical payload) instead of appending it twice (#4402).

---

Published from tag `ule-v0.10.0`.
