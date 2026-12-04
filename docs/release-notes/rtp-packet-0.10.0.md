# rtp-packet 0.10.0

_Released 2026-12-04._

This release follows `rtp-packet` 0.9.0 and is breaking. It is the first release in which RTP payload formats live beside the RTP/RTCP codecs: H.264, AAC, KLV and MP2T packetisation and reassembly move here from `transmux`, and RTCP gains a typed transport-feedback packet and a lenient compound reader. The AV3A frame cap is caller-supplied. Upgrade when the application wants the payload code without the muxing hub, and check the RTCP match arms that used to see `Unknown`.

## Highlights

- **Payload formats in one crate.** `payload::h264` (STAP-A/FU-A and access-unit reassembly, RFC 6184), `payload::aac` (RFC 3640 AU headers), `payload::klv` (RFC 6597) and `payload::mp2t` (RFC 2250 packetiser, aligned-TS check) are available without `transmux`. `ReorderBuffer<T>` is the one reorder and gap-skip core.
- **Lossless reassembly reports.** `payload::Reassembly`, `h264::reassemble_reporting` and `klv::reassemble_reporting` return discarded units with a `broadcast_core::damage::Damage` positioned by packet index.
- **Typed RTPFB and lenient compounds.** PT 205 is `rtcp::TransportFeedback` with Generic NACK as a typed variant; `CompoundPacket::parse` keeps a malformed sub-packet as `RtcpPacket::Unknown` while `parse_strict` refuses it and `parse_lenient` reports `Damage`.
- **Checked wire fields.** Every field is read and written through `broadcast_core::wire`, and an over-range RTCP count is `InvalidValue` instead of being masked.

```rust
use rtp_packet::payload::h264;

let report = h264::reassemble_reporting(&packets)?;
for unit in report.units {
    let _nal_units = unit;
}
for damage in report.damage {
    let _ = damage;
}
```

## Breaking changes and migration

