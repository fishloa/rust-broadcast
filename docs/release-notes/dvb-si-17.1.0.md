# dvb-si 17.1.0

_Released 2026-12-05._

### Added

- Named `broadcast_core::Profile` presets on `carousel::ReassemblerLimits`, `epg::EpgLimits`, `mux::SiMuxLimits` and `services::ServiceListLimits`, plus preset constructors on `collect::SectionSetCollector`, `collect::EitCollector`, `epg::EpgStore` and `demux::SiDemuxConfig`. The per-service EIT logical-key count and the collector preset constants now live only in `collect`, with `epg` re-exporting the count; every preset has a typed `with_*` setter; `Headend` carries the production EPG 1024 services / 8192 events, 1024 × EIT logical keys, 256 section partial keys and 65 536 demux gate keys (#4766, #4560).

### Changed

- `ReassemblerLimits::for_profile` carousel module cap is 64 MiB on every profile (was 1/4/16/64 MiB); total held bytes and slot counts still scale (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

---

Published from tag `dvb-si-v17.1.0`.
