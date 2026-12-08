# dvr-runtime 0.3.0

_Released 2026-12-08._

### Changed

- Technically breaking: `CacheLimits`, `RetentionLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `ArchiveConfig::new` is crate-private and `fs::CacheLimits::new` is removed. Build an `ArchiveConfig` with `ArchiveConfig::for_profile(profile, container, target_duration)` and `with_retention`, `with_store_retries`, `with_max_queued_inits` and `with_max_playlist_bytes` (3 retries, 64 queued inits and a 4 MiB playlist on every profile); build `CacheLimits` with `for_profile` and its setters.

---

Published from tag `dvr-runtime-v0.3.0`.
