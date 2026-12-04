---
status: DRAFT
---

# dvb-simulcrypt 0.12.0

_Released 2026-12-04._

This release follows 0.11.x and moves onto the shared `broadcast-core` 0.1 wire contract. No wire format or message registry changed. The breaking surface is the location of the traits and kinds this crate uses, plus the `#[non_exhaustive]` status of struct-like error variants; dependencies used only by tests and examples are now dev-dependencies, so a consumer no longer builds them. This release is breaking for imports that name the old wire module paths.

## Highlights

- **One wire contract.** `Parse`, `Serialize` and the other wire modules come from `broadcast-core`, which `broadcast-common` no longer re-exports. Message framing and the ECMG, EMMG and PDG registries are unchanged.
- **Shared error kinds.** `OutputBufferTooSmall` now names what was being written, and shared error kinds are built with `Kind::new(..)`. Struct-like variants of this crate's public error are `#[non_exhaustive]`, so a pattern keeps `..`.
- **Leaner dependency set.** Dependencies used only by tests and examples moved to dev-dependencies (#4414); a downstream build no longer compiles them.

```rust
use dvb_simulcrypt::{Interface, SimulcryptMessage};

let message = SimulcryptMessage::parse_on(Interface::EcmgScs, bytes)?;
```

## Breaking changes and migration

- Import `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` from `broadcast_core`, not `broadcast_common`.
- `OutputBufferTooSmall` carries a `what` field; shared kinds are `#[non_exhaustive]` and built with `Kind::new(..)`, so a pattern on one needs `..`. Struct-like variants of `dvb_simulcrypt::Error` are `#[non_exhaustive]` as well.
- Where a signature accepts shared stage or damage types, use `broadcast_core::stage::Instant` (nanoseconds), a `Result` from `Stage::on_deadline`, the `Demand` enum and `broadcast_core::ids::TrackId` damage tracks.

## Fixed

No functional fixes in this release. The change is the contract move described above and the dependency hygiene recorded in #4414.

## Full changelog

## [0.12.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- dependencies only tests/examples use moved to dev-dependencies (#4414).

---

Published from tag `dvb-simulcrypt-v0.12.0`.
