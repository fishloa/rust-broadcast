# transmux 0.35.0

_Released 2026-12-08._

### Added

- `MatroskaDemuxConfig::for_profile` (the profile's Matroska `Limits` and a 64 MiB hold on every profile), `with_max_held_bytes` and `with_max_unspaced_hold_bytes`.
- `TsDemuxLimits::max_step_over_bytes`: the most input a silent or sparse non-video PID may hold the PIDs behind it for. `for_profile` gives 1 MiB on Embedded and 4 MiB on Device, Server and Headend (the pre-#4809 per-PID backlog), and `with_max_step_over_bytes` replaces it.

### Changed

- Technically breaking: `StreamingTsHlsSegmenter::new` and `with_start_sequence` take the segment target as `target_duration: Duration` (like `segmenter::Segmenter::new`) instead of whole seconds, so a fractional target is kept; a zero target is refused with `Error::InvalidConfig`.
- Technically breaking: `FlvDemuxLimits`, `InterleaveLimits`, `PsDemuxLimits`, `RtpStreamLimits`, `PendingLimits`, `TsDemuxLimits`, `TsHlsTimings` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `matroska_demux::MatroskaDemuxConfig::new` is removed and `TimelineJumpConfig::new` is crate-private; build them with `for_profile(profile)` and their setters. `TsDemuxLimits` and `RtpStreamLimits` still `Serialize` but no longer `Deserialize`.
- Technically breaking: the positional constructors `TsDemuxLimits::new`, `PsDemuxLimits::new`, `RtpStreamLimits::new` and `FlvDemuxLimits::new` are removed. Build each with its `for_profile(profile)` and a `with_*` setter for every field; `for_profile` and the setters are now `const fn`. Every workspace caller moves in this release.

### Fixed

- A silent or sparse non-video PID declared in a PMT no longer holds the tracks behind it for the whole capture. The step-over is bounded by the new `TsDemuxLimits::max_step_over_bytes`, not by the 64 MiB `max_probe_backlog_bytes` that #4809 raised, so a silent PMT entry holds later tracks for about 22 000 packets again instead of about 357 000 (#4843).

---

Published from tag `transmux-v0.35.0`.
