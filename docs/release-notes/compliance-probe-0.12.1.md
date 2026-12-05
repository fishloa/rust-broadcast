# compliance-probe 0.12.1

_Released 2026-12-05._

### Changed
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).


### Added

- `conformance::PcrLimits::for_profile` sizes the PCR discontinuity guard by `broadcast_core::Profile`; the smoothing factor stays 0.1 in every profile and both fields have typed setters (#4766).

---

Published from tag `compliance-probe-v0.12.1`.
