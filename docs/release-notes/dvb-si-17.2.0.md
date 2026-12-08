# dvb-si 17.2.0

_Released 2026-12-08._

### Changed

- Technically breaking: `ReassemblerLimits`, `EpgLimits`, `SiMuxLimits`, `ServiceListLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `demux::SiDemuxConfig::new` is crate-private; build one with `SiDemuxConfig::for_profile(profile)` and `with_gate_capacity`.

### Added

- `demux::SiDemuxConfig::gate_capacity()`.

---

Published from tag `dvb-si-v17.2.0`.
