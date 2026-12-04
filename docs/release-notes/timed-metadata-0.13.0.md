# timed-metadata 0.13.0

_Released 2026-12-04._

This release follows `timed-metadata-v0.12.0`. It aligns SCTE 35 inband `emsg` boxes with ANSI/SCTE 214-1:2024: version 1 with a PeriodStart-relative presentation time, and a typed unknown duration written as `0xFFFFFFFF` rather than zero or `0xFFFF`. It is breaking. The crate no longer owns caption syntax or the `EXT-X-DATERANGE` model: those moved to `caption-convert` and `broadcast-hls`, and the `emsg` box type now comes from `isobmff`. Media-time tick counts became private behind constructors and accessors, again a breaking change. Cue ids derived from presentation time keep varying past roughly thirteen hours of live stream.

## Highlights

- `EmsgConfig::new` takes `Option<u32>` for the duration. `None` writes the 214-1 2024 unknown-duration value; wrap a known duration in `Some(..)`, where `0` remains an expressible known duration. `scte35_event_duration` reads the unknown value as `None` rather than as a thirteen-hour span.

```rust
use isobmff::emsg::PresentationTime;
use timed_metadata::convert::EmsgConfig;

let config = EmsgConfig::new(
    timescale,
    PresentationTime::Absolute(ticks),
    None, // duration unknown, not zero
    "34".to_string(),
    event_id,
);
```

- `convert::{event_emsg, unique_id, event_timescale}` build the `emsg` carrying one timed event (214-3 §8.3.3) with the `(scheme, value, id)` uniqueness a deduplicating DASH client needs (ISO/IEC 23009-1 §5.10.3.3). A declared `splice_event_id` is kept; an undeclared one is derived from presentation time and walked past every id already emitted in the segment.
- `PtsUnroller` is public, so a caption extractor outside the crate can unroll 33-bit PTS on the same timeline `Timeline` uses. Its core is now `broadcast_common::modular::Unwrapper`, with unchanged results.
- `Error::EmsgZeroTimescale` reports an `emsg` whose `timescale` is zero, which `isobmff` now carries as read (#4318).
- `DateRange` is `broadcast_hls::DateRange`, re-exported here with the same `parse_tag_line`/`to_tag_line` pair. `scte35_to_daterange` and `Timeline::to_daterange` return it, and rendered tag lines are byte-identical (#4227).

## Breaking changes and migration

### SCTE 35 inband `emsg`

`scte35_to_emsg` requires version 1 `PresentationTime::Absolute(ticks)` and refuses `PresentationTime::Delta` with `Error::Scte35EmsgVersionZero`; version 0 is prohibited for inband events (214-1 2024 §7.7.1(2)). Re-time a v0 box with `emsg_to_v1` and the segment's timing before emission. `emsg_to_v0` refuses SCTE 35 scheme boxes with `Error::Scte35EmsgVersionZeroConversion`; the general conversion remains for other schemes. `Error::Emsg` carries `isobmff::Error` rather than `mp4_emsg::Error`, because the box type moved into `isobmff`.

```rust
// before: v0 with delta time and a bare duration
let cfg = EmsgConfig::new(ts, PresentationTime::Delta(0), 0, value, id);
// after: v1 with PeriodStart-relative time and typed unknown duration
let cfg = EmsgConfig::new(ts, PresentationTime::Absolute(ticks), None, value, id);
```

### Caption and DATERANGE ownership

The `webvtt` module is gone. `Cea608CueExtractor`, `Cea708CueExtractor`, `TeletextCueExtractor`, `Cue`, `write_document`, `write_segment`, `cue_block`, `format_timestamp` and the text helpers (`parse_timestamp`, `format_timestamp_with`, `unescape_payload`, `normalize_line_endings`, ...) are in `caption_convert`; EN 300 706 page decoding is `dvb_vbi::teletext`. Change `timed_metadata::webvtt::X` to `caption_convert::X` (`OpenCue` included; `webvtt::teletext::*` to `dvb_vbi::teletext::*`), and drop the `cc-data` and `teletext` features and their dependencies.

`timed_metadata::daterange` and its `DateRange`/`Scte35Cue`/`Scte35Attr` are deleted. Use `broadcast_hls::DateRange` accessors (`id()`, `start()`, `scte35() -> Option<(Scte35Kind, Vec<u8>)>`, and so on), with `broadcast_hls::Scte35Kind` in place of `Scte35Cue`. DATERANGE parsing and rendering now report `broadcast_hls::Error` through `Error::HlsAttrValue`, so `Error::AttrParse`, `Error::InvalidDuration` and `Error::HlsAttrValue` are no longer produced there.

### Private fields, re-exports and the wire contract

`MediaTime` and `MediaDuration` keep their 90 kHz tick count private: `MediaTime::from_90khz_ticks(ticks)` and `.ticks_90khz()` replace the tuple constructor and `.0`, and likewise for `MediaDuration`. `timed_metadata::DateRange` and `PTS_HZ` are no longer re-exported; use `broadcast_hls::DateRange` and `broadcast_common::clock33::PTS_HZ` (#4560). `Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire` and `impl_spec_display!` come from `broadcast-core` 0.1, not `broadcast-common`. Shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)`; `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage tracks are `broadcast_core::ids::TrackId`. Struct-like variants of the public error enums are `#[non_exhaustive]`: match with `..` and construct from another crate through the error type's constructor.

## Fixed

- **Cue identity** (R12-2, #4730): `TimedEvent::from_scte35` no longer treats a vendor-private descriptor reusing tag `0x02` as the cue's segmentation event; it follows `scte35-splice`'s identifier check.
- **Long live streams**: `convert::unique_id` folds a media time past the 32-bit id space into it (`% u32::MAX`) instead of saturating at `0xFFFFFFFF`, so cues without their own id stay distinct after about thirteen hours.

## Full changelog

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

---

Published from tag timed-metadata-v0.13.0.
