# dash-runtime 0.9.0

_Released 2026-12-08._

### Changed

- Technically breaking: `DashTimings`, `DashBounds`, `PullLimits`, `DashifIngestLimits`, `AddressBounds` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `client::DashClientConfig::new(mpd_url, dash, limits)` no longer takes the output bound: `client::PullLimits::max_queued_output_bytes` holds it, with a profile preset (64 MiB Embedded and Device, 256 MiB Server, 512 MiB Headend).

---

Published from tag `dash-runtime-v0.9.0`.
