# dvr-runtime 0.2.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `RetentionLimits::unset()` is replaced by `RetentionLimits::unlimited()`: the two `Option` fields become `RetentionCap::{Limited, Unlimited}`, so an unlimited axis is an explicit variant rather than an absent value. `RetentionLimits` and `fs::CacheLimits` gain `for_profile` and typed `with_*` setters (#4766).

## Changes

### Added

- `FsError::Shared(Arc<FsError>)` carries a failed slot's original error to its immediate caller without rebuilding an I/O error and losing `raw_os_error`; `Handover::error()` still exposes the original failure.

### Changed

- The duplicate `MEDIA_UNIT_MAX_BYTES` is deleted; segment caps name `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- `CacheLimits::for_profile` playlist cap is 64 MiB on every profile (was 1/4/16/64 MiB) (#4809).
- `CacheLimits::for_profile` sets the segment byte ceiling to 64 MiB on every profile (Embedded was 4 MiB, Headend 256 MiB), so a 4K segment fits everywhere (#4766).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `RetentionLimits::unset()` is replaced by `RetentionLimits::unlimited()`: the two `Option` fields become `RetentionCap::{Limited, Unlimited}`, so an unlimited axis is an explicit variant rather than an absent value. `RetentionLimits` and `fs::CacheLimits` gain `for_profile` and typed `with_*` setters (#4766).

### Fixed

- The seeded-period restart test uses the retrying `support::recorder_of` helper instead of calling `FsRecorder::new` directly. Cause: a child spawned by a parallel test at the moment the predecessor drops its `flock` briefly shares the lock's open file description until it execs, so an immediate drop-then-new restart can get `FsError::Locked`; the product already handles this through `RecorderSlot`'s `LockRetry`. `FsRecorder::new` and `FsError::Locked` now document that window and tell drop-then-new hosts to retry or use `RecorderSlot::take_over` (#4811).
- A failed `RecorderSlot` no longer reports a clean handover: the error that failed it and the backlog it dropped are carried into `Handover::error` and `Handover::lost`, including after a later `finish` attempt or a retarget. The backlog stays owned by the slot so segments published after the failure are counted at handover, not when it fails (#4780).
