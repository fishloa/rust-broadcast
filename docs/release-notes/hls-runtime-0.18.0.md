# hls-runtime 0.18.0

_Released 2026-12-08._

### Changed

- Technically breaking: `ClientBounds` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `client::HlsClientConfig::new(playlist_url, ts_demux, limits, bounds, isobmff_limits)` no longer takes the output bound: `client::ClientBounds::max_queued_output_bytes` holds it, with a profile preset (64 MiB Embedded and Device, 256 MiB Server, 512 MiB Headend); `HlsClientConfig::with_max_queued_output_bytes` still sets it. `server::HlsOriginConfig::new` is crate-private: use `HlsOriginConfig::for_profile` and the new `with_max_cached_renders`, `with_init_history`, `with_max_frame_rate_millihertz`, `with_isobmff_limits` and `with_ts_probe`. The classic-TS frame-rate probe starts from the config's `ts_probe` (the profile's `TsDemuxLimits`) instead of a fixed preset.

---

Published from tag `hls-runtime-v0.18.0`.
