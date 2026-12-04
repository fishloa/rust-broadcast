---
status: DRAFT
---

# dvb-conformance 17.0.0

_Released 2026-12-04._

This release follows the published 16.0.0 release; a 16.0.1 was prepared but never published and its version-only entry is folded in here. The family-wide major moves the wire contract into `broadcast-core` 0.1 and changes the `broadcast-common` epoch. The monitor itself gains a caller-supplied bound for the SI keys it tracks, a single home for TR 101 290 indicator rules that `ts-fix` also calls, and a real-fault test suite that checks the indicators against faulty captures or documented injected faults. This release is breaking: constructing a configuration or monitor now requires the caller's `NonZeroUsize` bound.

## Highlights

- **A caller-supplied SI key bound.** `Config::new(max_tracked_si_keys)` and `ConformanceMonitor::new(max_tracked_si_keys)` replace the defaults and the unbounded behaviour. The same number caps the SI minimum-gap timers, evicting the oldest entry, and the EIT present/following sub-tables paired for indicator 3.6.c.
- **Rules shared with the repair tool.** The new `rules` module holds one implementation per indicator: `sync_byte_error` (1.2), `ContinuityCounterTracker` with `CcObservation` and `CcVerdict` (1.4), `PcrDiscontinuity` with `pcr_discontinuity` (2.3b) and `PtsRepetitionTracker` with `PtsBaseline` and `DecodeStamp` (2.5). `ts-fix` calls these instead of keeping private copies, and PCR steps use `mpeg_ts::pcr::pcr_step_exceeds`.
- **One repetition table.** `repetition::RepetitionTable::STANDARD` carries the section intervals from ETSI TR 101 211 §4.4 and TR 101 290 Table 5.0c, with named constants for the minimum, NIT, SDT, EIT P/F, TDT, TOT and other tables. The scheduler in `dvb-si` uses the same table.
- **Evidence for each indicator.** `tests/it/real_faults.rs` proves indicators on real faulty streams, or on a clean capture with one documented fault injected, and compares results with TSDuck where it reports the same fault. The README records what each indicator was proved on.

```rust
use std::num::NonZeroUsize;
use dvb_conformance::ConformanceMonitor;

let keys = NonZeroUsize::new(1_024).unwrap();
let mut monitor = ConformanceMonitor::new(keys);
```

## Breaking changes and migration

### Caller-supplied bound

`Config::default()`, `ConformanceMonitor::default()` and the fixed 1024 EIT constant are gone. Use `Config::new(max_tracked_si_keys)` or `ConformanceMonitor::new(max_tracked_si_keys)` and choose the number at the application boundary. At the bound, tracked keys are evicted oldest first rather than growing without limit.

### Moved wire contract and transient API

Change `use broadcast_common::{Parse, Serialize};` to `use broadcast_core::{Parse, Serialize};`; the other wire modules likewise live only in `broadcast-core`.

`rules::pcr_discontinuity_exceeds` was added and removed within this development cycle; it is not part of the API. Call `mpeg_ts::pcr::pcr_step_exceeds` instead.

## Fixed

### Indicator fidelity

- Indicator 2.5 reads PES headers through `mpeg_pes::PesPacket::announces_pts` instead of a private list of stream ids and flag offsets (#4398).
- The PAT interval citation names ETSI TS 101 154 V2.10.1 clause 4.1.7; the value is unchanged (#4548).

### Verification

- Real-fault coverage and the README "Proved on" column record which indicators were tested against actual faulty streams and which remain hand-built only (#4566).

## Full changelog

## [17.0.0] - 2026-12-04
### Breaking

- `Config::new(max_tracked_si_keys)` and `ConformanceMonitor::new(max_tracked_si_keys)` take the caller's bound (a `NonZeroUsize`); `Config::default()`, `ConformanceMonitor::default()` and the unlimited default are gone (#4365).
- `rules::pcr_discontinuity_exceeds` (added and removed within this release) is not part of the API; the monitor and every other caller use `mpeg_ts::pcr::pcr_step_exceeds` (#4541).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.

### Added

- `Config::max_tracked_si_keys`, a required `NonZeroUsize` with no default, caps the SI minimum-gap timers (oldest evicted) and the EIT P/F sub-tables paired for 3.6.c; the fixed 1024 EIT constant is gone (#4365).
- `rules`: the per-indicator rule trackers of ETSI TR 101 290 v1.4.1 Tables 5.0a and 5.0b, so one function owns each clause for the monitor and for callers that already hold the structured field: `sync_byte_error` (1.2), `ContinuityCounterTracker` with `CcObservation` and `CcVerdict` (1.4), `PcrDiscontinuity` with `pcr_discontinuity` (2.3b) and `PtsRepetitionTracker` with `PtsBaseline` and `DecodeStamp` (2.5), and the constants `SYNC_BYTE`, `PTS_WRAP`, `PCR_DISCONTINUITY_LIMIT` and `PTS_REPETITION_LIMIT`. `ts-fix` calls these directly instead of keeping its own copies (#4239, #4278).
- `repetition`: `RepetitionTable` (`#[non_exhaustive]`, `RepetitionTable::STANDARD`) with the section repetition intervals of ETSI TR 101 211 §4.4 and TR 101 290 v1.4.1 Table 5.0c, and the constants `MINIMUM`, `NIT_ACTUAL`, `SDT_ACTUAL`, `EIT_PF_ACTUAL`, `TDT`, `TOT` and `OTHER_TABLES`, for the monitor and for `dvb-si`'s section scheduler (#4239, #4278).

### Changed

- Version-only lockstep patch with `dvb-bbframe` 16.0.1; no change in this crate.

- The PAT interval default's citation names ETSI TS 101 154 V2.10.1 clause 4.1.7; no behaviour change (#4548).
- indicator 2.5 reads the PES header through `mpeg-pes` (`PesPacket::announces_pts`) instead of a local copy of the stream_id list and flag offsets; new dependency on `mpeg-pes` (#4398).

### Tests

- `tests/it/real_faults.rs` proves each indicator on a real faulty stream (a TSDuck-suite or off-air recording) or on a clean real capture with one documented fault injected, and asserts agreement with `tsp -P continuity` and `tsanalyze` where TSDuck reports the same fault. Seven indicators with no such stream are listed in the test as hand-built only, and the README gains a "Proved on" column (#4566).

---

Published from tag `v17.0.0`.
