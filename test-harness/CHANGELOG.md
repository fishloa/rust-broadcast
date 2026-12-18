# Changelog — test-harness

All notable changes to this private workspace helper are documented here.

## [Unreleased]

### Removed

- `ll_hls::assert_playlist_parts_fit_within`: every LL-HLS output it allowed past `PART-TARGET` now fits it (#4980, #4981).

### Changed

- `ts_timeline::check` and `ts_timeline::check_reordered` now also check per-PID decode-time order within one timeline: each PID's PES decode time (`DTS`, else `PTS`) is non-decreasing until a flagged break or the PID's own flagged packet, and a PID the PMT declares a video stream (`StreamType::is_video`) must strictly increase, so a duplicated or backward video DTS is caught (#5031).
- The unused `headers` dependency is gone; no source, example or test names a `headers` type (#4566).

### Added

- `values::nz32` supplies the `NonZeroU32` constructor test modules used to copy locally (#4794).
- The `one_test_helper_home` guard pins `nz`, `nz32` and `timescale` constructors to `test_harness::values` (#4794).
