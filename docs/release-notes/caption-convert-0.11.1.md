# caption-convert 0.11.1

_Released 2026-12-19._

### Changed

- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).

---

Published from tag `caption-convert-v0.11.1`.
