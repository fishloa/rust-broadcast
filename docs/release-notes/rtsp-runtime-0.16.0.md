# rtsp-runtime 0.16.0

_Released 2026-12-08._

### Changed

- Technically breaking: `RtspLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

---

Published from tag `rtsp-runtime-v0.16.0`.
