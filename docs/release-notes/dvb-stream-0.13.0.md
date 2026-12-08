# dvb-stream 0.13.0

_Released 2026-12-08._

### Changed

- Technically breaking: `SectionStream::new`, `UdpSectionStream::from_socket`, `UdpSectionStream::bind` and `UdpSectionStream::bind_multicast` take a `dvb_si::demux::SiDemuxConfig` instead of a gate capacity.

---

Published from tag `dvb-stream-v0.13.0`.
