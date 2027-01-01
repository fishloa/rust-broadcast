# Changelog

All notable changes to this crate will be documented in this file.

## [Unreleased]

## [0.11.2] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.11.1] - 2026-12-17
### Added

- RIST Main Profile, VSF TR-06-2:2024 (#4542): the `tunnel` module with the GRE header and packet (§5.1, §7.1: `RV`, `H`, Key/Nonce, Sequence Number, reserved bits kept), the VSF EtherType and packet header (§5.2), Reduced Overhead packets in the VSF and legacy encapsulations and full datagrams (§5.3), the keep-alive with its capability flags (§5.6.3) and the Future Nonce Announcement (§7.6), all round-tripping every datagram of librist 0.2.18 captures.
- `tunnel::psk` (feature `psk`): PSK AES-128/256-CTR payload encryption under a PBKDF2-HMAC-SHA-256 key (§7.2, §7.3, Annex B vectors); the insecure TR-06-2:2020 IV layout and a zero nonce are refused. `PskDecryptor` holds the receiving side's keys under the caller's `PskLimits` (validated: no zero count or window): the first verified packet adopts a key when none is adopted; after that a new nonce's key is on trial, decrypting at once, its keep-alives counted once it has verified three packets in a row, its Disconnect honoured only once adopted (§5.6.5), and adopted once the adopted key has been quiet for 10 s; an unverified packet under a key not adopted is refused and costs a derivation or a unit of the same budget; unknown nonces and Future Nonce Announcements have separate budgets. The module documentation states what PSK, which has no authentication, cannot protect against.
- `tunnel::endpoint::Tunnel`: a sans-IO tunnel endpoint (startup burst, keep-alive interval and timeout of §5.6.2, disconnect of §5.6.5, discard rules of §5.1 and RFC 2784 §2.5), interoperating with `ristsender`/`ristreceiver` both ways, clear and PSK. With PSK every nonce, and the first sequence number unless given, is drawn from the caller's `NonceSource`; the key and the sequence counter are one value, so no key and counter block is used twice, and a wrap with no fresh nonce refuses every send (`Error::RekeyRequired`, `TunnelEvent::RekeyRequired`); §7.6 announcements come into use no sooner than a second later, at a rekey and at the wrap; §7.4 passphrase changes are atomic. A received packet acts only by the standing of the key that decrypted it, and only then counts as tunnel traffic.
- Bonding (TR-06-1 §5.4) through the existing `arq::Receiver`: the librist redundant and load-share captures merge back into the sender's sequence through it.
- `Error::InvalidField`, `Error::LimitExceeded` and `Error::RekeyRequired`.

## [0.11.0] - 2026-12-08

### Changed
- Now depends on `rtp-packet` 0.11 (was 0.10), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.10.0] - 2026-12-04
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

## [0.9.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `rtp-packet` 0.8 -> 0.9). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the RTCP packets it returns are `rtp-packet` 0.9 ones.

