# compliance-probe 0.12.0

_Released 2026-12-04._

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
