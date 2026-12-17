# dvb-ci-runtime 0.24.1

_Released 2026-12-17._

Internal maintenance only (#4574): the driver's tests moved into their own module files and its poll pump is shared between paths. No public API or behaviour changes. Released to keep the published crate in step with the `dvb-si` 17.3.0 lockstep it depends on.

## Changes in detail

### Changed

- Internal: the driver's tests moved out of `src/driver.rs` into `src/driver/tests/` (hot-plug, re-query and service suites), and the settle and tick paths share one poll pump instead of each carrying a copy. No public API or behaviour changes (#4574).

---

Published from tag `dvb-ci-runtime-v0.24.1`.
