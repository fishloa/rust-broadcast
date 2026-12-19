# broadcast-client 0.10.3

_Released 2026-12-19._

Rebuilt against the 2026-12-19 wave; no API change. The examples' TS demux bounds now use `UnitLossPolicy::DeliverFlagged`, the library's live default (#5053); the test harness spawns external tools so they die with the test process (#4874).

## Changes in detail

### Changed

- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).
- Examples follow the live default (#5053): the TS demux bounds in the examples use `UnitLossPolicy::DeliverFlagged` instead of `Drop` (the library's `TsDemuxLimits::for_profile` presets already deliver flagged).

---

Published from tag `broadcast-client-v0.10.3`.
