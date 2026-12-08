# broadcast-client 0.10.0

_Released 2026-12-08._

### Changed

- Technically breaking: `SessionLimits`, `SessionTimings`, `RetryBounds`, `EngineBounds`, `RtmpPlayBounds`, `SourceTuning`, `TsHttpTimings`, `TsHttpBounds`, `UdpReorderLimits`, `SrtTimings` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `Config::new` takes the `profile` it is built for as its first argument, and `Config::profile` records it; the DASH, SRT, RTMP and TS-over-HTTP sources build their inner engine limits from that profile's presets instead of a fixed one. `RtmpPlayBounds::flv` (a `transmux::FlvDemuxLimits`) replaces `flv_max_resync_bytes`; `with_flv_max_resync_bytes` still sets it. The Smooth pull preset moves to `smooth_runtime::SmoothTuning::for_profile`, and `broadcast-smooth` becomes a dev-dependency.

---

Published from tag `broadcast-client-v0.10.0`.
