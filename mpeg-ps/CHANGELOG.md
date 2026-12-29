# Changelog

All notable changes to `mpeg-ps` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.12.3] - 2026-12-29
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.12.2] - 2026-12-19

### Changed
- Dependency/epoch bump only (follows mpeg-pes, mpeg-ts); no functional change.

## [0.12.1] - 2026-12-17
### Changed

- Pack-start resync and unbounded-PES boundary search use one SIMD-backed byte-pattern scan instead of two hand-written four-byte window loops (1 MiB PES scan: 839 µs → 115 µs, −83%; same events and damage reports).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

## [0.12.0] - 2026-12-08
### Changed

- Technically breaking: `PsLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## [0.11.1] - 2026-12-05

### Added

- `PsLimits::for_profile` sizes the held-PES bound by `broadcast_core::Profile`, with the 16-bit `PES_packet_length` maximum in every profile; `with_max_pes_bytes` replaces it (#4766).

### Changed

- `PsLimits::for_profile` uses the one named `PES_CAP` value, `MAX_PES_BYTES`, instead of four identical per-profile constants (behaviour unchanged) (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.11.0] - 2026-12-04
### Breaking

- `ProgramStreamMap` has two more public fields, `reserved_flag` and `reserved_bits` (#4620).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `PACKET_START_CODE_PREFIX` is no longer re-exported from `mpeg-pes`: import it from there.
- `PsLimits` is a plain literal struct: `PsLimits::new`, `Default` and `with_max_pes_bytes` are deleted and `#[non_exhaustive]` is dropped. The caller states `max_pes_bytes`; `MAX_PES_BYTES` (the `6 + 65535` a 16-bit `PES_packet_length` can describe, ISO/IEC 13818-1 §2.4.3.7) is exported at the crate root for a caller that wants the protocol maximum (#4489).
- `mpeg_ps::descriptor_loop` (`DescriptorLoop`, `DescriptorEntry`, `DescriptorEntryIter`, `DESCRIPTOR_HEADER_LEN`) moved to `mpeg_ts::descriptor_loop::RawDescriptorLoop` and friends, which `ProgramStreamMap::program_stream_info` and `EsMapEntry::descriptors` now use; `mpeg-ps` depends on `mpeg-ts`. `Error::DescriptorHeaderTruncated` and `DescriptorBodyTruncated` are replaced by `Error::Descriptor(mpeg_ts::Error)` carrying the same `mpeg_ts::Error` variants (#4238).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `mpeg_ps::private_stream` (`PrivateStream1Header`, `SubstreamId`, `LpcmParameters`, `LpcmQuantization`, `LpcmSampleFrequency`, `LpcmDynamicRange`): the DVD-Video `private_stream_1` substream header (substream id, frame-header count, first-access-unit pointer, and the three LPCM parameter bytes), with `Parse`/`Serialize`, byte-exact round-trip on real AC-3, DTS and LPCM files and a fuzz target. De facto layout, recorded with its sources in the private repo (#4421).
- `mpeg_ps::scan::PsScanner` (re-exported as `mpeg_ps::{PsScanner, PsEvent, PsLimits}`):
  a sans-IO pack/PES scanner that is fed the stream in pieces and yields one
  structural unit at a time (`Pack`, `SystemHeader`, `ProgramStreamMap`, a
  complete `Pes` packet, `Resync { skipped }`, `End`). It holds at most one
  incomplete unit, reuses the crate's existing parsers, bounds a PES by
  `PsLimits::max_pes_bytes` (default `MAX_PES_BYTES`, the `6 + 65535` a 16-bit
  `PES_packet_length` can describe; over it is `Error::PesTooLarge`), and
  resynchronises on the next `pack_start_code` after damage instead of
  abandoning the stream. The whole-buffer `program_stream::scan_packs` stays
  for callers that already hold the input.

### Changed

- The CRC-32 trailer is written and checked through `broadcast_common::crc32_mpeg2::{seal, verify, verify_trailer}`; the local copies are gone, with no change in behaviour (#4408).

### Fixed

- `PsScanner::poll` resumes its search for the next `pack_start_code` where the last poll stopped instead of rescanning a held PES from its start on every poll; a byte-at-a-time feed of a 60 kB PES examined 1.8 x 10^9 bytes and now examines about four per byte (#4708).
- `ProgramStreamMap::serialize_into` refuses a `stream_id_extension` wider than its 7 bits (it was masked) and refuses an entry whose extension form is not the one parse reads: the extension is present exactly when `elementary_stream_id` is `0xFD` and `single_extension_stream_flag` is 0, so a map that would not read back equal is no longer written (#4640).
- `ProgramStreamMap` writes back the carried `pseudo_descriptor_length`, and keeps the flags `reserved` bit and the 7 `reserved` bits before the marker in the new public fields `reserved_flag` and `reserved_bits` (a literal needs both, `Default::default()` is the spec fill), so a PSM re-serializes byte-identically (#4620).
- The SCR packer no longer masks: `encode_scr_field` range-checks both fields and is the only way to pack one (#4624).
- A `PES_packet_length` that runs past the buffered bytes and past a
  `pack_start_code` in them is now treated as a truncated unit and
  resynchronised from its own first byte, instead of waiting for bytes that
  never arrive and swallowing the rest of the pack (and the tail after it).

## [0.10.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `mpeg-pes` 0.9 -> 0.10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the PES packets it yields are `mpeg-pes` 0.10 ones.

### Tests
- Pin the system header field/flag bit positions and every marker bit, the PSM flags, pseudo-descriptor marker and extension-entry offsets, whole-`Pack` sizing with a system header + PSM + several PES packets, the descriptor-loop boundary cases and `Scr::seconds`/`BadScrPrefix` payloads (#3175, #3176, #3177, #3178).

## [0.9.0] - 2026-11-15
### Changed
- BREAKING: `ProgramStreamMap::program_stream_info` and `EsMapEntry::descriptors` are `DescriptorLoop` (new module `mpeg_ps::descriptor_loop`) instead of `&[u8]`. The loop wraps the wire bytes verbatim (`raw()`), walks the TLV structure with `entries()` (`DescriptorEntry { tag, body }`, a truncated entry reported as `Error::DescriptorHeaderTruncated`/`DescriptorBodyTruncated` rather than silently dropped), and decodes every entry through the caller's own parser with `parse_with` (mpeg-ps keeps no `dvb-si` dependency: `dvb-si` is above `mpeg-ts`, which is above this crate, so the caller names its decoder). A caller no longer hand-builds the `descriptor()` bytes to read them. Wire bytes are unchanged. Migration: `&psm.program_stream_info[..]` -> `psm.program_stream_info.raw()`, `EsMapEntry { descriptors: &bytes, .. }` -> `EsMapEntry { descriptors: DescriptorLoop::new(&bytes), .. }` (#2770).
- BREAKING: `program_stream_map::PACKET_START_CODE_PREFIX` (the module-local `u32` form) is private; the single public definition is `mpeg_pes::PACKET_START_CODE_PREFIX` (the `[u8; 3]` re-exported from `mpeg-pes`). The two used to be two different types under one name (#2774).
### Fixed
- The pack walker advances past a Program Stream Map by its wire length (`6 + program_stream_map_length`, ISO/IEC 13818-1 Table 2-41) instead of the re-serialized length of the parsed struct, which is shorter whenever the ES loop carries bytes no entry claims; every later pack of such a stream used to be lost (#2743).
- BREAKING: `ProgramStreamMap::parse` rejects a PSM whose elementary-stream entries do not cover the declared `elementary_stream_map_length` with the new `Error::ElementaryStreamMapTrailingBytes { declared, parsed }`, instead of silently dropping the remainder (#2743).
- `Pack` implements `Serialize` (the pack header, then the system header, the PSM and the PES packets `parse_pack` accepts), so every parsed pack round-trips byte-exactly (#2744).
### Changed
- `PackHeader::serialize_into` rejects a zero `program_mux_rate` with `Error::ZeroMuxRate`, which `parse` already refuses, instead of writing a header that cannot be read back (#2744).
- `ProgramStreamMap::parse` enforces the 1018-byte `program_stream_map_length` ceiling the serializer already enforces, so every accepted PSM can be written back (#2744).
- BREAKING: `EsMapEntry` gains `pseudo_descriptor_tag` and `pseudo_descriptor_length` (both `Option<u8>`; `None` means "write the spec value" `0x01`/1). The parser keeps the two fields instead of discarding them and the serializer writes them back, so a non-conforming stream round-trips; a rebuilt entry whose descriptors do not cover a non-spec `pseudo_descriptor_length` is refused rather than misframed (#2744). The spec values are ISO/IEC 13818-1 §2.5.4.2.
- BREAKING: `program_stream::parse_all_packs` is removed; `program_stream::scan_packs` is the one walker (it keeps every pack that parsed and reports each skipped span with its error, where `parse_all_packs` discarded every good pack on the first failure). `pack_offsets`-style strict walking stays available as `parse_pack` in a loop (#2745).
- BREAKING: `Pack`, `PackScan` and `SkippedRegion` are `#[non_exhaustive]` (#2745).
- The `serde` feature enables `broadcast-common/serde`, so the clock value the SCR is built on serializes.
### Added
- `Scr::from_clock27(Clock27)` (construct from the validated clock value) and `Scr::to_clock27()` (the checked view). Parsing stays lossless: a real pack header whose 9-bit SCR extension is 300..=511 keeps the parts as read and re-serializes byte-identically, and `to_clock27` reports it as `ClockOutOfRange` rather than making the pack header unparseable (#2656).

## [0.8.0] - 2026-11-14
### Fixed
- `ProgramStreamMap` parse and serialize now count `CRC_32` in `program_stream_map_length` as ISO/IEC 13818-1 Table 2-41 requires; before, any real PSM failed to parse (`MapLengthOverflow`, or a `CrcMismatch` that lost the whole pack) and serialize wrote a length 4 short (#1942).
- The `PackHeader` and `SystemHeader` output-buffer pre-checks used the parse-side `need_in`; a too-small output buffer now reports `Error::OutputBufferTooSmall` as intended instead of `Error::BufferTooShort` (#2269).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `mpeg-pes` 0.7 -> 0.8.

## [0.7.0] - 2026-11-07
### Fixed
- `PackHeader`, `SystemHeader` and `ProgramStreamMap` `serialize_into` returned `Error::BufferTooShort` for a too-small OUTPUT buffer; they now return the new `Error::OutputBufferTooSmall { need, have }` (c3 S1).
### Added
- `Error::OutputBufferTooSmall`.
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidField` now wrap `broadcast_common::error` types (tuple variants); `BadCrc { computed, stored }` is replaced by `CrcMismatch(broadcast_common::error::CrcMismatch)` (`what` = "PSM"). The hand-written `From` impls are gone; messages follow the common wording.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `mpeg-pes` 0.6 -> 0.7. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.6.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `mpeg-pes` 0.5 -> 0.6). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed
- Serialize: `SystemHeader` `rate_bound` (22 bit), `audio_bound` (6), `video_bound` (5), `P-STD_buffer_size_bound` (13), `stream_id_extension` (7) and the pack-header SCR `base` (33) / `extension` (9) were masked silently; each is now a checked `fit_bits` returning `FieldOverflow`.
- Serialize -> parse is now the identity for the stream loop (Table 2-40, `nextbits() == '1'`): a `stream_id` without its MSB, `0xB7` without / a non-`0xB7` with a `stream_id_extension`, and a `trailing_reserved` whose first byte has the MSB set (re-read as a stream-bound entry) are rejected with the new `Error::InvalidField` instead of serializing to bytes that parse back differently (#1119 review).
- Serialize: `SystemHeader` `reserved_bits` was masked silently (`& MASK`), so an over-range hand-set value was written as a different value; it is now a checked `broadcast_common::len::fit_mask` returning `FieldOverflow` (the #1129/#1197 class, found by the extended `serialize_mask_guard` of adversarial review #1268).

### Changed
- Internal: the 27 MHz PCR constants / modular delta / `base * 300 + extension` arithmetic now come from `broadcast_common::clock33` (`PCR_HZ`, `PCR_WRAP_27MHZ`, `pcr_forward_distance`, `pcr_from_parts`, `pcr_split`) instead of a local copy; no behaviour change (#1206).
### Changed (breaking)
- `SystemHeader` gains `trailing_reserved: Vec<u8>`: bytes `header_length` declares after the stream-bound loop are preserved and re-serialized (previously dropped, shrinking `header_length`) (audit r14-MPS-W8, #1119).

## [0.5.0] - 2026-10-05
### Changed

- `PACKET_START_CODE_PREFIX` is now re-exported from `mpeg-pes` (same path and value) and `program_stream` no longer carries a private copy (#1141).
- Requires `broadcast-common` 9.4 (`broadcast_common::len`). A new
  `Error::FieldOverflow` variant is added.

### Added
- `program_stream::scan_packs` + `PackScan`/`SkippedRegion`: walks a Program
  Stream like `parse_all_packs` but, after a pack that fails to parse,
  records the failed span and error and resynchronises on the next
  `pack_start_code` instead of abandoning the stream (audit r14-MPS-W3, #1119).
  The byte search is confined to this recovery path; well-formed streams are
  still walked by `PES_packet_length`.

### Changed (breaking)
- `PackHeader::serialize_into` and `ProgramStreamMap::serialize_into` now
  reject out-of-range fields (`stuffing_length` > 7, `program_mux_rate` over
  22 bits, `reserved` over 5 bits, PSM `version` over 5 bits) with an `Err`
  instead of silently masking them, which framed `serialized_len()` and the
  written bytes inconsistently (#1129, release audit).
- `SystemHeader` gains `reserved_bits: u8` (the 7 `reserved_bits` after
  `packet_rate_restriction_flag`, Table 2-40), preserved on parse and written
  back instead of a hard-coded `0x7F`, so a header with other reserved bits
  round-trips byte-identically (audit r14-MPS-W8, #1119). Trailing reserved
  bytes after the stream-bound loop (declared by `header_length`) are still
  skipped by the pack walker but not carried on `SystemHeader`.
- `Pack` gains a new field, `psm: Option<ProgramStreamMap<'a>>`. A Program
  Stream Map packet (`stream_id 0xBC`) is now parsed via
  `ProgramStreamMap::parse` and surfaced here instead of being handed to
  `mpeg_pes::PesPacket::parse` and returned as an opaque, un-mapped PES
  packet in `pes_packets` (#1119).
- `program_stream::parse_pack`/`parse_all_packs` no longer pre-scan the
  whole pack buffer for the next `pack_start_code`/`program_end_code`
  (`find_next_boundary` is removed); a boundary is now only ever checked
  right after a previously-consumed *whole* PES packet. A stray
  `000001BA`/`000001B9` inside a real PES payload (start-code emulation, not
  free of it in AC-3/LPCM/DVD-subpicture `private_stream_1` streams) no
  longer truncates the pack early (#1119 W3). Resync-on-parse-error after a
  genuinely corrupt PES packet is provided separately by the new
  `program_stream::scan_packs` (see Added).
- New `Error::Mpeg1NotSupported` and `Error::StuffingLengthMismatch`
  variants (both non-breaking on their own since `Error` is
  `#[non_exhaustive]`, listed here alongside the `Pack` field change).

### Fixed
- `ProgramStreamMap::serialize_into` wrote the elementary-stream loop through
  a per-entry owned copy of every descriptor slice and a second intermediate
  buffer; it now writes straight into the output, and the dead
  `PSM_START_CODE`/`HEADER_LEN` `#[allow(dead_code)]` constants and the
  `OwnedEsMapEntry` type are gone; layout literals are named constants
  (audit r14-MPS-O1, #1119).
- Removed stream-of-consciousness scratch comments from
  `SystemHeader::parse` and corrected two wrong bit-width notes in them.
- `SystemHeader::parse` masked `video_bound` (byte 4 bits `[4:0]`, Table
  2-40) to 4 bits (`& 0x0F`) instead of 5 (`& 0x1F`); serialize already used
  the correct mask, so `video_bound` in `16..=31` round-tripped to
  `video_bound - 16` (#1119 W1).
- `program_stream::parse_pack` positioned PES data at the system header's
  *re-serialized* length instead of its wire `header_length` (Table 2-40);
  a conformant `header_length` declaring trailing reserved padding past the
  stream-bound loop made PES parsing start early, inside the system header,
  and fail (#1119 W2).
- A pack header carrying the ISO/IEC 11172-1 (MPEG-1) `'0010'` pack prefix
  (a different, unimplemented 12-byte layout) was reported with the same
  `BadScrPrefix` as genuine corruption, despite this crate's docs claiming
  "MPEG-1/2" support. Now reported distinctly as `Error::Mpeg1NotSupported`,
  and the crate-root doc corrected to MPEG-2-only (#1119 W4).
- `ProgramStreamMap::serialize_into` wrote the flags byte's reserved bit
  (bit 5) as `0` and the following reserved+marker byte as `0x7F | 0x01`
  (`0x7F`, a no-op — `0x01` was already set) instead of the conventional
  `1`s/`0xFF`; a real capture with these bits set did not round-trip
  byte-identically (#1119 W8).
- `PackHeader::serialize_into` always wrote stuffing bytes as `0xFF`, even
  though `parse` already captures the actual bytes present in
  `self.stuffing` (`stuffing_byte` is spec-fixed `0xFF`, Table 2-39, but
  `parse` does not reject a non-conformant value) — a non-`0xFF` stuffed
  input did not round-trip byte-identically. Now writes `self.stuffing`
  verbatim, validating it agrees with `stuffing_length` first (#1119 W8).
- `PackHeader` `program_mux_rate` (Table 2-39): parse/serialize assumed a `'01'` marker prefix
  before the 22-bit field, the same layout the SCR field uses — Table 2-39 has no such prefix, so
  every real pack header's `program_mux_rate` was read 5.2x too small (and the two trailing marker
  bits were folded into the value), and every mux_rate this crate serialized emitted a forced bit
  in the marker position and failed re-parse (#1049).
- `ProgramStreamMap`: `elementary_stream_map_length` was read from (and written at) a fixed offset
  immediately after `program_stream_info_length`, before the program descriptor loop — Table 2-41
  places it AFTER that loop. Any conformant PSM with a non-empty program descriptor loop
  misparsed the first descriptor's bytes as the ES map length, and every PSM this crate serialized
  with program descriptors was non-conformant (#1050).
- `ProgramStreamMap::serialize_into`: `pseudo_descriptor_length` was written
  as `1 + descriptors.len() as u8` — the cast happened before the add, so a
  255-byte descriptor overflowed the addition (panicking in debug, wrapping
  in release) instead of being checked (#1129).
- `program_stream_map_length` (spec max 1018, Table 2-41),
  `program_stream_info_length`, `elementary_stream_map_length`, and
  `ES_info_length` were written with unchecked `as u16` casts (#1129).
- `SystemHeader`'s `stream_loop_len` accumulated in `u16`, overflowing
  (debug panic; an out-of-bounds buffer write in release, since
  `serialized_len()` used the same wrapped value the stream loop then wrote
  past) for more than 10 921 caller-constructed bounds. Now accumulated in
  `usize`, with `serialize_into` separately rejecting a total that does not
  fit the 16-bit `header_length` wire field (#1129).

## [0.4.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- `tests/label_coverage.rs` + `tests/non_exhaustive_coverage.rs` drift guards
  (issue #806). No public API or behaviour change.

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

## [0.1.3] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.1.2] — 2026-06-27

### Changed
- Depend on `mpeg-pes` (renamed from `dvb-pes`); no behaviour change.

## [0.1.1] — 2026-06-20

### Fixed

- `program_stream::parse_pack` — integer-underflow panic on adversarial input.
  When a `system_header` is present and `find_next_boundary` returns a
  `pack_start_code`/`program_end_code` offset *before* the system header's
  serialized length, `boundary - pes_start` subtracted with overflow. Now clamps
  via `saturating_sub`. Found by the new cargo-fuzz `mpeg_ps` target; regression
  test embeds the minimized artifact (#277).

## [0.1.0] — 2026-06-19

### Added

- `PackHeader` — parser+serializer for the MPEG-1/2 Program Stream pack header
  (ISO/IEC 13818-1 §2.5.3.3, Table 2-39): `pack_start_code` `0x000001BA`,
  42-bit SCR (33-bit base + 9-bit extension), 22-bit `program_mux_rate`,
  `pack_stuffing_length` + stuffing bytes, and reserved bits with marker
  validation.
- `SystemHeader` — parser+serializer for the optional system header
  (ISO/IEC 13818-1 §2.5.3.5, Table 2-40): `rate_bound`, `audio_bound`/`video_bound`,
  constraint flags, and per-stream P-STD buffer bounds with the
  `stream_id == 0xB7` extension form.
- `ProgramStreamMap` — parser+serializer for the Program Stream Map
  (ISO/IEC 13818-1 §2.5.4, Table 2-41): `map_stream_id` `0xBC`,
  elementary stream descriptor loop with `stream_id_extension` support,
  and CRC-32 (MPEG-2) validation via `dvb_common::crc32_mpeg2`.
- `program_stream::parse_pack` / `parse_all_packs` — pack walker that
  reassembles `PackHeader` → optional `SystemHeader` → PES packets
  (parsed via `dvb-pes`), respecting pack boundaries.
- `Scr` — 42-bit System Clock Reference newtype with `ticks()` and `seconds()`
  accessors (27 MHz units).
- Two runnable examples: `parse_pack_header` (inline bytes) and `walk_ps`
  (real `.mpg` fixture).
- Real-fixture test (`tests/fixture_ps.rs`) over a committed ffmpeg-muxed
  MPEG-2 Program Stream, validating byte-exact round-trip of every
  `PackHeader` and the `SystemHeader`.
- `#![no_std]` + `alloc`; builds with `--no-default-features`.
- `serde` support behind the `serde` feature.
