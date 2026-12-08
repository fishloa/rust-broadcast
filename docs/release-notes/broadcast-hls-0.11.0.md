# broadcast-hls 0.11.0

_Released 2026-12-08._

### Changed

- Technically breaking: `Limits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

### Added

- `LowLatencyConfig::with_preload_hint_byte_range_start`, `with_preload_hint_byte_range_length`, `with_sc_extra_attrs`, `with_pi_extra_attrs` and `with_ph_extra_attrs`: every field now has a setter.

---

Published from tag `broadcast-hls-v0.11.0`.
