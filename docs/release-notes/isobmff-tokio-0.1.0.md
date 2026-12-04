# isobmff-tokio 0.1.0

_Released 2026-12-04._

### Added

- `AsyncFileReader<R: AsyncRead + AsyncSeek + Unpin>`: answer the `isobmff`
  reader's structure demands over a tokio source, yield
  `DriverStep::{Tracks, Fragment, Sample, Done}`, and read one sample's bytes
  with `read_sample`. It reuses the blocking driver's buffer-sizing helpers and
  `DriverError`, so the two cannot drift.

---

Published from tag `isobmff-tokio-v0.1.0`.
