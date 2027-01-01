# Changelog

## [Unreleased]

## [0.11.2] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.11.1] - 2026-12-19

### Changed

- Technically breaking: `PesAssembler::feed(payload_unit_start, payload)` is now `PesAssembler::feed(payload_unit_start, payload, continuity: Option<mpeg_ts::unit::Continuity>)` and returns `()`: a caller passes the packet's `continuity_counter` and `discontinuity_indicator` when it has them (or `None`: no duplicate discard and no gap detection then), and takes completed packets from the new `pop()` (more than one can complete on one feed); `take_damage()` reports every dropped unit, and `flush()` hands out only an unbounded PES that reached end of stream (#5048). `PesAssembler` is no longer `Clone`. A continuity gap drops the PES in progress and reports it; a bounded PES (`PES_packet_length` non-zero, ISO/IEC 13818-1 §2.4.3.7) completes at its stated length instead of running on to the next `payload_unit_start`, and a bounded unit short at end of stream is dropped and reported (previously `flush()` returned whatever had been buffered).

- `PesAssembler::pop_lost` (under `OnGap::HandOut`) also returns a bounded PES packet that closed short of its stated length — at the next `payload_unit_start` or at `flush` — as received, reported once as its loss like a gap-caught unit; a caller can now salvage a damaged AC-3 / E-AC-3 unit frame by frame (#5053).

### Added

- `StreamId::is_padding_stream`: true for `padding_stream` (0xBE, ISO/IEC 13818-1 Table 2-22), the PES of stuffing bytes that carries no elementary-stream data (§2.4.3.7) (#5037).
- `PesAssembler::with_on_gap(max_unit_size, on_gap)` and `PesAssembler::pop_lost`: under `mpeg_ts::unit::OnGap::HandOut` a PES packet a continuity gap caught is still never handed out by `pop()` and is still reported by `take_damage()`, and its bytes as received up to the gap are handed out by `pop_lost()` so a caller can read what the damaged unit carried; `PesAssembler::new` keeps `OnGap::Discard` (#5048).

## [0.12.0] - 2026-12-18
### Changed

- Technically breaking: `PesAssembler` is rebuilt on `mpeg_ts::unit::UnitReassembler` with the PES framing (ISO/IEC 13818-1 §2.4.3.2, §2.4.3.3, §2.4.3.6, §2.4.3.7), so it now sees the packets' continuity and closes a bounded PES at its stated length instead of running from one PUSI to the next (#5048):
  - `feed(payload_unit_start, payload, continuity)` returns `()` and takes the packet's `Option<mpeg_ts::unit::Continuity>` (`continuity_counter` + adaptation-field `discontinuity_indicator`); completed PES packets are taken with the new `pop()` loop;
  - a continuity gap drops the PES in progress (`OnGap::Discard`), a legal duplicate packet is discarded (both §2.4.3.3), and a bounded PES (`PES_packet_length` non-zero) is handed out as soon as `6 + PES_packet_length` bytes are in;
  - payload bytes past a completed bounded PES and before the next PUSI are dropped (§2.4.3.6: PES over TS stuffs in the adaptation field, not the payload); a PUSI arriving while a bounded PES is short drops the short unit;
  - `flush()` at end of stream hands out only an unbounded PES (`PES_packet_length` 0, closed by end of stream); a bounded PES still short of its stated length (or a truncated fixed header) is dropped and reported as a short unit with the buffered byte count;
  - `take_damage()` returns the `broadcast_core::damage::Damage` report of each loss (gap, short unit, trailing bytes, cap), never silent.
  - `PesAssembler` now depends on `mpeg-ts` (still `no_std` + `alloc`).

## [0.11.0] - 2026-12-04
### Breaking

- `ScramblingControl::Reserved` carries a `broadcast_core::reserved::FieldValue<2>` instead of a `u8`: a value the field cannot hold is refused when the arm is built, and `to_bits` no longer masks one into a different value. Build the arm with `ScramblingControl::from_u8`/`from_bits` or `FieldValue::try_new` (#4632).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `PesAssembler` holds the PUSI accumulation itself (the one live user of `broadcast_common::pusi`, which is deleted) and its cap is the caller's: `PesAssembler::new(max_unit_size)` replaces `new()`, `Default` and `with_max_unit_size`; no 16 MiB default (#4383).
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.

### Added

- `PesAssembler::capacity`: the bytes allocated for the unit in progress, which a caller counts against a total across PIDs.
- `StreamId::PRIVATE_STREAM_1` (`private_stream_1`, 0xBD), the constant `media-doctor` and the demo each declared (#4449).
- `PesPacket::announces_pts(bytes)`: whether a PES unit's flag bytes announce a PTS, answerable on the first transport packet of a PES whose header runs past it (#4398).
- `ESCR_FIELD_LEN`: the 6-byte `ESCR` field width (ISO/IEC 13818-1 §2.4.3.7, Table 2-21) that `Escr`'s public constructors name, so their published signatures resolve to a documented constant.
- `PesLength` (`Exact`/`Unbounded`) and `PesPacket::length`: the form `PES_packet_length` takes on the wire (ISO/IEC 13818-1 §2.4.3.7), set by the parser from the field and read by a caller that wants to reproduce it.
- `PesPacket::set_unbounded_length`: write the unbounded `PES_packet_length = 0` form a transport-stream muxer uses for video, so a muxer frames its own PES headers through this crate instead of hand-building them.

### Changed

- `PesAssembler` sizes its buffer from the `PES_packet_length` the first packet announces (capped at its `max_unit_size`), so a bounded PES is assembled without regrowing the buffer (#4351).
- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).

### Fixed

- `PesExtension` serialization refuses a `PesExtensionField::low_bits` above 7 bits with `FieldOverflow` instead of masking it (#4624).
- A video PES parsed from the unbounded `PES_packet_length = 0` form now re-serializes with that form, so a real broadcast video packet round-trips byte-identically instead of gaining an exact length it never had (#4234).

## [0.10.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Regression tests for the audit-21 surviving mutants: all 256 PES-extension flag subsets round-trip byte-exactly, every ESCR marker bit and both `program_packet_sequence_counter` markers are rejected individually, every DSM trick-mode encoding is pinned, the scrambling-control field is round-tripped through the header flag byte, the zero-length `PES_packet_length` rule and the 255-byte optional-field limit are pinned, `InvalidSync::found` is asserted, PTS/DTS marker bits are checked per byte and `seconds()` is pinned, and `PesAssembler`'s state accessors plus `StreamId::is_audio` are covered.

## [0.9.0] - 2026-11-15
### Changed
- BREAKING: `StreamId`'s field is private: build one from the wire byte with `StreamId::new` and read the byte back with `StreamId::get` (the named associated constants are unchanged). The tuple field let a caller bypass the type when converting to and from the wire; wire bytes are unchanged (#2768). `Pts`/`Dts` (validated `Clock33`, `try_new`/`ticks()`) already carry their 33-bit value through `broadcast_common::clock33` and kept their `seconds()` convenience, which is a display helper, not a wire field.
- The `panic_idioms` workspace guard now covers this crate; the PTS/DTS/ESCR readers that converted a length-checked slice with `.try_into().unwrap()` / `.expect("length checked above")` build the fixed array directly instead (#2773).
### Fixed
- `PesPacket::parse` reports a buffer shorter than the declared `PES_packet_length` as `Error::BufferTooShort` (a truncated packet) instead of a silent short read (regression from the #1159 fix that stopped re-serializing past the declared length) (#2746).
### Added
- `PesPacket::parse_unit` — the lenient entry for a PES unit that may end before its declared `PES_packet_length` (a transport-stream join), returning the packet plus a `Truncation { declared, available }` (or `None` when complete). `PesPacket::parse` stays strict. `Truncation` is exported (#2746).
- `PesHeader::flag_bytes`, `PesHeader::serialize_optional_fields` and a public `PesHeader::optional_len`: the one implementation of the PES optional-header bytes (flag bytes, PTS/DTS, ESCR, ES_rate, trick mode, copy info, CRC, extension, stuffing), so a crate that frames its own PES payload (e.g. `st291`'s ANC PES) can build on this codec instead of re-implementing the timestamp coding (#2762). `PesPacket::serialize_into` now calls them; its output is unchanged (every round-trip test stays byte-identical).
- `StreamId::unbounded_length_allowed` — whether the unbounded `0` form may be written for that stream (video).
### Changed
- The test helpers that walk real captures (`fixture_pes.rs`, `dvb-subtitle`'s `support::data_fields`) skip a unit whose declared `PES_packet_length` runs past the captured bytes instead of asserting it parses: a capture that joins mid-PES (the committed `m6-single.ts`) carries such units, and the parser now reports them (#2746).
- BREAKING: `PesPacket` no longer has a `pes_packet_length` field. `serialize_into` derives `PES_packet_length` from the content, writes `0` (unbounded) only for video and only when the content passes the 16-bit ceiling, and returns `Error::FieldOverflow` for an audio or special-stream packet that cannot be bounded (#2746).
- BREAKING: `PesPacket` is `#[non_exhaustive]`; build one with the new `PesPacket::new(stream_id, payload)` and set `header` on the result (#2746).
- BREAKING: `Pts`/`Dts` now hold the validated `broadcast_common::clock33::Clock33` rather than an unchecked `u64`. Construct with `Pts::try_new(ticks)` (or `Dts::try_new`), or `From<Clock33>`; the field is private, read it with `ticks()`. An out-of-range 33-bit value is rejected instead of silently wrapping modulo 2^33 (#2747).
- BREAKING: `PesHeader::scrambling_control` is now the `ScramblingControl` enum (2-bit, with a `Reserved(u8)` arm) instead of a raw `u8`; `PesHeader::es_rate` is now `EsRate` (a checked 22-bit newtype) instead of `u32`; `Escr::to_field_bytes` returns `Result` (rejects a base wider than 33 bits, an extension wider than 9 bits, or reserved wider than 2 bits); `Escr::from_27mhz` returns `Result` and `Escr::to_clock27` reports an extension off the clock; `TrickMode::to_byte` returns `Result` (rejects an over-width sub-field); `program_packet_sequence_counter`, `ES_rate` marker bits and `additional_copy_info` are range-checked instead of masked (#2747).

## [0.8.0] - 2026-11-14
### Added
- `PusiAccumulator::len`/`is_empty`/`is_started` accessors; `PesAssembler` mirrors them.
- `Error::BadMarker(&'static str)` for a wrong ESCR marker bit, `P-STD_buffer` `'01'` prefix or `program_packet_sequence_counter` marker bit (#1945).

### Fixed
- `PesPacket::parse` validates the ESCR, `P-STD_buffer` and `program_packet_sequence_counter` marker/prefix bits instead of accepting them and silently rewriting them on serialize (#1945).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.7.0] - 2026-11-07
### Fixed
- Serializers report a too-small output buffer as the new `Error::OutputBufferTooSmall { need, have }` (with `From<broadcast_common::len::OutputBufferTooSmall>`) instead of the input-side `Error::BufferTooShort` (c6 C6-02).
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
- `broadcast_common::Parse` / `Serialize` implemented for the crate's wire types, delegating to the existing inherent methods (which stay); each type is round-trip tested through the traits (c6 C6-06).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall` now wrap `broadcast_common::error` types (tuple variants); `BadStartCode(u32)` is replaced by `InvalidSync(broadcast_common::error::InvalidSync)`. The hand-written `From` impls are gone; error values are otherwise unchanged, messages follow the common wording.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.6.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed
- Serialize: `PES_extension` `reserved_bits` was masked silently (`& MASK`), so an over-range hand-set value was written as a different value; it is now a checked `broadcast_common::len::fit_mask` returning `FieldOverflow` (the #1129/#1197 class, found by the extended `serialize_mask_guard` of adversarial review #1268).

### Added (#1224)
- `StreamId::EXTENDED_STREAM_ID` (0xFD), `STREAM_ID_EXTENSION_AVS3_VIDEO` (0x41) and `STREAM_ID_EXTENSION_AVS3_AUDIO` (0b100_1111) (ETSI TS 101 154 V2.10.1 section 4.1.8; T/AI 109.7 clause 8.1.2), `PesExtensionField::stream_id_extension()` accessor, and `PesExtensionField` is now re-exported.

### Changed
- Internal: the 5-byte marker-bit PTS/DTS/`DTS_next_AU` field is encoded/decoded by `broadcast_common::clock33::{pack_marked, pack_marked_with, unpack_marked}` instead of a local copy (each crate keeps its own prefix / marker validation and error variants); no behaviour change (#1208).

### Changed
- Internal: the 27 MHz PCR constants / modular delta / `base * 300 + extension` arithmetic now come from `broadcast_common::clock33` (`PCR_HZ`, `PCR_WRAP_27MHZ`, `pcr_forward_distance`, `pcr_from_parts`, `pcr_split`) instead of a local copy; no behaviour change (#1206).

### Fixed

- **`P-STD_buffer_size` over 13 bits is rejected (#1129)** instead of being masked with `& 0x1F`; `PesExtension::serialize_into` returns `Error::FieldOverflow`.

### Changed
- ESCR field encoding uses named marker/mask constants (no behaviour change; audit r01-W15 residue).

### Changed (BREAKING, review of the dvb-si tables/core batch)
- Three more header bits that parse accepted and serialize silently rewrote are now typed and preserved (parse tolerant, serialize preserves, hand-built default = spec value):
  - **BREAKING:** `PesHeader::additional_copy_info` is `Option<AdditionalCopyInfo>` (new, `#[non_exhaustive]`: `info` 7 bits + `marker` bit, `AdditionalCopyInfo::new(info)` sets the spec marker `1`) instead of `Option<u8>`; `...80 04 01 0A` used to come back as `0x8A`.
  - **BREAKING:** `Escr` gains `reserved: u8` - the leading `reserved(2)` of the ESCR field (spec `0b11`, set by `Escr::from_27mhz`; `04...` used to come back as `C4...`).
  - **BREAKING:** `TrickMode::FreezeFrame` gains `reserved: u8` - the 3 `reserved` bits after `field_id` (Table 2-24; `...52` used to come back as `0x50`). The constructed value is now the spec-convention `FREEZE_FRAME_RESERVED_VALUE` (`0b111`, newly exported), where the old serializer wrote `000`. Migration: `TrickMode::FreezeFrame { field_id, reserved: FREEZE_FRAME_RESERVED_VALUE }`.
- Tests: the "committed corpus" canaries (`no_committed_fixture_has_nonff_stuffing_or_111_reserved`, and `mpeg-ts`'s `every_committed_ts_adaptation_field_round_trips`) walked the whole workspace tree and skipped the private checkout by the directory NAME `private`, so a CI checkout at `private-fixtures/` was scanned as "committed" and tripped the canaries on real TSDuck data. They now skip it by identity (`test_fixtures::is_private_checkout`), and the real data is covered by positive pinned-count tests (`real_tsduck_test_002_pes_header_counts_are_pinned`, `real_tsduck_adaptation_field_extension_counts_are_pinned`).

### Changed (breaking, umbrella #1139 T11 / audit r01-W2)
- `PesHeader::header_stuffing_len: usize` is replaced by
  `PesHeader::header_stuffing: &'a [u8]` (the stuffing bytes verbatim; use `&[]`
  for none), so non-`0xFF` stuffing is no longer rewritten to `0xFF`.
  Migration: `header_stuffing_len: n` -> `header_stuffing: &[0xFF; n]`.
- `PesExtension` gains `reserved_bits` (the 3 `reserved` bits of the extension
  flags byte, ISO/IEC 13818-1 Table 2-21), preserved on parse and written back
  (previously always written as `000`). It is now `#[non_exhaustive]` with
  `PesExtension::new()` / `Default` (spec-convention `0b111`).

- `PesHeader` gains `es_rate_marker_bits` (the two `ES_rate` marker bits; a real
  stream, TSDuck `test-002.ts`, has a `0` leading marker the writer used to
  force to `1`) and `PesHeader::new()` / `Default`.
- `PesPacket::parse` now rejects (new `Error::BadHeaderMarker`) a header whose
  first flag byte is not `'10'` (Table 2-21; MPEG-1 PES or damage was silently
  misparsed), and rejects a `PES_header_data_length` that does not fit inside a
  bounded `PES_packet_length` (it re-serialized beyond the declared length).

### Added
- `tests/pes_header_roundtrip_exhaustive.rs`: every PES packet reassembled from
  every committed `.ts` fixture re-serializes byte-exactly; real evidence for
  header stuffing (`pes-pts-dts-stuffing.ts`) and for `reserved == 0b000`
  (`dirac-vc2-extended-stream-id.ts`); spec-built vectors for non-`0xFF`
  stuffing and all 8 reserved values.

## [0.5.0] - 2026-10-05
### Changed (breaking)
- `PesExtension::pes_extension_field` is now `Option<PesExtensionField<'a>>`
  instead of `Option<&'a [u8]>` (#1052): `PesExtensionField` types the
  `stream_id_extension_flag`(1)+7-bit byte per ISO/IEC 13818-1 §2.4.3.7,
  Table 2-21, instead of leaving it as an opaque slice.

### Changed
- `PesAssembler` is now a thin wrapper over `broadcast_common::pusi::PusiAccumulator` (shared with `mpeg-ts`'s `PusiReassembler`; audit r01-W13, #1074). New `PesAssembler::with_max_unit_size`.
- Requires `broadcast-common` 9.4 (`broadcast_common::len`). A new
  `Error::FieldOverflow` variant is added.

### Fixed
- `PesAssembler` buffered a PES without bound when no further PUSI arrived (legal for `PES_packet_length == 0` video), so a hostile or broken stream could exhaust memory. Each PES is now capped at 16 MiB by default; an oversized PES is discarded and reassembly resumes at the next PUSI (audit r01-W13, #1074).
- `PesExtension`'s `PES_extension_field_length` was parsed and serialized as
  a plain 8-bit length; Table 2-21 has `marker_bit(1) +
  PES_extension_field_length(7)`, so every conformant
  `PES_extension_flag_2 == 1` packet (in practice, every `stream_id == 0xFD`
  "extended_stream_id" PES) failed to parse with `BufferTooShort` (#1052).
  Verified against an `ffmpeg` `vc2` (Dirac)-in-TS fixture, one of the few
  codecs that produces a real `0xFD` extended-stream-id PES — see
  `mpeg-pes/tests/fixture_pes_extension.rs`.
- `PesExtension::serialize_into` wrote `pack_field_length` and
  `PES_extension_field_length` with unchecked `as u8` casts, wrapping to a
  short length for data over 255 bytes while the full data was still copied
  after it (#1129). Unreachable via the public `PesPacket` API today (a
  pre-existing `PesHeader::optional_len` check already rejects the same
  oversized case first), fixed as defense-in-depth for the same reason
  `scte35-splice`'s `write_header` was.

## [0.4.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Changed (Breaking)
- `TrickMode` (`packet`) now carries `#[non_exhaustive]` (issue #806's
  non_exhaustive drift-guard audit: every other public enum in the workspace
  already did). A downstream `match` on `TrickMode` now needs a wildcard arm.

### Added
- `tests/label_coverage.rs` + `tests/non_exhaustive_coverage.rs` drift guards
  (issue #806).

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

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.3] — 2026-07-01
### Added
- `examples/build_pes_header.rs` — walk-through demonstrating the build/edit
  API: construct a PES header from typed fields (PTS+DTS, ESCR, DSM trick
  mode), serialize, re-parse, and verify round-trip.
- `PesHeader::header_stuffing_len: usize` — number of trailing `0xFF` stuffing
  bytes inside the `PES_header_data_length` region, after the typed optional
  fields (ISO/IEC 13818-1 §2.4.3.7). Captured on parse and re-emitted on
  serialize so a stuffed PES header round-trips **byte-identical**. Construct
  with `header_stuffing_len: 0` for no stuffing.
- `PesHeader` is now `#[non_exhaustive]` (matching the workspace convention), so
  future optional fields are additive.
- `Escr` — 33-bit base (90 kHz) + 9-bit extension (27 MHz) ESCR type with
  `from_27mhz`, `as_27mhz`, `from_field_bytes`, `to_field_bytes`
  (ISO/IEC 13818-1 §2.4.3.7, Table 2-21).
- `TrickMode` — fully typed enum for `DSM_trick_mode_flag` (§2.4.3.8, Table 2-24):
  `FastForward`, `SlowMotion`, `FreezeFrame`, `FastReverse`, `SlowReverse`,
  `Reserved`; `from_byte` / `to_byte`.
- `PesExtension` — typed `PES_extension_flag` sub-structure with
  `pes_private_data` (16 bytes), `pack_header`, `program_packet_sequence_counter`
  (`ProgramPacketSequenceCounter`), `p_std_buffer` (`PStdBuffer`), and
  `pes_extension_field`.
- `PesHeader` — replaced the raw `optional_fields: &[u8]` blob with fully typed
  fields: `escr`, `es_rate` (22-bit), `dsm_trick_mode`, `additional_copy_info`
  (7-bit), `pes_crc`, `pes_extension`. PTS/DTS retained.
- `Pts::from_field_bytes`, `Pts::from_field_bytes_with_dts`, `Dts::from_field_bytes`
  — parse direction for the PTS/DTS 5-byte wire fields.
- All new types are symmetric: `parse` + `serialize_into` with round-trip tests.

### Changed
- `PesHeader::optional_fields` removed — replaced by fully typed sub-fields
  (`escr`, `es_rate`, `dsm_trick_mode`, `additional_copy_info`, `pes_crc`,
  `pes_extension`). Breaking change; struct is now `#[non_exhaustive]`.

### Fixed
- `PesPacket::serialize_into` now reproduces the `PES_header_data_length`
  `0xFF` stuffing instead of dropping it (and writes the original
  `PES_header_data_length`), so parse → serialize is byte-identical for real
  broadcast PES headers. Verified on a `test-001.ts`-derived fixture (PTS+DTS and
  PTS-only headers, each with stuffing) round-tripping byte-for-byte.

### Added
- `Escr` — 33-bit base (90 kHz) + 9-bit extension (27 MHz) ESCR type with
  `from_27mhz`, `as_27mhz`, `from_field_bytes`, `to_field_bytes`
  (ISO/IEC 13818-1 §2.4.3.7, Table 2-21).
- `TrickMode` — fully typed enum for `DSM_trick_mode_flag` (§2.4.3.8, Table 2-24):
  `FastForward`, `SlowMotion`, `FreezeFrame`, `FastReverse`, `SlowReverse`,
  `Reserved`; `from_byte` / `to_byte`.
- `PesExtension` — typed `PES_extension_flag` sub-structure with
  `pes_private_data` (16 bytes), `pack_header`, `program_packet_sequence_counter`
  (`ProgramPacketSequenceCounter`), `p_std_buffer` (`PStdBuffer`), and
  `pes_extension_field`.
- `PesHeader` — replaced the raw `optional_fields: &[u8]` blob with fully typed
  fields: `escr`, `es_rate` (22-bit), `dsm_trick_mode`, `additional_copy_info`
  (7-bit), `pes_crc`, `pes_extension`. PTS/DTS retained.
- `Pts::from_field_bytes`, `Pts::from_field_bytes_with_dts`, `Dts::from_field_bytes`
  — parse direction for the PTS/DTS 5-byte wire fields.
- All new types are symmetric: `parse` + `serialize_into` with round-trip tests.

### Changed
- `PesHeader::optional_fields` removed — replaced by fully typed sub-fields
  (`escr`, `es_rate`, `dsm_trick_mode`, `additional_copy_info`, `pes_crc`,
  `pes_extension`). Breaking change; struct is now `#[non_exhaustive]`.

## [0.1.2] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.1.1] — 2026-06-19

Crate renamed from `dvb-pes` to `mpeg-pes` at this version; code unchanged.
Also published under the old name as `dvb-pes` 0.1.1.

### Added
- `examples/`: `parse_pes_packet` (parse one PES packet from bytes) and
  `extract_pts` (depacketize a capture, reassemble PES, report the PTS timeline).

## [0.1.0] — 2026-06-18 (as `dvb-pes`; never published as `mpeg-pes`)

### Added
- Initial release. PES (Packetized Elementary Stream) depacketization per
  ISO/IEC 13818-1 (Rec. ITU-T H.222.0) §2.4.3.6 / §2.4.3.7:
  - `PesPacket` / `PesHeader` — PES packet header parse + symmetric serialize,
    incl. unbounded video (`PES_packet_length = 0`) and the special `stream_id`s
    that carry no optional header.
  - `Pts` / `Dts` — 33-bit, 90 kHz timestamps with marker-bit-aware decode/encode.
  - `StreamId` — `stream_id` newtype with `has_optional_header()` / `is_audio()` /
    `is_video()`.
  - `PesAssembler` — per-PID PES reassembly from TS payloads, PUSI-driven.
  - `#![no_std]` + `alloc`; depends only on `dvb-common`; `serde` feature.
