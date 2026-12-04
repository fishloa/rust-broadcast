# dvb-conformance 17.0.0

_Released 2026-12-04._

### Breaking

- `Config::new(max_tracked_si_keys)` and `ConformanceMonitor::new(max_tracked_si_keys)` take the caller's bound (a `NonZeroUsize`); `Config::default()`, `ConformanceMonitor::default()` and the unlimited default are gone (#4365).
- `rules::pcr_discontinuity_exceeds` (added and removed within this release) is not part of the API; the monitor and every other caller use `mpeg_ts::pcr::pcr_step_exceeds` (#4541).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.

### Added

- `Config::max_tracked_si_keys`, a required `NonZeroUsize` with no default, caps the SI minimum-gap timers (oldest evicted) and the EIT P/F sub-tables paired for 3.6.c; the fixed 1024 EIT constant is gone (#4365).
- `rules`: the per-indicator rule trackers of ETSI TR 101 290 v1.4.1 Tables 5.0a and 5.0b, so one function owns each clause for the monitor and for callers that already hold the structured field: `sync_byte_error` (1.2), `ContinuityCounterTracker` with `CcObservation` and `CcVerdict` (1.4), `PcrDiscontinuity` with `pcr_discontinuity` (2.3b) and `PtsRepetitionTracker` with `PtsBaseline` and `DecodeStamp` (2.5), and the constants `SYNC_BYTE`, `PTS_WRAP`, `PCR_DISCONTINUITY_LIMIT` and `PTS_REPETITION_LIMIT`. `ts-fix` calls these directly instead of keeping its own copies (#4239, #4278).
- `repetition`: `RepetitionTable` (`#[non_exhaustive]`, `RepetitionTable::STANDARD`) with the section repetition intervals of ETSI TR 101 211 §4.4 and TR 101 290 v1.4.1 Table 5.0c, and the constants `MINIMUM`, `NIT_ACTUAL`, `SDT_ACTUAL`, `EIT_PF_ACTUAL`, `TDT`, `TOT` and `OTHER_TABLES`, for the monitor and for `dvb-si`'s section scheduler (#4239, #4278).

### Changed

- The PAT interval default's citation names ETSI TS 101 154 V2.10.1 clause 4.1.7; no behaviour change (#4548).
- indicator 2.5 reads the PES header through `mpeg-pes` (`PesPacket::announces_pts`) instead of a local copy of the stream_id list and flag offsets; new dependency on `mpeg-pes` (#4398).

### Tests

- `tests/it/real_faults.rs` proves each indicator on a real faulty stream (a TSDuck-suite or off-air recording) or on a clean real capture with one documented fault injected, and asserts agreement with `tsp -P continuity` and `tsanalyze` where TSDuck reports the same fault. Seven indicators with no such stream are listed in the test as hand-built only, and the README gains a "Proved on" column (#4566).

---

Published from tag `dvb-conformance-v17.0.0`.
