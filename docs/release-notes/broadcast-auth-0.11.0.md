# broadcast-auth 0.11.0

_Released 2026-12-08._

### Changed

- Technically breaking: `AuthLimits`, `DigestLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

---

Published from tag `broadcast-auth-v0.11.0`.
