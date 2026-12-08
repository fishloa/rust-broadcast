# caption-convert 0.10.0

_Released 2026-12-08._

### Changed

- Technically breaking: `TtmlLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `TtmlLimits::flatten` (a `ttml_subtitle::flatten::FlattenLimits`) replaces `max_style_depth`; `with_max_style_depth` still sets it and `with_flatten` replaces the whole value.

---

Published from tag `caption-convert-v0.10.0`.
