# Changelog — test-harness

All notable changes to this private workspace helper are documented here.

## [Unreleased]

### Changed

- The unused `headers` dependency is gone; no source, example or test names a `headers` type (#4566).

### Added

- `values::nz32` supplies the `NonZeroU32` constructor test modules used to copy locally (#4794).
- The `one_test_helper_home` guard pins `nz`, `nz32` and `timescale` constructors to `test_harness::values` (#4794).
