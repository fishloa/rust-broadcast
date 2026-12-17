# broadcast-core 0.1.2

_Released 2026-12-17._

A small additive release of the shared contract. `Damage` reports can now say how many consecutive units from their ordinal they cover (`DamageLocation::count`, `with_count`), so a run of lost packets is one report that keeps its size; the serialised location gains a `count` field. The `wire` module gains the one LEB128 reader and writer of the workspace (`read_leb128`, `write_leb128`, `write_leb128_padded`, `leb128_width`), which `broadcast-bitstream` (AV1 OBUs) and `isobmff` (IAMF) now use instead of their own copies.

`broadcast-bitstream` 0.2.1 and `isobmff` 0.2.1 require this version, so it publishes first in the wave.

## Changes in detail

### Added

- `DamageLocation::count`/`with_count` and `Damage::with_count`: how many consecutive units from the ordinal a report covers, so a run of lost packets is one report that keeps its size (#4536). The serialised location gains a `count` field.

---

Published from tag `broadcast-core-v0.1.2`.
