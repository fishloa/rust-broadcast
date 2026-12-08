# buffering-runtime 0.7.0

_Released 2026-12-08._

### Changed

- Technically breaking: `ControllerConfig::new` is removed. Build a `ControllerConfig` with `ControllerConfig::for_profile(profile)` and its `with_*` setters; `BufferController::new` and `ControllerConfig::validate` still refuse an unworkable configuration.

---

Published from tag `buffering-runtime-v0.7.0`.
