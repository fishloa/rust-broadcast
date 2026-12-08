# multimux 0.23.0

_Released 2026-12-08._

### Changed

- Technically breaking: `origin::HttpLimits` and `source::PullLimits` are `#[non_exhaustive]`; build them from their documented `Default` and the new `with_*` setters. `source::file_reader::FileReaderConfig::new(path, trunk)` plays the file once; `with_loop_file` loops it.

---

Published from tag `multimux-v0.23.0`.
