# playout-runtime 0.11.0

_Released 2026-12-29._

A `Schedule` can now declare the timescale of its start times, so the same instant gives the same answer whatever timescale the playhead uses; and a schedule read from JSON with out-of-order start times is refused instead of silently skipping entries (#5216).

## New

- `Schedule::with_timescale` and `Schedule::timescale`: the unit of `planned_start` (rounds down, so an entry is active from exactly its start). Without a declared timescale the playhead's ticks are read as before.

## Fixed

- `Schedule`'s `Deserialize` runs `push`, so an out-of-order or equal `planned_start` is refused with `OutOfOrder`; the JSON form of a valid schedule is unchanged.

## Upgrading

No API break. A JSON schedule that was silently incomplete is now refused; fix its order in the file.

---

Published from tag `playout-runtime-v0.11.0`.
