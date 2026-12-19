# hls-runtime 0.18.2

_Released 2026-12-19._

Rebuilt against the 2026-12-19 wave; no API change. The server engine's segment probe now demuxes with `UnitLossPolicy::DeliverFlagged`, the live default (#5053).

## Changes in detail

### Changed

- The server engine's segment probe demuxes with `UnitLossPolicy::DeliverFlagged` (#5053): a damaged TS unit in a pulled segment is delivered flagged, the live default.

---

Published from tag `hls-runtime-v0.18.2`.
