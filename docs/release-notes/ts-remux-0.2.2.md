# ts-remux 0.2.2

_Released 2026-12-19._

Rebuilt against the 2026-12-19 wave; no API change. The input timeline is now `mpeg_ts::pcr::PcrTimeline::new_confirming` instead of a private copy: anchoring, 42-bit unwrap, confirmation of an unflagged PCR jump and the time of each PCR come from `mpeg-ts`. Output is byte-identical (#5021).

## Changes in detail

### Changed

- The input timeline is now `mpeg_ts::pcr::PcrTimeline::new_confirming` instead of a private copy: anchoring, 42-bit unwrap, the confirmation of an unflagged PCR jump (held back until the next PCR carries on from it; a lone outlier is ignored) and the time of each PCR all come from `mpeg-ts`, and `ts-remux` only maps a PCR time to an output tick and interpolates the packets between two PCRs. Output is byte-identical (#5021).

---

Published from tag `ts-remux-v0.2.2`.
