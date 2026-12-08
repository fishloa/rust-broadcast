# rtmp-runtime 0.14.0

_Released 2026-12-08._

### Changed

- Technically breaking: `Amf0Limits`, `ChunkLimits`, `ClientLimits`, `ServerLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `client::RtmpClientConfig::new` and `server::RtmpServerConfig::new` are crate-private; build them with `for_profile(profile)` and the setters (`with_limits`, `with_chunk_size`, `with_window_ack_size`, `with_play_buffer`, `with_peer_bandwidth` are added where missing). `Amf0Limits`, `ChunkLimits`, `ClientLimits` and `ServerLimits` still `Serialize` but no longer `Deserialize`.

---

Published from tag `rtmp-runtime-v0.14.0`.
