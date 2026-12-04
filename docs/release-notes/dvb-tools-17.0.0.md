# dvb-tools 17.0.0

_Released 2026-12-04._

### Changed

- The `services` command passes its own `ServiceListLimits` (65 536 services).
- the EPG store limits and the SDT collector cap are now this application's own constants (1024 services, 8192 events, 256 keys; unchanged behaviour) (#4560).
- services and epg feed sections through `ServiceList::feed_section` / `EpgStore::feed_sdt_section`; `t2mi --pid` parses through `Pid::from_str` (#4405).
- the capture reader wraps `mpeg_ts::reader::PacketReader` instead of a copy of its framing loop (#4401).
- the SI demux gate capacity is now this application's own constant (65 536, unchanged behaviour) since dvb-si no longer defaults it (#4384).
- `services` and `pids` use `dvb_si::services::ServiceList` and `mpeg_ts::bitrate::PcrBitrateEstimator` instead of their own copies; output is unchanged (#4240).

### Fixed

- `t2mi --inner` on a non-seekable input streams the recovered packets instead of buffering the whole inner TS; if a second PLP appears it stops with the PLP list before writing any of that PLP's packets (#4376).

---

Published from tag `dvb-tools-v17.0.0`.
