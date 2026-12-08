# compliance-probe 0.13.0

_Released 2026-12-08._

### Changed

- Technically breaking: `PcrLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `PcrLimits::new` is crate-private; build `PcrLimits` with `for_profile(profile)` and `with_discontinuity_guard`/`with_ewma_alpha`.

---

Published from tag `compliance-probe-v0.13.0`.
