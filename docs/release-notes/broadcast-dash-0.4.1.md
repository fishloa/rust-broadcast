# broadcast-dash 0.4.1

_Released 2026-12-05._

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).

### Added

- `limits::Limits::for_profile(broadcast_core::Profile)`, a preset whose every value is a documented constant, with a typed `with_*` setter for every field (#4766, #4775). The `Server` preset is the bound `multimux` always parsed under. Every profile reads an MPD of at least 4 MiB with attributes of at least 8 KiB, so no real document is refused.

### Changed

- `limits::Limits::for_profile` accepts a 16 MiB MPD on every profile (was 4/4/4/16 MiB) with a 32 KiB attribute cap (was 8/8/8/32 KiB) (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

---

Published from tag `broadcast-dash-v0.4.1`.
