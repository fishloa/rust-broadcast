# caption-convert 0.9.0

_Released 2026-12-04._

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

---

Published from tag `caption-convert-v0.9.0`.
