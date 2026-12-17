# broadcast-matroska 0.2.1

_Released 2026-12-17._

A fix release: `Writer::finish` writes an empty `Cluster` when no Block was ever placed, so a stream that ends after `Info` and `Tracks` is a file libavformat reads instead of one it rejects with `Duplicate element` (#4890).

## Changes in detail

### Fixed

- `writer::Writer::finish` emits an empty `Cluster` when no Block was ever placed. The Segment has an unknown size, so a stream that ended after `Info` and `Tracks` was rejected by libavformat as `Duplicate element` / `End of file` (#4890).

---

Published from tag `broadcast-matroska-v0.2.1`.
