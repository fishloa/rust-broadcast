# hls-runtime 0.18.1

_Released 2026-12-17._

The client holds each distinct `EXT-X-MAP` and `EXT-X-KEY` once per reload and resolves its URL once, so a playlist with large map or key URIs costs one comparison and one URL parse per reload instead of work per segment (#4938, #4957). The origin keeps the largest `PART-TARGET` it has announced, so a source reconnect probing a shorter target can no longer shrink `EXT-X-PART-INF` mid-playlist (#4992).

## Changes in detail

### Changed

- Pruning live map URLs uses a source-id set instead of pairwise handle comparisons, and map lookup falls back to the canonical value index for handles created outside the current playlist read (preload hints). Canonical map keys are length-prefixed and record quoted/bare attributes, so distinct maps cannot collide (#4938, #4957).
- Each distinct `EXT-X-MAP` handle is interned once per reload by canonical value and its resolved URL cached, so map lookup, validation and pruning do not re-read or re-parse large URIs per segment (#4938, #4957).
- HLS key resolution follows `broadcast_hls::SharedKey`, so a large `EXT-X-KEY` URI or `KEYFORMAT` is held once rather than once per segment (#4938).
- Playlist map handling compares shared handles by source before falling back to value comparison and resolves a repeated initialization-section URI once per playlist, so a large `EXT-X-MAP` costs one comparison and one URL parse per reload (#4938).
- Playlist handling builds on `broadcast_hls::SharedMap`, so a large `EXT-X-MAP` is held once rather than once per segment (#4938).

### Fixed

- `HlsOrigin::set_part_target` keeps the largest `PART-TARGET` ever announced instead of replacing it, so a source reconnect probing a shorter target cannot shrink `EXT-X-PART-INF:PART-TARGET` mid-playlist (#4992).

### Documentation

- README, rustdoc and examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

---

Published from tag `hls-runtime-v0.18.1`.
