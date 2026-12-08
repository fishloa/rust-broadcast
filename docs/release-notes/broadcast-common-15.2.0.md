# broadcast-common 15.2.0

_Released 2026-12-08._

### Changed

- Technically breaking: `XmlLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- `XmlLimits` is `Copy`.

---

Published from tag `broadcast-common-v15.2.0`.