**RTCP (#4435, #4245).** `RtcpPacket` gains `TransportFeedback(TransportFeedback)` and `RtcpPacketType` gains `TransportFeedback`; add an arm or a wildcard that handles it. `CompoundPacket::parse` is now lenient, so callers wanting the old failure use `parse_strict`, and callers wanting the report use `parse_lenient`. `RtcpPacket::Unknown` serialises with any PT, including 200-204. `rtcp::packet::CommonHeader::write` returns `Result<()>` and refuses an over-range count; `Bye::parse` refuses trailing bytes it would not write back.

**Payload moves and bounds (#4424, #4481, #4489).** The `av3a` module is `payload::av3a`, and `Av3aDepacketizer::new(max_frame_bytes)` replaces `Default`, `with_max_frame_bytes` and `DEFAULT_MAX_FRAME_BYTES`. The SDP `a=fmtp` renderers are `payload::h264::fmtp` and `payload::aac::fmtp`. `payload::mp2t` adds the `mpeg-ts` dependency for the TS packet length and sync byte. `ReorderBuffer::distance` resolves the exactly-half-sequence case as ahead (`+32768`) and uses `broadcast_common::modular`.

**Shared contract.** `Parse`, `Serialize`, `stage::Instant` (nanoseconds), `Demand`, damage and error kinds come from `broadcast-core` 0.1; `Error::FieldOverflow` covers a value wider than its field, `OutputBufferTooSmall` has a `what` field, and struct-like error variants need `..` in a pattern.

## Fixed

- **RTCP headers (#4624):** an over-range count is refused with `InvalidValue` instead of being masked.
- **H.264 reassembly (#4480, #4481, #4483):** an empty-payload packet counts as received; STAP-B, MTAP16, MTAP24, FU-B and types 30/31 no longer deliver a corrupt NAL; a gap keeps an access unit already complete.
- **KLV reassembly (#4482):** the sequence number is read, so a unit with a lost fragment is never returned complete.
- **Reorder buffer (#4436, #4467):** wrap distance uses `broadcast_common::modular`; `skip_to` releases held packets and `hold` ignores packets at or behind the expected count.

## Full changelog


### Breaking

- `rtcp::packet::CommonHeader::write` returns `Result<()>` (an over-range count is `InvalidValue`).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Error::FieldOverflow` is new (a bit-field value wider than its field).
- `rtcp::RtcpPacket` gains `TransportFeedback(TransportFeedback)` and `RtcpPacketType` gains `TransportFeedback`: an RTPFB packet (PT 205) is typed instead of `RtcpPacket::Unknown`, with Generic NACK as `TransportFeedback::GenericNack` and any other `FMT` as `OtherFeedback` (typed header, opaque feedback control information).
- `RtcpPacket::Unknown` is the verbatim variant for any `PT`: serializing one with PT 200-204 is no longer refused.
- `CompoundPacket::parse` is lenient: a sub-packet whose body is malformed stays in place as `RtcpPacket::Unknown` instead of failing the compound; use `CompoundPacket::parse_strict` for the old behaviour and `parse_lenient` for the `Damage` report (`LenientCompound`). A compound that cannot be framed, or breaks the RFC 3550 §6.1 first-packet rule, is still an error (#4435).
- `Bye::parse` refuses bytes after the reason text that it would not write back (found by the `rtcp_packet` fuzz target; the old parse dropped them, so `serialize(parse(bytes))` differed).
- The `av3a` module is `payload::av3a` (feature `av3a` unchanged).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `payload::av3a::Av3aDepacketizer::new(max_frame_bytes)` takes the caller's frame cap; `Default`, `with_max_frame_bytes` and `DEFAULT_MAX_FRAME_BYTES` are gone (#4489).
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it; `UnsupportedVersion::found` is `u32`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `rtcp::RtcpPadding::{with_fill, fill, is_zero_fill}`: a padding region from caller fill octets and the typed view of them, for `rist-runtime`'s compound (#4435).
- `payload::h264::fmtp` and `payload::aac::fmtp`: the SDP `a=fmtp` values of the H.264 and `AAC-hbr` payload formats, moved from `transmux`'s SDP builder (#4424).
- `payload::h264::{NAL_TYPE_STAP_B, NAL_TYPE_MTAP16, NAL_TYPE_MTAP24, NAL_TYPE_FU_B}` (#4481).
- `payload::Reassembly`, `h264::reassemble_reporting` and `klv::reassemble_reporting`: the units read back with a `broadcast_core::damage::Damage` for every access unit or KLV unit discarded for an unsupported H.264 packet type or a sequence-number gap, positioned by packet index (#4481, #4482).
- `rtcp::CompoundPacket::sub_packets` (`SubPacket`, `SubPackets`) frames a compound packet by its common headers alone, with the padding region readable, and `rtcp::write_sub_packet` writes one such sub-packet verbatim (#4435).
- `rtcp::Error::{InvalidPaddingCount, InvalidFmt, InvalidPacketType}`, `rtcp::RtcpPadding::from_octets` (padding with a caller-chosen fill) and `rtcp::BLP_BIT_WIDTH`, for `rist-runtime`'s move onto `GenericNack` (#4245).
- `payload`: the RTP payload formats, sans-IO and codec-agnostic, moved here from `transmux` (#4245): `payload::h264` (RFC 6184 STAP-A `stap_a`, FU-A `fu_a`, access-unit `reassemble`), `payload::aac` (RFC 3640 `AAC-hbr` AU-headers section, `fragments`, `reassemble`), `payload::klv` (RFC 6597 `fragments`, `reassemble`) and `payload::mp2t` (RFC 2250 §2 `Packetiser`, `rows`, `rtpmap`, `is_aligned_ts`, `ts_payload`, `SyncCheck`). `av3a` is now `payload::av3a`.
- `ReorderBuffer<T>` and `Skipped`: the one RTP reorder and gap-skip core (extended count, held packets, in-order drain, skip), under `broadcast-client`'s datagram ingest and `transmux`'s depacketiser.
- `rtcp::CommonHeader` (public codec for the RFC 3550 §6.1 header), `rtcp::GenericNack` / `rtcp::NackFci` (RFC 4585 §6.2.1, standalone typed read and write) and the constants `RTCP_VERSION`, `RTCP_HEADER_LEN`, `WORD_LEN`, `PT_RTPFB`, `FMT_GENERIC_NACK`, `NACK_FCI_LEN`.
- Depends on `mpeg-ts` (no default features) for the TS packet length and sync byte of `payload::mp2t`.

### Changed

- `ReorderBuffer::distance` resolves a packet exactly half the 16-bit sequence space away as ahead (distance `+32768`), as `broadcast_common::modular` does everywhere; it was behind (`-32768`) and was dropped as late. Its expected-number steps run through `modular` (#4489).- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).
- The AV3A header reader converts a bit failure with
  `broadcast_core::bits::BitError::into_error` instead of a private copy (#4248).

### Fixed

- An RTCP common header whose count does not fit the 5-bit field is refused with `InvalidValue` instead of being masked; `CommonHeader::new` stores the count as given (#4624).
- `h264::reassemble`: an empty-payload packet counts as received (no false gap, #4480); STAP-B, MTAP16, MTAP24, FU-B and the unspecified types 30 and 31 are skipped and their access unit discarded instead of being delivered as a corrupt NAL (#4481); a gap keeps an access unit that is already complete (a timestamp other than the arriving packet's, no FU-A run open) instead of clearing it (#4483).
- `klv::reassemble` reads the sequence number: a gap discards the unit under construction and the rest of its timestamp, so a unit with a lost fragment is never returned as complete (#4482).
- `ReorderBuffer::distance` uses `broadcast_common::modular` instead of its own `as i16` compare (#4436).
- `ReorderBuffer::skip_to` gives up the held packets before the new expected count, so `drain` is never left stopped on one; `ReorderBuffer::hold` ignores a packet at or behind the expected one instead of storing it at the expected slot (#4467).

---

Published from tag `rtp-packet-v0.10.0`.
