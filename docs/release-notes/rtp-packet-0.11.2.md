# rtp-packet 0.11.2

_Released 2026-12-30._

For code that depacketises RTP video and audio: this release adds H.265 (RFC 7798), a typed Picture Loss Indication and a keyframe-request helper for receivers, a source selector that keeps a second SSRC from corrupting a stream, and boundary tracking for access units. The H.264 reassembler now emits only complete access units, and the AAC `fmtp` states the real profile and level.

## Behaviour changes

- **`payload::h264::reassemble` and `reassemble_reporting` return only access units whose slices all arrived** (#5141). They used to return the NAL units after a gap as a unit, a unit whose last packet was lost, and one with a NAL unit missing. A unit after a gap comes back when its first slice is the picture's first; a unit that may lack what goes before it is reported as `MediaUnitDamaged` at `Severity::Informational`, and is a random-access point only if it brings its own parameter sets. The first unit of the input is dropped and reported when it begins inside a picture. Such reassembly is now 71 s down to 6 ms for 40 000 gapped units.
- **Every sequence gap gives at least one `Damage`**, and a report about a discarded unit names it by its RTP timestamp (#5141).
- **`payload::aac::reassemble` skips an empty payload (padding)** and carries a fragment run across it (#5141).
- **`payload::aac::fmtp` states the stream's `profile-level-id`** (for example 41 for stereo AAC-LC at 48 kHz, 254 where no profile covers the configuration) instead of always 1 (#5286).
- **`payload::h264::fu_a` never sets start and end in one FU header**; a NAL unit that fits one fragment is cut in two (#5286).
- **`rtcp::Bye`** reads and writes a Goodbye whose reason does not end on a word boundary with padding behind it (#5286).
- **`Ingest::next_deadline` names the instant `Ingest::poll` releases a packet**: the wait of the packet that goes first, counted from its arrival (#5387). It named the oldest arrival among all held packets, so packets held in another order than they arrived woke the caller early, to release nothing.

## What is new

- **H.265 over RTP** (RFC 7798): `payload::h265` with single NAL unit packets, aggregation packets, fragmentation units and a payload header extension, typed `Payload` with `Parse`/`Serialize`, the builders `ap` and `fu`, access-unit reassembly, and the `a=fmtp` renderer with `sprop-vps`/`sprop-sps`/`sprop-pps`. Decoding-order numbers (`sprop-max-don-diff` above 0) and multi-stream transmission are not supported.
- **When a receiver asks for a keyframe**: `keyframe_request` (`KeyframeRequester`, `KeyframeEvent`, `KeyframeRequest`, `RequestPolicy`, `RequestReason`): when to send a Picture Loss Indication: no keyframe yet, a loss, or none for the segment target; with a minimum spacing and one state per track. Every number is the caller's.
- **Typed Picture Loss Indication**: `rtcp::PictureLossIndication` and `rtcp::PayloadFeedback` (with `rtcp::RtcpPacket::PayloadFeedback`, `rtcp::OtherPayloadFeedback`, `FMT_PLI`). Other `FMT` values of PT 206 are `PayloadFeedback::Other`. A malformed PLI is refused. These packets used to come as `RtcpPacket::Unknown` with packet type 206: code that looked there must match the new variant.
- **Source selection**: `source` (`SourceSelector<T>`, `SourceLimits`, `Verdict<T>`) decides which SSRC a stream follows: probation per source, takeover after `probation` packets, giving up a silent source after `silence` packets, `bye` applying an RTCP Goodbye. `payload::boundary::UnitBoundaries::marks_ends`, `payload::boundary` (`UnitBoundaries`, `UnitStart`, `UnitHead`), `unit_start` in `h264`, `h265`, `aac` and `reassemble_from` in `h264`, `h265`.
- **`ingest`** (`Ingest`, `IngestLimits`, `IngestStats`, `PushOut`): RTP reception over datagrams in one place for every RTP consumer of the workspace. It decides which SSRC is followed (RFC 3550 section 8.2 and Appendix A.1, through `SourceSelector`), checks sequence validity (`SeqValidity`), reorders within bounds of packets, bytes and the caller's `now` wait, and handles restarts, takeover and loss counting, with reports of skipped runs and discarded sources. Packets are their payload bytes alone: the caller's filter accepts or refuses each datagram, passes its own clock and states every bound (#5338).
- **`payload::mp2t::Packetiser::advance`** advances the sequence number without building bytes, for a caller that commits a delivered packet after packetising ahead.
- **`payload::h264::fmtp_compact`** (the `fmtp` parameters without the spaces after `;`, the form a WHEP answer uses), **`payload::h264::profile_level_id`** and **`payload::h264::sprop_parameter_sets`**: one builder of an H.264 `a=fmtp` value and its two parts, shared by `transmux`'s SDP and `multimux`'s WHEP answer.
- **`payload::NAL_UNIT_OVERHEAD`** (56 bytes) and `h264::nal_units` / `h265::nal_units`: the memory an access unit's NAL units take, for a caller that bounds it (#5206).
- NAL type constants in `payload::h264` and `payload::h265`.

## Upgrading

No API break. Code that relied on `reassemble` returning partial units after a gap should check for `MediaUnitDamaged` instead.

---

Published from tag `rtp-packet-v0.11.2`.
