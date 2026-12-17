# broadcast-core 0.1.2

_Released 2026-12-17._

### Added

- `DamageLocation::count`/`with_count` and `Damage::with_count`: how many consecutive units from the ordinal a report covers, so a run of lost packets is one report that keeps its size (#4536). The serialised location gains a `count` field.

---

Published from tag `broadcast-core-v0.1.2`.
