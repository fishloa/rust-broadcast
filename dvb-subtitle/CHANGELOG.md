# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.2] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` and the code conversions of these enums are now `const fn`.

## [0.11.1] - 2026-12-19

EN 300 743 V1.6.1 correctness: one refuse-or-report policy, typed options for
gated fields, exact CLUT colour and conformance reporting, and a decoder.

### Changed

- Technically breaking: `RegionObjectEntry::character_pixel_codes: Option<CharacterPixelCodes>` replaces `foreground_pixel_code`/`background_pixel_code`: use `entry.character_pixel_codes.map(|c| c.foreground)` or match on `Some(CharacterPixelCodes { foreground, background })`; the serializer refuses a mismatch with `object_type` as `Error::presence_mismatch("character_pixel_codes")`.
- Technically breaking: `Error::PresenceMismatch { what }` replaces `Error::SubregionPositionMismatch`: match `Error::PresenceMismatch { .. }` or compare with `Error::presence_mismatch("subregion position")`.
- Technically breaking: `DisplayDefinitionSegment::window: Option<DisplayWindow>` replaces `display_window_flag` and the four window `Option<u16>` fields: test `window.is_some()` for the flag and read `window.unwrap().horizontal_position_minimum` (etc.).
- Technically breaking: `Subregion::position: Option<SubregionPosition>` replaces `subregion_horizontal_position`/`subregion_width`: read `position.map(|p| p.horizontal_position)`; the serializer requires `position.is_some() == (subregions.len() > 1)`.
- Technically breaking: `PixelDataSubBlock` fields are private: build with `PixelDataSubBlock::new(data_type, data)` (refuses a length its `data_type` does not define, `Error::SubBlockLength`) and read `data_type()`/`data()`; `PixelRunIter::reserved_runs()` counts 8-bit coloured runs shorter than 3 (Table 26).
- Technically breaking: `ClutParameters` fields are typed: compare `colour_component_type` with `ColourComponentType`, `output_bit_depth` with `OutputBitDepth`, `dynamic_range_and_colour_gamut` with `DynamicRangeAndColourGamut` (renamed from `DynamicRangeColourGamut`); a reserved `output_bit_depth` is refused (`Error::InvalidValue`).
- Technically breaking: `SegmentType` (Table 7) is the typed `segment_type`, returned by `AnySegment::segment_type()`: match on `SegmentType::PageComposition` etc. instead of raw bytes; `PageState::Acquisition` is renamed `PageState::AcquisitionPoint` (Table 10), `PageState::from_bits`/`to_bits` are public `const fn`, and `DataType::from_u8`/`to_u8` are the data-type codec.
- Technically breaking: Partial trailing entries and extra bytes are now kept in each segment's `trailing` (new public fields on `PageCompositionSegment`, `RegionCompositionSegment`, `DisparitySignallingSegment`, `AlternativeClutSegment` and `EndOfDisplaySetSegment`, so struct literals need `trailing: vec![]` or `..`); `Error::TrailingEntryBytes` is removed, and `PesDataField::end_of_pes_data_field_marker: Option<u8>` plus `PesDataField::truncated_segment: bool` replace the `Error::BadEndOfPesMarker` refusal.
- Technically breaking: `conformance(&self, out: &mut Vec<broadcast_core::damage::Damage>)` is added on every segment, on `AnySegment` and on `PesDataField`; EN 300 743 shall-rule breaks are reported as `Damage` (`MetadataUninterpreted`) instead of being ignored or refused.

- `ClutEntry::rgba` converts Y/Cr/Cb as ITU-R BT.601 studio range, takes reduced-range components as the most significant bits (left shift, not scaling) and maps `T_value` max + 1 to full transparency (EN 300 743 Table 16).

### Added

