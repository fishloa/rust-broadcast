# dvb-t2mi 17.0.0

_Released 2026-12-04._

### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `pump::T2miPump::raw` takes a `pump::RawLimits { hunt_bytes }`: the raw-mode resynchronisation buffer bound is the caller's, not the crate's `8202 * 4` (#4583).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `broadcast_core::bits::BitError` variants carry `what` (the field being read or written) and `BitReader`/`BitWriter`/`BitBuf` calls take it; `BitError::into_error` takes no argument and the lossy `From<BitError> for BufferTooShort` is gone.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- `ts::PacketReassembler` is built on `mpeg_ts::unit::UnitReassembler` (back-to-back packets, authoritative pointer); an empty PUSI payload now drops sync and a continuation with no packet in progress is ignored only for formats that forbid it (#4402).

### Fixed

- The T2-MI packet and L1-pre CRC seal and check go through `broadcast_common::crc32_mpeg2::{seal, verify}` (#4408).
- `ts::PacketReassembler::feed_with_continuity` discards a legally repeated TS packet; the pump uses it instead of a private copy of the rule (#4402).

---

Published from tag `dvb-t2mi-v17.0.0`.
