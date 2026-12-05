# dvb-conformance 17.1.0

_Released 2026-12-05._

### Added

- `Config::for_profile` and `ConformanceMonitor::for_profile` size the tracked-SI-key cap by `broadcast_core::Profile` (Headend: the production 1024 keys); every TR 101 290 timing keeps the specification's value, and a typed `with_*` setter replaces any field (#4766).
- `rules::pcr_discontinuity_with_limit` judges TR 101 290 indicator 2.3b against a caller-supplied limit, keeping sub-millisecond precision and saturating instead of overflowing on a huge one.

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

### Fixed

- `ConformanceMonitor` now judges continuity counters, PCR discontinuities and the sync byte through `dvb_conformance::rules`, the same functions the file analyser uses. An adaptation-only packet no longer replaces the last payload-bearing packet, so a legal duplicate followed by the same payload packet is judged identically by both callers (#4784).

---

Published from tag `dvb-conformance-v17.1.0`.
