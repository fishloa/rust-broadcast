# Changelog

## [Unreleased]

## [17.5.0] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` of these enums is now a `const fn`.

## [17.4.0] - 2026-12-19

### Changed
- Dependency/epoch bump only (follows mpeg-ts, dvb-bbframe); no functional change.

## [17.3.0] - 2026-12-17
### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

## [17.2.0] - 2026-12-08
### Changed

- Technically breaking: `RawLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## [17.1.0] - 2026-12-05

### Added

- `pump::RawLimits::for_profile` sizes the raw resynchronisation buffer by `broadcast_core::Profile` (Embedded now spans a corrupt prefix plus a worst-case 8202-byte packet); every field has a typed `with_*` setter (#4766).

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [17.0.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `pump::T2miPump::raw` takes a `pump::RawLimits { hunt_bytes }`: the raw-mode resynchronisation buffer bound is the caller's, not the crate's `8202 * 4` (#4583).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `broadcast_core::bits::BitError` variants carry `what` (the field being read or written) and `BitReader`/`BitWriter`/`BitBuf` calls take it; `BitError::into_error` takes no argument and the lossy `From<BitError> for BufferTooShort` is gone.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- Version-only lockstep patch with `dvb-bbframe` 16.0.1; no change in this crate.

- `ts::PacketReassembler` is built on `mpeg_ts::unit::UnitReassembler` (back-to-back packets, authoritative pointer); an empty PUSI payload now drops sync and a continuation with no packet in progress is ignored only for formats that forbid it (#4402).

### Fixed

- The T2-MI packet and L1-pre CRC seal and check go through `broadcast_common::crc32_mpeg2::{seal, verify}` (#4408).
- `ts::PacketReassembler::feed_with_continuity` discards a legally repeated TS packet; the pump uses it instead of a private copy of the rule (#4402).

## [16.0.0] - 2026-11-22
### Breaking

- **BREAKING:** `num_enum` is no longer a dependency (#3963). `PacketType`, `FrequencySource`, `S1Field`, `Bandwidth`, `SubpartVariety`, `PrbsType` and `AddressingFunctionTag` implement a hand-written `TryFrom<u8>` (`TryFrom<u16>` for `SubpartVariety`) whose error is the crate's own `Error` (`Error::InvalidPacketType { found }` for `PacketType`, `Error::InvalidValue` naming the field and the rejected value for the others) instead of `num_enum::TryFromPrimitiveError<T>`; the `From<num_enum::TryFromPrimitiveError<T>> for Error` impls are removed.
- **BREAKING:** `jiff` 0.2 -> 1.0. `T2TimestampPayload::emission_time_utc` returns a jiff 1.x `Timestamp`.
- **BREAKING:** builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `dvb-bbframe` 15 -> 16, `mpeg-ts` 0.9 -> 0.10). A caret-epoch change is major-class under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever this crate's own API diff, so this release is a lockstep major; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Changed

- Internal: the `wire_enum!` macro now comes from `broadcast_common` (passing this crate's `Error` as its error type) instead of a crate-local copy; the generated enums and conversions are unchanged (#3989).

### Tests

- Tests pin what survived mutation in the framing and payload layer: the raw-mode resync buffer bound and hunt statistics, `PacketReassembler::drop_buffered`, HEM-NPD gating in `InnerTsRecovery`, the packet header length and payload slicing, the FEF/arbitrary-cells/P2-bias/individual-addressing/timestamp payload fields and limits, the L1-post framed parse/write with AUX blocks and extension blocks, and the L1 enum wire values and labels. No functional change.

## [15.1.0] - 2026-11-17

### Changed
- Dependency/epoch bump only (follows broadcast-common, dvb-bbframe); no functional change.

## [15.0.0] - 2026-11-15
### Changed
- BREAKING: the `chrono` feature is replaced by `jiff` (no alias): `T2TimestampPayload::emission_time_utc` returns and `set_emission_time_utc` takes `jiff::Timestamp` instead of `chrono::DateTime<Utc>`; `chrono` is no longer a dependency (#2635).

## [14.0.0] - 2026-11-14
### Changed
- The `crc` module doc now states that the T2-MI trailer check is CRC-32/MPEG-2 and calls `broadcast_common::crc32_mpeg2`; the code is unchanged (c6 C6-12).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `dvb-bbframe` 13 -> 14, `mpeg-ts` 0.7 -> 0.8.

## [13.0.0] - 2026-11-07
### Removed
- BREAKING: Unused public items, with no use in the workspace beyond their own unit tests: `drain_packets`, `guard_interval_set`, `inband_loop`.
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- `PayloadObject` comes from `broadcast_common::declare_object_trait!`; the `serde` feature no longer names `erased-serde` itself (c2 H1).
- BREAKING: `Error::ReservedBitsViolation { field, reason }` is removed. Non-zero RFU bits return `Error::ReservedBits(ReservedBits { field, expected: 0, found })`; a serializer value that does not fit its wire field returns `Error::FieldOverflow` (including the individual-addressing body fields and length fields, and `framed_block bit_len`); enum-conversion failures (`s1_field`, `subpart_variety`, `freq_source`, `bw`), `aux_id` and `frequency_offset` return `Error::InvalidValue` carrying the value; a pre-2000 or over-range emission date returns `Error::InvalidField`; an `L1ExtBlock` whose `data` length disagrees with `data_bit_len` returns `Error::LengthMismatch`. New variants: `ReservedBits`, `InvalidValue`, `InvalidField`, `FieldOverflow`, `LengthMismatch`. The RFU policy itself (reject non-zero RFU, except individual addressing) is unchanged.
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `CrcMismatch` now wrap `broadcast_common::error` types (tuple variants; `CrcMismatch` gains `what` = "T2-MI packet", message "<what> CRC-32 mismatch: ..."). Hand-written `From` impls removed. `ReservedBitsViolation` stays crate-specific (free-text reason).
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `dvb-bbframe` 12 -> 13, `mpeg-ts` 0.6 -> 0.7. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [12.1.0] - 2026-11-03

### Changed
- Builds against `dvb-bbframe` 12.1 and `dvb-si` 12.1 (were 12.0.1); no functional change in this crate.

## [12.0.1] - 2026-11-01
### Changed
- The optional `yoke` feature now derives `yoke` 0.8's `Yokeable` (was 0.7). Only users who enable `yoke` and name `yoke` 0.7 types directly need to update their own `yoke` dependency.

### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).

## [12.0.0] - 2026-10-17
### Changed (BREAKING)
- **BREAKING:** individual-addressing function tags 0x00-0x06 (TS 101 191 §6.1 Tables 7-13, which TS 102 773 §5.2.8.1 defers to) are now typed instead of `FunctionBody::Raw`: new variants `FunctionBody::{TimeOffset, FrequencyOffset, Power, PrivateData, CellId, Enable, Bandwidth}` over `TimeOffsetBody`, `FrequencyOffsetBody` (24-bit signed), `PowerBody`, `PrivateDataBody`, `CellIdBody`, `EnableBody` and `BandwidthBody` (all `#[non_exhaustive]` with `new()`). Callers that matched `Raw` for these tags must match the typed variants; a fixed-size tag whose length does not fit still falls back to `Raw`. Every table was verified on the rendered PDF page; see `private/specs-verified/dvb/dvb-t2mi/tables/ts_101_191/6-1-existing-individual-addressing-functions.md/`.
- **BREAKING (fix):** `function_length` is the length of the whole `function()` including its 2-byte tag+length header (TS 102 773 §5.2.8.2.0), not just the body. It was parsed/serialized as the body length, which made the real Colombia capture's 0x21 packets fail to parse and mis-framed every typed T2 function (0x10-0x17) on the wire. A `function_length` below 2 is rejected. Pinned by a byte-exact round trip over the capture's 11 real individual-addressing packets.
- Spec note recorded, not silently corrected: TS 101 191 prose calls `ch_bandwidth` an "8-bit field" but Table 13 gives it 7 bits; the table width is implemented.

