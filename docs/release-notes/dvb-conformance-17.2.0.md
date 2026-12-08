# dvb-conformance 17.2.0

_Released 2026-12-08._

### Changed

- Technically breaking: `Config::new` is crate-private; build a `Config` with `Config::for_profile(profile)` and its `with_*` setters. `Config` is `Copy`.

---

Published from tag `dvb-conformance-v17.2.0`.
