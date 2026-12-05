# webrtc-runtime 0.11.1

_Released 2026-12-05._

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

### Added

- `AuthBounds::for_profile` and `MediaTransportBounds::for_profile` size the replay and transport caps for the four deployment profiles; the latter takes the caller's clock epoch as its one non-limit argument (#4766).

---

Published from tag `webrtc-runtime-v0.11.1`.