### Changed (BREAKING, round-2 audit)
- **BREAKING:** `Error` gains `InvalidFunctionLength { function_length }` and `FunctionTagBodyMismatch { tag, body, reason }` (the enum is `#[non_exhaustive]`, so only exhaustive matches without a wildcard are affected). A parsed `function_length` below 2 is now `InvalidFunctionLength` instead of the misleading `ReservedBitsViolation`.
- **BREAKING:** serializing an individual-addressing `FunctionEntry` whose `tag` disagrees with its `body` now fails with `FunctionTagBodyMismatch` instead of writing bytes that re-parse differently: a typed `FunctionBody` variant under another tag, or a `FunctionBody::Raw` under a tag/length that parses as a typed body (any length for private data 0x03 / enable 0x05; the exact size for the fixed-size tags). Legitimate `Raw` (unknown tag, or a known fixed-size tag with a non-matching length) is unaffected. No in-tree construction (dvb-tools, tests) needed migrating. serialize -> parse is now the identity for every serializable entry.
- Doc fix: `FunctionEntry` documented the body as `function_length` bytes; it is `function_length - 2` (the length includes the tag+length header).

### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `dvb-bbframe` 11 -> 12, `mpeg-ts` 0.5 -> 0.6). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Added
- `InnerTsRecovery::plps_seen()` — every `plp_id` a BBFrame was seen for (#1034); with more than one the unfiltered output interleaves independent TSes, so select one with `new_for_plp`. Docs on the type say so. Per-PLP carry-over (the other half of #1034) was already in place.

### Changed
- `T2miPump` decodes the TS header/payload through `mpeg_ts::ts::TsPacket` instead of a second hand-rolled bit-mask decode (r11-W-T2-2, #1095); behaviour (TEI drop, duplicate skip) unchanged.
- `InnerTsRecovery` keeps its 256-slot per-PLP extractor table on the heap: the struct was 66 KB, now under 4 KB (the same stack hazard `BbframePump` boxed away). Pinned by a size test.
- `dvb-bbframe`'s `Bbheader::serialize()` now returns `Result` (BREAKING there); this crate's in-tree callers are migrated.

### Changed (BREAKING)

- **BREAKING (#1159):** `T2miPump::new` and `InnerTsRecovery::{new,new_for_plp}` take `mpeg_ts::pid::Pid` instead of `u16` (new optional `mpeg-ts` dependency behind the `ts` feature). A PID above `0x1FFF` can no longer be passed (use `Pid::try_new`).

## [11.0.1] - 2026-10-11
### Changed
- Version bump with the lockstep (11.0.1); no functional changes in this crate.

## [11.0.0] - 2026-10-05

Lockstep minor alongside `dvb-si` 10.1.0; no source changes in this crate.

### Added
- `PacketType::is_allocated(byte)` — whether a `packet_type` byte is allocated in TS 102 773 Table 1 (the single definition the raw-mode resync uses).

### Changed (breaking)
- Serializers now return an error, instead of silently truncating, when a
  length or count does not fit its wire field (#1129).
- `payload::l1::pre::L1Pre::to_bytes`, `crc32`, and `serialize_with_crc`
  now return `Result`: every `L1Pre` field is public and mutable, so a
  caller-set value outside its wire bit width (e.g. `num_rf > 7`)
  previously panicked inside the bit writer's `expect` instead of being
  rejected (#1095, W-T2-3).

### Fixed
- `T2miPump` raw-mode resync no longer `debug_assert`s that the seeded reassembler frames nothing (fuzz found a seed that does); anything it frames is CRC-gated like the normal path (CI fuzz finding).
- `inner_ts::InnerTsRecovery` (used by `dvb-tools t2mi --inner` without
  `--plp`) ran every PLP's BBFrames through one shared `CarryOverExtractor`,
  so a user packet split across a BBFrame boundary was corrupted (merged
  with, or replaced by, another PLP's data) whenever a different PLP's frame
  arrived before the split completed. Carry-over state is now keyed per PLP,
  mirroring `dvb_bbframe::pump::BbframePump` (#1034).
- `packet::Header::serialize_into` no longer silently wraps an out-of-range
  `superframe_idx` (4-bit field) to 0; it now rejects it with
  `ReservedBitsViolation` (#1095, #1129).
- `payload::individual_addressing`'s per-function bodies (`ace_gain`,
  `ace_maximal_extension`, `ace_clipping_threshold`, `miso_group` rfu,
  `tr_papr` rfu1/`tr_clipping_threshold`/rfu2/`number_of_iterations`,
  `tx_sig_fef_seq_num` rfu1/`seq_num_1`/rfu2/`seq_num_2`/rfu3,
  `tx_sig_aux_stream_tx_id`/rfu, `rf_idx`/`frequency` rfu) no longer silently
  mask an out-of-range field on serialize; each is now rejected with
  `ReservedBitsViolation` (#1095, #1129).
- `payload::l1::post`'s framed-block writer no longer silently wraps a
  16-bit-or-larger bit-length into the 16-bit framed-block length field; it
  now rejects it with `ReservedBitsViolation` (#1095, #1129).
- Raw-mode (`T2miPump::raw`) resynchronisation after a CRC failure: the
  failed packet's own header-implied `payload_len_bits` may itself have
  been the corrupted field, and the pump previously trusted it forever —
  one corrupted length (a bit error, or a dropped UDP datagram carrying
  raw T2-MI over IP) desynchronised the stream permanently, with
  `Stats::crc_failures` climbing and no recovery path. The pump now scans
  forward for the next CRC-valid packet start (cheap header-plausibility
  gate first, full CRC-32 validation second) and resumes framing from it,
  with new `Stats::raw_resyncs` and `Stats::raw_hunt_bytes_discarded`
  counters; the hunt buffer is bounded so garbage cannot exhaust memory
  (#1095, W-T2-1).
- `T2miPump::feed_ts` no longer forwards every filtered-PID packet to the
  reassembler blindly: packets with `transport_error_indicator` set are
  dropped, and the one legal repeated packet ISO/IEC 13818-1 §2.4.3.3
  allows (byte-identical payload with an unchanged `continuity_counter`)
  is skipped instead of being appended twice — which used to turn a good
  T2-MI packet into a CRC failure. New `Stats::tei_dropped` and
  `Stats::cc_duplicates_skipped` counters (#1095, W-T2-2).
- `payload::l1::post::L1ExtBlock::write` no longer underflows
  `data_bit_len - done` when the (public, mutable) `data` vector is longer
  than its declared bit length implies — previously a debug panic, and in
  release a wrap that wrote bits beyond the declared length and misframed
  the L1EXT region. A `data`/`data_bit_len` mismatch is now rejected with
  `ReservedBitsViolation` (#1095, W-T2-5).

## [10.0.1] - 2026-08-30
Lockstep patch alongside `dvb-si` 10.0.1; no source changes in this crate.

## [10.0.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [9.2.0] - 2026-08-05
Lockstep minor alongside `dvb-conformance` 9.2.0; no functional changes of
this crate's own.

## [9.1.1] - 2026-07-30
Lockstep patch alongside `dvb-conformance` 9.1.1; no functional changes of
this crate's own.

## [9.1.0] - 2026-07-30
Lockstep release alongside `dvb-conformance` 9.1.0; no functional changes.

## [9.0.0] - 2026-07-27
### Changed (Breaking)
- Lockstep major bump alongside `broadcast-common` 9.0.0, whose `Encrypt::encrypt`
  now takes `&mut self` instead of `&self` (needed so a stateful implementor can
  own a running per-key IV counter — see `broadcast-common`'s own CHANGELOG for
  the full rationale and the migration note for external `impl Encrypt`s).
  `dvb-t2mi` itself does not implement `Encrypt`/`Decrypt` and has no functional
  or public API change of its own in this release.

## [8.5.0] - 2026-07-21
### Changed
- Lockstep minor release riding the `mpeg-ts` 0.3.0 compatibility cycle
  (issue #663). No functional or API change to `dvb-t2mi`.

## [8.4.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [8.3.0] - 2026-07-03
### Changed
- Lockstep release with the DVB core crates; no functional changes to `dvb-t2mi`.

## [8.2.1] — 2026-07-02

### Changed
- Lockstep release tracking `broadcast-common` 8.2.1 (mux-trait documentation). No API/behaviour change to this crate.

## [8.2.0] — 2026-07-02

### Changed
- Lockstep release tracking `broadcast-common` 8.2.0 (new `mux` container-mux
  traits). No API or behavioural change to this crate.

## [8.1.0] — 2026-06-29

### Changed
- Lockstep release. Internal dependency `dvb-common` renamed to `broadcast-common`; no API change.

## [8.0.0] — 2026-06-27

### Changed
- Lockstep major release; parity bump. TS framing used internally now depends
  on `mpeg-ts` (via `dvb-si`).

## [7.9.0] — 2026-06-22

### Changed

- Lockstep release; no functional changes to this crate.

## [7.8.0] — 2026-06-21

### Changed

- Lockstep release; no functional changes to this crate.

## [7.7.1] — 2026-06-21

### Changed
- Value-enum accessors (`to_u8`/`to_u16`/`to_u32`) are now `const fn`, so they can be used in `const` initializers downstream. Non-breaking.

## [7.7.0] — 2026-06-20

### Changed
- Lockstep release; no functional changes to this crate.

## [7.6.0] — 2026-06-20

### Changed
- Lockstep release; no functional changes to this crate.

## [7.5.0] — 2026-06-19

### Added
- `examples/`: `parse_header` (parse a T2-MI packet header) and `pump_capture`
  (pump T2-MI out of a real capture; tally BBFrame/L1/timestamp payloads).

## [7.4.0] — 2026-06-18

Lockstep release; no functional changes.

## [7.3.0] — 2026-06-17

### Changed
- Lockstep release; no functional changes to this crate.

## [7.2.0] — 2026-06-16

### Fixed
- `L1FuturePayload::l1_dynamic_next2` / `inband_loop` no longer panic on a crafted
  L1-Future packet whose NEXT_LEN/NEXT2_LEN exceeds the available data — the
  unbounded `data[offset..]` slice is now `data.get(offset..)`, returning
  `BufferTooShort` (#215).

## [7.1.0] — 2026-06-15

### Changed
- Internal: byte-readers hardened with bounds-checked `split_first_chunk` /
  `split_last_chunk` / `first_chunk`, folding manual length checks into the read.
  No API or behaviour change (#207).

## [7.0.0] — 2026-06-14

**BREAKING (MSRV 1.75 → 1.81).**

### Added
- **no_std + alloc support** (#63).

### Changed (breaking)
- Every public enum is `#[non_exhaustive]` (#208) — incl. `S1Field`.
- MSRV **1.81**.

## [6.7.0] — 2026-06-14

### Added
- `name()` + `Display` on all spec/field enums via `impl_spec_display!`,
  including the 17 EN 302 755 L1 enums in spec notation (`GuardInterval` `1/32`…,
  `L1Modulation` `BPSK`…, `PlpCodeRate` `1/2`…); `label_coverage` drift-guard (#204).

### Changed
- `AddressingFunctionTag`'s `Display` now renders the spec label instead of a
  `Debug`-style string.

## [6.6.0] — 2026-06-14

### Added
- **L1-pre / L1-post signalling parser** (`payload::l1`) — EN 302 755 §7.2 (#54).
  `L1Pre` (Figure 25), `L1PostConfigurable` (Figure 27), `L1PostDynamic`
  (Figure 28), `L1ExtBlock` (Table 37) and `L1Post`, with symmetric
  Parse/Serialize and 13 typed coded-field enums (`GuardInterval`,
  `L1Modulation`, `PlpType`, `PlpModulation`, `T2Version`, …) plus
  version/profile-dependent `PaprReduction` / `PlpCodeRate` decode accessors.
  Lazy `L1CurrentPayload::l1_pre()` / `l1_post()` accessors (raw `l1_current_data`
  retained) and `L1FuturePayload` dynamic-next / in-band accessors; the parse is
  validated byte-exactly against the real `colombia-capital-t2mi.ts` capture and
  re-serialises identically. 13 new `spec_tables` TOML drift-guards. Uses the
  new `dvb_common::bits` reader; adds `Error::L1Bits`.
- Criterion benchmark suite (`benches/t2mi_hot_paths.rs`) measuring
  `T2miPump::feed_ts` throughput on the Colombia T2-MI real-capture fixture —
  dev-only, no API change (#62).

## [6.5.0] — 2026-06-13

### Added
- **`Bandwidth::t_sub()`** — rational Tsub as `(numer: u32, denom: u32)` in nanoseconds,
  exact integer arithmetic from ETSI TS 102 773 §5.2.7 Table 4 (#47).
- **`T2TimestampPayload::emission_time_utc()`** (feature `chrono`) — decodes the
  timestamp to `chrono::DateTime<Utc>`, applying the `utco` leap-second offset per §5.2.7.
- **`T2TimestampPayload::set_emission_time_utc()`** (feature `chrono`) — encodes a
  `DateTime<Utc>` + `utco` into the wire fields.
- New `chrono` feature (off by default): `chrono = ["dep:chrono", "dvb-common/chrono"]`,
  mirroring dvb-si's pattern.

## [6.4.0] — 2026-06-13

### Added
- New `tests/spec_drift.rs` with drift-guard coverage for six code-backing enums
  (#158): `PacketType` (Table 1, 12 variants), `AddressingFunctionTag` (Tables 5 &
  6, 14 variants), `Bandwidth` (Table 3, 6 variants), `FrequencySource` (Table 2, 3
  variants), `S1Field` (EN 302 755 Table 18, 8 variants), and `SubpartVariety`
  (Table 13, 4 variants). Adds the matching `spec_tables/*.toml` data mirrors.
  Test/data only.

## [6.3.0] — 2026-06-13

Version-lockstep release with the workspace (new `dvb-scte35` crate; dvb-si `TsResync` byte-stream resync helper). No changes to this crate.

## [6.2.0] — 2026-06-13

Workspace minor: the per-PLP inner-TS filter (#146), and the `t2mi_dump` example
absorbed into the new `dvb-tools` binary (#59).

### Added
- **`InnerTsRecovery::new_for_plp` + `filtered_bbframes`** (#146) — optional
  per-PLP filter on the recovery driver; only BBFrames matching the target
  PLP are decoded. `filtered_bbframes()` reports how many were skipped.

### Changed
- The `t2mi_dump` example has moved into the new `dvb-tools` binary crate as
  `dvb-tools t2mi` (#59). The example file and its `[[example]]` manifest
  entry are removed; behaviour with `--pid 0xNNN|raw` is unchanged. The same
  CLI additionally exposes `--inner` (chain-unwrap to inner MPEG-TS via
  `InnerTsRecovery`) and `--plp` (per-PLP filter that uses
  `InnerTsRecovery::new_for_plp`).

## [6.1.0] — 2026-06-12

Version-lockstep release with the workspace. No changes to this crate (the #55a
BbframePump adaptor lives in dvb-bbframe; the chain test now drives it).

## [6.0.0] — 2026-06-11

Lockstep major. Adds the one-call inner-TS recovery driver and decodes the P1
signalling that was exposed as raw bits.

### Added
- **`InnerTsRecovery`** (feature `ts`) — feed outer TS packets from the T2-MI
  PID, get the inner MPEG-TS packets out. Folds `T2miPump` + `Bbheader` +
  `CarryOverExtractor` (NM/HEM mode handling + SYNCD carry-over) into one
  `feed(&[u8]) -> &[[u8; 188]]` driver, so callers stop re-wiring the chain.
  NM and HEM-without-NPD frames are recovered; HEM+NPD is skipped.
- `S1Field::name()` (EN 302 755 Table 18: `T2_SISO`, `T2_MISO`, `Non-T2`, …) and
  an `S2Field1` decode of the P1 S2 field (FFT size + guard-interval set, plus
  the `mixed` flag), now consistent across the FEF null/IQ/composite payloads.

### Changed
- **`dvb-bbframe` is now an optional dependency** enabled by the `ts` feature
  (was a dev-dependency), required by `InnerTsRecovery`. `default = ["ts"]` is
  unchanged, so the default build is unaffected.

## [5.0.0] — 2026-06-11

Lockstep major. The individual-addressing payload is now fully typed, private
packet types are runtime-registrable, and the error model is unified with the
workspace.

### Added
- **`PayloadRegistry`** (#122, #129) — register owned types for `packet_type`
  values not in `PacketType` (or override built-ins) and dispatch through them
  via `AnyPayload::dispatch_with(packet_type, bytes, &reg)` or
  `T2miEvent::payload_with(&reg)`; the result is `AnyPayload::Other { packet_type,
  value }`, downcastable to your concrete type. `PayloadDef` is un-sealed for
  external implementation.
- **Typed individual-addressing payload** (#124): the `individual_addressing`
  packet's transmitter/function loop is fully parsed into typed entries
  (`FunctionBody` etc.) instead of a raw byte slice.

### Changed
- **Unified cross-crate error model** (#112): `Error` is now structured
  `thiserror` variants consistent with the rest of the workspace. (Breaking:
  error type / variants changed.)
- **`AnyPayload` is `#[non_exhaustive]`** with `Other`/`Unknown` fall-through
  arms; growth-prone enums across the crate gained `#[non_exhaustive]`.
  (Breaking for exhaustive matches.)
- **`FunctionBody` serde keys are PascalCase** (dropped `rename_all =
  "camelCase"`) — camelCase is reserved for the top-level dispatch enums.
  (Breaking for serde consumers of that enum.)

### Fixed
- `crc.rs` tests no longer depend on `dvb_common::crc32_mpeg2::TABLE` (now
  `pub(crate)`); they assert against known CRC vectors.
- `#[must_use]` on `PacketReassembler::new`; `FefSubPartPayload` gained the
  `yoke::Yokeable` derive (feature `yoke`).

## [4.3.0] — 2026-06-10

### Added
- **Decoded T2-MI timestamp accessors** (#47): `Bandwidth::subseconds_per_second`
  (the T_sub unit per ETSI TS 102 773 §5.2.7 Table 4),
  `T2TimestampPayload::{is_null, is_relative, emission_offset, set_emission_offset}`.
  `emission_offset` returns the time since the 2000 epoch as a `core::time::Duration`
  (no chrono dependency). Civil-UTC conversion (applying the `utco` leap-second
  offset) is intentionally deferred pending verification against a real capture.

- **Real-capture test** (`tests/real_capture.rs`): a 1.1 MB conformant T2-MI
  slice (Capital TV Colombia, via tsduck.io; PAT+PMT+T2-MI PID, stuffing
  stripped, packet-capped) validates the pump → `AnyPayload` → decoded-timestamp
  path on real broadcast bytes. Fixture excluded from the published crate.

## [4.2.0] — 2026-06-09

Version-lockstep release with the workspace (dvb-si DSM-CC `ModuleReassembler`
hardening, #42 / #43); no changes to this crate.

## [4.1.0] — 2026-06-09

### Fixed
- Crate-root quickstart doctest is gated on the `ts` feature, so
  `cargo test --no-default-features --doc` no longer fails to compile its
  `pump`-based example.

Otherwise version-lockstep with the workspace (`dvb-si` decoded accessors).

## [4.0.0] — 2026-06-08

Version-lockstep release with the workspace (the `dvb-si` 4.0 section/table
split). No functional change to this crate; the crate-root chain diagram now
names `AnyTableSection` instead of `AnyTable` to match the renamed `dvb-si`
dispatcher.

## [3.1.2] — 2026-06-07

Version-lockstep release with the workspace (dvb-si spanning-into-PUSI section fix); no changes to this crate.

## [3.1.1] — 2026-06-07

Version-lockstep release with the workspace (dvb-si `SectionReassembler`
concatenated-section fix); no changes to this crate.

All notable changes to the `dvb_t2mi` crate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.1.0] — 2026-06-05

Lockstep release with the `dvb-si` 3.x line.

### Breaking
- **serde is Serialize-only.** Every `Deserialize` derive is removed from the
  packet header and all payload types (and the now-dead `serde(borrow)` attrs).
  JSON is a display/export format; re-`parse` from wire bytes to reconstruct.
  `Serialize` output is unchanged.

### Added
- **`yoke` feature (off by default, additive).** `yoke::Yokeable` is derived on
  the zero-copy payload view types (`BbframePayload`, `AuxIqPayload`,
  `L1CurrentPayload`, `L1FuturePayload`, `ArbitraryCellsPayload`, `FefIqPayload`,
  `IndividualAddressingPayload` / `FunctionEntry`, and the `AnyPayload` enum) so a
  parsed T2-MI payload can be retained past the input buffer's borrow without a
  re-parse. Optional; adds no dependencies to default builds.

## [2.1.0] — 2026-06-05

### Added
- `AnyPayload::name()` — macro-generated diagnostic label from each type's
  `PayloadDef::NAME` (`"BBFRAME"`, …); `"UNKNOWN"` for the fallthrough
  variant. (#18) `t2mi_dump` now prints it.

## [2.0.0] — 2026-06-05

Version-lockstep release with the workspace (dvb-si 2.0 typed client API).

### Added

- **`payload::AnyPayload`** — macro-generated dispatch enum over all 12 T2-MI packet
  types. `AnyPayload::dispatch(packet_type, payload_bytes)` returns `Some(Result<Self>)`
  for known types, `None` for unknown (caller makes `Unknown { packet_type, body }`).
  Driven by `PayloadDef` trait + `declare_payloads!` macro; drift-tested against the
  `PACKET_TYPE` constants.
- **`pump::T2miPump`** (feature `ts`) — feed-and-iterate pump over a T2-MI TS stream.
  `T2miPump::new(pid)` + `feed_ts(&[u8])` for encapsulated streams; `feed_raw(&[u8])`
  for bare T2-MI. Per-packet CRC-32 checked; failures dropped and counted. Stats:
  `ts_packets`, `t2mi_packets`, `crc_failures`, `malformed_packets`.
- **`pump::T2miEvent`** — owning-`Bytes` event: `.header() -> Result<Header>`,
  `.payload() -> Result<AnyPayload<'_>>` (lazy, borrows event bytes).
- **`examples/t2mi_dump.rs`** — CLI pump tool: `cargo run -p dvb-t2mi --example
  t2mi_dump -- file.ts`. Prints one line per T2-MI packet with header fields and
  payload type.
- **Chain test** (`tests/chain.rs`) — T2miPump → `AnyPayload::BbFrame` →
  `bbframe::up_iter` → `SiDemux` → at least one typed `AnyTable`.

## [1.1.0] — 2026-06-04

Version-lockstep release with the workspace (dvb-si: complete EN 300 468
Table 12 descriptor coverage); doc-comment formatting/link cleanup only,
no functional changes.

## [1.0.1] — 2026-06-04

Version-lockstep release with the workspace (dvb-si README overhaul); no code changes.

## [1.0.0] — 2026-06-04

First published release. The 0.1.0 entry below (the crate's original,
pre-workspace implementation history) was never separately published to
crates.io — it is folded into this changelog entry for a complete record.

### Added

- `serde` feature flag — optional `Serialize`/`Deserialize` derives on the T2-MI
  header and all 12 payload types (off by default).

### Fixed

- `IndividualAddressingPayload` (§5.2.8) now matches Fig 11: top level is
  `rfu(8) · individual_addressing_length(8) · individual_addressing_data(var)`;
  `tx_identifier` lives inside each per-transmitter entry of the data loop, not
  at the top. The redundant length field was dropped (derived on serialize).
- `FefSubPartPayload` invalid `subpart_variety` now reports `ReservedBitsViolation`
  instead of truncating the 16-bit value into an `InvalidPacketType` u8.
- `PacketReassembler::feed` drops the unused `pid` parameter (demux upstream,
  one reassembler per PID) and now treats `pointer_field` as authoritative:
  a buffered partial whose declared length over-ran (corrupt
  `payload_len_bits` / lost TS packets) is discarded at the next PUSI instead
  of swallowing the packets that follow; a pointer past the payload end drops
  sync until the next PUSI.
- Added `Header::payload_bytes(&self, packet)` — slices the declared payload
  out of the full packet buffer (errors with `PayloadLengthMismatch` on
  truncation).
- Serialize-bounds consistency: `p2_bias` (15-bit field) and
  `fef_null`/`fef_iq` `s2_field` (4-bit) now error on over-range values
  instead of silently masking, matching every other bounded field.

### Added (originally drafted as 0.1.0, 2026-04-20 — never separately published)

Complete implementation of ETSI TS 102 773 v1.4.1 DVB-T2 Modulator Interface.

- **Header parsing** — 6-byte T2-MI header with `PacketType` enum covering all 12 defined types (0x00, 0x01, 0x02, 0x10, 0x11, 0x12, 0x20, 0x21, 0x30, 0x31, 0x32, 0x33)
- **Payload parsers** — every payload type with `Parse` + `Serialize` round-trip tests:
  - `BbframePayload` (§5.2.1) — Baseband Frame with `frame_idx`, `plp_id`, `intl_frame_start`
  - `AuxIqPayload` (§5.2.2) — Auxiliary I/Q data with 12-bit two's complement samples
  - `ArbitraryCellsPayload` (§5.2.3) — Arbitrary cell insertion with 22-bit cell address
  - `L1CurrentPayload` (§5.2.4) — L1-current signalling with `FrequencySource` enum
  - `L1FuturePayload` (§5.2.5) — L1-future signalling
  - `P2BiasPayload` (§5.2.6) — P2 bias balancing cells
  - `T2TimestampPayload` (§5.2.7) — DVB-T2 timestamps with `Bandwidth` enum, `null_timestamp` detection
  - `IndividualAddressingPayload` (§5.2.8) — Per-transmitter addressing functions (ACE-PAPR, MISO, TR-PAPR, L1-ACE-PAPR, TX-SIG, frequency)
  - `FefNullPayload` (§5.2.9) — FEF Null with `S1Field` enum (V0–V7)
  - `FefIqPayload` (§5.2.10) — FEF I/Q data
  - `FefCompositePayload` (§5.2.11) — FEF composite with `num_subparts`
  - `FefSubPartPayload` (§5.2.12) — FEF sub-parts with `SubpartVariety` (Null/IQ/PRBS/TX-SIG), `PrbsType`
- **CRC-32** — MPEG-2 Annex A polynomial (0x04C1_1DB7) with precomputed 256-entry table, `crc32()` and `validate_crc()` functions
- **TS reassembler** — MPEG-2 TS decapsulation per §6.1.1 with `PacketReassembler`, handling PUSI + `pointer_field`, packet spanning, and multi-packet extraction
- **Error handling** — `Error` enum with `thiserror` for all failure modes (buffer too short, reserved bits, CRC mismatch, invalid packet type, output buffer too small, payload length mismatch)
- **Trait contracts** — `Parse<'a>` and `Serialize` traits with `Result<T>` alias

### Fixed

- Corrected `t2mi_stream_id` bit position (byte 2 [2:0], not byte 3)
- Corrected byte 3 as 8-bit RFU (not 4-bit with `t2mi_stream_id`)
- Fixed `fef_composite` layout: s1_field at byte 1 [6:4], s2_field at [3:0], total 8 bytes per Figure 15
- Fixed `fef_subpart` layout: rfu2 is 10 bits (byte 11 + byte 12 [7:6]), subpart_length is 22 bits (byte 12 [5:0] + byte 13 + byte 14), total 15-byte header
- Fixed `l1_current` RFU check: bottom 6 bits of byte 1 (not top 2)

### Known Limitations

- **BBHeader parsing** — the 10-byte DVB-T2 BBHEADER (MATYPE, UPL, DFL, SYNCD, ISSYI, CRC-8) is defined in EN 302 755, not in this crate. The `BbframePayload` returns raw bytes; consumers parse the BBHEADER themselves.
- **HEM detection** — High Efficiency Mode detection (CRC-8 init XOR) and user packet extraction (187 vs 188 byte stride) are adaptor-layer concerns, not part of the T2-MI protocol.
- **L1 signalling interpretation** — L1-current and L1-future payloads are passed through as raw bytes. Full L1 parsing requires EN 302 755 clause 7.2 implementation.
- **No `no_std` support** — the `ts` module requires `bytes::BytesMut` (std heap allocation). Core types (`packet`, `payload`, `crc`) could be `no_std` with minor changes.

### Spec References

All implementations follow ETSI TS 102 773 v1.4.1 (2016-03). The authoritative spec is available from [etsi.org](https://www.etsi.org/deliver/etsi_ts/102700_102799/102773/).
