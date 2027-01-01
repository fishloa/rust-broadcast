# Changelog — caption-convert

All notable changes to this crate. Format: [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]

## [0.12.0] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Tests only: the wall-clock complexity tests measure thread CPU time through `test_harness::growth::assert_linear` (a pair of sizes 16 times apart), or keep a generous hang guard, so a busy machine does not fail them.
- **Breaking:** Builds on `ttml-subtitle` 0.12, whose model groups the shared attributes (`core`, `timing`, `binding`, `ttm`); `ttml_subtitle::Error`, which `Error::Ttml` and the TTML source's error carry, is a type of that crate, so this crate takes the next breaking version. Nothing this crate produces changes: its golden files are the same.

## [0.11.1] - 2026-12-19
### Changed

- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).

## [0.11.0] - 2026-12-08

### Changed
- Now depends on `timed-metadata` 0.14 (was 0.13), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.10.0] - 2026-12-08
### Changed

- Technically breaking: `TtmlLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `TtmlLimits::flatten` (a `ttml_subtitle::flatten::FlattenLimits`) replaces `max_style_depth`; `with_max_style_depth` still sets it and `with_flatten` replaces the whole value.

## [0.9.1] - 2026-12-05

### Added

- `TtmlLimits::for_profile` sizes the XML bounds and style-chain depth for the four deployment profiles (#4766).

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.9.0] - 2026-12-04
### Breaking

- `into_webvtt()` and `into_srt()` on `Cea608ToWebVtt`, `Cea708ToWebVtt` and `TeletextToWebVtt` return `Converted { text, report }` (they returned a `String`), the shape the TTML path already has; `into_imsc_text` merges what extraction left out into its report. The report lists the position each cue had (`Feature::Placement`), styling (`Feature::Style`), Teletext bytes that failed parity (`Feature::UnmappableCharacter`), CEA-708 `DLY`/`DLC` commands (`Feature::DelayIgnored`), cues that never had a duration (`Feature::BelowTimeResolution`) and timeline breaks (`Feature::TimelineDiscontinuity`) (R12-16, #4730).
- `report` (`ConversionReport`, `Converted`, `Feature`, `ReportItem`) is available with `cc-data` or `teletext`, not only `ttml`; `Feature::Source` exists only with `ttml`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `parse_ttml`, `ttml_to_webvtt` and `ttml_to_srt` take `TtmlLimits { xml, max_style_depth }`: the style-chain depth is its own number, no longer the XML element depth (#4583, #4702); a self-referencing style no longer hangs them (see `ttml-subtitle`).
- `caption_convert::MediaTime` is no longer re-exported; use `timed_metadata::MediaTime` (#4560).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The cue side now lives in this crate instead of `timed-metadata`. The
  CEA-608/708/Teletext cue extractors, the WebVTT writer and the shared
  WebVTT/SRT timestamp grammar moved here, so one module owns one format's
  syntax: `Cea608CueExtractor`, `Cea708CueExtractor`, `TeletextCueExtractor`
  and `OpenCue` are re-exported from `caption_convert` (they were
  `timed_metadata::webvtt::*`), `parse_webvtt` returns `caption_convert::Cue`,
  and `caption_convert::{parse_timestamp, format_timestamp_with, hms_ms,
  normalize_line_endings, payload_lines, escape_payload, unescape_payload,
  TimestampError}` are this crate's. The teletext feature builds on
  `dvb-vbi`'s EN 300 706 page decode (`dvb_vbi::teletext`) rather than a
  `timed-metadata` decode. Rendered WebVTT/SRT bytes are unchanged.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `Cea608CueExtractor`, `Cea708CueExtractor` and `TeletextCueExtractor` have `take_report()`, the `ConversionReport` of what extraction left out since it was last read.
- Feature `ttml` (default, `std`): TTML / IMSC 1.1 Text as a source. `parse_ttml`, `ttml_to_webvtt` and `ttml_to_srt` read a document through `ttml-subtitle` (nested `par`/`seq` timing, frame and tick units, referential styling, whitespace, `<br/>`) and write one cue per `<p>` on the 90 kHz grid, with bold/italic/underline as tags and, for WebVTT, the `xml:id` as the cue identifier. The caller supplies the `XmlLimits`. Colours, fonts, ruby annotations, span timing, hidden content, justified text, region placement, `textAlign`, `displayAlign` and (SRT) identifiers are listed in the returned `ConversionReport`, never dropped silently. The matrix cells `TtmlImsc -> WebVtt` and `TtmlImsc -> Srt` are `Lossy`.
- IMSC 1.1 Text as a target: `write_imsc_text`, `imsc_text_from_cues`, `imsc_text_from_webvtt`, `imsc_text_from_srt` and `into_imsc_text` on the 608/708/Teletext converters. Times are exact tick counts (`ttp:tickRate="90000"`); CEA-608 cues carry their caption-grid row and column as one region per placement. The matrix cells `Cea608`/`Cea708`/`Teletext -> ImscText` are `Lossy`. 708 window geometry and Teletext rows are not extracted, so those cues use the default region (`Feature::PlacementUnavailable`).
- `Placement`, `PlacedCue`, `take_closed_placed_cues` and `into_placed_cues` on the three extractors; `ConversionReport`, `Converted`, `Feature`, `ReportItem`; `Error::Ttml` and `Error::ImscWrite`.
- Example `ttml_to_webvtt`; goldens under `fixtures/golden/captions/`.
- `take_closed_cues` and `open_cue` on `Cea608CueExtractor`, `Cea708CueExtractor`, `Cea608ToWebVtt` and `Cea708ToWebVtt`, as the Teletext extractor already had: a live session drains after every frame and holds only the open cue (#4369). `OpenCue` is now available with `cc-data` alone.
- `write_mapped_document`: an HLS WebVTT document with cue times as given under one `X-TIMESTAMP-MAP`; `write_segment` is built on it.

### Fixed

- `TtmlCues::to_webvtt` no longer writes an `xml:id` of `NOTE`, `STYLE` or `REGION` as the cue identifier, which made a WebVTT reader read the cue as a comment, style or region block; it is dropped and counted as `Feature::Identifier`. Line endings in text are normalised and blank lines folded before writing, so `&#13;&#13;` in `xml:space="preserve"` text no longer ends the cue early in WebVTT or SRT (R12-13, #4730).
- A PTS that steps back (a splice, a programme change, an encoder restart) no longer drops the cue open at the step or sends later cues back in time. The open cue is closed at the last time seen before the step, later cues continue from that time, the cues stay in time order and the step is counted as `Feature::TimelineDiscontinuity`; a cue left with no time is counted as `Feature::BelowTimeResolution` instead of vanishing (R12-3, #4730).

## [0.8.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `cc-data` 0.10 -> 0.11, `dvb-vbi` 0.8 -> 0.9, `timed-metadata` 0.11 -> 0.12). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the `cc_data()`/timed-metadata types it takes are those versions' types.

### Tests
- The cue extractor fixture tests (`webvtt_cc_fixture`, `webvtt_teletext_fixture`)
  and the timestamp/writer unit tests moved here with the code, and
  `cue_api` drives one cue through `write_document`, `write_srt` and
  `write_segment` plus the timestamp grammar in both separators.
- A WebVTT timing line with only trailing whitespace is not cue settings (the document stays lossless), and the malformed-timing error names the offending line literally (#3036).
- An Inverted Teletext (`0xC0`) data unit carrying a valid subtitle page yields no cues, while the same bytes as EBU Teletext subtitle (`0x03`) do (#3035).
- The CEA-708 path now has a behavioural test: a real DTVCC service-1 window paints text and is cleared, producing a timed WebVTT cue, and invalid `cc_data()` bytes propagate `Error::CcData` (#3034).

## [0.7.0] - 2026-11-15
### Changed
- BREAKING: `Error::InvalidWebVtt(String)` carries a typed `WebVttError` (`MissingSignature`/`IdentifierWithoutTiming`/`MalformedTiming { line }`/`EndBeforeStart`), `Error::InvalidSrt(String)` a typed `SrtError` (`EmptyBlock`/`BadSequenceNumber { line }`/`SequenceWithoutTiming`/`NoArrow { line }`/`EndBeforeStart`), and `Error::InvalidTimestamp(String)` is a struct variant `InvalidTimestamp { timestamp }`, so a caller branches on the typed kind rather than the message text (#2734). Both new enums are re-exported at the crate root.

## [0.6.0] - 2026-11-14
### Fixed
- `cc_data()` with `process_cc_data_flag` clear is discarded instead of producing cues.
- A WebVTT cue identifier that merely starts with `NOTE` (for example `NOTES1`) is no longer dropped as a NOTE block; only `NOTE` alone or followed by a space or tab is.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `cc-data` 0.8 -> 0.9, `dvb-vbi` 0.6 -> 0.7, `timed-metadata` 0.9 -> 0.10.

## [0.5.0] - 2026-11-07
### Changed
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- Test/example code calls `broadcast_common` directly instead of a local one-line forwarder (dedupe R4).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `cc-data` 0.7 -> 0.8, `dvb-vbi` 0.5 -> 0.6, `timed-metadata` 0.8 -> 0.9. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.4.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`timed-metadata` 0.7 -> 0.8). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.
### Added
- `TeletextToWebVtt::push_pes_data_field` parses a teletext PES data field with `dvb_vbi::DataField` and feeds its EBU teletext data units, plus `take_closed_cues` and `open_cue` for incremental cue output. Cues taken with `take_closed_cues` no longer appear in `cues()` or the `into_*` renderers.

### Fixed
- Teletext to WebVTT/SRT conversion now uses the page's national option (French, German, Italian and the others) and only the boxed subtitle text, so cues no longer carry "#" or "\\" for accented letters or leading spaces. Covered by a real-capture comparison against TSDuck's SRT text for `test-012.ts` (#1585).

## [0.3.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: explicit what-it-does / does-not (DVB bitmap not converted to text), standards table, full conversion matrix including WebVTT <-> SRT, feature table, compiled quick-start doctest.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `cc-data` 0.6 -> 0.7, `dvb-vbi` 0.4 -> 0.5, `timed-metadata` 0.6 -> 0.7). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- Internal: the five finishing methods shared by `Cea608ToWebVtt`, `Cea708ToWebVtt` and `TeletextToWebVtt` come from one `converter_tail!` macro instead of three copies; public API unchanged (#1218).

### Fixed
- 608 -> WebVTT/SRT: captions loaded with a repeated RCL before EDM/EOC are converted instead of dropped, and same-PTS caption updates no longer yield zero-length cues (fixes in `cc-data` / `timed-metadata`, covered here by real-capture tests) (#1220).

### Changed (BREAKING)
- `matrix::lookup` returns `Option<&'static MatrixEntry>` instead of panicking (`.expect`) when the matrix has no row for a `(from, to)` pair; both format enums are `#[non_exhaustive]`, so a newly added format could reach the old panic. `check` maps the absent row to `Error::Unsupported { support: NotImplemented, .. }` (#1202).

### Changed
- Internal (behaviour preserved): `time.rs` (the SRT/WebVTT timestamp parser, `normalize_line_endings`, `to_hms_ms`, its own `TICKS_PER_MS`) and the local `unescape_payload` are deleted in favour of `timed_metadata::webvtt::{parse_timestamp, format_timestamp_with, normalize_line_endings, payload_lines, unescape_payload}`; `Error::InvalidTimestamp` still carries the offending text (#1210).
- Internal: odd-parity encode/check comes from `broadcast_common::parity` instead of a local copy (`timed_metadata::webvtt::teletext::{encode,decode}_odd_parity` stay as thin wrappers, public API unchanged); no behaviour change (#1212).

### Fixed
- `parse_srt` accepts the `.` millisecond separator (`00:00:01.000 --> ...`) again alongside `,`: the move to the shared `timed_metadata` timestamp grammar (#1210) had silently started rejecting it, which 0.2.0 accepted. `write_srt` still writes `,`; `srt_with_dot_millisecond_separator_still_parses` fails on the regressed code.
- `write_srt` now folds a lone CR (and CRLF) inside a cue's text to LF exactly like the WebVTT writer does (it used `str::lines()`, which only knows LF/CRLF, so a lone CR was written as a literal control character inside a payload line); `write_srt_folds_a_lone_cr_like_the_webvtt_writer` fails on the old code (#1210).

### Fixed
- Timestamps are digits-only: a `+` sign in any field (accepted by
  `str::parse`) is now rejected (#1109 CV-O1).
- `parse_webvtt` / `parse_srt` reject a cue whose end time precedes its start
  time (#1109 CV-O2).
- Timestamp parsing splits on the millisecond separator in place instead of
  allocating a normalised `String` per timestamp (#1109 CV-O3).

### Changed
- The conversion matrix no longer claims CEA-608/708/Teletext cue timing
  "carries over exactly": cue times are the carrying frame/packet PTS (#1109
  CV-W2).

## [0.2.0] - 2026-10-05
### Fixed
- **#1109** (reopens #974): `parse_webvtt` failed the *whole document* when
  the `WEBVTT` header contained any line other than `X-TIMESTAMP-MAP`
  (e.g. a `Kind:`/`Language:` metadata hint some encoders emit) — the line
  fell into the cue-block grouper and was misread as a cue identifier with
  no timing line after it. Now the entire header block (every line
  directly after the signature up to the first blank line, per W3C WebVTT
  SS4.1) is skipped and the document is flagged `lossy`, matching how any
  other unrepresentable construct is already handled.

## [0.1.1] - 2026-08-30

### Fixed
- **#974**: `parse_webvtt` rejected its own `write_segment` output — the
  `X-TIMESTAMP-MAP` header line was misread as a cue identifier. Now
  recognised and skipped during header parsing.
- **#975**: `parse_srt` rejected UTF-8 BOM-prefixed files. BOM is now
  stripped before parsing, matching `parse_webvtt`'s existing behaviour.
- **#976**: `write_srt` emitted self-rejecting output for cues containing
  empty interior lines (`"line1\n\nline3"`). The `\n\n` was interpreted as a
  block delimiter on re-parse. Empty lines within cue text are now skipped.

## [0.1.0] - 2026-08-11

### Added
- Initial release (issue #931): caption/subtitle format conversion — CEA-608/
  708 and EBU Teletext to WebVTT/SRT, and WebVTT <-> SRT — wrapping the
  extractors `timed-metadata` already implements (issues #568/#666) rather
  than reimplementing cue-boundary handling (roll-up/pop-on/paint-on).
  - `Cea608ToWebVtt`/`Cea708ToWebVtt` (feature `cc-data`, layered on
    `cc-data`'s decode-only 608/708 model) and `TeletextToWebVtt` (feature
    `teletext`, layered on `dvb-vbi`'s carriage-only `TeletextDataField`),
    each with `into_webvtt()`/`into_srt()`.
  - A WebVTT subset reader (`timed-metadata` only writes WebVTT; this crate
    adds the missing parse direction) and a WebVTT <-> SRT pair, making that
    round trip genuine rather than write-only. SRT has no formal
    specification — documented as such rather than citing one that does not
    exist; the de facto ffmpeg/VLC format is implemented.
  - **The conversion matrix is the point of the crate.** `matrix::MATRIX` is
    the single source of truth for all 20 `SourceFormat` x `TargetFormat`
    pairs (pinned by a test asserting the cross-product is complete);
    `matrix::check(from, to)` returns a typed `Error::Unsupported { from, to,
    support, reason }` for any pair this crate does not implement — never
    silent empty output:

    | from \ to           | WebVTT | SRT    | IMSC Text      | IMSC Image     |
    |----------------------|--------|--------|-----------------|-----------------|
    | CEA-608              | Lossy  | Lossy  | Not implemented | Unsupported     |
    | CEA-708              | Lossy  | Lossy  | Not implemented | Unsupported     |
    | Teletext             | Lossy  | Lossy  | Not implemented | Unsupported     |
    | DVB bitmap subtitle  | **Unsupported** | **Unsupported** | **Unsupported** | Not implemented |
    | TTML/IMSC            | Not implemented | Not implemented | Lossless (identity) | Not implemented |

    DVB bitmap -> text is **Unsupported** (permanently out of scope — that
    conversion needs OCR); DVB bitmap -> IMSC Image is **NotImplemented**
    (would need RLE pixel decode, CLUT->RGBA, region/page compositing and a
    PNG/DEFLATE encoder from scratch, since `dvb-subtitle` is deliberately
    carriage-only); TTML/IMSC source conversions are **NotImplemented**,
    outside this cut. All reported here rather than half-built or silently
    dropped.
  - `no_std` + `alloc` (default features add `std`); `cc-data`/`teletext`
    features gate the two extractor backends independently.
  - Fixture-driven tests throughout (`fixtures/cc/cea608_cc1_synthetic.txt`,
    `fixtures/teletext/teletext_subtitle_synthetic.txt`,
    `fixtures/sub/cap.vtt` — all three **synthetic/hand-authored**, see
    `fixtures/PROVENANCE.md`), with mutation coverage: flipping the EOC wire
    bytes drops the expected cue, XORing a Teletext parity bit yields
    U+FFFD, and corrupting the `WEBVTT` signature returns a typed
    `Error::InvalidWebVtt` rather than empty output.
- Not reached, reported rather than implied: the DVB bitmap -> IMSC Image
  pipeline, TTML/IMSC source conversions, and the file/stream service wrapper
  issue #931 also mentions.
- A **real** fixture, `fixtures/sub/sintel-en.srt` -- the official English
  dialogue subtitles for Blender Foundation's *Sintel* (CC BY 3.0; see
  `fixtures/PROVENANCE.md` for the exact Wikimedia Commons source/revision) --
  plus a new `tests/srt_real_fixture.rs` exercising it (real-structure
  assertions, a `write_srt`/`parse_srt` round trip, a lossless SRT<->WebVTT
  conversion, and a timestamp mutation bite).
- Two `cargo-fuzz` targets, `caption_convert_webvtt` and `caption_convert_srt`
  (`fuzz/fuzz_targets/`), asserting the text-format round-trip invariant
  (parse -> write -> re-parse yields an equal `Cue` list) on arbitrary input,
  not just no-panic. Fuzzing them found and fixed four real bugs in the
  `webvtt.rs`/`srt.rs`/`time.rs` parsers:
  - A lone CR (W3C WebVTT SS4's third line-terminator form, alongside LF and
    CRLF) survived as a literal control character embedded in a cue's text
    and then silently vanished on the next write; both parsers now
    normalise all three terminator forms up front (`time::normalize_line_endings`).
  - `parse_srt`'s block-edge `str::trim()` ate a meaningful trailing/leading
    space on a payload's boundary line, not just the blank-line padding it
    was meant for; narrowed to `trim_matches('\n')`.
  - `parse_webvtt`'s block-boundary check (`line.trim().is_empty()`) treated
    any whitespace-only line as the blank line ending a cue, silently
    truncating a cue with a legitimate whitespace-only interior line;
    narrowed to the spec's actual rule, `line.is_empty()`.
  - `parse_timestamp`'s `h*3600+m*60+s` (then `*90` ticks) widening
    multiplication had no overflow check: WebVTT's hour field has no
    digit-count cap, so a validly-parsed huge `u64` hour overflowed it --
    panicking under debug-assertions, silently wrapping to a bogus timestamp
    in release. Now checked arithmetic, returning `Error::InvalidTimestamp`.

### Changed
- MSRV raised to **1.95.0** (issue #949), as a workspace-wide uplift; no
  functional or API change (one `collapsible_if` site adopted a let-chain).
