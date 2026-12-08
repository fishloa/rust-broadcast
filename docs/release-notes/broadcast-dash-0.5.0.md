# broadcast-dash 0.5.0

_Released 2026-12-08._

### Changed

- Technically breaking: `Limits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `limits::Limits::xml` (a `broadcast_common::xml_chars::XmlLimits`) replaces the five XML fields `max_bytes`, `max_depth`, `max_elements`, `max_attribute_bytes` and `max_attributes`, and `Limits::xml_limits()` is removed. The five `with_*` setters still set them.

---

Published from tag `broadcast-dash-v0.5.0`.
