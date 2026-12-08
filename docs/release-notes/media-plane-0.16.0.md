# media-plane 0.16.0

_Released 2026-12-08._

### Changed

- Technically breaking: `FileStreamLimits`, `PublishQueueLimits`, `AudioFollowerLimits`, `SegmenterLimits`, `TrunkLimits`, `HeldLimits`, `TsSessionLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `IngestConfig::new` is crate-private (use `IngestConfig::for_profile(profile, handshake)` and its setters). `FileStreamLimits::for_profile(profile)` builds the Matroska stage's configuration from the profile (`with_matroska` replaces it). `SegmenterLimits::ts` (a `transmux::TsHlsTimings`) replaces `ts_max_pcr_fill` and `ts_catch_up_hold`; their setters still set them.

---

Published from tag `media-plane-v0.16.0`.
