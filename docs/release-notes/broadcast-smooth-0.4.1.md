# broadcast-smooth 0.4.1

_Released 2026-12-05._

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).

### Added

- `SmoothLimits::for_profile` sizes the chunk-run and codec-private-data caps for the four deployment profiles (#4766).

### Changed

- `SmoothLimits::for_profile` codec-private-data cap is 256 KiB on every profile (was 4/16/64/256 KiB) (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

---

Published from tag `broadcast-smooth-v0.4.1`.
