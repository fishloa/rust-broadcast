# multimux-cli 0.20.0

_Released 2026-12-04._

This release follows `multimux-cli` 0.19.0 and is breaking only in the public error types: struct-like variants are `#[non_exhaustive]`. The CLI now exposes the DVR recorder policy numbers already accepted by `multimux` in its `--config` JSON; a config that omits them keeps the values the library used before. Upgrade for explicit control of store retries, index caching, lock backoff and catch-up scan concurrency without changing existing files.

## Highlights

- **DVR policy in the config file.** A route's `dvr` object accepts `store_retries`, `index_cache_entries`, `index_cache_segments`, `lock_retry_first_ms`, `lock_retry_max_ms`, `final_poll_attempts` and `catchup_concurrent_scans`. Each missing key keeps the previous behaviour.
- **Non-exhaustive error variants.** Matching a struct-like variant from another crate needs `..`; construct one through the error type's constructor.

```json
{ "routes": [{ "dvr": { "store_retries": 3, "catchup_concurrent_scans": 4 } }] }
```

## Breaking changes and migration

**Errors.** Struct-like variants of the public error enums are `#[non_exhaustive]`. Change `Err(MyError::Variant { field })` patterns to `Err(MyError::Variant { field, .. })`, and build one from another crate through its constructor.

## Fixed

No fix entries are recorded for this release.

## Full changelog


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
