# dvb-t2mi 17.1.0

_Released 2026-12-05._

### Added

- `pump::RawLimits::for_profile` sizes the raw resynchronisation buffer by `broadcast_core::Profile` (Embedded now spans a corrupt prefix plus a worst-case 8202-byte packet); every field has a typed `with_*` setter (#4766).

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

---

Published from tag `dvb-t2mi-v17.1.0`.
