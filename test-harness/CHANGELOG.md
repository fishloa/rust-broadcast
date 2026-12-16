# Changelog — test-harness

All notable changes to this private workspace helper are documented here.

## [Unreleased]

### Removed

- `ll_hls::assert_playlist_parts_fit_within`: every LL-HLS output it allowed past `PART-TARGET` now fits it (#4980, #4981).

### Changed

- The unused `headers` dependency is gone; no source, example or test names a `headers` type (#4566).

### Added

- `values::nz32` supplies the `NonZeroU32` constructor test modules used to copy locally (#4794).
- The `one_test_helper_home` guard pins `nz`, `nz32` and `timescale` constructors to `test_harness::values` (#4794).
