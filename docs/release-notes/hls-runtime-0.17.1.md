# hls-runtime 0.17.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `ClientBounds::max_playlist_failures` is a `broadcast_net::backoff::RetryLimit` instead of a `u32`: `RetryLimit::Forever` replaces the `u32::MAX` that meant retry forever, and `RetryLimit::AtMost(n)` replaces a count `n` (a count of `0` becomes `AtMost(1)`, which gives up on the same first failure) (#4775).

## Changes

### Added

- `ClientBounds::for_profile` and `HlsOriginConfig::for_profile` size the client and origin limits for the four deployment profiles; a per-field `with_*` setter replaces any preset number. The frame-rate ceiling is 300 Hz in every profile and Headend uses 16 cached renders with 8 init generations (#4766).
- `process_unique_instance()` (feature `std`): a non-zero `HlsOriginConfig` instance token that differs on every call and on every process start, so a caller no longer hand-rolls one. It is the only place the crate reads a clock; the engines stay sans-IO and a caller wanting determinism still passes its own value (#4769).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- The duplicate `MEDIA_UNIT_MAX_BYTES` is deleted; pending media caps name `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- `ClientBounds::for_profile` sets `max_pending_keyed_bytes` and `max_pending_demux_bytes` (a body over either is refused) to 64 MiB, and `max_init_bytes` to 16 MiB, on every profile, so a 4K segment is accepted on Embedded too. Counts, capacities and retention still scale with the profile (#4766).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `ClientBounds::max_playlist_failures` is a `broadcast_net::backoff::RetryLimit` instead of a `u32`: `RetryLimit::Forever` replaces the `u32::MAX` that meant retry forever, and `RetryLimit::AtMost(n)` replaces a count `n` (a count of `0` becomes `AtMost(1)`, which gives up on the same first failure) (#4775).

### Fixed

- The origin clock anchor is left unset when a segment's timeline position does not fit in 90 kHz media-time ticks, instead of silently saturating to the tick sentinel (#4774).
