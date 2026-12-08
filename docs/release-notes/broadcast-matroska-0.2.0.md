# broadcast-matroska 0.2.0

_Released 2026-12-08._

### Changed

- Technically breaking: `LimitValues` and `Limits::new` are removed. Build `Limits` with `Limits::for_profile(profile)` and its `with_*` setters.

### Added

- `Limits::for_profile`: the element caps are equal on every profile (depth 32, one Block 64 MiB, buffered master 16 MiB, 256 tracks, 256 laced frames, 64 KiB Block header, 1 MiB read); the held counts and the resync scan follow the `isobmff` presets (children 2^16 to 2^30, cues and clusters 1024 to 2^24, resync 1 MiB to 1 GiB).

---

Published from tag `broadcast-matroska-v0.2.0`.
