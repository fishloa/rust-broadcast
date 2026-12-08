# webrtc-runtime 0.12.0

_Released 2026-12-08._

### Changed

- Technically breaking: `MediaTransportBounds`, `AuthBounds` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

---

Published from tag `webrtc-runtime-v0.12.0`.
