# Changelog

## [Unreleased]

## [0.13.2] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Fixed

- `SectionStream`, `T2miEventStream` and their UDP forms yield to the runtime after 16 384 frames taken from the source in one poll and wake themselves, so a reader that is always ready (and takes no tokio budget) no longer keeps the task until it ends and a timeout around the stream can fire (#5216). Throughput on a TS file is unchanged.

## [0.13.1] - 2026-12-17
### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.
- README, rustdoc and examples use the `for_profile` preset as it is instead of overriding a bound with `NonZero*::MAX`.

## [0.13.0] - 2026-12-08
### Changed

- Technically breaking: `SectionStream::new`, `UdpSectionStream::from_socket`, `UdpSectionStream::bind` and `UdpSectionStream::bind_multicast` take a `dvb_si::demux::SiDemuxConfig` instead of a gate capacity.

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

## [0.11.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `dvb-si` 15 -> 16, `dvb-t2mi` 15 -> 16, `mpeg-ts` 0.9 -> 0.10, `rtp-packet` 0.8 -> 0.9). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the `rtp_packet`/section types this crate takes are those versions' types.

### Tests

- **The RTP payload shape, the UDP T2-MI stream and the T2-MI resync counters are pinned.** Each `rtp_ts_payload` condition is now exercised in isolation (an empty payload cannot index it, a whole-packet payload without a sync byte is not unwrapped, and a sync byte at a non-multiple length is left to the resync path), `UdpT2miStream` is constructed and drained over loopback with real T2-MI packets carrying a junk prefix, and `T2miEventStream::resync_stats` is asserted against a dirty input instead of only a clean one (audit 23 findings 125-127, #3433/#3434/#3435).
- **The receive-buffer fallback and `check_udp`'s refusals are pinned.** A refused `SO_RCVBUF` request is now exercised through an injected socket factory (the bind is retried without it and returns the second result, not the first error), and `check_udp` is asserted to accept a matching-family multicast join, refuse a cross-family IPv6 group and refuse a join its own options reject (audit 23 findings 128-129, #3436/#3437).

## [0.10.0] - 2026-11-15
### Changed
- BREAKING: `ResyncStats` is now `#[non_exhaustive]`; it is read from `resync_stats()` and field-assigned, never built by an external struct literal (#2664).
- BREAKING: the datagram bind takes the workspace's one option type, `broadcast_common::net::UdpOptions`, and no longer its own. `udp::bind_standard(SocketSpec)` becomes `udp::bind_udp(SocketAddr, &UdpOptions)`; `SocketSpec`, `MulticastMembership` and `MulticastConfig` are removed. Migration: `MulticastConfig::new(bind_addr, group).with_recv_buffer_size(n).with_reuse_address(on).bind()` becomes `udp::bind_udp(bind_addr.into(), &UdpOptions::new().with_join(MulticastJoin::new(group.into()).with_interface(MulticastInterface::V4(*bind_addr.ip()))).with_recv_buffer_size(n).with_reuse_address(on))` (the builder method is `with_recv_buffer_bytes`). `MulticastConfig`'s IPv4-only `interface` field maps to `MulticastInterface`, whose one value replaces the "address and index never set together" rule. A source-specific join is now real: `MulticastJoin::source` joins with `IP_ADD_SOURCE_MEMBERSHIP` (`join_ssm_v4`); a source-specific IPv6 join is refused as `Unsupported`.
- BREAKING: `UdpSectionStream::bind(&MulticastConfig)` and `UdpT2miStream::bind(&MulticastConfig, pid)` become `bind(bind_addr: SocketAddr, join: &MulticastJoin)` and `bind(bind_addr: SocketAddr, join: &MulticastJoin, pid)` (OS-default socket options; use `udp::bind_udp` + `from_socket` for the rest). `bind_multicast` keeps its signature. A join whose group is not a multicast address is now refused with `io::ErrorKind::InvalidInput` rather than bound unicast.
- `udp::check_udp`: the bind's upfront refusals (a non-multicast join group, a group of the other family than the bind address, an interface of the other family than the group, a source that is not a unicast address of the group's family) as one public check (#2663).

## [0.9.0] - 2026-11-14
### Changed
- `resync` module now re-exports the implementation from `mpeg_ts::resync`; the local algorithm was removed (#2479).

### Added
- `udp::bind_standard` with `udp::SocketSpec` and `udp::MulticastMembership`: the workspace's single datagram bind (UDP socket, `SO_REUSEADDR`, `SO_REUSEPORT` where the platform has it, `SO_RCVBUF`, an optional IPv4/IPv6 multicast join, non-blocking). `MulticastConfig::bind` is now a thin wrapper over it, with the same options and the same "a refused `SO_RCVBUF` is logged and the bind retried without it" behaviour.
- `resync::resync_confirmed` and `resync::unconfirmed_candidate`: the confirmed-only alignment scan the byte-stream decoder uses.

### Fixed
- `TsDecoder` (byte-stream mode): one corrupt sync byte now costs only that packet instead of up to 7 (1316 bytes); the decoder skips a byte and re-locks on the next sync byte confirmed one packet later.
- `TsDecoder` (byte-stream mode): a `0x47` in a short first read that cannot yet be confirmed by a second sync byte is no longer locked onto; the decoder waits for more input and accepts an unconfirmed sync byte only at end of input. Datagram mode is unchanged.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `dvb-si` 13 -> 14, `dvb-t2mi` 13 -> 14, `mpeg-ts` 0.7 -> 0.8, `rtp-packet` 0.6 -> 0.7.

## [0.8.0] - 2026-11-07
### Changed
- `SectionPump` and `T2miPumpDriver` replaced by one `PacketPump` over a `PacketSink` trait; no public API change (c3 P1).

### Removed
- BREAKING: Unused `resync::aligned_packets`; the `resync` module doc no longer claims to wrap `mpeg_ts::resync::TsResync` (c2 H7).
- BREAKING: Unused `SectionStream::with_builder` and `MulticastConfig::with_interface` (c2 TH1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `dvb-si` 12 -> 13, `dvb-t2mi` 12 -> 13, `mpeg-ts` 0.6 -> 0.7, `rtp-packet` 0.5 -> 0.6. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.7.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `dvb-si` 11 -> 12, `dvb-t2mi` 11 -> 12, `mpeg-ts` 0.5 -> 0.6, `rtp-packet` 0.4 -> 0.5). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed
- `TsDecoder::datagram` (and so `UdpSectionStream` / `UdpT2miStream`) now
  unwraps RTP-encapsulated MPEG-2 TS datagrams (RFC 3550 §5.1 header, CSRCs,
  header extension and padding skipped; payload must be whole 188-byte
  packets starting on `0x47`). Previously the TS lattice was hunted for
  through the RTP header bytes, so a `0x47` in the header (sequence number,
  timestamp or SSRC) 188 bytes before a `0x47` in the first packet latched
  the decoder onto misaligned bytes (#1099, r11-W-DS-2). Adds `rtp-packet`
  and `broadcast-common` dependencies.

### Changed (BREAKING)

- **BREAKING (#1159):** `T2miEventStream::new` and `UdpT2miStream::{from_socket,bind,bind_multicast}` take `mpeg_ts::pid::Pid` instead of `u16`.

## [0.6.0] - 2026-10-05
### Added
- `udp::MulticastConfig` (`socket2` bind + join: `SO_RCVBUF`, opt-in `SO_REUSEADDR` / `SO_REUSEPORT` (default off, as with the plain bind it replaces), multicast interface), `UdpSectionStream::bind` / `UdpT2miStream::bind`, and `from_socket` constructors for an already-bound socket (tests bind port 0).
- `SectionStream::take_io_error` / `T2miEventStream::take_io_error`: when
  `poll_next` ends the stream because the reader errored (rather than a
  clean EOF), the error is now retrievable instead of silently discarded, so
  a supervisor can distinguish "source finished" from "source failed" and
  decide whether to reconnect (#1099, W-DS-1).

### Fixed
- `bind_multicast` (both streams) now reads each UDP datagram into a
  65,535-byte buffer instead of the 1,316-byte (7×188) buffer used for
  stream-oriented sources, and never stitches a trailing partial packet from
  one datagram onto the next, unrelated one. The old buffer silently
  truncated any datagram larger than 7 TS packets (routine for
  RTP-encapsulated delivery), and the carry-over corrupted alignment across
  datagram boundaries (#1099, W-DS-2).
- `T2miEventStream::feed_buf` discarded any trailing partial TS packet at
  the end of every read (unconditionally setting `filled = 0`), unlike its
  sibling `SectionStream` which already carries the partial over. Any read
  boundary that didn't land on a 188-byte packet boundary silently lost
  data. Partial bytes are now carried over to the next read, matching
  `SectionStream` (#1036).

### Changed
- **BREAKING** `TsFramer` (crate-private) is replaced by the public `TsDecoder`, a `tokio_util::codec::Decoder` over 188-byte TS packets (`Item = bytes::Bytes`; `TsDecoder::datagram()` for UDP). `SectionStream<R>` / `T2miEventStream<R>` keep their reader-generic API and wrap `FramedRead<R, TsDecoder>`; framing behaviour is unchanged (pinned by a golden over a real capture), including the bound on loss at a corrupt sync byte: at most one old 7 x 188-byte read is dropped per desync, then the decoder resyncs in-buffer.
- **BREAKING** `section_stream::UdpReader` is removed; `SectionStream<UdpReader>::bind_multicast` / `T2miEventStream<UdpReader>::bind_multicast` move to `UdpSectionStream::bind_multicast` / `UdpT2miStream::bind_multicast` with unchanged signatures.
- New dependencies: `tokio-util` (`codec`; `net` only with feature `udp`), `bytes`, and `socket2` (feature `udp`).
- `SectionStream` and `T2miEventStream` now share one internal framer (read, resync, 188-byte alignment, partial-packet carry-over, datagram framing; now `TsDecoder`, see Changed) instead of two diverging copies of `feed_buf` and the read loop; behaviour unchanged (#1141).

## [0.5.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- A crate-root note recording this crate's exemption from both #806
  drift guards (it defines no `pub enum`). No functional change.

## [0.4.1] - 2026-07-30

### Fixed
- Floor `mpeg-ts` to `0.3.1`. The `^0.3` bucket also contains 0.3.0, which is
  built against `broadcast-common` 8, so a consumer could resolve two
  `broadcast-common` majors into one graph and hit trait-resolution errors
  pointing at this crate's internals (#858).

## [0.4.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `dvb-si` 9 and `dvb-t2mi` 9** (issue #819). No functional change.

  The published 0.3.1 still required `^8` of both as *normal* dependencies, so
  a consumer combining it with `dvb-si` 9 got two majors of the same crate in
  one graph and the `Parse`/`Serialize` impls belonged to the wrong one. This
  was missed by the #819 sweep, which only checked `broadcast-common`
  requirements -- `dvb-stream`'s broadcast-common dependency is dev-only, so it
  did not show up. Found by the new published-dependency consistency check
  (#821) on its first run, which is the argument for having it.

## [0.3.1] - 2026-07-21
### Changed
- Widen the internal `mpeg-ts` dependency to `0.3` (was `0.2`; issue #663;
  private dependency — no public API change to `dvb-stream`).

## [0.3.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.2.2] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.2.1] — 2026-06-19

### Added
- `examples/`: `count_sections` (drive `SectionStream` over an in-memory TS) and
  `stream_stats` (tally table types + report demux/resync stats).

## [0.2.0] — 2026-06-16

### Added
- `ResyncStats { resyncs, bytes_discarded, desyncs }` + a `resync_stats()`
  accessor on `SectionStream` and `T2miStream`. `feed_buf` now counts re-aligns
  and discarded bytes, and **detects mid-stream desync** (a fed packet not
  starting with the `0x47` sync byte): it increments `desyncs`, discards the rest
  of the chunk, and forces a re-resync on the next read — instead of silently
  slicing garbage on corrupted mid-stream data (#220). Byte-identical for
  well-formed streams (counters stay zero).

### Changed
- Dependency requirements on the core crates bumped to `7.2`.

## [0.1.0]

Initial release — `SectionStream` / `T2miStream` async adapters over
`dvb_si::SiDemux` / `dvb_t2mi::T2miPump` with 188-byte TS resync.
