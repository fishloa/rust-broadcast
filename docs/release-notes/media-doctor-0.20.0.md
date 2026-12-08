# media-doctor 0.20.0

_Released 2026-12-08._

### Changed

- Technically breaking: `WatchLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `WatchLimits::si` (a `dvb_si::demux::SiDemuxConfig`) and `WatchLimits::conformance` (a `dvb_conformance::Config`) replace `si_gate_capacity` and `conformance_keys`; `with_si_gate_capacity` and `with_conformance_keys` still set them, and `WatchLimits` is no longer `Copy`. `MetricsServerConfig::new` is removed: use `for_profile` and its setters.

---

Published from tag `media-doctor-v0.20.0`.
