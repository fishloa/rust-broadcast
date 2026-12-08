# smooth-runtime 0.6.0

_Released 2026-12-08._

### Changed

- Technically breaking: `SmoothTuning` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `SmoothClientConfig::new(manifest_url, isobmff_limits, tuning)` no longer takes the output bound: `SmoothTuning::max_queued_output_bytes` holds it.

### Added

- `SmoothTuning::for_profile` (the preset broadcast-client used to spell, unchanged, plus a 64/64/256/512 MiB output bound) and a `with_*` setter per field.

---

Published from tag `smooth-runtime-v0.6.0`.
