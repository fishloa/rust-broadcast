# broadcast-matroska 0.2.1

_Released 2026-12-17._

### Fixed

- `writer::Writer::finish` emits an empty `Cluster` when no Block was ever placed. The Segment has an unknown size, so a stream that ended after `Info` and `Tracks` was rejected by libavformat as `Duplicate element` / `End of file` (#4890).

---

Published from tag `broadcast-matroska-v0.2.1`.
