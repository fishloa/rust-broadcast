---
status: DRAFT
---

# dvb-t2mi 17.0.0

_Released 2026-12-04._

This release follows the published 16.0.0 release; the interim 16.0.1 was prepared but never published, and its version-only entry is now folded into this one. The major is driven by the family: the wire contract lives in `broadcast-core` 0.1, and a `broadcast-common` epoch change is major-class under the workspace rule. Inside T2-MI the visible changes are a caller-supplied raw hunt bound and one shared TS packet reassembler built on `mpeg-ts`. This release is breaking for imports of the wire traits and for callers of `T2miPump::raw`.

## Highlights

- **Raw-mode resynchronisation is bounded by the caller.** `T2miPump::raw` takes `RawLimits { hunt_bytes }`, so a corrupted raw stream that never produces a CRC-valid packet cannot grow the hunt buffer without limit. Bytes beyond the bound are discarded and counted, not silently dropped from the statistics.
- **One TS reassembler.** `ts::PacketReassembler` now uses `mpeg_ts::unit::UnitReassembler`: back-to-back packets and an authoritative pointer decide framing. An empty PUSI payload drops sync, and a continuation with no packet in progress is ignored only where the format forbids it.
- **Repeated TS packets are handled once.** `feed_with_continuity` discards a legally repeated packet, and the pump uses that rule instead of a private copy.
- **Shared CRC and checked wire code.** The packet and L1-pre CRC use `broadcast_common::crc32_mpeg2`; the wire traits and error kinds come from `broadcast-core` with checked field reads and writes.

```rust
use dvb_t2mi::pump::{RawLimits, T2miPump};

let limits = RawLimits { hunt_bytes: 32_808 };
let mut pump = T2miPump::raw(limits);
```

## Breaking changes and migration

### Wire contract moved to `broadcast-core`

`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire` and `impl_spec_display!` now come from `broadcast_core`, which re-exports nothing through `broadcast-common`. Change `use broadcast_common::{Parse, Serialize};` to `use broadcast_core::{Parse, Serialize};`.

`broadcast_core::bits::BitError` carries the shared kinds; a bit write past the end is `OutputBufferTooSmall` with a `what` name. `BitError::into_error` takes no argument and the lossy `From<BitError> for BufferTooShort` is gone. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`, so a pattern needs `..`.

`stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result` and `Demand` is an enum; any public signature that takes those types follows them.

### Raw pump bound

`T2miPump::raw` takes `RawLimits { hunt_bytes }` instead of choosing the buffer bound itself. A packet can be at most `6 + 8192 + 4` bytes, so a value at least that large spans a whole maximum-size packet; a smaller value trades reach for memory.

## Fixed

### Reassembly and framing

- The packet reassembler discards a legally repeated TS packet through `feed_with_continuity` (#4402).
- The packet and L1-pre CRC seal and check use the shared `broadcast_common::crc32_mpeg2::{seal, verify}` (#4408).

## Full changelog

## [17.0.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `pump::T2miPump::raw` takes a `pump::RawLimits { hunt_bytes }`: the raw-mode resynchronisation buffer bound is the caller's, not the crate's `8202 * 4` (#4583).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `broadcast_core::bits::BitError` variants carry `what` (the field being read or written) and `BitReader`/`BitWriter`/`BitBuf` calls take it; `BitError::into_error` takes no argument and the lossy `From<BitError> for BufferTooShort` is gone.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- Version-only lockstep patch with `dvb-bbframe` 16.0.1; no change in this crate.

- `ts::PacketReassembler` is built on `mpeg_ts::unit::UnitReassembler` (back-to-back packets, authoritative pointer); an empty PUSI payload now drops sync and a continuation with no packet in progress is ignored only for formats that forbid it (#4402).

### Fixed

- The T2-MI packet and L1-pre CRC seal and check go through `broadcast_common::crc32_mpeg2::{seal, verify}` (#4408).
- `ts::PacketReassembler::feed_with_continuity` discards a legally repeated TS packet; the pump uses it instead of a private copy of the rule (#4402).

---

Published from tag `v17.0.0`.