### Fixed
- A compound packet whose SDES carries RFC 3550 §6.4.1 P-bit padding no longer fails the whole parse with `BufferTooShort`: the SDES parser is handed the full claimed sub-packet (its own length field covers the padding) and the region is preserved verbatim alongside the sub-packet instead of being taken as the CNAME (#3334).

### Tests
- Compound-packet padding, ordering and length contracts are pinned: a padded SR, a non-zero padding fill (rejected with the exact count/body), a longer zero fill, unmodelled packets keeping non-zero padding in a dirty output buffer, wire-position order for unknown packets between modelled slots, per-direction preservation of unmodelled RTT feedback and NACKs, a padded sole SDES and a padded second SDES, a header-only 4-byte sub-packet, trailing bytes below a common header, `serialized_len()` equal to the bytes written, and `RistPadding`'s accessors (audit 23 #3330, #3331, #3332, #3333, #3334, #3335, #3336, #3341).
- Standalone NACK / RTT Echo parsing is pinned against hostile and empty bodies: every truncation is a `BufferTooShort` (never a panic), the exact `need`/`have` for a header-only, 8-byte and 4-byte packet, a padding count that eats the SSRCs, trailing bytes past the length field, the `InvalidPaddingCount` `count`/`body` payload on parse and on serialize, caller-set padding that is misaligned or exceeds the count byte, and empty FCI/range lists round-tripping with and without padding (audit 23 #3337, #3338, #3339, #3340).
- The ARQ engines are pinned at their boundaries: a duplicate of the newest sequence number (also across the wrap) is a no-op with nothing to request, a packet exactly `max_gap` behind is a late duplicate while one further behind opens a resync candidate, a candidate run is continued only by the next sequence number and the same SSRC, the ambiguous half-space RTP timestamp step is rejected, `expand_fci` expands only its set BLP bits (with wraparound), and `seq_leq`/`seq_geq` have their false cases (audit 23 #3342, #3343, #3344, #3345, #3346).

## [0.8.0] - 2026-11-17
### Added
- `arq::Receiver::feed_rtp(&RtpPacket, now)` processes a full RTP packet: a resynchronisation run beyond `max_gap` now confirms only when every packet carries the stream's own SSRC and the RTP timestamps advance by one consistent forward step, so three injected sequence numbers no longer redirect the receiver (#2841).

### Changed
- BREAKING: `arq::Receiver::feed(seq_number, now)` never resynchronises — a bare sequence number carries no identity to tell a genuine sender restart from forged numbers. Migration: call `feed_rtp` with the parsed `rtp_packet::RtpPacket` wherever a jump beyond `max_gap` must be able to resync (#2841).

## [0.7.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common, rtp-packet); no functional change.

## [0.6.0] - 2026-11-14
### Fixed
- `arq::Receiver::feed` resyncs, after the usual confirmed run, when a sender restarts at a lower sequence further behind than `max_gap` instead of dropping every packet as a late duplicate until the sequence passes the old highest again; a gap of exactly half the sequence space counts as a resync (backward) jump (#1947).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `rtp-packet` 0.6 -> 0.7.

## [0.5.0] - 2026-11-07
### Removed
- BREAKING: `Error::TrailingData`, never constructed: TR-06-1 §5.2 does not fix a closed sub-packet list, and unmatched sub-packets are kept in `unknown` (c2 TH3).
### Changed
- Depends on `rtp-packet` (its `rtcp` module) instead of the absorbed `rtcp-packet` crate; the types are unchanged, but `Error::Rtcp` now wraps `rtp_packet::rtcp::Error`.
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall` now wrap `broadcast_common::error::{BufferTooShort, OutputBufferTooSmall}`; `BufferTooShort` gains the shared `what` field ("RTCP common header", "Generic NACK", "Range NACK", "RTT Echo", "RTCP sub-packet"); `InvalidVersion(u8)` is replaced by `UnsupportedVersion(broadcast_common::error::UnsupportedVersion)` (`what: "RTCP"`, `found`).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- `GenericNack` and `RangeNack` share one padded-serialize helper, and the three RFC 3550 §6.4.1 padding-count checks use `rtp_packet::rtcp::padding_count` (c3 N1). A padded sub-packet with an empty body is now `InvalidPaddingCount` instead of reading the length byte as the count.


### Changed
- New `librist_capture` test: every datagram of the librist 0.2.18 Simple Profile capture parses as RTP (PT 33, contiguous sequence, 1316-byte TS payload) and re-serializes byte-exactly; adds a dev-dependency on `rtp-packet` (c3 t:S4).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `rtp-packet` 0.5 -> 0.6. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.4.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `rtcp-packet` 0.5 -> 0.6). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed (breaking)
- `GenericNack` and `RangeNack` gain a `padding: Vec<u8>` field (RFC 3550 §6.4.1 padding octets without the count byte): a padded standalone NACK now round-trips byte-identically (P bit, count and fill preserved) instead of re-serializing with `P = 0` and the padding gone. A padding count that leaves a partial FCI / range entry is rejected with `InvalidPaddingCount` instead of silently dropping the orphan bytes. Struct literals must add `padding: Vec::new()`.
- `Error` gains `PaddingBitSet` (`#[non_exhaustive]`, so additive for matchers): `RttEcho::parse` rejects a set P bit (TR-06-1 §5.2.6 fixes `P = 0`; its padding is the message's own field) instead of silently clearing it on re-serialize (#1086/RIST-W5).

### Fixed
- `GenericNack::parse` / `RangeNack::parse` honour the RFC 3550 §6.4.1 P bit: padding is validated and stripped (a zero or over-long count is `InvalidPaddingCount`), so padding words no longer parse as FCI / range entries, and a P-bit NACK inside a compound no longer fails with `BufferTooShort` (#1086/RIST-W5).
- `arq::rtt::RttEstimator::update` saturates instead of overflowing on an extreme sample (#1086/RIST-O3).

## [0.3.0] - 2026-10-13

### Changed
- Dependency epoch bump: `rtcp-packet` 0.4 → 0.5 (BREAKING upstream: `SenderReport`/`ReceiverReport` are `#[non_exhaustive]` with constructors and carry `profile_extensions`). `ReportPart::Sr`/`Rr` therefore expose the new types; tests migrated to the constructors. No other behaviour change.

## [0.2.0] - 2026-10-05

### Security
Includes fixes for privately reported security issues; no public advisory is published.

### Changed (breaking)
- `arq::Sender::on_range_nack`/`on_generic_nack` now take an additional
  `now: Duration` parameter (matching how the rest of this sans-IO crate
  already threads the clock) and require `&mut self` instead of `&self`,
  needed to fix the response-amplification issue below.

- Serializers now return an error, instead of silently truncating, when a length or count does
  not fit its wire field (#1129). `Error` gains a new `FieldOverflow` variant.
- **RIST-W3**: both compound types now carry the leading report as a public `ReportPart` enum
  (`Sr`/`Rr`) with `name()` and `ssrc()`, instead of separate `sr`/`rr` fields, so a caller can
  handle either compound without knowing which report type leads it (#1086).
- **RIST-W5**: RFC 3550 §6.4.1 P-bit padding is now preserved verbatim through parse → serialize
  (`report_padding` on the compound, per-slot padding on trailing sub-packets). A padding count
  of zero or one larger than the padding region is rejected with the new
  `Error::InvalidPaddingCount` instead of corrupting the wire bytes (#1086).
- **RIST-W6**: sub-packets with unmodelled payload types (and duplicate SDES) are no longer
  dropped or misclassified — they are preserved byte-verbatim in a new `unknown: Vec<UnknownPacket>`
  field at their original wire position and re-emit unchanged, so a re-serialized compound is
  byte-identical to the parse input (#1086).

### Fixed
- `arq::Sender::on_range_nack`/`on_generic_nack` returned one retransmission
  per expanded sequence number with no deduplication across a NACK's ranges
  and no cap on the total response, so one small NACK repeating the same
  range across its (up to 16) ranges could still trigger a disproportionate
  volume of retransmitted payload — the earlier O(log n) lookup fix bounded
  lookup *cost* but not response *size*. Both methods now deduplicate + cap
  the response at the sender's buffered-packet count, and rate-limit any
  single sequence number to at most one retransmission per
  `MIN_RETRANSMIT_INTERVAL`.
- `arq::Receiver::feed` used a fixed 512-packet forward-gap ceiling
  (`MAX_GAP`) before treating a jump as a stream resync: too small for a
  legitimate high-bitrate loss burst (never NACKed past ~270 ms at
  20 Mbit/s), and one spoofed/forged far-ahead packet reset the whole
  stream immediately, discarding genuine tracked loss and buffered
  out-of-order packets. The ceiling now scales with the receiver's
  configured `receiver_buffer`, and a jump beyond it only resynchronises
  once confirmed by `RESYNC_CONFIRM_COUNT` consecutive packets continuing
  from the new position — an unconfirmed one-off jump is dropped as an
  outlier instead of resetting the stream.

- **#1108 (RIST-W1)**: `arq::sender::Sender::new` now clamps `max_buffered` strictly below half
  the 16-bit sequence space (32 767). At `>= 32768`, once `seq` wrapped, `by_seq.insert` for a
  reused sequence number overwrote the OLDER generation's entry in place instead of going through
  `order`'s eviction path — `by_seq.len()` stopped growing (looking bounded) while `order` grew a
  duplicate `u16` on every send, forever.
- **#1108 (RIST-W2)**: due-request ordering (`Receiver::tick`) sorted numerically, not
  circularly. Across a 16-bit seq wrap, the newest losses sorted before older, more urgent ones,
  so the per-tick cap (`MAX_RANGE_ENTRIES`) dropped the oldest losses instead of the newest, and
  they aged out unrequested. Now sorted by circular distance from `next_expected`.
- `GenericNack`/`RttEcho` no longer silently truncate the RTCP `length` field (16 bits) when the
  packet's word count exceeds it — the FCI/padding is still fully written, so the old code
  emitted a misframed packet with `Ok` (#1129).

### Changed
- `RangeNack`'s equivalent length cast (already provably bounded by its own
  `MAX_RANGE_ENTRIES` check, so not a live bug: both real instances of this cast were the
  `GenericNack`/`RttEcho` ones fixed by #1129) is switched to the same checked helper for
  consistency (#1108/RIST-W4).
- `arq::seq` arithmetic now delegates to `broadcast_common::seq::SeqSpace` (one algorithm, two moduli; public functions and results unchanged) (#1141).

## [0.1.1] - 2026-08-30

### Fixed
- **#977**: `arq::Sender::on_range_nack`/`on_generic_nack` looked up each
  expanded sequence number with an O(n) linear scan of the sent-packet
  buffer, so an adversarial RangeNack (`Additional = 0xFFFF`, TR-06-1
  §5.3.4's own called-out worst case) against a deep buffer multiplied into
  tens of millions of comparisons. The lookup buffer is now indexed by
  sequence number (a `BTreeMap`, so the crate stays `no_std`+`alloc`),
  turning each lookup into O(log n).
- **#978**: `arq::Receiver::feed` backfilled one `MissingState` BTreeMap
  entry per skipped sequence number with no cap on the gap size, so a single
  forged/spoofed packet claiming a sequence number tens of thousands ahead
  of the last-received one could insert tens of thousands of entries. Gaps
  wider than `MAX_GAP` (512) are now treated as a stream reset (resync on
  the new sequence number, drop stale tracking state) instead of being
  backfilled.

## [0.1.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added

- `arq` — a sans-IO receiver/sender ARQ reliability engine (issue #741):
  `arq::Receiver` implements TR-06-1 §5.3.1's Reorder Section +
  Retransmission Reassembly Section two-stage buffer, loss detection, and
  retry-capped retransmission-request scheduling; `arq::Sender` implements
  the §5.3.3 sender-side NACK response (locate a previously-sent packet by
  sequence number for retransmission — the lookup mechanism itself is left
  to the implementation per §5.3.3, so this is a bounded ring buffer).
  `arq::ranges_to_fci`/`arq::seqs_to_fci` convert a coalesced loss list into
  the bitmask (Generic NACK) wire format, reproducing TR-06-1 Appendix A's
  worked example exactly.
  - **Retry timing is not a TR-06-1 transcription.** TR-06-1 §5.3.4 states
    outright that retransmission-request backoff is "left to the discretion
    of the implementer," and TR-06-2:2024 was checked and adds no formula
    either. This engine's default retry scheduler is instead modeled on
    **librist** (BSD-2-Clause, the VSF reference implementation, read
    directly from `src/rist-common.c`/`src/flow.c`): an 8-sample RTT EWMA,
    first request at `1.0 * rtt`, every subsequent retry at `1.1 * rtt`,
    clamped to a configurable `[recovery_rtt_min, recovery_rtt_max]`, giving
    up on age-out-of-buffer or a configurable retry cap (age checked first).
    TR-06-1 Appendix B's flat suggested defaults (1000 ms receiver buffer,
    70 ms reorder section, 7 retransmission requests, ~132 ms derived
    interval) remain the documented fallback used only until a receiver's
    first real RTT sample arrives. See the `arq` module doc's Attribution
    section for the full accounting — librist is corroborating evidence for
    a workable policy, not the specification, and the two are not
    conflated.
  - `arq::rtt::rtt_sample` turns a completed `RttEcho` (§5.2.6) request/
    response round trip into an RTT sample for the scheduler.
  - Bite-proofed against the real `fixtures/rist/rist-simple-loss25pct-loopback.pcap`
    capture (`tests/arq_frame15_loss_reproduction.rs`): the engine's own,
    independently-computed NACK output for the verified isolated-loss shape
    documented in `fixtures/rist/PROVENANCE.md` is byte-identical to
    librist's real frame-15 `RangeNack` payload.

### Fixed

- `RistSenderCompound` and `RistReceiverCompound` now implement `Parse` (in
  addition to the `Serialize` they already had), so the "byte-exact
  `Parse`/`Serialize` round-trip fidelity for every wire type" claim in this
  file / `README.md` / `src/lib.rs` is now actually true instead of covering
  three of the five wire types (#938).
- The four `tests/round_trip.rs` tests that were named `*_round_trip` but only
  called `to_bytes()` (no parse-back) now actually parse the serialized bytes
  and assert byte-identical equality, plus one new test exercising every
  optional compound slot (multiple NACKs + Range NACKs + RTT Echo) together
  (#938).

### Added

- Initial release
- `GenericNack` — RFC 4585 §6.2.1 RTCP Transport-Layer Feedback (PT 205,
  FMT 1) bitmask-based retransmission request.
- `RangeNack` — RIST-specific RTCP APP (PT 204, subtype 0, name `"RIST"`)
  range-based retransmission request (VSF TR-06-1:2020 §5.3.2.2).
- `RttEcho` / `RttEchoKind` — RTCP APP (PT 204, name `"RIST"`, subtype 2/3)
  round-trip time measurement (VSF TR-06-1:2020 §5.2.6).
- `RistSenderCompound` / `RistReceiverCompound` — compound RTCP packet
  builders enforcing the RIST §5.2.1 structure.
- Byte-exact `Parse`/`Serialize` round-trip fidelity for every wire type,
  built on top of `rtcp-packet` (RFC 3550 §6 SR/RR/SDES/BYE/APP).
- `no_std` + `alloc` support (`std` feature on by default).
