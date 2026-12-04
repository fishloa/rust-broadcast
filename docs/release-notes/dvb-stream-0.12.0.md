---
status: DRAFT
---

# dvb-stream 0.12.0

_Released 2026-12-04._

This release follows 0.11.x. Socket options now have one applier in `broadcast-net`, runtime helpers moved out of `broadcast-common`, and TS framing is shared with `mpeg-ts` instead of living twice. The transport-facing behaviour is unchanged; the breaking changes are removed re-exports, the socket type returned by the UDP helper and the wire-contract import path. Applications that bound or joined multicast sockets through this crate must move to `broadcast-net` with the `socket2` feature.

## Highlights

- **One UDP applier.** `udp::bind_udp`, `udp::check_udp` and `udp::recv_buffer_size` are deleted. `broadcast_net::udp_bind` applies the same `UdpOptions` with the same names; `recv_buffer_size` accepts any `AsFd` socket. The `udp` feature now enables `broadcast-net/socket2` instead of pulling in `socket2` and `tracing` itself (#4664).
- **One TS resynchroniser.** `TsDecoder` is a thin adapter over `mpeg_ts::resync::TsResync`: two confirmations, 188-byte packets only, datagram mode after the RTP peel. Its private state machine is gone; statistics and tests are unchanged (#4399).
- **Shared runtime modules.** `abr`, `backoff`, `net`, `timeouts` and the other runtime helpers come from `broadcast-net`; `broadcast-common` is no longer a dependency (#4403). The `resync` re-export is gone: import `mpeg_ts::resync` and `mpeg_ts::ts` directly (#4560).
- **Aligned TS check is shared.** The RTP-to-TS check uses `rtp_packet::payload::mp2t::ts_payload`, the same helper `broadcast-client` uses (#4245).

```rust
use broadcast_net::udp_bind::bind_udp;

let socket = bind_udp(addr, &options)?;
```

## Breaking changes and migration

### UDP and socket types

Import `bind_udp`, `check_udp` and `recv_buffer_size` from `broadcast_net::udp_bind` and enable that crate's `socket2` feature. `bind_udp` returns a non-blocking `std::net::UdpSocket` rather than a `socket2::Socket`, so a `socket2` release is no longer a release of this crate. Pass any file-descriptor-bearing socket to `recv_buffer_size`.

### Removed re-exports and runtime modules

Import `mpeg_ts::resync` and `mpeg_ts::ts` instead of `dvb_stream::resync`. Import runtime helpers from `broadcast_net`, which replaces `broadcast_common` as the dependency. `Parse`, `Serialize` and the rest of the wire vocabulary come from `broadcast_core`.

### Caller-supplied capacity

`SectionStream::new`, `UdpSectionStream::from_socket`, `bind` and `bind_multicast` take the section-gate capacity, which the library no longer chooses (#4384).

## Fixed

### TS framing

- The RTP-to-aligned-TS payload check uses the shared helper in `rtp_packet::payload::mp2t` (#4245).

### Decoder implementation

- `TsDecoder` delegates TS resynchronisation to `mpeg_ts::resync::TsResync` without changing its statistics or accepted input (#4399).

## Full changelog

## [0.12.0] - 2026-12-04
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
