# isobmff-tokio 0.2.0

_Released 2026-12-08._

This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

### Added

- `read_up_to`: append up to `len` bytes from an `AsyncRead`, growing with the bytes delivered (the async counterpart of `isobmff::driver::read_up_to`); `read_exactly` is built on it (#4450).
- `DriverStep::Metadata`: `AsyncFileReader::step` stores the movie's and each
  track's typed metadata and returns a borrow, like the track table, instead of
  swallowing the reader's `Step::Metadata`. The async driver has no
  forward-only form (it seeks), and its `read_sample` reads every sample of a
  fragmented fixture.

### Changed

- A fragmented source's `Sample` steps now arrive with the sample data still
  ahead of the read position (the reader emits a fragment once its `mdat` is
  located), so `read_sample` after a `Sample` step no longer needs a seek past
  bytes a forward walk would have consumed.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- Depends on `broadcast-core` directly for `TrackId` and `ByteRange`.
- The wrapped `isobmff::ReaderConfig` has no `Default`: its caps come from the caller's `isobmff::Limits` (#4377).

### Fixed

- `AsyncFileReader` grows its structure and sample buffers as bytes arrive instead of zero-filling the declared size first (#4329).

---

Published from tag `isobmff-tokio-v0.2.0`.
