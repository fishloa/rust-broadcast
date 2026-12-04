# isobmff-tokio 0.1.0

_Released 2026-12-04._

This is the first release of `isobmff-tokio`, the async driver over the `isobmff` sans-IO reader. It follows no published version and is non-breaking for a new caller: `AsyncFileReader<R>` answers the reader's byte demands over a tokio source and fetches one sample's bytes on request. The crate keeps only one `moov`/`moof` at a time and reuses the blocking driver's buffer sizing and `DriverError`, so the two drivers cannot drift.

## Highlights

- `AsyncFileReader::new(file, config).await` wraps an `AsyncRead + AsyncSeek + Unpin` source. `step().await` yields `DriverStep::{Tracks, Fragment, Sample, Done}` in the order the reader produces them.
- `read_sample(&sample, &mut bytes).await` fetches one sample's bytes by range, so the caller never holds a whole file or a whole sample table.
- The async driver shares `isobmff::driver::DriverError` and the blocking driver's buffer-sizing helpers; a fix to one side applies to both.
- The `read_sample` and `list_samples` examples show a seekable file and a tokio `current_thread` runtime; the crate is a thin adapter, with no new wire format or policy numbers.

```rust
use isobmff::driver::DriverStep;
use isobmff_tokio::AsyncFileReader;

let mut reader = AsyncFileReader::new(file, config).await?;
loop {
    match reader.step().await? {
        DriverStep::Sample(sample) => {
            let mut bytes = Vec::new();
            reader.read_sample(&sample, &mut bytes).await?;
        }
        DriverStep::Tracks(_) | DriverStep::Fragment(_) => {}
        DriverStep::Done => break,
    }
}
```

## Breaking changes and migration

None: this is the crate's first release. Callers moving from `isobmff::driver`'s blocking driver take the async type instead; the `ReaderConfig`, `Limits` and `DriverError` types remain `isobmff`'s, so their migration follows `isobmff` 0.1.0.

## Fixed

No fixes were recorded for this release.

## Full changelog

### Added

- `AsyncFileReader<R: AsyncRead + AsyncSeek + Unpin>`: answer the `isobmff`
  reader's structure demands over a tokio source, yield
  `DriverStep::{Tracks, Fragment, Sample, Done}`, and read one sample's bytes
  with `read_sample`. It reuses the blocking driver's buffer-sizing helpers and
  `DriverError`, so the two cannot drift.

---

Published from tag `isobmff-tokio-v0.1.0`.
