# scte35-splice 9.2.0

_Released 2026-12-08._

### Changed

- Technically breaking: `TrackerLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

---

Published from tag `scte35-splice-v9.2.0`.
