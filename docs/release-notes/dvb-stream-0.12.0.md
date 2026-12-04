# dvb-stream 0.12.0

_Released 2026-12-04._

### Breaking

- `udp::bind_udp`, `udp::check_udp` and `udp::recv_buffer_size` are deleted: the one applier of `UdpOptions` is `broadcast_net::udp_bind` (feature `socket2`, same names and behaviour; `recv_buffer_size` takes any `AsFd` socket). The `udp` feature enables `broadcast-net/socket2` and no longer depends on `socket2` or `tracing` itself (#4664).
- `udp::bind_udp` returns a non-blocking `std::net::UdpSocket` instead of a `socket2::Socket`, so a `socket2` release is not a release of this crate; `udp::recv_buffer_size(&UdpSocket)` reads the kernel's `SO_RCVBUF` back.
- The `resync` module (a re-export of `mpeg_ts::resync` and the TS packet constants) is deleted; use `mpeg_ts::resync` and `mpeg_ts::ts` (#4560).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The `broadcast-common` dependency is removed.
- `SectionStream::new`, `UdpSectionStream::from_socket`, `bind` and `bind_multicast` take the section-gate capacity (#4384).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.

### Changed

- `TsDecoder` is a thin `Decoder` adapter over `mpeg_ts::resync::TsResync` (2 confirmations, 188 only, drop-unalignable; datagram mode through `feed_datagram` after the RTP peel); its own resync state machine is deleted and its stats and tests are unchanged (#4399).
- The RTP-to-aligned-TS payload check is `rtp_packet::payload::mp2t::ts_payload`, the one helper `broadcast-client` shares (#4245).

---

Published from tag `dvb-stream-v0.12.0`.
