# mpeg-ps 0.12.1

_Released 2026-12-17._

Pack-start resync and unbounded-PES boundary search use one SIMD-backed byte-pattern scan: a 1 MiB PES scan takes 115 µs instead of 839 µs, with the same events and damage reports.

## Changes in detail

### Changed

- Pack-start resync and unbounded-PES boundary search use one SIMD-backed byte-pattern scan instead of two hand-written four-byte window loops (1 MiB PES scan: 839 µs → 115 µs, −83%; same events and damage reports).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

---

Published from tag `mpeg-ps-v0.12.1`.
