# playout-runtime 0.9.0

_Released 2026-12-04._

This release follows `playout-runtime-v0.8.0`. It is a small, breaking alignment release: this crate follows the `broadcast-core` 0.1 wire contract, and one re-export of a `ssai-runtime` type is removed so each type has one owner. The playout model itself, schedule and transition planning, and SCTE-35 emission points are unchanged. Callers that imported `ConditionedSplicePoint` from here must import it from `ssai-runtime`; callers that constructed struct-like error variants must match or build them under the new non-exhaustive rule.

## Highlights

- `ConditionedSplicePoint` is no longer re-exported from `playout_runtime` or `playout_runtime::scte35`; import `ssai_runtime::splice::ConditionedSplicePoint`. A release of one crate is not a release of another, so the type lives with the engine that conditions splice points.
- The error enums have `#[non_exhaustive]` struct-like variants. A field can be added later without a breaking change; it changes how downstream code matches and constructs those variants.
- `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire` and `impl_spec_display!` now come from `broadcast-core` rather than `broadcast-common`; the crate follows `broadcast-core` 0.1.

## Breaking changes and migration

### Re-export removed

```rust
// before
use playout_runtime::scte35::ConditionedSplicePoint;
// after
use ssai_runtime::splice::ConditionedSplicePoint;
```

### Wire contract and error shape

Name `broadcast_core::{Parse, Serialize}` where those traits must be in scope. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; a pattern keeps `..`. `BitError` carries the shared kinds, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum, and a damage report's track is `broadcast_core::ids::TrackId` with `with_*` builders. Struct-like variants of this crate's public error enums are `#[non_exhaustive]`: match them with `..`, and construct one from another crate through the error type's constructor.

## Full changelog

## [0.9.0] - 2026-12-04
### Breaking

- `ConditionedSplicePoint` (a re-export of `ssai_runtime::splice::ConditionedSplicePoint`) is deleted from `playout_runtime` and `scte35`: import it from `ssai-runtime`.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

---

Published from tag playout-runtime-v0.9.0.
