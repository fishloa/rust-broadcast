# playout-runtime 0.11.0

_Released 2027-01-01._

A `Schedule` can now declare the timescale of its start times, so the same instant gives the same answer whatever timescale the playhead uses; and a schedule read from JSON with out-of-order start times is refused instead of silently skipping entries (#5216).

## New

- `Schedule::with_timescale` and `Schedule::timescale`: the unit of `planned_start` (rounds down, so an entry is active from exactly its start). Without a declared timescale the playhead's ticks are read as before.

## Fixed

- `Schedule`'s `Deserialize` runs `push`, so an out-of-order or equal `planned_start` is refused with `OutOfOrder`; the JSON form of a valid schedule is unchanged.

## Upgrading

The version step comes from `ssai-runtime` 0.11, whose types are part of this crate's use; move both together. This crate's own API only grew. A JSON schedule that was silently incomplete is now refused; fix its order in the file.

---

Published from tag `playout-runtime-v0.11.0`.
