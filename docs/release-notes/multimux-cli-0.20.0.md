# multimux-cli 0.20.0

_Released 2026-12-04._

### Breaking

- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- A route's `dvr` object in `--config` JSON accepts the recorder policy
  fields multimux now takes from configuration (`store_retries`,
  `index_cache_entries`, `index_cache_segments`, `lock_retry_first_ms`,
  `lock_retry_max_ms`, `final_poll_attempts`, `catchup_concurrent_scans`). A
  config file without them keeps the values the library used before.

---

Published from tag `multimux-cli-v0.20.0`.
