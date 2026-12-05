# ssai-runtime 0.9.1

_Released 2026-12-05._

### Added

- `SessionLimits::for_profile` sizes the session and decision caps for the four deployment profiles (#4766).

### Changed

- `SessionLimits::for_profile` decision document cap is 256 KiB on every profile (was 4/16/64/256 KiB) (#4809). Session counts still scale.
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

---

Published from tag `ssai-runtime-v0.9.1`.
