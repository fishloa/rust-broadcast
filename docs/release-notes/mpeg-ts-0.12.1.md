# mpeg-ts 0.12.1

_Released 2026-12-17._

**Behaviour fix for TR 101 290 indicator 2.3b.** `pcr_step_exceeds` and `PcrDiscDetector` now compare the signed PCR difference against `0..=limit` as the indicator is written, so a backward PCR step of any size without `discontinuity_indicator` is reported; before, a backward step of 100 ms or less passed (#4902). Forward steps across the 33-bit wrap stay forward. `dvb-conformance`, `ts-fix` and `ts-remux` share this predicate and change with it.

Section reassembly no longer allocates per packet (55-67% faster), `Section::validate_crc` streams the CRC without copying the section, and `resync` hops between sync bytes with `memchr` (32-68% faster). Requires `broadcast-common` 15.3.0 for the streaming CRC.

## Changes in detail

### Fixed

- `pcr_step_exceeds` and `PcrDiscDetector` now follow TR 101 290 indicator 2.3b as written: the PCR difference is signed and the range is `0..=limit`, so a backward step of any size without `discontinuity_indicator` is reported (#4902). Before, only the magnitude was compared and a backward step of 100 ms or less passed. Forward steps across the 33-bit wrap are still forward. `dvb-conformance`, `ts-fix` and `ts-remux` share this predicate.

### Dependencies

- Requires `broadcast-common` 15.3.0 for `crc32_mpeg2::{INIT, update, finish}`.

### Changed

- Continuity-aware section reassembly stores the previous payload inline instead of allocating for each packet: 55% faster on the m6 fixture and 67% on france2 in the reassembly benchmark, with unchanged duplicate and gap decisions.
- `Section::validate_crc` streams the header, extension header and payload into one CRC register instead of copying the whole section into a temporary `Vec`; verdicts are unchanged.
- `resync` hops between sync bytes with `memchr` and emits packets directly from a locked, aligned caller slice instead of copying them into the internal buffer first: 32% faster on the m6 resync benchmark (p=0.09) and 68% on france2 (p=0), with identical packets, loss records and packet indices. The `std` feature now turns on `memchr/std` so the byte search can use SIMD; no-default builds stay `no_std`.

---

Published from tag `mpeg-ts-v0.12.1`.
