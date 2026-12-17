# rtp-packet 0.11.1

_Released 2026-12-17._

Adds the SMPTE ST 2110 payload formats: `payload::st2110_20` (uncompressed video on RFC 4175: byte-exact packets, both packing modes, a packetiser and a depacketiser that checks picture coverage under the caller's `DepacketiseLimits`, and the `fmtp` parameters with conformance findings) and `payload::st2110_30` (L16/L24 PCM, packet timing, conformance levels and `channel-order`) (#4540). `ReorderBuffer::get` and `seq::SEQ_SPACE` serve the ST 2022-7 merger in `st2022` (#4536). All additive.

## Changes in detail

### Added

- `payload::st2110_20`: SMPTE ST 2110-20:2022 uncompressed video (on RFC 4175): `VideoPayload` (Extended Sequence Number, SRD headers, segments and padding, byte-exact parse/serialize; more than three headers are read, as RFC 4175 allows), `pgroup` (Tables 1 to 4), `VideoFormat`, `packetise` (General and Block Packing Modes, `PacketPlan` ranges into the picture), `depacketise` (pictures checked for exact coverage in row and offset order, held as they arrive under the caller's `DepacketiseLimits`, with a `Damage` for each dropped one) and `fmtp::VideoFmtp` with the §7 value enums, `Dimension`, kept unknown entries (`FmtpParam`) and `conformance_findings` (#4540).
- `Error::LimitExceeded` (a caller-supplied limit, checked before allocating).
- `payload::st2110_30`: SMPTE ST 2110-30:2025 PCM audio: `PcmFormat`, `decode_samples`/`encode_samples` (L16, L24), `frames_per_packet`/`packet_time`/`packet_frames`, `ConformanceLevel` with the §7 sender and receiver tables, `AudioFmtp` (unknown entries kept)/`ChannelOrder`/`ChannelGroup` (§6.2.2 `channel-order`) and `depacketise` (#4540).
- `ReorderBuffer::get`: the item held for one extended count, so a caller can compare a later copy with the held one (#4536).
- `seq::SEQ_SPACE`: the 16-bit sequence space as `broadcast_common::modular::Modulus`, shared by `ReorderBuffer` and the ST 2022-7 merger in `st2022` instead of a private copy in each (#4536).

### Documentation

- README example reads its one small document through `broadcast_common::bounded` with an explicit limit instead of `std::fs::read`.

---

Published from tag `rtp-packet-v0.11.1`.
