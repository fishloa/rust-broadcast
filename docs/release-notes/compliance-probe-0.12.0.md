# compliance-probe 0.12.0

_Released 2026-12-04._

This release follows `compliance-probe` 0.11.0 and is breaking. Its probe now takes the PCR drift-smoothing policy, the number of wire-keyed conformance states and the finding cap from the caller; none of those bounds is chosen by the library. It also follows the caller-supplied SCTE-35 open-event bound and the `broadcast-core` 0.1 contract. Upgrade when the application can state those numbers; the checks and metrics themselves keep their meaning.

## Highlights

- **Caller-owned probe bounds.** `Probe::new` takes the wire-key bound and `PcrLimits`, so two hosts can run the same probe with different tolerance without rebuilding the crate. `Probe::default()` is gone.
- **Structural checks share the SCTE-35 bound.** `run_structural_checks` takes `TrackerLimits::max_open_events` as a `NonZeroUsize`, so a zero cannot evict every event.
- **Findings stay counted past the report cap.** `run_structural_checks` takes the cap of `media_doctor::Report`; suppressed findings still reach `compliance_probe_structural_findings_total`.
- **One core contract.** `Parse`, `Serialize`, `stage::Instant`, the damage type and the error kinds come from `broadcast-core` 0.1; `drain_byte_tap` takes the host's monotonic `Instant`.

```rust
use compliance_probe::{PcrLimits, Probe};
use core::num::NonZeroUsize;

let probe = Probe::new(NonZeroUsize::new(1024).unwrap(), PcrLimits {
    discontinuity_guard: guard,
    ewma_alpha: alpha,
});
```

## Breaking changes and migration

**Caller-supplied limits.** `Probe::default()` and `Probe::with_config` without PCR bounds are gone: pass `PcrLimits { discontinuity_guard, ewma_alpha }` and the wire-key bound to `Probe::new` or `Probe::with_config`. The old fixed 10 s guard and 0.1 smoothing are now numbers the application owns. `structural::run_structural_checks` takes `TrackerLimits` as a third argument and `run_structural_checks(ts, max_findings)` takes the report cap; findings beyond it remain counted in the metric. The tracker's `max_open_events` is a `NonZeroUsize` (#4702, #4394, #4583, #4357, #4365).

**Shared contract.** `broadcast_core::{Parse, Serialize}` replace the `broadcast_common` imports, and `drain_byte_tap` takes a `broadcast_core::stage::Instant` epoch (`ZERO` and the arithmetic are unchanged). Shared error kinds are `#[non_exhaustive]`, patterns on them need `..`, and `BitError` carries `OutputBufferTooSmall`, `Demand` is an enum and `Stage::on_deadline` returns a `Result` (#4485, #4513).

## Fixed

No fix entries are recorded for this release.

## Full changelog


### Breaking

- Follows `scte35-splice`: the tracker's `max_open_events` is a `NonZeroUsize`, so a zero cannot evict every event (#4702, R6-7).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `structural::run_structural_checks` takes the SCTE-35 `TrackerLimits` as a third argument (#4583).
- `Probe::new` and `Probe::with_config` take the caller's `PcrLimits` (`discontinuity_guard`, `ewma_alpha`); `Default for Probe` and the fixed 10 s guard and 0.1 smoothing are gone (#4394).
- `run_structural_checks(ts, max_findings)` takes the finding cap of `media-doctor`'s `Report`; findings past it are still counted in `compliance_probe_structural_findings_total` (#4357).
- `Probe::new(max_tracked_si_keys, pcr)` takes the bound for the conformance monitor's wire-keyed tables and the PCR limits; `Probe::default()` is gone (#4365).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Probe::drain_byte_tap` takes its `epoch` as `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).

---

Published from tag `compliance-probe-v0.12.0`.
