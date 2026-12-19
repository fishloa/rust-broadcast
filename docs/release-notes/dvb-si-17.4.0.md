# dvb-si 17.4.0

_Released 2026-12-19._

Lockstep release: additive only. `SubtitlingType` (ETSI EN 300 468 Table 26, `stream_content = 0x03`) gains the helpers a subtitle selector needs: `is_hard_of_hearing`, `aspect_ratio` (returning the typed `SubtitleAspectRatio` monitor class) and `is_plano_stereoscopic`, covering the DVB subtitle types 0x10..=0x16 and 0x20..=0x26. Every other value reports false / `None`. No existing item changes, so 17.3 callers build unchanged.

## Changes in detail

### Added

- `SubtitlingType::is_hard_of_hearing`, `aspect_ratio` (returning the typed `SubtitleAspectRatio` monitor class, `name()` + `Display`, ETSI EN 300 468 Table 26 `stream_content = 0x03`) and `is_plano_stereoscopic`, covering the DVB subtitle types 0x10..=0x16 and 0x20..=0x26; every other value reports false / `None`.

---

Published from tag `dvb-si-v17.4.0`.
