# Changelog

All notable changes to `rtp-packet` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.2] - 2027-01-01
### Added

- `keyframe_request` (`KeyframeRequester`, `KeyframeEvent`, `KeyframeRequest`, `RequestPolicy`, `RequestReason`): the sans-IO decision of when to send a Picture Loss Indication to an RTP video sender — at once on video without a keyframe yet, at once on a lost picture, when no keyframe arrived for the caller's segment target, with a minimum spacing and repeats while unanswered, per video SSRC; every number is the caller's.
- `rtcp::PictureLossIndication` and `rtcp::PayloadFeedback` (with `rtcp::RtcpPacket::PayloadFeedback`, `rtcp::RtcpPacketType::PayloadFeedback`, `rtcp::OtherPayloadFeedback`, `FMT_PLI`, `PT_PSFB`, `PLI_LEN`): a payload-specific feedback packet (PT 206, RFC 4585 §6.3.1) with `FMT` 1 is now a typed Picture Loss Indication (sender and media SSRC) instead of `RtcpPacket::Unknown`; any other `FMT` of PT 206 is `PayloadFeedback::Other(OtherPayloadFeedback)` (the same five fields as `OtherFeedback`, written with PT 206). `OtherFeedback` is unchanged and `TransportFeedback` still takes only PT 205. A malformed PLI (a length field other than 2, or the padding bit set, RFC 4585 §6.3.1.2) is refused and stays `RtcpPacket::Unknown` in a lenient compound with a `Damage`. The real Chromium capture `fixtures/rtp/chrome-rr-pli-remb.bin` now reads its PLI as the typed value and still writes back byte-identical.
- `payload::NAL_UNIT_OVERHEAD` (the `Vec` header and the allocator's smallest block, 56 bytes) and `h264::nal_units` / `h265::nal_units` (how many NAL units reassembly takes from a payload, counted without a copy), so a reader that bounds an access unit's memory can charge each unit (#5206). An aggregate of tiny units took 11 to 14 times its wire size once reassembled.
- `source` (`SourceSelector<T>`, `SourceLimits`, `Verdict<T>`): which SSRC a stream follows. Every other source is on a probation of its own (RFC 3550 §8.2, §A.1), which loss, reordering and duplicates do not start over; it takes over after `probation` packets while the followed source is silent. A followed source that is silent for `silence` packets of others is always given up, so a stream never stalls. Of two sources that send at once one is followed: each return of a source that was left doubles the silence needed for the next change, up to `silence`. `bye` applies an RTCP Goodbye (§6.6): it lets another source in without probation and stops nothing of the one that said it. What was held comes out in sequence order, every packet that does not is counted in a `Discarded`, and sources and packets held are bounded by the caller; `SourceLimits` documents what each bound costs, in seconds for a low-rate stream, when the longer wait applies and what a flood of SSRCs can do (#5153).
- `payload::boundary::UnitBoundaries::marks_ends`: whether a source has shown that it sets the marker on each unit's last packet (#5153).
- `payload::h265`: H.265 over RTP (RFC 7798): single NAL unit packets (§4.4.1), aggregation packets (§4.4.2), fragmentation units (§4.4.3) and any of them behind a payload header extension (PACI, §4.4.4; a PACI in a PACI is refused), as a typed `Payload` with `Parse`/`Serialize` and the builders `ap` and `fu`; access-unit reassembly, where a malformed payload costs its whole access unit (an aggregation packet of one unit, or whose last size or unit breaks off, keeps the units that parsed and is reported as `MediaUnitDamaged`) and a sequence gap costs the units it damaged or may have beheaded, both reported as `Damage`; and the `a=fmtp` renderer with `sprop-vps`/`sprop-sps`/`sprop-pps` (§7). Decoding order numbers (`sprop-max-don-diff` greater than 0, §4.6) and multi-stream transmission (`tx-mode` `MRST`/`MRMT`) are not supported, and the TSCI extension (§4.5) is carried, not interpreted.
- `payload::boundary` (`UnitBoundaries`, `UnitStart`, `UnitHead`), `unit_start` in `payload::h264`, `h265` and `aac`, and `reassemble_from` in `h264` and `h265`: which access units a run of lost packets damaged, and what is known of the start of the next one. `transmux`'s streaming depacketiser and the reassembly functions here share it (#5141).
- `payload::h264`: the NAL type constants `NAL_TYPE_NON_IDR`, `NAL_TYPE_PARTITION_A`/`_B`/`_C`, `NAL_TYPE_SEI`, `NAL_TYPE_SPS`, `NAL_TYPE_PPS` and `NAL_TYPE_AUD`; `payload::h265`: `NAL_TYPE_VCL_LAST`, `NAL_TYPE_VPS`, `NAL_TYPE_SPS`, `NAL_TYPE_PPS`, `NAL_TYPE_AUD` and `NAL_TYPE_PREFIX_SEI`.
- `ingest` (`Ingest`, `IngestLimits`, `IngestStats`, `PushOut`): RTP reception over datagrams in one place for every RTP consumer of the workspace — which SSRC is followed (RFC 3550 §8.2, Appendix A.1, through `SourceSelector`), sequence validity through `SeqValidity`, the reorder buffer bounded by packets, bytes and the caller's `now` wait, restarts, takeover, loss counting and the reports of skipped runs and discarded sources. Packets are their payload bytes alone: the caller's filter accepts or refuses each datagram, passes its own clock and states every bound (#5338).
- `payload::mp2t::Packetiser::advance`: advance the sequence number without building bytes, for a caller that commits a delivered packet after packetising ahead. The MP2T transmission-time clock stays in `transmux::rtp` (the shared RTP sender in `buffering-runtime` runs it).
- `payload::h264::fmtp_compact` (the same `fmtp` parameters without the spaces after `;`, the WHEP answer's form), `payload::h264::profile_level_id` and `payload::h264::sprop_parameter_sets`: the one builder of an H.264 `a=fmtp` value and its two parts, shared by transmux's SDP and multimux's WHEP answer.

### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- `payload::h264::reassemble` and `reassemble_reporting` return only access units whose slices all arrived (#5141). They used to return the NAL units that followed a gap inside a unit as a unit, one whose last packet was lost, and one with a NAL unit missing because its fragments did not join up. The unit after a gap comes back when its first slice is the picture's first (`first_mb_in_slice` 0); a unit of parameter sets alone comes back too. Where the input has units of two pictures (the fields of a frame), a unit with one picture behind a gap does not: this reader has no parameter sets to tell a frame from a second field. If it may lack what goes before its slices (a delimiter, SEI, parameter sets) it is reported as `MediaUnitDamaged` at `Severity::Informational`, and it is a random-access point only if it brings its own parameter sets. The input is scanned for units of two pictures once, not once per unit: 40,000 one-packet units each behind a gap reassemble in 6 ms (71 s before). In a stream without markers the unit before a gap goes, because nothing shows that it had ended.
- The first unit of the input is dropped and reported when it holds slices and not its picture's first: the input begins inside that picture.
- `payload::aac::reassemble` skips a packet with an empty payload (padding) and carries on a fragment run across it; it returned an error for the whole input.
- Every sequence gap gives at least one `Damage`, and a report about a discarded unit names it by its RTP timestamp (`media_time` on the 90 kHz clock). Such losses were often silent.

### Fixed

- `Ingest::next_deadline` names the instant `Ingest::poll` releases a packet: the wait of the packet that goes first, counted from its arrival. It named the oldest arrival among all held packets, so packets held in another order than they arrived woke the caller early, to release nothing (#5387).
- `rtcp::Bye`: a Goodbye with a reason that does not end on a word boundary and padding behind it is read and written (RFC 3550 §6.6: the null fill after the reason is separate from the padding of the `P` bit). It was refused, and one built that way was written with a length that did not match its bytes (#5286).
- `payload::h264::fu_a` never sets the start and the end bit in one FU header, which RFC 6184 §5.8 forbids: a NAL unit that fits one fragment is cut in two. `transmux` only fragments NAL units that do not fit, so its output is the same (#5286).
- `payload::aac::fmtp` states the `profile-level-id` of the stream (ISO/IEC 14496-3 Table 1.14: 41 for stereo AAC-LC at 48 kHz) instead of always 1, which is Main Profile level 1; 254 where no AAC profile covers the configuration (#5286).

## [0.11.1] - 2026-12-17
### Added

- `payload::st2110_20`: SMPTE ST 2110-20:2022 uncompressed video (on RFC 4175): `VideoPayload` (Extended Sequence Number, SRD headers, segments and padding, byte-exact parse/serialize; more than three headers are read, as RFC 4175 allows), `pgroup` (Tables 1 to 4), `VideoFormat`, `packetise` (General and Block Packing Modes, `PacketPlan` ranges into the picture), `depacketise` (pictures checked for exact coverage in row and offset order, held as they arrive under the caller's `DepacketiseLimits`, with a `Damage` for each dropped one) and `fmtp::VideoFmtp` with the §7 value enums, `Dimension`, kept unknown entries (`FmtpParam`) and `conformance_findings` (#4540).
- `Error::LimitExceeded` (a caller-supplied limit, checked before allocating).
- `payload::st2110_30`: SMPTE ST 2110-30:2025 PCM audio: `PcmFormat`, `decode_samples`/`encode_samples` (L16, L24), `frames_per_packet`/`packet_time`/`packet_frames`, `ConformanceLevel` with the §7 sender and receiver tables, `AudioFmtp` (unknown entries kept)/`ChannelOrder`/`ChannelGroup` (§6.2.2 `channel-order`) and `depacketise` (#4540).
- `ReorderBuffer::get`: the item held for one extended count, so a caller can compare a later copy with the held one (#4536).
- `seq::SEQ_SPACE`: the 16-bit sequence space as `broadcast_common::modular::Modulus`, shared by `ReorderBuffer` and the ST 2022-7 merger in `st2022` instead of a private copy in each (#4536).

### Documentation

- README example reads its one small document through `broadcast_common::bounded` with an explicit limit instead of `std::fs::read`.

## [0.11.0] - 2026-12-08

### Changed
- Now depends on `mpeg-ts` 0.12 (was 0.11), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.10.0] - 2026-12-04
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

- `ReorderBuffer::distance` resolves a packet exactly half the 16-bit sequence space away as ahead (distance `+32768`), as `broadcast_common::modular` does everywhere; it was behind (`-32768`) and was dropped as late. Its expected-number steps run through `modular` (#4489).
- Every wire field is read (and written) through the checked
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

## [0.9.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests

- The RFC 3550 §A.1 cycle counter increments on the wrapping packet only (never on a duplicate), `ExtendedSeqNo::forward_distance` across a cycle boundary, and the `RTP_SEQ_MOD_PLUS_ONE` `bad_seq` sentinel are pinned (audit 21 finding 13, #2908).
- A packet with three distinct CSRCs, a two-word extension and exact-fit padding is parsed field-for-field, so each compounded header offset (CSRC walk, extension prefix, padding split) is pinned by value (audit 21 finding 15, #2910).
- Every RTP/RTCP maximum field value and the one-past-the-end rejection are pinned at the boundary (15 CSRCs, payload type 127, 65 535 extension words, padding 255, 31 report blocks/chunks/sources/subtypes, 255-byte SDES text and BYE reason), as are the RTCP `pt()`/`RtcpPadding::count()` accessors and a padding region that fills the whole body (audit 21 finding 14, #2909).
- RFC 8285 elements are consumed through their `IntoIterator` implementations, and the two-byte length-byte offset is exercised across three elements (lengths 0, 3, 255) plus a missing length byte, so the multi-element length prefix and the iterator path are pinned (audit 21 finding 16, #2911).
- Each AV3A (`av3a` feature) AATF header shape is parsed from a hand-assembled vector and re-serialized byte-for-byte, with a nonzero alignment field, so the header bit budget, the optional-field presence rules and the spec labels are pinned (audit 21 finding 17, #2912).

## [0.8.0] - 2026-11-15
### Changed
- BREAKING: the RTP/RTCP identities are typed instead of bare integers: `RtpPacket::sequence_number` is `SeqNo` (16-bit), `RtpPacket::ssrc`, `rtcp::ReportBlock::ssrc`, `rtcp::SenderReport::ssrc`, `rtcp::ReceiverReport::ssrc` and `rtcp::App::ssrc` are `Ssrc` (32-bit), and `rtcp::ReportBlock::ext_highest_seq` is `ExtendedSeqNo`. Each has `new`/`get` (plus `From`/`Into` for its raw integer), so an SSRC can no longer be passed where a sequence number belongs. `SenderReport::new` and `ReceiverReport::new` take an `Ssrc`. Wire bytes are unchanged. Migration: read `.get()` where a raw integer is needed, wrap with `Ssrc::new`/`SeqNo::new` when building a packet (`pkt.ssrc` -> `pkt.ssrc.get()`, `ssrc: 1` -> `ssrc: Ssrc::new(1)`) (#2768).
- `SeqNo` carries the 16-bit wrap arithmetic: `wrapping_next()` and `forward_distance(earlier)`.
- The `panic_idioms` workspace guard now covers this crate (already clear of panicking idioms in non-test code) (#2773).
### Added
- BREAKING: each typed RTCP packet (`SenderReport`, `ReceiverReport`, `SourceDescription`, `Bye`, `App`) now carries its trailing `P` (padding) octets as a public `padding: Option<RtcpPadding>` field, so a padded packet re-serializes byte-identically with its padding and `P` bit intact (audit19b #2742). The unpadded body region is validated separately from the padding octets.

### Removed
- BREAKING: `rtcp::CommonHeader` is crate-private (it was an exported type with all-`pub` fields but no public constructor or consumer). Migration: none — the typed `SenderReport`/`ReceiverReport`/`SourceDescription`/`Bye`/`App` accessors are the public read path (#2771).

### Fixed
- AV3A `Av3aDepacketizer` no longer emits the tail of an over-size frame as a bogus short frame: once a fragment overflows the cap, the depacketizer discards every later fragment up to the over-size frame's marker, then resumes on the next frame (audit19b #2750). Its bit-read truncation errors now carry the real byte counts, not fabricated `need/have` of 0.
- RTCP SDES refuses to serialize an item whose type is the type-0 terminator or an `Unknown` carrying a defined code (audit19b #2751), and its parser now errs on bytes after the declared chunk count instead of silently dropping them.

## [0.7.0] - 2026-11-14
### Added
- `seq` module: RFC 3550 §A.1 `SeqValidity`/`SeqVerdict` and constants, the single implementation used by transmux and broadcast-client.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.6.0] - 2026-11-07
### Fixed
- Serializers report a too-small output buffer as the new `Error::OutputBufferTooSmall { need, have }` (with `From<broadcast_common::len::OutputBufferTooSmall>`) instead of the input-side `Error::BufferTooShort` (c6 C6-02).
### Removed
- BREAKING: Unused public items, with no use in the workspace beyond their own unit tests: `is_dynamic_payload_type`.
### Added
- absorbs the former `rtcp-packet` crate as module `rtp_packet::rtcp` (RFC 3550 section 6 RTCP SR/RR/SDES/BYE/APP and the compound packet; the types and their paths below `rtcp` are unchanged, so `rtcp_packet::X` becomes `rtp_packet::rtcp::X`). The `serde` and `std` features of `rtp-packet` now also cover the RTCP types.
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidValue` now wrap `broadcast_common::error` types (tuple variants); `InvalidVersion(u8)` is replaced by `UnsupportedVersion(broadcast_common::error::UnsupportedVersion)` (`what` = "RTP"). Hand-written `From` impls removed.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.5.0] - 2026-10-17
### Documentation
- `av3a`: the lossless-header `channel_number` gap is now documented from the rendered T/AI 109.3-2023 pages (Table A.6, Annex A semantics) with the spec sentence quoted and a transcription in `private/specs-verified/rtp/rtp-packet/av3a-aatf-frame-header.md`; the previous "vendored text does not make unambiguous" wording is replaced. No behaviour change.
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed (av3a, review of #1235)
- `Av3aDepacketizer` no longer buffers without limit until an `M` packet: it is capped at `DEFAULT_MAX_FRAME_BYTES` (1 MiB; `raw_frame_length` is 16 bits) or `with_max_frame_bytes(n)`. `push` now returns `Result<Option<Vec<u8>>>` and reports `InvalidValue` (dropping the partial frame) on overflow.
- `Av3aFmtp::parse` rejects a leading `+` in `rate`/`bitrate`/`codec-nn-id`, `rate=0`, and any known parameter given more than once.

### Added (#1235)
- `av3a` feature: AV3A-AATF RTP payload (T/AI 109.7-2024 clause 10.1). The payload has no header of its own; `av3a` provides the typed `AatfFrame`/`AatfFrameHeader` (T/AI 109.3-2023 Annex A Tables A.4-A.7: `audio_codec_id` 0 general high-rate, 1 lossless up to `aatf_error_check()`, 2 general full-rate), `packetize`/`Av3aDepacketizer` (MTU split, `M` marks the last fragment), `is_dynamic_payload_type`, and `Av3aFmtp`/`CodecNnId` for the SDP `rate`/`codec-nn-id`/`config`/`bitrate` parameters (spec examples 0x0000/0x0100/0x0201 tested). CRC bytes are carried, not verified (Table A.5 names `crc_check` as `rpchof` but states no polynomial or initial value).

### Fixed
- `OneByteElements`/`TwoByteElements::serialize_into` validate every element before writing, so an invalid element leaves the output buffer untouched instead of half-serialized (#1128/RTP-O1).

## [0.4.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

## [0.3.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9.** No functional or API change of this
  crate's own; the bump exists solely to carry the new requirement.
  `broadcast-common` 9.0.0 changed `Encrypt::encrypt` to take `&mut self` (so a
  stateful implementor can own a running per-key IV counter — it fixes a
  duplicate-IV/two-time-pad defect), and its `Parse`/`Serialize` traits appear
  in this crate's public API, so a consumer cannot mix a `broadcast-common` 8
  build with this one. That makes it a breaking release even though no line of
  logic here moved.

## [0.2.0] - 2026-07-11

Bundles the initial release (0.1.0 was never separately published).

### Added

- `rfc8285` feature (additive, off by default): decodes the RFC 8285
  one-byte/two-byte multiplexed extension elements a profile may pack into
  the RFC 3550 §5.3.1 `HeaderExtension`'s opaque `data`.
  - `parse_extensions(&HeaderExtension) -> Result<ExtensionElements>` —
    dispatches on `profile_id`: `0xBEDE` -> one-byte form, `profile_id &
    0xFFF0 == 0x1000` -> two-byte form, anything else ->
    `Error::NotRfc8285Extension` (a distinct, non-malformed-packet result,
    since RFC 8285 interpretation is opt-in/profile-scoped).
  - `rfc8285::OneByteElement { id: OneByteId, data: &[u8] }` /
    `OneByteElements` — §4.2: `OneByteId` validates the local identifier to
    `1..=14` (0=padding, 15=reserved "stop" marker are not constructible);
    `data` is `1..=16` bytes (`len` nibble = `data.len() - 1`). Parsing
    correctly halts at a reserved ID-15 byte and at the malformed "ID 0 with
    a nonzero length nibble" case (RFC 8285 §4.1.2), keeping only the
    elements seen before it.
  - `rfc8285::TwoByteElement { id: TwoByteId, data: &[u8] }` /
    `TwoByteElements` — §4.3: `TwoByteId` validates the local identifier to
    `1..=255` (0 is reserved for padding **in both forms**, per §4.1.2/§5 —
    not just the one-byte form, despite a literal reading of §4.3 in
    isolation); `data` is `0..=255` bytes, stored directly (no length bias).
  - Both container types implement byte-identical `Parse`/`Serialize`
    round trips from their own canonical (trailing-padding) output.
    Padding position itself is canonicalized rather than preserved
    verbatim: RFC 8285 permits padding between elements (its own §4.2/§4.3
    worked examples do this), but padding carries no semantic content, so
    `Serialize` always emits a single trailing padding run regardless of
    where the original padding fell — decoding still recovers the
    identical element list either way (see
    `private/specs-verified/rtp/rtp-packet/rfc8285_header_ext.md`'s judgment call 4).
  - `private/specs-verified/rtp/rtp-packet/rfc8285_header_ext.md` — curated transcription of RFC 8285
    §4.1/§4.1.2/§4.2/§4.3 (fetched directly from the RFC), including its two
    worked-example byte diagrams and this crate's judgment calls (the
    ID-0-reserved-in-both-forms point above, and the one-byte "ID 0 with
    nonzero length" malformed-termination case).
  - `tests/round_trip_8285.rs` — spec-derived vectors instantiating both
    RFC 8285 worked examples (§4.2/§4.3) byte-for-byte, plus full-stack
    `RtpPacket` -> `HeaderExtension` -> `rfc8285::parse_extensions`
    composition tests, documented as spec-structure-derived (the RFC
    diagrams leave element IDs/data payloads abstract) rather than a real
    network capture.
  - New runnable example `rfc8285_extensions` (`required-features =
    ["rfc8285"]`): builds a packet with multiplexed one-byte-form
    extensions, serializes, parses it back, and decodes the elements.
  - New fuzz target `rtp_packet` (this crate previously had none):
    exercises `RtpPacket::parse` + round trip, plus (feature `rfc8285`)
    both `OneByteElements::parse` and `TwoByteElements::parse` directly on
    arbitrary bytes.
  - `ExtensionElements` (the `profile_id` dispatch enum) is exempt from the
    workspace's issue #204 label convention (`tests/label_coverage.rs` SKIP
    list) — a data-carrying dispatch wrapper, not a spec/field label.

### Added

- `RtpPacket` — parser+serializer for the RFC 3550 §5.1 RTP fixed header:
  version (validated `== 2` on parse, always written `2` on serialize),
  padding (trailing pad-count octet stripped/re-appended, stored as the raw
  padding region so byte content is preserved exactly), the CSRC identifier
  list (0–15 entries, `CC` always derived from `csrc.len()` — never trusted as
  an independent field), marker, payload type (7 bits), sequence number,
  timestamp, SSRC, an optional `HeaderExtension`, and the payload.
- `HeaderExtension` — the RFC 3550 §5.3.1 generic header extension: a 16-bit
  profile-specific identifier + opaque profile-specific data (the `length`
  field, counted in 32-bit words, is always derived from the data length, and
  a zero-length extension is accepted per §5.3.1: "therefore zero is a valid
  length").
- `private/specs-verified/rtp/rtp-packet/rtp-header.md` — curated transcription of RFC 3550 §5.1/§5.3.1 (fetched
  directly from the RFC), the implementation/audit oracle for this crate.
- Real-fixture test (`tests/fixture_simple.rs`) over a committed 324-byte RTP
  packet (`../fixtures/rtp/rtp_simple.bin`) captured by running this
  workspace's own `transmux::RtpPacketizer` over the real broadcast capture
  `fixtures/ts/h264_aac.ts` — real, spec-compliant wire bytes, not hand-typed.
  Padding/CSRC/header-extension cases (not exercised by any real stream in
  this workspace today) use spec-Table-derived vectors instead
  (`tests/round_trip.rs`), documented as such.
- Two runnable examples: `build_packet` (construct + serialize from typed
  fields, including CSRC list + header extension) and `parse_packet` (parse
  the committed fixture at runtime + byte-exact round-trip).
- `#![no_std]` (via `#![cfg_attr(not(feature = "std"), no_std)]`) + `alloc`;
  builds standalone with `--no-default-features` and on a bare-metal
  (`thumbv7em-none-eabi`) target.
- `serde` support behind the `serde` feature.
- `tests/label_coverage.rs` — the workspace's issue #204 label-convention
  drift-guard (passes trivially today: this crate defines no spec/field
  enums, only structs).