- `decoder` module (EN 300 743 §5, §9, §10, `dvb-subtitle/src/decoder/`): `DisplaySetCollector` groups one service's segments (composition and ancillary `page_id`) into display sets — a set completes at the `end_of_display_set_segment` or when a PES carries a different 33-bit PTS (compared through `broadcast_common::clock33::signed_distance`, so a PTS wrap neither merges nor reorders sets); `DisplaySetCollector::push`, `finish`, `pts`, `is_empty`, `take_damage`; `ServicePages`, `DisplaySet<'a>`, and `OwnedDisplaySet` (owns the service's PES data-field bytes and parses its segments on access; nothing is leaked) (#5047).
- Two decoder examples: `decode_display_set` decodes one page of a TS capture's subtitle service (page ids from the PMT subtitling descriptor) and writes it as a PAM `RGB_ALPHA` file; `object_runs` prints the pixel-code runs of one object data segment (#5047).
- `decoder::state::Decoder` — the §5 epoch state machine and renderer: `DecoderLimits` (no `Default`, `#[non_exhaustive]`): `for_profile(Profile)` preset with `with_max_region_bytes`/`with_max_regions`/`with_max_cluts` setters, `Decoder::new(pages, &limits)`, `apply(&OwnedDisplaySet) -> Option<Page>`, `take_damage`; `Page { pts, time_out, display: DisplayGeometry, regions: Vec<PageRegion> }`, `PageRegion { x, y, width, height, rgba }` (straight RGBA8, DDS window offset added). Mode change drops every region, CLUT and pixel buffer; acquisition point acquires an unacquired decoder and otherwise refreshes definitions without changing memory; normal case and no-PCS sets before acquisition produce no page and no damage. Region fill, interlaced fields (bottom length 0 repeats the top), ragged right edges, `non_modifying_colour_flag`, ODS map tables (2-to-4, 2-to-8, 4-to-8) with §10 defaults, §9 reductions, CLUT colours at the region depth, `page_time_out` kept until a PCS redefines it, and progressive objects inflated with `flate2` behind `std` (without `std` reported as damage and omitted). Any CLUT family without a CLUT definition segment renders its §10 defaults (EN 300 743 §10.0, §7.2.4 NOTE 5). A missing region or object, a region past the display, an over-limit region/region count/CLUT count, a character object (Table 35) or a reserved coding method is `Damage` and only that item is omitted. `AnySegment::page_id()` added.
- Default CLUT contents (EN 300 743 §10.1-§10.3, Tables 36-38) as straight RGBA8 computed from each entry's bits: `default_clut_4_rgba`, `default_clut_16_rgba`, `default_clut_256_rgba`, `default_clut_rgba(depth, code)` and the entry counts `CLUT_4_ENTRIES`/`CLUT_16_ENTRIES`/`CLUT_256_ENTRIES` (#5045).
- `ResolvedClut`: one CLUT family's 2-, 4- and 8-bit tables at the §10 defaults, updated by `apply(&ClutDefinitionSegment)` (each entry into the tables its flags name, through `ClutEntry::rgba`), read with `rgba(depth, code)`; an entry no segment defined answers its §10 default, never transparent (#5045).
- Progressive pixel blocks (Table 27): a `compressed_data_block_length` past the segment's end is refused (`Error::BufferTooShort`), bytes after the compressed data are kept in `trailing` for a byte-identical round trip and reported by `conformance()` as `"object_data: trailing bytes after the progressive pixel block, kept verbatim (Table 27)"` (Informational); the serializer writes the length from the slice and refuses an over-u16 slice (`Error::FieldOverflow`) (#5045).
- `ClutDefinitionSegment::rgba(index, depth)` returns the §10 default for an entry the segment does not define (EN 300 743 §10.0, Tables 36-38) instead of black transparent; a defined entry still returns its own colour. An `index` beyond the depth's entry count (4/16/256) addresses no entry and returns `[0, 0, 0, 0]` from `rgba`, `ResolvedClut::rgba`, `ResolvedClut::default_rgba`, `default_clut_rgba` and the `default_clut_*_rgba` functions, never a masked or wrapped entry (#5045).
- `Error::BadStuffingByte` is removed: a non-zero `8_stuff_bits` is now modelled as `Stuffing::Other` and reported by `conformance()`, not refused (#5045).
- Unterminated pixel code strings: a code-string sub-block that reaches the end of its field without its `end_of_string_signal` is parsed best-effort (its runs stay usable), `PixelDataSubBlock::is_unterminated()` says so, and `ObjectDataSegment::conformance()` reports `"object_data: code string has no end_of_string_signal before the end of its field (Tables 22, 24, 26)"` as Degraded; the dead `pos != end` check at the end of `parse_pixel_sub_blocks` is deleted (#5045).
- `InterlacedPixelsData::bottom_repeats_top()` and `bottom_field_sub_blocks()`: a `bottom_field_data_block_length` of 0 means the top field's data is also the bottom field's (EN 300 743 §7.2.5.1); the second returns the bottom field's own sub-blocks when non-zero and the top field's otherwise. Across the loaded fixtures, 13 of 13 interlaced objects have a non-zero bottom length (0 repeat) (#5045).
- The Table 19 `8_stuff_bits` is modelled: `InterlacedPixelsData::stuffing` is a `Stuffing` (`Absent`, `Recommended` for the single `0x00` byte, `Other(bytes)` for anything a legacy encoder wrote, kept verbatim and reported by `conformance()` as before); a non-zero stuffing byte now parses instead of being refused; `InterlacedPixelsData::new(top, bottom)` (and `Stuffing::recommended(field_bytes)`) computes the stuffing from the two block-length sum's parity so `segment_length` is even (#5045).
- Pixel-data encoder (EN 300 743 §7.2.5, Tables 20, 22, 24, 26): `encode_code_string(depth, runs)` writes a 2-, 4- or 8-bit pixel-code string in its shortest legal form with `end_of_string_signal` and zero stuff bits to a byte boundary; `encode_field(depth, lines, map_tables)` builds one field's sub-blocks (map tables first, then per line a code string and `0xF0`); `interlaced_payload(top, bottom)` and `recommended_stuffing_len(field_bytes)` lay out the object data payload with the Table 19 stuffing. Runs longer than one form carries are split; the reserved 8-bit coloured run below 3 is never emitted. A fixture test rebuilds every coding-method-0 object (13 objects, 988 lines) and compares per-line pixels.
- Typed map tables `MapTable2To4`, `MapTable2To8`, `MapTable4To8` and `MapTable` with their §10.4-§10.6 defaults (`default_table()`, Tables 39-41), parsed from and serialised to the Table 20 `data_type` 0x20-0x22 sub-block payloads (`parse_2_to_4`/`parse_2_to_8`/`parse_4_to_8`, `MapTable::from_sub_block`, `Parse`/`Serialize`), and the §9 depth reductions `reduce_4_to_2`, `reduce_8_to_2`, `reduce_8_to_4` (#5045).
- EN 300 743 feature coverage on real captures (#5046): `tests/it/feature_capture.rs` round-trips every segment of the public `tnt-5w-12732v-isi6-10s.ts` (0x0096: DDS, PCS, RCS, CDS, ODS, EDS with 4-bit code strings and interlaced pixels), `france2.ts` (0x008C) and the private subtitle captures byte-exact, segment by segment, with the per-PID segment/sub-block census pinned. No capture in the fixture set carries DSS (0x15), an ACS (0x16), a progressive block, a map table, a 2-bit or an 8-bit code string or a character object; `tests/it/spec_features.rs` covers those from the EN 300 743 tables (§7.2.5 Tables 20-27, §7.2.7 Tables 29-30, §7.2.8 Tables 31-34), each citing the table it is built from. Fuzz targets `subtitle_segment_round_trip` (parse → serialize byte-exact → re-parse) and `subtitle_pixel_string` (encode/decode pixel runs at 2, 4 and 8 bits) added.

## [0.11.0] - 2026-12-04
### Breaking

- A byte-exact round trip needs fields these types dropped: `DisparityShiftUpdateSequence::trailing`, `ObjectDataSegment::reserved`, `ObjectDataPayload::Characters { trailing, .. }` (a pattern needs `..`), `ProgressivePixelBlock::trailing`, `RegionObjectEntry::reserved` and `DisplayDefinitionSegment::trailing` are new public fields, so a struct literal of any of them needs the new field (R12-6, R12-10, R12-12, #4730).
- `traits::SegmentDef` is sealed: it is dispatch plumbing implemented by this crate's own segments only, so an associated item can be added later without breaking an implementor.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `ClutEntry::rgba` / `ClutEntry::applies_to` and `ClutDefinitionSegment::rgba`: a CLUT entry as non-premultiplied RGBA8 (ITU-R BT.601, reduced-range scaling, `Y_value` 0 transparent), moved from the demo (#4240).
- `PixelDepth` (now public) and `PixelDataSubBlock::depth`.

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).

### Fixed

- `disparity_shift_update_sequence`: a `disparity_shift_update_sequence_length` too short for the fixed fields and the `division_period_count` intervals it claims is refused instead of read past (which fabricated regions from the bytes that followed), and bytes the length counts beyond the intervals are kept, so the segment serializes back byte-identically (R12-6, #4730).
- The reserved bit of an object data segment's flags byte and the reserved nibble of a region composition object entry are written back as received (R12-10, #4730).
- Bytes inside `segment_length` after the character codes of an object data segment, after its `compressed_data`, and after the fields of a display definition segment are kept and written back, so `segment_length` survives a round trip (R12-12, #4730).

## [0.10.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `mpeg-pes` 0.9 -> 0.10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Tests
- The 2-, 4- and 8-bit pixel-data run-length decoders are pinned to every code branch of EN 300 743 Tables 22-26 (single pixels, run-of-N in colour 0, runs with a pixel code including the 284/280/127 ceilings), the scanner's exact byte consumption including stuffing bits, the sub-block dispatch with all map-table sizes, and top/bottom field offsets plus stuffing validation (#3223).
- Alternative CLUT 8-/10-bit entries are hand-computed byte vectors with distinct component values, and the disparity signalling segment is byte-anchored with two regions, positioned subregions, page and per-subregion update sequences, negative/positive disparities, the 4-subregion ceiling and the position-mismatch rejection (#3224).
- Region, page, CLUT, display-definition and PES data-field layouts are pinned with distinct field values (compatibility/depth/CLUT ids, 12-bit positions, 3-region page composition with an exact remainder error, full/reduced CLUT entries, the display window, and the PES header/marker boundaries) (#3225).

## [0.9.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common, mpeg-pes); no functional change.

## [0.8.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.7.0] - 2026-11-07
### Fixed
- `PesDataField::parse` returns `Error::BadEndOfPesMarker` when exactly one byte follows the last whole segment and it is not the fixed `0xFF` `end_of_PES_data_field_marker` (EN 300 743 §7.2, Table 3); a field with misframed or truncated segments keeps its remainder verbatim as before (c2 TH3).
- Serializers report a too-small output buffer as the new `Error::OutputBufferTooSmall { need, have }` (with `From<broadcast_common::len::OutputBufferTooSmall>`) instead of the input-side `Error::BufferTooShort` (c6 C6-02).
### Removed
- BREAKING: `Error::UnknownDataType` and `Error::UnknownObjectCodingMethod`: never constructed. Reserved `data_type` and `object_coding_method` values are carried losslessly as `DataType::Reserved` / `ObjectCodingMethod::Reserved`, and EN 300 743 requires no rejection of them.
### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidValue` now wrap `broadcast_common::error` types (tuple variants; `InvalidValue` gains the offending `value`, and the reduced-range CLUT colour check now names the exceeding component); `BadSyncByte(u8)` is replaced by `InvalidSync(broadcast_common::error::InvalidSync)`. Hand-written `From` impls removed.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.6.0] - 2026-10-17
### Documentation
- README and crate-root docs rewritten to the workspace documentation standard: what the crate does and does not do, a standards-supported table (edition, scope, status), feature flags, a doctested quick start, and related crates.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `mpeg-pes` 0.5 -> 0.6). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed (BREAKING, #1202)
- **BREAKING (behavioural):** serializers reject a value wider than its wire bit-field with `Error::FieldOverflow` instead of shifting/masking it into a different valid-looking segment (the #1129 class): the `*_version_number` nibbles, `reserved*` runs, `page_state` / `region_level_of_compatibility` / `region_depth` / `object_coding_method` codes, the 4/2-bit region pixel codes, the alternative-CLUT parameter fields and 8/10-bit entry values, and the disparity-signalling fractional shift / reserved flags. The `Reserved(v)` payload of those code enums is now returned verbatim by `to_bits` (so the serializer's range check can see a wide value) instead of being masked. Guarded by `tests/serialize_mask_guard.rs` (lexical) and `tests/serialize_field_width.rs` (real-capture segments, one field one step over range).
- New `tests/hostility.rs`: real M6 data fields truncated at every length and mutated at every byte never panic.

### Fixed

- **`disparity_shift_update_sequence` `interval_duration` over 24 bits is rejected (#1129)** (was `as u8` of its three bytes, silently dropping the top byte); returns `Error::FieldOverflow`.

### Changed (BREAKING)
- The CamelCase constant re-exports are now SCREAMING_SNAKE: `DataIdentifier`
  -> `DATA_IDENTIFIER`, `EndOfPesMarker` -> `END_OF_PES_MARKER`,
  `SubtitleStreamId` -> `SUBTITLE_STREAM_ID`, `SyncByte` -> `SYNC_BYTE`
  (#1108 DS-O1).
- `ClutDefinitionSegment` serialize now rejects a reduced-range CLUT entry whose
  Y/Cr/Cb/T value is wider than its 6/4/4/2-bit slot, and a `reserved` flags
  value outside bits `[4:1]`, with the new `Error::InvalidValue`; previously the
  value was shifted into its neighbour's bits (#1108 DS-O2).

## [0.5.0] - 2026-10-05
### Changed (breaking)
- **#1108 (DS-W1)**: `AnySegment` gained a `Malformed { segment_type, page_id,
  data, err }` variant, distinct from `Unknown`. `PesDataField::parse` now
  puts a recognised segment_type whose typed parse returned `Err` into
  `Malformed` instead of folding it into the same `Unknown` raw-passthrough
  a genuinely unimplemented segment_type gets — a broken typed parser could
  otherwise hide behind a byte-exact round-trip forever.
- **#1108 (DS-W2)**: every segment type's `parse` now validates `sync_byte
  == 0x0F` (`Error::BadSyncByte`), not just `PesDataField`'s segment loop.
- **#1108 (DS-W3)**: removed redundant stored counts that could diverge from
  the data they describe: `ObjectDataPayload::Characters.number_of_codes`
  and `DisparityShiftUpdateSequence.division_period_count` are now derived
  from the corresponding `Vec`'s length on serialize.
- **#1108 (DS-W3)**: `DisparityRegion`'s subregion count is now validated to
  be 1..=4 (`Error::InvalidSubregionCount`) — Table 29's
  `number_of_subregions_minus_1` is 2 bits, so a count outside that range is
  no longer silently wrapped by `as u8 & 0x03`. Each `Subregion`'s
  `subregion_horizontal_position`/`subregion_width` presence must also now
  agree with the region's subregion count (`Error::SubregionPositionMismatch`),
  since the position fields are present for every subregion or none.
- **#1108 (DS-W5)**: `PixelDataSubBlock::runs()` decodes a 2/4/8-bit
  pixel-data code string (Tables 22-26) into typed `PixelRun`s
  (`pixel_code`/`run_length`), rather than leaving the caller to walk the
  raw RLE bytes itself. `data` is kept as-is alongside it (needed for the
  byte-exact round-trip).
- **#1108 (DS-W6)**: `InterlacedPixelsData.stuffing_byte: Option<u8>` is now
  `stuffing: &[u8]` — trailing bytes beyond the first were previously
  dropped instead of preserved. `AlternativeClutSegment` and
  `DisparitySignallingSegment` now reject (`Error::TrailingEntryBytes`/
  `Error::BufferTooShort`) a trailing remainder that isn't a whole entry,
  instead of silently dropping it (integer division / a bare loop `break`).
  `PageCompositionSegment`'s internal `pub(crate)` `suffix` field is removed
  (not public API, so not itself a break) — it could never hold
  anything, since parse already rejected a non-whole-entry region loop
  before it was ever populated.
- Serializers now return an error, instead of silently truncating, when a
  segment body exceeds the generic segment header's 16-bit `segment_length`
  field (#1129).
- `RegionCompositionSegment`'s object-entry serializer now returns
  `Error::FieldOverflow` (`#[from] broadcast_common::len::FieldOverflow`)
  instead of silently masking, when `object_horizontal_position` or
  `object_vertical_position` (both 12-bit fields, EN 300 743 Table 11)
  exceeds `0x0FFF` (#1044/#1129).

### Fixed
- **#1044**: `RegionCompositionSegment`'s object-entry serializer wrote
  `object_vertical_position`'s top nibble into the reserved high nibble of
  byte 4 instead of the low nibble (EN 300 743 Table 11: `reserved(4)` then
  the 12-bit position), silently corrupting the position for any object at
  `object_vertical_position >= 256`.
- Every segment type's `serialize_into` (`object_data`, `region_composition`,
  `page_composition`, `clut_definition`, `alternative_clut`,
  `disparity_signalling`, `display_definition`, `stuffing`, and the `Unknown`
  fallback in `any`) no longer silently wraps `segment_length` to a smaller
  value for a body of 64 KiB or more; each now returns `Error::SegmentTooLarge`
  instead (#1108, #1129).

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
- **Requires `broadcast-common` 9** (issue #819). No functional or API change of
  this crate's own.

  Staying on `broadcast-common` 8 was not neutral: this crate's types implement
  `Parse`/`Serialize` from whichever major it links, so a consumer that used it
  alongside a 9-based crate (`transmux` 0.20, `dvb-si` 9, …) got **both majors
  in one graph**, and the trait methods resolved against the wrong one —
  surfacing as `no method named to_bytes found` / `no function named parse
  found` on types that plainly have them, with the compiler pointing at
  `broadcast-common-8.x/src/traits.rs`.

  The 9.0.0 wave originally shipped only the crates needed to publish
  `transmux`/`media-plane`/`multimux`, on the reasoning that everything else
  stayed coherent on its own 8 line. That reasoning was wrong: these crates
  exist to be composed, and the breakage only appears in a consumer that mixes
  them.

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.2] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.1.1] — 2026-06-27

### Changed
- Depend on `mpeg-pes` (renamed from `dvb-pes`) as dev-dependency; no behaviour change.

## [0.1.0]

### Added

- Initial release: parser and serializer for ETSI EN 300 743 V1.6.1 DVB subtitling segments.
- `PesDataField` top-level structure (data_identifier, subtitle_stream_id, segment loop, end marker).
- All segment types from §7.2: display definition, page composition, region composition,
  CLUT definition, object data (incl. 2/4/8-bit pixel-data sub-blocks, character strings,
  progressive pixel blocks), disparity signalling, alternative CLUT, end of display set,
  and stuffing.
- `AnySegment` dispatch enum with `declare_segments!` macro pattern and drift test.
- `SegmentDef` trait for typed segment dispatch.
- Spec-field enums with `name()` + `impl_spec_display!`: PageState, RegionLevelOfCompatibility,
  RegionDepth, ObjectType, ObjectProviderFlag, ObjectCodingMethod, DataType,
  OutputBitDepth, DynamicRangeColourGamut.
- `Parse<'a>` / `Serialize` implementations with byte-identical round-trip tests.
- `#![no_std]` + `alloc`; optional `serde` feature.
- Two runnable examples (`parse_segment`, `parse_full_pes`).

[Unreleased]: https://github.com/fishloa/rust-dvb/compare/v0.1.0...HEAD
