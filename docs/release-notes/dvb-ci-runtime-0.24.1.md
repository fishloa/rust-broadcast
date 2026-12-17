# dvb-ci-runtime 0.24.1

_Released 2026-12-17._

### Changed

- Internal: the driver's tests moved out of `src/driver.rs` into `src/driver/tests/` (hot-plug, re-query and service suites), and the settle and tick paths share one poll pump instead of each carrying a copy. No public API or behaviour changes (#4574).

---

Published from tag `dvb-ci-runtime-v0.24.1`.
