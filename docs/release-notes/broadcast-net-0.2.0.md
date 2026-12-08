# broadcast-net 0.2.0

_Released 2026-12-08._

### Changed

- Technically breaking: `timeouts::Timeouts::new` is crate-private. Build `Timeouts` with `Timeouts::for_profile(profile)` (now `const fn`) and its `with_*` setters.

---

Published from tag `broadcast-net-v0.2.0`.
