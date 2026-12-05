# broadcast-common 15.1.0

_Released 2026-12-05._

### Added

- `XmlLimits::for_profile` sizes the document, depth, element and attribute caps for the four deployment profiles (#4766).

### Changed

- `XmlLimits::for_profile` document cap is 128 MiB on every profile (was 256 KiB/4 MiB/32 MiB/128 MiB) and attribute cap is 4 MiB (was 4 KiB/64 KiB/1 MiB/4 MiB). The shared `broadcast_core::units::UNIT_BYTES_4K` is the one media ceiling (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

---

Published from tag `broadcast-common-v15.1.0`.
