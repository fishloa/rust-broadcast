---
status: DRAFT
---

# atsc3-route 0.8.0

_Released 2026-12-04._

This release follows 0.7.x. The crate now uses the `broadcast-core` 0.1 wire contract, reads its embedded LCT header through `ParsePrefix`, and no longer re-exports `rmt-flute`: depend on that crate directly for the LCT types. Dependencies used only by tests and examples are dev-dependencies. This release is breaking for imports through the removed re-export and for imports of the wire traits from `broadcast-common`; the ROUTE framing itself is unchanged.

## Highlights

- **No re-export of the LCT crate.** `atsc3_route::rmt_flute` is deleted. Add `rmt-flute` as a dependency and import the LCT types from it; the `RoutePacket` payload held through those types is unchanged.
- **LCT header prefix parsing.** The embedded LCT header is read with `broadcast_core::ParsePrefix::parse_prefix`, so the consumer knows how many bytes the header took before reading the Codepoint-specific delivery-object semantics.
- **Shared wire and error contract.** `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale` and `wire` come from `broadcast-core`; `OutputBufferTooSmall` names what was being written and shared kinds are built with `Kind::new(..)`.
- **Leaner dependency set.** Dependencies used only by tests and examples moved to dev-dependencies (#4414).

```rust
use atsc3_route::RoutePacket;
use broadcast_core::Parse;

let packet = RoutePacket::parse(bytes)?;
```

## Breaking changes and migration

- Replace `use atsc3_route::rmt_flute::..` with imports from `rmt-flute` after adding the dependency.
- Import the wire traits and modules from `broadcast_core`, not `broadcast_common`. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; a pattern needs `..`. `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`.
- The LCT header within a ROUTE packet is parsed through `ParsePrefix::parse_prefix`; the packet's own `Parse` implementation is unchanged.

## Fixed

No functional fixes in this release. The re-export removal, prefix parsing and dependency change do not alter accepted packets or emitted bytes.

## Full changelog

## [0.8.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The whole-crate `rmt_flute` re-export is deleted: depend on `rmt-flute` for the LCT types `RoutePacket` embeds.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.

### Changed

- Reads the LCT header through `broadcast_core::ParsePrefix`.
- dependencies only tests/examples use moved to dev-dependencies (#4414).

---

Published from tag `atsc3-route-v0.8.0`.
