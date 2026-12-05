# broadcast-hls 0.10.1

_Released 2026-12-05._

### Added

- `limits::Limits::for_profile(broadcast_core::Profile)`, a preset whose every value is a documented constant, with a typed `with_*` setter for every field (#4766, #4775). The `Server` preset is the bound `multimux` always parsed under. Every profile accepts a 64 MiB segment (a per-unit cap is a ceiling, not an allocation, so it is the same on all four) and a playlist of at least 4 MiB.

### Changed

- `limits::Limits::for_profile` accepts a 16 MiB playlist on every profile (was 4/4/4/16 MiB); the segment cap stays 64 MiB but now comes from the shared 4K unit ceiling (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

---

Published from tag `broadcast-hls-v0.10.1`.
