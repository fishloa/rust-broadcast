# broadcast-dash 0.4.0

_Released 2026-12-04._

This release grounds the DASH model on the published ISO/IEC 23009-1:2026 text and widens the parts of a manifest that are read and written back. It follows broadcast-dash 0.3.0 and aligns the crate with the broadcast-core 0.1 contract. It is a breaking release: MPD parsing takes caller-supplied limits, several model fields changed type or shape, and resolved-range conversions moved out.

## Highlights

- The model follows the sixth edition's text rather than the schema files alone. `ServiceDescription` now carries every child Annex K defines, with repeatable `latencies` and `playback_rates` and new scope, quality, bandwidth, steering, reporting and restriction lists; a parsed description is written back with every child it read (#4604).
- `SegmentTimeline` understands duration patterns. `TimelineEntry::d` is optional, `S` entries can name `@p`, `@pE` or `@ssp`, and an `S` without `@d` is no longer rejected. `SegmentTimeline` gains `patterns`, and `MultiInfo` gains `k`, `end_sub_number` and `tolerance`.
- Fields that were dropped or refused are now read and written: `Period@minBufferTime`, `SegmentSequenceProperties`, `RequestParam` beyond `EventStream`, `Location@serviceLocation`, and `BaseURL@byteRange`/`@rangeAccess`.
- Read and write bounds are explicit: `Mpd::parse_with(bytes, &limits)` implements `broadcast_core::ParseWith`, and `Limits::xml_limits` builds `XmlLimits` as a literal (#4489).
- `xs_datetime::format_xs_datetime` writes every nanosecond it holds instead of truncating to six digits, so an availability or publish time stated to nine digits round-trips exactly. Found by the `broadcast_dash_round_trip` fuzz target (#4713).

```rust
use broadcast_core::ParseWith;
use broadcast_dash::{Mpd, limits::Limits};

let limits = Limits {
    max_bytes: 16 * 1024 * 1024,
    max_depth: 64,
    max_elements: 100_000,
    max_attribute_bytes: 64 * 1024,
    max_attributes: 256,
    max_periods: 128,
    max_adaptation_sets: 128,
    max_representations: 512,
    max_timeline_entries: 100_000,
    max_base_urls: 128,
    max_segment_urls: 100_000,
};
let mpd = Mpd::parse_with(xml.as_bytes(), &limits)?;
let xml_again = mpd.to_xml()?;
```

## Breaking changes and migration

### Manifest model

- `ByteRange` is renamed `ByteRangeSpec`; fields, `Display` and the `first-last` / `first-` wire form are unchanged. Import `broadcast_core::range::ByteRange` for a resolved range.
- `ServiceDescription::{latency, playback_rate}` become `latencies` and `playback_rates`; the new children are `scopes`, `operating_qualities`, `operating_bandwidths`, `content_steerings`, `client_data_reportings` and `playback_restrictions`, with `QualityLatency`, `OperatingQuality`, `OperatingBandwidth`, `ClientDataReporting`, `CmcdParameters` and `PlaybackRestrictions` (#4604). Update literals and patterns accordingly.
- `TimelineEntry::d` is `Option<u64>`, and `p`, `p_e` and `ssp` are new; `SegmentTimeline` gains `patterns` (`Pattern`, `PatternRun`); `MultiInfo` gains `k`, `end_sub_number` and `tolerance`; `Mpd::locations` is `Vec<Location>`.
- `Preselection::unsupported` is no longer set for `SegmentSequenceProperties`.

### Parsing, limits and imports

- `Mpd::parse(bytes, &limits)` becomes `Mpd::parse_with(bytes, &limits)`. `Limits` has no `Default`, is `Copy`, is no longer `#[non_exhaustive]`, and the `MAX_*` constants are gone (#4489). `Limits::xml_limits` builds `XmlLimits` as a literal.
- `From<XmlLimit> for Limit` is removed; the XML reader reports `broadcast_core::error::LimitExceeded`, which `MpdError::TooLarge` maps to the same `Limit` variants.
- Wire-contract items come from `broadcast_core`, not `broadcast_common`; use `broadcast_core::{Parse, Serialize}`.
- Resolved-range conversions are deleted; use `broadcast_net::range_conv` (feature `dash`) over `broadcast_core::range::ByteRange` (#4403, #4672).
- Struct-like error variants are `#[non_exhaustive]`: use `..` in patterns and constructors from other crates.

## Fixed

- **Round trips:** nine-digit fractional `xs:dateTime` values now survive `to_xml` unchanged, found by `broadcast_dash_round_trip` (#4713).

## Full changelog

### Breaking

- `ByteRange` is renamed `ByteRangeSpec` (type name only: its fields, `Display` and wire form `first-last` / `first-` are unchanged). It is a manifest syntax type with an optional end, not a resolved range, and no longer shares a name with `broadcast_core::range::ByteRange`.
- `ServiceDescription` models every child the sixth edition's Annex K defines (#4604): `latency` and `playback_rate` are the lists `latencies` and `playback_rates` (both may repeat), and `scopes`, `operating_qualities`, `operating_bandwidths`, `content_steerings` (the `ContentSteering` the `MPD` already carries), `client_data_reportings` and `playback_restrictions` are new; `Latency` gained `quality_latencies`. The new types are `QualityLatency`, `OperatingQuality`, `OperatingBandwidth`, `ClientDataReporting`, `CmcdParameters` and `PlaybackRestrictions`. A `ServiceDescription` is written back with every child it was read with.
- Grounded on the published ISO/IEC 23009-1:2026 (sixth edition) text instead of the schema files alone. `TimelineEntry::d` is `Option<u64>` (an `S` names `@d`, or a duration pattern with `@p`, or `@ssp`), and `TimelineEntry` gains `p`, `p_e` and `ssp`; `SegmentTimeline` gains `patterns` (`Pattern`, `PatternRun`); `MultiInfo` gains `k`, `end_sub_number` and `tolerance`; `Mpd::locations` is `Vec<Location>` (the `@serviceLocation` label is kept). The parser no longer rejects an `S` without `@d` that names a pattern.
- `Preselection::unsupported` is no longer set for `SegmentSequenceProperties`.
- `Limits::xml_limits` builds the `XmlLimits` as a literal (no `XmlLimits::default`) (#4489).
- `Mpd::parse` takes the caller's `&limits::Limits`; the limit-less `parse` and `parse_with` are gone, and `Limits` has no `Default`, is `Copy`, is no longer `#[non_exhaustive]` and the `MAX_*` constants of the `limits` module are deleted (#4489).
- The conversions to and from the resolved byte range are deleted: they are the functions of `broadcast_net::range_conv` (feature `dash`) over `broadcast_core::range::ByteRange`, so this crate does not name that type (#4403, #4672).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `From<XmlLimit> for Limit` is removed; the XML reader reports `broadcast_core::error::LimitExceeded`, which `MpdError::TooLarge` maps to the same `Limit` variants.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `Mpd` implements `broadcast_core::ParseWith` (`Limits = limits::Limits`): `Mpd::parse_with(bytes, &limits)` replaces `Mpd::parse(bytes, &limits)`.

### Added

- Read and written back: `Period@minBufferTime`, `SegmentSequenceProperties` (on a Preselection, AdaptationSet and Representation), `SegmentTimeline` `Pattern` with `S@p`/`S@pE`/`S@ssp`, `@k`, `@tolerance` and `@endSubNumber` on a SegmentTemplate or SegmentList, `RequestParam` on the MPD, Period, AdaptationSet and Representation (it was kept on `EventStream` only), `Location@serviceLocation`, and `BaseURL@byteRange`/`@rangeAccess`. These were dropped, or refused, before.

### Changed

- The model, parser and citations follow the published ISO/IEC 23009-1:2026 text (`private/specs-verified/dash/23009-1-2026/`); Table numbers cited are the sixth edition's.

### Fixed

- `xs_datetime::format_xs_datetime` writes every nanosecond the instant holds (it cut the fraction to six digits): an `availabilityStartTime`, `availabilityEndTime` or `publishTime` stated to more than six digits (xs:dateTime allows any number, the reader keeps the first nine and truncates, never rounds) now parses to the same model after `to_xml`. Found by the `broadcast_dash_round_trip` fuzz target (#4713).

---

Published from tag `broadcast-dash-v0.4.0`.
