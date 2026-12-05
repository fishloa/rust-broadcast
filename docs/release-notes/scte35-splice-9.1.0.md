# scte35-splice 9.1.0

_Released 2026-12-05._

### Changed
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).


### Added

- `tracker::TrackerLimits::for_profile` sizes the open-event cap by `broadcast_core::Profile` (Headend: 1024 cues); `with_max_open_events` replaces it (#4766).

---

Published from tag `scte35-splice-v9.1.0`.
