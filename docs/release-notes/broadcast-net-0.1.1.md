# broadcast-net 0.1.1

_Released 2026-12-05._

### Changed
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).


### Added

- `backoff::RetrySchedule`, `backoff::ReconnectPolicy` and `timeouts::Timeouts` carry `for_profile(broadcast_core::Profile)` presets (#4766, #4775). `ReconnectPolicy::with_backoff`, `RetrySchedule::with_seed` and the checked `RetrySchedule::with_max` replace one part of a preset; the `serde` spelling of `ReconnectPolicy` is unchanged (`max_attempts`, with `null` or an absent key meaning forever).

---

Published from tag `broadcast-net-v0.1.1`.
