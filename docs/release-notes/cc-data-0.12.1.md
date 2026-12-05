# cc-data 0.12.1

_Released 2026-12-05._

### Added

- `decode::{SetDepth, CaptionDisparityData, Temporal, DisparitySegment, ServiceLink, CommandType}`: typed CTA-708.1 S-2022 SetDepth commands (caption disparity), with symmetric parse/serialize and the decoded command on `decode::Window::set_depth` (#4757).
- `Cea708Decoder::take_damage`: reports C3 commands it skips without interpreting, including truncated SetDepth commands, instead of dropping them silently; one counter per kind bounds the reports (#4757).

### Fixed

- CEA-708: unknown C3 variable-length commands and non-one-segment service-link commands are skipped by the header's declared body length (the 5-bit length field, b4..b0, counts the bytes after the header) instead of one byte too many, so the following caption command is no longer swallowed; those skips are reported as damage (#4757).
- CEA-708: service-link codes `0x91`..`0x96` are interpreted as SetDepth only on Adjunct Service 6, per CTA-708.1 §3.1; on other services they are skipped generically and reported (#4757).

---

Published from tag `cc-data-v0.12.1`.
