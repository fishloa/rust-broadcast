# dash-runtime 0.8.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `PeriodDocument::new` is no longer `const` and returns `Result<Self, DurationError>`: it refuses a zero target duration or part target with `DurationError::ZeroDuration` instead of letting the MPD renderer panic in debug builds or emit `PT0S` in release. Its fields are private behind accessors, so no caller can reintroduce a zero after construction. `xs_duration_secs_checked` is deleted (#4786).
- `render_mpd_at` and `render_period_document` return `Result<Option<String>, DurationError>`; a zero duration or one that rounds to zero ticks reaches the caller as a typed error (`DurationError::ZeroDuration` / `DurationError::ZeroTicks`) instead of `None` or a debug panic. Segment tick duration is rounded, not truncated (#4786).
- `DurationError::Unrepresentable` is new. `render_mpd_at` and `render_period_document` return `Ok(None)` for a Period they cannot render (refused track, undatable origin, an MPD that does not parse back), on the single-Period and multi-Period paths alike; `Err` is only for zero or invalid durations (#4786).

## Changes

### Added

- `DashTimings`, `DashBounds`, `AddressBounds`, `PullLimits` and `DashifIngestLimits` gain `for_profile` and typed `with_*` setters. `PullLimits` uses the `isobmff` preset and accepts 32 MiB (Embedded) or 64 MiB (Device) segment bodies so ordinary 4K segments are not refused (#4766).

### Changed

- `DashifIngestLimits::max_buffered_object_bytes` is 256 MiB on every profile (was 4/16/64/256 MiB), the old Headend value, so no profile refuses a 4K object (#4809).
- The duplicate `MEDIA_UNIT_MAX_BYTES` constants are deleted; the segment and object caps name `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- `DashBounds::for_profile` UTC response cap is 16 KiB on every profile (was 1/4/4/16 KiB); `PullLimits::for_profile` reads a 64 MiB MPD with 1 MiB attributes on every profile (was 1/4/16/64 MiB and 16/64/256/1024 KiB) (#4809).
- Every profile, Embedded included, accepts a 4K media segment: `PullLimits::max_segment_bytes` and `DashifIngestLimits::max_object_bytes` are 64 MiB on all four profiles (Server was 128 MiB, Headend 256 MiB and 512 MiB, Embedded 32 MiB). A per-unit byte cap is a ceiling, not an allocation, so profiles differ in counts and concurrency only (#4766).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `PeriodDocument::new` is no longer `const` and returns `Result<Self, DurationError>`: it refuses a zero target duration or part target with `DurationError::ZeroDuration` instead of letting the MPD renderer panic in debug builds or emit `PT0S` in release. Its fields are private behind accessors, so no caller can reintroduce a zero after construction. `xs_duration_secs_checked` is deleted (#4786).
- Technically breaking: `render_mpd_at` and `render_period_document` return `Result<Option<String>, DurationError>`; a zero duration or one that rounds to zero ticks reaches the caller as a typed error (`DurationError::ZeroDuration` / `DurationError::ZeroTicks`) instead of `None` or a debug panic. Segment tick duration is rounded, not truncated (#4786).
- Technically breaking: `DurationError::Unrepresentable` is new. `render_mpd_at` and `render_period_document` return `Ok(None)` for a Period they cannot render (refused track, undatable origin, an MPD that does not parse back), on the single-Period and multi-Period paths alike; `Err` is only for zero or invalid durations (#4786).

### Documentation

- Corrected the crate summary: the MPD model and bounded parser live in `broadcast-dash`; this crate consumes them (#4797).
