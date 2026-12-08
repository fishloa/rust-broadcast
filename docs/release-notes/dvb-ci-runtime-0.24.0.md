# dvb-ci-runtime 0.24.0

_Released 2026-12-08._

### Changed

- Technically breaking: `DriverBounds`, `CiDataTimings`, `StackBounds`, `TransportBounds` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

### Added

- `TransportBounds`, `StackBounds`, `DriverBounds` and `CiDataTimings` have a `const` `with_*` setter for every field; `en50221_host()` and `linux_dvb_ci()` stay their presets.

---

Published from tag `dvb-ci-runtime-v0.24.0`.
