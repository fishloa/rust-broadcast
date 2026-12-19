# media-plane 0.16.2

_Released 2026-12-19._

Rebuilt against the 2026-12-19 wave; no API change. The examples' TS demux bounds now use `UnitLossPolicy::DeliverFlagged` instead of `Drop` (#5053).

## Changes in detail

### Changed

- Examples follow the live default (#5053): the TS demux bounds in the examples use `UnitLossPolicy::DeliverFlagged` instead of `Drop`.

---

Published from tag `media-plane-v0.16.2`.
