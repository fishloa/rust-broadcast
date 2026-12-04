# rist-runtime 0.10.0

_Released 2026-12-04._

This release follows `rist-runtime` 0.9.0 and is breaking. The RTCP model now lives in `rtp-packet`: RIST compounds are checked layouts over its `RtcpPacket` values, and Generic NACK and the common header are no longer duplicated here. ARQ retransmission spacing and configuration are caller-supplied. Upgrade when the host can state the buffering and retransmission policy; the wire bytes of the compounds are unchanged.

## Highlights

- **One RTCP vocabulary.** `RistSenderCompound` and `RistReceiverCompound` are built from `rtp_packet::rtcp` values; unknown or malformed sub-packets stay in wire order as `RtcpPacket::Unknown` with their own padding.
- **Range NACK and RTT Echo as APP views.** `to_app()` and `TryFrom<&rtp_packet::rtcp::App>` connect the RIST messages to the typed RTCP compound; the standalone parse and serialize stay byte-for-byte compatible.
- **Padding kept.** A non-zero report padding fill, a padded SDES with its CNAME and a padded Generic NACK are read and written instead of refused or discarded.
- **Explicit ARQ policy.** `ArqConfig` no longer has `Default`; `ArqConfig::appendix_b_defaults()` names the informative suggestions a caller may choose.

```rust
use rist_runtime::{ReportPart, RistSenderCompound};

let compound = RistSenderCompound::new(report, "sender@example.test").with_nack(nack)?;
```

## Breaking changes and migration

**RTCP compound API (#4435, #4245).** Replace public `report`, `report_padding`, `cname`, `nacks`, `range_nacks`, `rtt_echo` and `unknown` fields with `new(report, cname)`, `with_nack`, `with_range_nack`, `with_rtt_echo`, `with_packet`, and the readers `report()`, `cname()`, `nacks()`, `range_nacks()`, `rtt_echo()` and `packets()`. `into_compound()` and `from_compound()` hand the value to `rtp-packet`. `UnknownPacket`, `compound::RistPadding` and the local `GenericNack`/`NackFci`/`PT_RTPFB`/`FMT_GENERIC_NACK` are gone: use the `rtp_packet::rtcp` types. A truncated sub-packet now reports `BufferTooShort` naming `"RTCP compound sub-packet"`.

**ARQ and headers (#4583).** `arq::Sender::new(max_buffered, min_retransmit_interval)` takes the shortest spacing between two retransmissions of one sequence number; the fixed 20 ms is gone. `ArqConfig::appendix_b_defaults()` or a literal value replaces `Default`. `RangeNack` and `RttEcho` are APP views, and `Error::from(rtp_packet::rtcp::Error)` maps a non-report first packet to `UnexpectedPacketType`.

**Shared contract.** `Parse`, `Serialize`, `stage::Instant` (nanoseconds), `Demand`, damage and error kinds follow `broadcast-core` 0.1; `OutputBufferTooSmall` names the structure in `what`, `UnsupportedVersion::found` is `u32`, and struct-like error variants need `..` in a pattern. The 16-bit sequence steps run through `broadcast_common::modular`.

## Fixed

No separate fix entries are recorded; the RTCP padding behaviour above is listed under breaking changes.

## Full changelog


### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `arq::Sender::new(max_buffered, min_retransmit_interval)` takes the shortest spacing between two retransmissions of one sequence number; the fixed 20 ms is gone (#4583).
- `arq::ArqConfig` no longer implements `Default`: name the choice with `ArqConfig::appendix_b_defaults()` (TR-06-1 Appendix B's informative suggestions) or build the value.
- `RistSenderCompound` and `RistReceiverCompound` are checked layouts over `rtp_packet::rtcp` values, not a model of their own: the public `report`, `report_padding`, `cname`, `nacks`, `range_nacks`, `rtt_echo` and `unknown` fields are gone. Build one with `new(report, cname)` and `with_nack` / `with_range_nack` / `with_rtt_echo` / `with_packet`, read it with `report()`, `cname()`, `nacks()`, `range_nacks()`, `rtt_echo()` and `packets()` (the sub-packets after the report, in wire order, each carrying its own padding), and hand it on with `into_compound()` / `from_compound()` (#4435).
- `UnknownPacket` and its wire-position side channel are deleted: a sub-packet the crate does not type is `rtp_packet::rtcp::RtcpPacket::Unknown` (a malformed one too) at its index in `packets()`.
- A non-zero report padding fill is preserved instead of refused with `InvalidPaddingCount`; a padded SDES carries its CNAME instead of being set aside, and a padded Generic NACK is a typed `GenericNack` with its padding.
- `RangeNack` and `RttEcho` are views of an RTCP APP packet: `to_app()` and `TryFrom<&rtp_packet::rtcp::App>` (the standalone `Parse`/`Serialize` stay and agree byte for byte, pinned by `tests/it/app_views.rs` and the `rist_runtime` fuzz target).
- `Error::from(rtp_packet::rtcp::Error)` maps a compound that opens with a non-report sub-packet onto `UnexpectedPacketType`.
- `compound::RistPadding` is gone: the report, SDES and Generic NACK sub-packets keep their padding through `rtp_packet::rtcp::RtcpPadding`, and the SR/RR padding rewrite is deleted; the public `report_padding` and `UnknownPacket::padding` fields keep their `Vec<u8>` fill (#4435).
- `GenericNack` and `NackFci` (and the `PT_RTPFB` / `FMT_GENERIC_NACK` constants) are gone: use `rtp_packet::rtcp::{GenericNack, NackFci, PT_RTPFB, FMT_GENERIC_NACK}` (#4245). The fields are `sender_ssrc` / `media_ssrc` (`Ssrc`), `entries` and `padding: Option<RtcpPadding>`; `GenericNack::parse` and `serialize_into` return `rtp_packet::rtcp::Error` (`InvalidFmt`, `InvalidPacketType`, `InvalidPaddingCount`, `InvalidValue` for the version and length). `RistReceiverCompound::nacks` holds the `rtp-packet` type.
- `Error::Rtcp` is no longer a `#[from]` conversion: `From<rtp_packet::rtcp::Error>` maps the kinds rist distinguished (version, FMT, packet type, padding count, short buffers) onto their own variants.
- The RTCP common header, its masks and padding-count code are `rtp_packet::rtcp::CommonHeader`, which Range NACK, RTT Echo and the compounds are built on.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it; `UnsupportedVersion::found` is `u32`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- The 16-bit sequence step and the NACK range span run through `broadcast_common::modular` (`arq::seq::seq_add`, the new `seq_forward`); no hand-written wrap arithmetic remains (#4489).
- The compound builders frame and write their sub-packets through `rtp_packet::rtcp::{CompoundPacket::sub_packets, write_sub_packet}`; the crate's own walk, header parser and header writer are gone. The wire bytes are unchanged. A truncated sub-packet now reports `BufferTooShort` with `what` `"RTCP compound sub-packet"` (#4435).
- The 16-bit sequence arithmetic is `broadcast_common::modular::Modulus` (the deleted `broadcast_common::seq` was a face over it); public functions and results are unchanged.

---

Published from tag `rist-runtime-v0.10.0`.
