---
status: DRAFT
---

# ule 0.10.0

_Released 2026-12-04._

This release follows 0.9.x. ULE SNDU reassembly now uses the same TS unit reassembler as the other MPEG-2 TS carriers, and the CRC-32/MPEG-2 trailer uses the shared implementation. The visible fix is that a legally repeated TS packet is no longer appended twice. The breaking surface is the location of the wire traits and the shared error kinds; no wire format changed.

## Highlights

- **One TS reassembler.** `UleReceiver` is built on `mpeg_ts::unit::UnitReassembler` with `DiscardRest` and `MatchRemaining` framing, replacing a private ULE-specific reassembly loop; `mpeg-ts` is a new dependency (#4402).
- **Repeated packets are discarded.** `push_with_continuity` now ignores a packet with the same continuity counter and identical payload instead of appending its SNDU bytes twice (#4402).
- **Shared CRC.** The trailer is written and checked with `broadcast_common::crc32_mpeg2::{seal, verify, verify_trailer}`; the local copies are gone and the bytes are unchanged (#4408).
- **Shared wire contract.** `Parse`, `Serialize` and the other wire modules live in `broadcast-core` 0.1, and the shared error kinds are built through their constructors.

```rust
use ule::UleReceiver;

let mut receiver = UleReceiver::new();
```

## Breaking changes and migration

- Import `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`.
- `OutputBufferTooSmall` carries a `what` name; shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`, so a pattern needs `..`. `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`.
- Struct-like variants of this crate's public errors are `#[non_exhaustive]`; match them with `..`.

## Fixed

### TS framing

- A legally repeated TS packet is discarded by `push_with_continuity` rather than appended twice (#4402).

### CRC handling

- The SNDU trailer is sealed and verified through the shared CRC-32/MPEG-2 helpers, with no byte change (#4408).

## Full changelog

## [0.10.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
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
