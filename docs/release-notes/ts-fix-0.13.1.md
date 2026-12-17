# ts-fix 0.13.1

_Released 2026-12-17._

`regen_psi` splits a PAT of more than 253 programmes across sections instead of dropping it, and the honour and restamp modes treat a backward PCR step of 100 ms or less without `discontinuity_indicator` as the TR 101 290 2.3b break it is (#4902, through `mpeg-ts` 0.12.1). `TsFix::take_damage` reports an over-cap PMT that is forwarded unchanged.

## Changes in detail

### Added

- `TsFix::take_damage()` drains conformance findings. An over-cap PMT is reported once per programme and content on its PID as `MetadataUninterpreted` with the typed cap cause: the PMT is forwarded unchanged because it cannot be rebuilt in-cap.

### Fixed

- Honor and interpolate-restamp modes treat a backward PCR step of 100 ms or less without `discontinuity_indicator` as the 2.3b break it is (#4902): honor sets the indicator, restamp no longer adopts the step. Requires `mpeg-ts` 0.12.1, which carries the signed 2.3b predicate.

- `regen_psi` splits a PAT longer than one section at program boundaries and packetises every section, instead of dropping the PAT when the list passed 253 programs. A split PAT is emitted once per input PAT repetition, not once per packet; a damaged first packet no longer loses its repetition. A failed PAT build is reported and no longer consumes a version number.

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

---

Published from tag `ts-fix-v0.13.1`.
