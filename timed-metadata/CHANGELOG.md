# Changelog — timed-metadata

All notable changes to this crate. Format: [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]

## [0.14.1] - 2026-12-29
### Added

- `convert::event_emsg_at`: the inband SCTE-35 `emsg` box for one event at a time in the carrying track's own timescale, `presentation_time` and `duration` taken in that timescale (ANSI/SCTE 214-1:2024 §7.7.3(3), `private/specs-verified/scte/dash/scte-214-1-2024.md`); `event_emsg` is that at 90 kHz (#5314).

### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.14.0] - 2026-12-08

### Changed
- Now depends on `isobmff` 0.2 (was 0.1) and `broadcast-hls` 0.11 (was 0.10), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.13.1] - 2026-12-05

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).

## [0.13.0] - 2026-12-04
### Breaking

- `EmsgConfig::event_duration` / `EmsgConfig::new`'s duration argument is `Option<u32>`: `None` writes `0xFFFFFFFF` for an unknown duration (ANSI/SCTE 214-1:2024 §7.7.3(4), `private/specs-verified/scte/dash/scte-214-1-2024.md`), not `0`. Wrap a known duration in `Some(..)`; `0` remains an expressible known duration.
- `scte35_to_emsg` requires a version 1 `presentation_time` and refuses `PresentationTime::Delta` with `Error::Scte35EmsgVersionZero`: version 0 is prohibited for inband events (214-1 2024 §7.7.1(2)). Re-time a v0 box with `emsg_to_v1` and the segment's timing before emission.
- `emsg_to_v0` refuses SCTE 35 scheme boxes with `Error::Scte35EmsgVersionZeroConversion`; the general conversion stays available for other schemes.
- `MediaTime` and `MediaDuration` keep their 90 kHz tick count private: `MediaTime::from_90khz_ticks(ticks)` / `ticks_90khz()` replace the tuple constructor and `.0`; likewise `MediaDuration`.
- `timed_metadata::DateRange` and `timed_metadata::PTS_HZ` are no longer re-exported; use `broadcast_hls::DateRange` and `broadcast_common::clock33::PTS_HZ` (#4560).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Error::Emsg` carries `isobmff::Error` (was `mp4_emsg::Error`): the `emsg`
  box crate was absorbed into `isobmff`, and the crate now depends on
  `isobmff` instead of `mp4-emsg`.
- The `webvtt` module is gone. This crate converts SCTE-35 / `EXT-X-DATERANGE` /
  `emsg`; the caption half moved to the crate that owns caption syntax:
  `Cea608CueExtractor` / `Cea708CueExtractor` / `TeletextCueExtractor`, `Cue`,
  `write_document` / `write_segment` / `cue_block` / `format_timestamp`, and
  the text helpers (`parse_timestamp`, `format_timestamp_with`,
  `unescape_payload`, `normalize_line_endings`, ...) are now
  `caption_convert`'s, and the EN 300 706 page decode is `dvb_vbi::teletext`.
  Migration: `timed_metadata::webvtt::X` becomes `caption_convert::X`
  (`OpenCue` included; `webvtt::teletext::*` becomes `dvb_vbi::teletext::*`).
  The `cc-data` and `teletext` features and the `cc-data` / `dvb-vbi`
  dependencies are removed with them.
- `timed_metadata::daterange` and its `DateRange`/`Scte35Cue`/`Scte35Attr` are deleted: the one `EXT-X-DATERANGE` model is `broadcast_hls::DateRange`, which this crate re-exports as `timed_metadata::DateRange` with the same `parse_tag_line`/`to_tag_line` pair. `scte35_to_daterange` and `Timeline::to_daterange` return it, and the rendered tag lines are byte-identical (the DATERANGE golden is unchanged). Code that read or built the old public fields (`id`, `start_date`, `class`, `duration`, `planned_duration`, `scte35`, `extra_attrs`, `Scte35Attr { cue, raw }`) moves to that type's accessors — `id()`, `start()`, `scte35() -> Option<(Scte35Kind, Vec<u8>)>` and so on — and `Scte35Cue` becomes `broadcast_hls::Scte35Kind`. `Error::AttrParse`/`Error::InvalidDuration`/`Error::HlsAttrValue` are no longer produced by DATERANGE parsing or rendering, which report the tag model's own `broadcast_hls::Error` through `Error::HlsAttrValue` (issue #4227).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `convert::scte35_event_duration` reads an unknown `emsg` duration as `None` rather than a 13-hour span; `UNKNOWN_EVENT_DURATION` and `MAX_KNOWN_EVENT_DURATION` name the wire boundary.
- `Error::EmsgZeroTimescale`: an emsg stating `timescale` 0 (which `isobmff` now carries as read) is refused by the conversions (#4318).
- `convert::{event_emsg, unique_id, event_timescale}`: one timed event as the
  `emsg` box that carries it (ANSI/SCTE 214-3 §8.3.3) over the same
  `EmsgConfig` as `scte35_to_emsg`, with the `(scheme, value, id)` uniqueness a
  deduplicating DASH client (ISO/IEC 23009-1 §5.10.3.3) requires: a declared
  `splice_event_id` kept verbatim, an undeclared one derived from the
  presentation time and walked past every id already emitted in the segment.
- `PtsUnroller` is public: a caption extractor outside this crate unrolls
  33-bit PTS on the same timeline `Timeline` uses instead of carrying a copy.

### Changed

- `PtsUnroller` is built on `broadcast_common::modular::Unwrapper`; its
  results are unchanged.

### Fixed

- `TimedEvent::from_scte35` no longer takes a vendor's private descriptor that reuses tag 0x02 as the cue's segmentation event (follows `scte35-splice`'s identifier check; R12-2, #4730).
- `convert::unique_id` folds a media time past the 32-bit id space into it
  (`% u32::MAX`) again instead of saturating at `0xFFFFFFFF`, so cues without
  their own id keep distinct ids after about 13 hours of live stream.

## [0.12.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `broadcast-hls` 0.8 -> 0.9, `cc-data` 0.10 -> 0.11, `dvb-vbi` 0.8 -> 0.9, `mp4-emsg` 0.8 -> 0.9, `scte35-splice` 7 -> 8). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the splice/`DateRange`/`emsg` values it converts are those versions' types.

### Changed
- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- Hex goes through `broadcast_common::hex`; the direct `hex` dependency is removed. `DATERANGE` `SCTE35-*` encoding and decode errors are unchanged (#3957).
### Tests
- Audit 22: the Hamming-8/4 encoder is pinned to all 16 spec-equation codewords (single- and double-bit errors included), every `PageHeader` sub-code field and C4-C14 control bit is decoded in isolation, rows 24-31 hit the assembler's row guard, adjacent Teletext boxes keep exactly one separator, the CEA-708 cue extractor's push/close/finalize path and both `open_cue()` views are driven end to end, and DATERANGE's zero/fractional/negative duration edges plus the SCTE-35 BreakEnd-to-`SCTE35-IN` mapping are asserted (#3048, #3049, #3050, #3051, #3052, #3053, #3054, #3055).

## [0.11.0] - 2026-11-15
### Dependencies
- `scte35-splice` 6 -> 7: `SpliceTime::pts_time` is a validated `broadcast_common::clock33::Clock33`, and `SpliceInsert` carries its flags and times in one `SpliceMode` (see that crate's changelog).

### Changed
- BREAKING: `Timeline::with_anchor(anchor)` is `Timeline::new(anchor)`: a constructor is not named like a builder setter, and the no-argument `Timeline::new()` is gone, so `new` is the one constructor and `set_anchor` the one later change. Migration: `Timeline::with_anchor(a)` becomes `Timeline::new(a)`, and `Timeline::new()` becomes `Timeline::default()` (#2665).
- BREAKING: `convert::EmsgConfig::timescale` and `convert::SegmentTiming::timescale` are `Timescale` (was `u32`), and `Error::EmsgTimescaleMismatch` carries `Timescale`s, following `mp4_emsg::EmsgBox::timescale` (#2657).
- BREAKING: the infallible RFC 3339 twin is gone: `anchor::format_rfc3339_ms` and `TimeAnchor::rfc3339` (which clamped an out-of-range instant and printed a fabricated date) are removed; `try_format_rfc3339_ms` and `TimeAnchor::try_rfc3339` are the one each, so an unrepresentable instant is `Error::TimestampOutOfRange`. Migration: `format_rfc3339_ms(ms)` becomes `try_format_rfc3339_ms(ms)` with `?`, `anchor.rfc3339(t)` becomes `anchor.try_rfc3339(t)` (issue #2724).

### Fixed
- `TimeAnchor::media_to_epoch_ms` floors the millisecond offset instead of truncating it toward zero, so an instant within a millisecond BEFORE the anchor no longer rounds up to the anchor's millisecond (a 1 ms skew that made the mapping asymmetric around the anchor) (issue #2724).

### Changed
- BREAKING: `convert::EmsgConfig` and `TimedEvent` are now `#[non_exhaustive]`; build them with `EmsgConfig::new(..)` and `TimedEvent::new(kind, source)` + `with_id`/`with_at`/`with_duration` instead of struct literals (#2664).

## [0.10.0] - 2026-11-14
### Changed
- `PTS_HZ` is a re-export of `broadcast_common::clock33::PTS_HZ` instead of a second definition; its path and value are unchanged (#2343).

### Fixed
- Two Start Box..End Box segments on one Teletext row are separated by a space instead of being glued together.
- `Timeline` now seeds its 33-bit PTS unroller from the anchor, so a cue just after a PTS wrap that follows an anchor just before it is placed 2 s after the anchor instead of ~26.5 h before it (wrong `START-DATE`).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `broadcast-hls` 0.6 -> 0.7, `cc-data` 0.8 -> 0.9, `dvb-vbi` 0.6 -> 0.7, `mp4-emsg` 0.6 -> 0.7, `scte35-splice` 5 -> 6.

## [0.9.0] - 2026-11-07
### Removed
- BREAKING: The `chrono` feature (on by default) and the `chrono` dependency: nothing in the crate used them.
- BREAKING: `webvtt::teletext::decode_odd_parity` and `encode_odd_parity` (one-line forwards). Use `broadcast_common::parity::strip_parity` and `broadcast_common::parity::set_odd_parity` (dedupe R3).
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- BREAKING: `serde` is no longer a default feature; enable `features = ["serde"]` (owner decision 2026-11-07).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `broadcast-hls` 0.5 -> 0.6, `cc-data` 0.7 -> 0.8, `dvb-vbi` 0.5 -> 0.6, `mp4-emsg` 0.5 -> 0.6, `scte35-splice` 4 -> 5. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.8.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`broadcast-hls` 0.4 -> 0.5). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.
### Added
- `TeletextCueExtractor::take_closed_cues` removes and returns every cue whose end is known, and `open_cue` reports the cue on screen as the new `#[non_exhaustive]` `OpenCue`. Taken cues no longer appear in `cues()` or `into_cues()`.
- `NationalOption` gains `Polish`, `Rumanian`, `Turkish`, `SerbianCroatianSlovenian`, `Estonian` and `LettishLithuanian`, so every row of EN 300 706 Table 36 can be addressed. A page header's C12-C14 bits still select only the seven Level 1 options.
### Fixed
- Teletext decoding applied only the English national option, so French pages read "d#passer", "fen\tre" and "apr`s". Every Table 36 national option is now applied, selected by the page header's C12-C14 bits (#1585).
- Teletext Start Box and End Box (clause 12.2) were rendered as spaces, leaving up to eight leading spaces on every cue. On a newsflash or subtitle page (C5 or C6) only the text between a Start Box and the following End Box is now displayed, and spaces at the box edges are trimmed (#1585). A subtitle row with no Start Box is no longer displayed, as the spec requires.
- `webvtt::write_segment` now writes `X-TIMESTAMP-MAP` as `LOCAL:...,MPEGTS:...`, the field order RFC 8216 section 3.5 gives (#1590).
### Changed
- `DateRange::parse_tag_line` now propagates malformed attribute-list errors from `broadcast_hls::parse_attribute_list_strict` (unterminated quoted-string, duplicate attribute name) as `Error::HlsAttrValue` instead of silently half-parsing them (#1485 R15).


## [0.7.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: scope, standards table, SCTE-35 / DATERANGE / emsg conversion matrix, feature table, and a compiled quick-start doctest.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `broadcast-hls` 0.3 -> 0.4, `cc-data` 0.6 -> 0.7, `dvb-vbi` 0.4 -> 0.5, `mp4-emsg` 0.4 -> 0.5, `scte35-splice` 3 -> 4). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed
- The 608/708/Teletext cue extractors no longer emit zero-length (or negative) cues. Several caption updates under one access-unit PTS (common in real captures: 21 on CC1 of the mux.js multi-channel TS) produced intermediate cues whose end equalled their start, which are never on screen (#1220).

### Added
- `webvtt` shared text helpers (new `webvtt::text` module, re-exported): `parse_timestamp` / `format_timestamp_with` / `hms_ms` (the `(hh:)?mm:ss<sep>ttt` grammar both directions, `.` WebVTT and `,` SRT, with the #1109 checked-overflow hardening), `unescape_payload` (inverse of `escape_payload`), `normalize_line_endings` (CRLF / lone CR / LF -> LF, borrowed when there is no CR) and `payload_lines`, plus `TimestampError`. They were split between this crate and `caption-convert` (which kept a second copy of the hour/minute/second math "in lock-step" by a comment); this is now the single owner and `format_timestamp` / `cue_block` are built on it (#1210).

### Changed
- Internal: odd-parity encode/check comes from `broadcast_common::parity` instead of a local copy (`timed_metadata::webvtt::teletext::{encode,decode}_odd_parity` stay as thin wrappers, public API unchanged); no behaviour change (#1212).

## [0.6.1] - 2026-10-13
### Changed

- Added `tests/clock33_guard.rs` lexical tripwire against hand-rolled 33-bit wrap arithmetic.

## [0.6.0] - 2026-10-05
### Changed
- `webvtt::teletext` now calls `dvb_vbi::TeletextDataField::txt_data_block_logical()`
  instead of its own private `.map(u8::reverse_bits)` (issue #1106); no
  behaviour change, same bytes.
- RFC 3339 formatting uses `jiff` (`no_std` + `alloc`; `jiff/std` rides the `std` feature); output is byte-identical for every instant in years -9999..=9999, including the historical `{year:04}` spelling of negative years (`-001-12-31T23:59:59.999Z`) (the calendar maths goes through `jiff::civil::DateTime`, whose range is the full year 9999, not `jiff::Timestamp`, which stops at 9999-12-30T22:00Z). `format_rfc3339_ms`/`TimeAnchor::rfc3339` now CLAMP an out-of-range instant instead of printing a many-digit year; `TimeAnchor::media_to_epoch_ms` saturates (was: sign-wrapping `u64 as i64` casts and a debug-build overflow panic); `convert::scte35_to_daterange` returns `Error::TimestampOutOfRange` for an unrepresentable `START-DATE`.

### Changed (breaking)
- New `Error` variants `EmsgPresentationTimeOverflow` and `UnsupportedPresentationTime` (`Error` is `#[non_exhaustive]`; #1105).
- **`daterange::DateRange::to_tag_line` now returns `Result<String>`**
  (was `String`) — issue #1140 / audit r12-TM-W4 (T12): `ID`, `CLASS` and
  the `SCTE35-*` hex token are now built through
  `broadcast_hls::AttrValue`'s checked constructors and rendered via the
  new shared `broadcast_hls::render_attribute_list`, instead of
  hand-formatting `,NAME="VALUE"` with no validation. `ID`/`CLASS` are
  frequently sourced from an upstream SCTE-35 segmentation descriptor's
  `segmentation_upid` (network data, not this crate's own), so a `"`, CR
  or LF in either previously broke the attribute list; it is now `Err`.
  `DURATION`/`PLANNED-DURATION` are also rejected (the new
  `Error::InvalidDuration`) if NaN, infinite, or negative, both on parse
  and on render. The crate's own quoted-comma attribute splitter is
  replaced by the shared `broadcast_hls::parse_attribute_list` (the same
  tokenizer `ssai-runtime` now also uses — audit r14-SSAI-O1 found this
  algorithm duplicated three times across the workspace). New dependency:
  `broadcast-hls` (path, default-features = false).
- **`daterange::DateRange` gains a new public field
  `extra_attrs: Vec<(String, AttrValue)>`** (coordinator follow-up to
  r12-TM-W4): `parse_tag_line` previously dropped every attribute it
  didn't model (`X-*` caller extensions, `END-DATE`, `END-ON-NEXT`, …) —
  the other half of TM-W4's "lossy round-trip" finding. Unknown
  attributes are now preserved (sorted by name, same pattern as
  `broadcast_hls`'s own `extra_attrs` fields) and rendered back after the
  fixed-order fields, so a real `EXT-X-DATERANGE` with unrecognized
  attributes now round-trips byte-identically instead of losing them
  silently.

### Fixed
- `convert::emsg_to_v1`/`emsg_to_v0`: a v0 emsg whose `earliest_presentation_time + presentation_time_delta` overflows `u64` is now `Error::EmsgPresentationTimeOverflow` (was an unchecked add: debug panic / release wrap), and an unknown `#[non_exhaustive]` `PresentationTime` variant is `Error::UnsupportedPresentationTime` instead of `unreachable!` (audit r12-TM-W2/W3, #1105).
- `webvtt::writer::cue_block`: an empty line inside a cue's text (`"a\n\nb"`, and with lone-CR/CRLF terminators) no longer emits a blank line, which ended the cue block early and corrupted the rest of the document (WebVTT §4.1; audit r12-TM-W5, #1105).
- `daterange` hex rendering uses a lookup table instead of a `format!` per byte (audit r12-TM-O1, #1105).
- **#1039**: `TimedEvent::from_scte35` ignored `splice_info_section`'s
  `pts_adjustment`, so every derived `MediaTime`/DATERANGE `START-DATE` was
  off by that adjustment (SCTE 35 §9.6.1). Every `pts_time` is now shifted
  through `broadcast_common::clock33::add` before use.
- **#1040**: a `time_signal()` cue (the dominant modern SCTE-35 form) lost
  its time, id and kind entirely — `from_scte35` only read `splice_insert`.
  It now reads `TimeSignal.splice_time.pts_time` and takes id/kind/duration
  from the cue's first (uncancelled) `segmentation_descriptor`.
  `scte35_to_daterange` now errors instead of emitting `ID=""` for a cue
  with no id (RFC 8216bis §4.4.5.1 requires unique IDs). Only the
  segmentation types that actually leave/return to network programming for
  ad insertion (Table 23's `Break`, `Provider`/`DistributorAdvertisement`,
  `Provider`/`DistributorPlacementOpportunity` — **not** the `Overlay`
  variants, which composite over the network feed rather than break away
  from it — and `Provider`/`DistributorAdBlock`) map to
  `BreakStart`/`BreakEnd`; the program and chapter boundary types
  (`ProgramStart`/`ProgramEnd`/`ChapterStart`/`ChapterEnd`) map to
  `EventKind::Chapter`; credits, promos, unscheduled/alternate content,
  overlay placement opportunities, and `NetworkStart`/`NetworkEnd` map to
  `Unspecified` (id/time/duration are still populated) so a consumer that
  splices ads on `BreakStart` cannot mistake one of those for an ad avail.
- **#1041**: the Teletext decoder ran Hamming-8/4 and odd-parity FEC
  directly on `dvb_vbi::TeletextDataField::txt_data_block` bytes without
  reversing them first. EN 300 706 transmits each byte LSB-first, so a real
  DVB Teletext stream decoded to garbage or produced no cues at all. Bytes
  are now bit-reversed before FEC decode; the fixture
  (`fixtures/teletext/teletext_subtitle_synthetic.txt`) is regenerated in
  the corrected (wire) bit order. Independently verified against TSDuck
  3.44's own Teletext demux (`tsp -P teletext`) over a from-scratch real
  PAT/PMT/PES TS fixture (`fixtures/teletext/teletext_subtitle_boxed.ts`,
  `tests/webvtt_teletext_tsduck_oracle.rs`).
- A cancelled `splice_insert` (`splice_event_cancel_indicator == true`) was
  classified as `BreakEnd` (spurious `SCTE35-IN`); it is now `Unspecified`.
- `DateRange::parse_tag_line` no longer panics on a multi-byte character inside a `SCTE35-OUT/IN/CMD` hex value and no longer accepts a `+`/`-` sign as a hex digit (the hex now goes through the `hex` crate).

### Added
- `anchor::try_format_rfc3339_ms`, `TimeAnchor::try_rfc3339` and `Error::TimestampOutOfRange(i64)` (new variant on the `#[non_exhaustive]` enum): the fallible RFC 3339 formatters.

## [0.5.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Fixed
- `Timeline`'s 33-bit PTS unroll (internal `unroll_pts`, now `PtsUnroller`,
  built on `broadcast_common::clock33::unwrap_delta`) previously used a
  forward-only epoch counter that misclassified a small backward reorder
  straddling the wrap origin (e.g. raw tick `2` followed by raw tick
  `2^33 - 3`, a legitimate 5-tick backward step) as a huge forward jump
  instead. Switched to the same bidirectional wrap-correction `transmux`'s
  demux-edge unroller already used, which gets both directions right; also
  applies to the caption/Teletext diff-based cue boundary tracker
  (`webvtt::cue::DiffState`), which shared the same internal helper. No
  public API change (both were crate-internal); this is a pure internal
  duplication-audit consolidation plus the bug fix it surfaced. This edge
  case requires a pathological input (a second SCTE-35 cue or caption event
  legitimately dipping backward across the wrap origin relative to the
  first) and is not expected to affect ordinary broadcast captures, where
  cue/event PTS values only ever move forward.
- Doc accuracy (#941 row 1): the crate-root doc comment claimed SCTE-35 is
  translated "to and from" both `EXT-X-DATERANGE` and `emsg`. Only the
  `emsg` conversion is bidirectional; `EXT-X-DATERANGE` conversion is
  one-way (`scte35_to_daterange` only) — the reverse edge is out of scope.
  No behaviour change; no data loss either way (raw payloads preserved).

## [0.4.2] - 2026-07-30

### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

### Removed
- Dev-only: the `ssai_ad_stitch` example + its integration test (issue #812).
  The 0.4.1 "move" from `transmux` copied the file here but never deleted
  `transmux`'s own copy, so the two crates ended up shipping a byte-identical
  24 KB example under the same name — a cargo output-filename collision.
  `transmux`'s manifest already documents this example as the reason for its
  `scte35-splice`/`timed-metadata` dev-deps, and this crate's own half of the
  SSAI story (SCTE-35 -> `EXT-X-DATERANGE`, SCTE-35 -> `emsg`, both with
  round-trip verification) is already demonstrated more directly by the
  existing `scte35_to_hls`/`scte35_to_dash` examples, so the duplicate here
  was dropped rather than re-split. Dropped the now-unused `mpeg-ts`
  dev-dependency it needed. No public API or behaviour change.

## [0.4.1] - 2026-07-27

### Changed
- Dev-only: the `ssai_ad_stitch` example + its integration test moved here
  from `transmux` (part of the transmux<->timed-metadata circular dev-dep
  fix), and `webvtt_sei_caption_fixture`'s test helper was adapted to read
  `Sample::pts` directly instead of reconstructing presentation time from
  `Track::start_decode_time` + a running duration sum + `composition_offset`
  — following transmux's media-plane step 2c, where `Sample::dts`/`pts`
  became absolute and optional. New `mpeg-ts` dev-dependency (for the moved
  example's `SectionReassembler` use). No public API or behaviour change to
  the library itself.

## [0.4.0] - 2026-07-13

### Added
- **EBU Teletext (ETSI EN 300 706) subtitle decode -> WebVTT** (feature
  `teletext`, off by default; issue #666): `webvtt::TeletextCueExtractor`
  turns an EN 300 706 Level-1 subtitle page into a `Cue` sequence, fed
  `dvb_vbi::TeletextDataField`s (EN 301 775 §4.5, carriage-only — `dvb-vbi`
  itself does not decode EN 300 706, by its own documented scope). The new
  `webvtt::teletext` module owns that decode entirely: Hamming-8/4 FEC
  (`decode_hamming_8_4`/`encode_hamming_8_4`, §8.2 — single-bit errors
  corrected, double-bit errors rejected, implemented as a brute-force
  nearest-codeword search proven equivalent to the spec's "four parity
  tests" via the code's minimum distance of 4), odd-parity FEC
  (`decode_odd_parity`/`encode_odd_parity`, §8.1 — detect-only, corrupted
  bytes render as `'\u{FFFD}'`), the `NationalOption` C12/C13/C14 selector
  (all 8 values decoded/labelled; only `English`'s Table 36 character
  substitutions are implemented — a documented gap for the other 7), page
  header decode (`PageHeader`, Table 2's full eleven control bits + page
  number/sub-code), and basic Level-1 page composition (header + rows
  1-24, erase-page/inhibit-display handling). See
  `private/specs-verified/dvb/timed-metadata/teletext-subtitles.md` for the full spec citations
  (including the Table 35/36 Latin G0 glyph charts, which render as bitmap
  images in the PDF and were read visually, not machine-extracted) and the
  architectural rationale for placing this decode in `timed-metadata`
  rather than `dvb-vbi`. Validated against a synthetic-but-spec-real fixture
  (`fixtures/teletext/teletext_subtitle_synthetic.txt` — no real DVB
  VBI-teletext capture or spec worked example was available; the fixture is
  constructed via this crate's own verified Hamming/parity encoders) with
  mutation-bite tests proving both FEC paths (Hamming correction, parity
  detection) actually run.

- **SEI-carried caption input wired to `webvtt`** (#599, follow-up to #568):
  the `Cea608CueExtractor`/`Cea708CueExtractor` API is unchanged — it already
  consumed carriage-agnostic `cc_data::CcTriplet` slices — but this release
  proves and tests the second carriage source, `transmux::nal::caption_cc_data`
  (ATSC A/53 caption SEI in H.264/HEVC access units), converges on the exact
  same cues as the PES `cc_data()` path (#568): the same committed
  `fixtures/cc/cea608_cc1_synthetic.txt` frames, re-wrapped in an SEI NAL
  instead of fed raw, produce byte-identical `Cue`s. Also validated against a
  real ATSC A/53 caption SEI capture (dev-dependency on `transmux` for its
  `TsDemux` + `caption_cc_data`, test-only), decoded text cross-checked
  against an independent `ffmpeg`-derived oracle.

## [0.3.0] - 2026-07-04
### Added
- **`webvtt`** module (feature `cc-data`, off by default): converts CEA-608/708
  closed captions to WebVTT cues (#568). `Cea608CueExtractor` /
  `Cea708CueExtractor` wrap `cc-data`'s decode-only 608/CC1 and 708-service
  models and derive cue start/end boundaries by diffing the decoded displayed
  text after each fed access-unit frame (pop-on boundaries land exactly on
  EOC/erase since `cc-data` only mutates the *displayed* buffer on those
  commands; roll-up/paint-on boundaries are best-effort per visible-text
  change — documented as a known simplification). `Cue` + `write_document` /
  `write_segment` (always available, no `cc-data` dependency) render W3C
  WebVTT §4 cue blocks and RFC 8216 §3.5 HLS segmented output with
  `X-TIMESTAMP-MAP=MPEGTS:<n>,LOCAL:00:00:00.000`, reusing `Timeline`'s
  33-bit PTS wrap-unroll. Lossy by design: no cue `line`/`position`/`align`
  settings and no inline styling (`<i>`/`<u>`/`<c>`) are emitted in this first
  pass — see the module docs for the full list of documented losses.
  Validated against a synthetic-but-spec-real CEA-608 CC1 fixture
  (`fixtures/cc/cea608_cc1_synthetic.txt`, CTA-608-E control/PAC/char codes)
  covering pop-on, roll-up, and paint-on; emitted WebVTT additionally
  cross-checked against `ffmpeg` when available.

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.2] — 2026-07-01
### Added
- emsg version 0 ↔ version 1 conversion (`emsg_to_v0` / `emsg_to_v1` + `SegmentTiming`),
  recomputing the timing field against the segment EPT (`T = EPT + delta` ==
  `presentation_time`), honouring `timescale` equality and carrying PTO for
  Movie↔Period alignment (ISO/IEC 23009-1:2022 §5.10.3.3). Byte-identical
  round-trip verified against real v0 + v1 (DASH-IF livesim) SCTE-35 emsg fixtures.

## 0.1.1 — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## 0.1.0 — 2026-06-27

Initial release.

### Added

- **`TimedEvent`** — canonical hub type carrying the event's abstract kind
  (`EventKind`: `BreakStart`, `BreakEnd`, `Chapter`, `Unspecified`), optional
  media time, duration, and the lossless verbatim source payload (`SourcePayload::Scte35`
  / `SourcePayload::Emsg`).
- **`TimeAnchor`** — maps a 90 kHz PTS to a UTC wall-clock instant; `rfc3339()`
  converts any `MediaTime` to an ISO-8601 string.
- **`DateRange`** — typed `EXT-X-DATERANGE` model with `to_tag_line()` /
  `parse_tag_line()` (RFC 8216 / draft-pantos-hls-rfc8216bis §4.4.5.1).
- **`convert::scte35_to_daterange`** — pure SCTE-35 → DATERANGE edge.
- **`convert::scte35_to_emsg`** / **`convert::emsg_to_scte35`** — pure
  SCTE-35 ↔ DASH `emsg` edges (SCTE 214-3, scheme `urn:scte:scte35:2013:bin`).
- **`Timeline`** — stateful session: holds the `TimeAnchor`, unrolls 33-bit PTS
  wrap, and exposes `push_scte35` / `to_daterange` / `to_emsg`.
- `no_std` + `alloc`; features: `std` (default), `serde` (default), `chrono` (default).
- `label_coverage` drift-guard (CI gate for `EventKind` / `Scte35Cue` labels).

### Deferred (v0.2+)

- SCTE-104 ingest.
- ID3 timed metadata carriage.
- `segmentation_type_id`-based `EventKind` refinement beyond binary out/in.
- `chrono::DateTime` interop helpers behind the `chrono` feature.
