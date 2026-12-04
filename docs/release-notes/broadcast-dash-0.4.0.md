# broadcast-dash 0.4.0

_Released 2026-12-04._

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
