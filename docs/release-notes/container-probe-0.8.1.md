# container-probe 0.8.1

_Released 2026-12-17._

Internal: the unused `mpeg-ps` dev-dependency is gone and the Program Stream drift guard pins `mpeg-pes::PACKET_START_CODE_PREFIX` instead (#4566). The README reads only the probe-budget prefix of its capture. No change to detection.

## Changes in detail

### Changed

- The unused `mpeg-ps` dev-dependency is gone; the PS drift guard pins `mpeg-pes::PACKET_START_CODE_PREFIX` instead (#4566).

### Documentation

- README example reads only the probe-budget prefix of the capture instead of the whole file.

---

Published from tag `container-probe-v0.8.1`.
