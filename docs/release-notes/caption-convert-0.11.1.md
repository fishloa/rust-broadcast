# caption-convert 0.11.1

_Released 2026-12-19._

Rebuilt against the 2026-12-19 wave; no API change. The test harness spawns external tools so they die with the test process (#4874).

## Changes in detail

### Changed

- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).

---

Published from tag `caption-convert-v0.11.1`.
