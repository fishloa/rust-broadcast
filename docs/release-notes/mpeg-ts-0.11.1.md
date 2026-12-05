# mpeg-ts 0.11.1

_Released 2026-12-05._

### Changed

- `SectionReassembler::feed_with_continuity` discards the section in progress on a continuity gap (a `continuity_counter` that skips a value, with no `discontinuity_indicator`) and resynchronises at the next PUSI packet, so two sections are never spliced into one. `SectionReassembler::discarded_partials()` counts them (#4768).

### Added

- `unit::OnGap` and `UnitOptions::with_on_gap`: how a `UnitReassembler` treats a continuity gap (`Ignore`, the default, or `Discard`); `UnitReassembler::discarded_partials()` (#4768).

---

Published from tag `mpeg-ts-v0.11.1`.
