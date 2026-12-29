# Changelog

All notable changes to `broadcast-dash` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Changed

- `Mpd::to_xml` writes the common attributes (`@profiles`, `@width`, `@height`, `@sar`, `@frameRate`, `@audioSamplingRate`, `@mimeType`, `@codecs`, `@maxPlayoutRate`, `@codingDependency`) in one order on `Preselection`, `AdaptationSet` and `Representation`, and the Segment information attributes in one order on `SegmentBase`, `SegmentList` and `SegmentTemplate`. The document means the same; only the attribute order in the text moves (#5349).

### Added

- `Descriptor::timescale` and `Descriptor::presentation_time_offset` (and `Dropped`, `Mpd::parse_with_dropped`): an `InbandEventStream` carries `EventStreamType`'s `@timescale` and `@presentationTimeOffset`, read and written instead of dropped (#5294). `parse_with_dropped` names every element and attribute of an MPD the model does not hold.
- `AdaptationSet::selection_priority`: `@selectionPriority` is read and written (#5276); it was dropped.
- `inherit::resolve_segment_info_borrowed`, `BorrowedSegmentInfo` and `Inherited`: the effective Segment information with the `SegmentTimeline`, the `SegmentURL` list, the template strings and the `Initialization`/`RepresentationIndex` URLs borrowed from the document, so a check that only reads them does not copy them for each Representation (#5179).

- `Mpd::has_repeated_period_id`: two Periods of the MPD have the same `@id` (#5258).

### Changed
- Dependencies: `quick-xml` 0.43; the MPD writer still writes the same bytes.

- An MPD in which two Periods have the same `@id` is read, and `Mpd::has_repeated_period_id` says so; it was refused as `MpdError::Invalid` (#5258).
- `resolve_segment_info` is built on that resolver and clones each inherited timeline, list or string once, at the end; the per-level inheritance pass and the intermediate copies of a URL list are gone. Its result is unchanged (#5179).
- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Security

- A long namespace URI in a manifest is no longer copied for every element and prefixed attribute below it, so memory and work follow the length of the manifest (#5214).

### Fixed

- An infinite `ImportedMPD@earliestResolutionTimeOffset` or `@maxPlayoutRate` is written as `INF`, as XML Schema spells it; it was written as `inf`, which readers refuse, this crate too (#5286).

## [0.5.1] - 2026-12-17
### Added

- `StreamEvent::payload` (`EventPayload`) types the Event bodies of ISO/IEC 23009-1:2026: `InsertPresentation` and `ReplacePresentation` (5.16.3-5.16.5, `AlternativeMpd`, `ReplacePresentation`) and Annex L's `SelectionInfo`/`Selection`; they are read and written instead of being refused. A document naming the alternative MPD in `@url` (Shaka Player's test asset) where the schema has `@uri` is read, recorded as `UriAttribute::Url` and written back as found. `Descriptor::sup_video_info` carries the `SupVideoInfo` child of a supplementary video descriptor (5.8.5.16; the schema declares `SupVideoInfoType` but no element of it, so the element is read and written in the MPD namespace as the text specifies). Only foreign-namespace payloads remain `Unsupported::EventXmlPayload`; a DASH body that breaks its schema type is kept as `Unsupported::EventPayloadInvalid` instead of refusing the whole MPD, and `SupVideoInfo` is read in any namespace (#4605).
- `AdaptationSet` reads and writes the rest of its 5.3.3.2 Table 6 attributes: `min_bandwidth`/`max_bandwidth`, `min_width`/`max_width`, `min_height`/`max_height`, `min_frame_rate`/`max_frame_rate`, `subsegment_alignment` and `subsegment_starts_with_sap`, for the DVB-DASH clause 4.2.7 and 4.4 checks in `media-doctor` (#4539).
- `template::substitute_sequence` renders `$SubNumber$` alongside `$Number$` or `$Time$` (5.3.9.7.2), and the `ssr:2023` essential-property scheme is understood (#4602).
- `Unsupported::NestedSegmentSequencePattern` marks a `SegmentTimeline` with a Pattern whose `P` carries `@ssp`: ISO/IEC 23009-1:2026 5.3.9.7.1 case 3 contradicts Table 25, so such a Segment Sequence of Segment Sequences is refused rather than given a guessed layout; the question is open upstream as https://github.com/MPEGGroup/DASHSchema/issues/175 (#4602).
- `Descriptor::request_params` models the 2016 `ExtUrlQueryInfo` / `ExtHttpHeaderInfo` children, written back under `urn:mpeg:dash:schema:urlparam:2016`; the 2016 and 2025 URL-parameter schemes are understood essential properties. `@headerParamSource` is parsed but is not implemented by `dash-runtime`, which refuses it with a typed error (#4603).

## [0.5.0] - 2026-12-08
### Changed

- Technically breaking: `Limits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `limits::Limits::xml` (a `broadcast_common::xml_chars::XmlLimits`) replaces the five XML fields `max_bytes`, `max_depth`, `max_elements`, `max_attribute_bytes` and `max_attributes`, and `Limits::xml_limits()` is removed. The five `with_*` setters still set them.

## [0.4.1] - 2026-12-05

### Added

- `limits::Limits::for_profile(broadcast_core::Profile)`, a preset whose every value is a documented constant, with a typed `with_*` setter for every field (#4766, #4775). The `Server` preset is the bound `multimux` always parsed under. Every profile reads an MPD of at least 4 MiB with attributes of at least 8 KiB, so no real document is refused.

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- `limits::Limits::for_profile` accepts a 16 MiB MPD on every profile (was 4/4/4/16 MiB) with a 32 KiB attribute cap (was 8/8/8/32 KiB) (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.4.0] - 2026-12-04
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

## [0.3.0] - 2026-11-22
### Breaking

- **BREAKING:** `jiff` 0.2 -> 1.0. The `Mpd` availability and publish times and the `xs_datetime` readers and writers take and return jiff 1.x `Timestamp`s.
- **BREAKING:** builds against `broadcast-common` 14 (the `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single `broadcast-common` 14.

### Tests

- `mpd-parse.golden` refuses to re-record under `CI=true` (`REGENERATE_MPD_PARSE_GOLDEN`), with a regression test, and `fixtures/golden/dash/PROVENANCE.md` names the `xmllint --schema` validation of the same corpus as its independent oracle (audit 21 finding 62).
- The 15 Table 34 role tokens and their round trip through `Role::name`, `descriptors::find`'s match/absence/first-of-equal rules, and every error enum's label and `Display` are pinned (audit 22 findings 25, 26).
- The `SegmentTemplate` identifier grammar, format-tag and width bounds, media/initialization rules, `$Bandwidth$` substitution, and the inverse `match_url` (longest-first id choice, width agreement, repeated-identifier uniqueness, `None` on ambiguity) are tabled, with a substitution/matching value grid (audit 22 findings 27, 28).
- `xs:dateTime`'s zone sign, range and hour-24 rules, `resolution_us`, the RFC 5905 1900-epoch NTP reader, the `UTCTiming` scheme policy and `@value` list are asserted against literal instants (audit 22 findings 29, 30).
- The writer's per-element "has content" branches (BaseURL, SegmentBase, SegmentList, SegmentTemplate) are exercised both ways against the emitted text and the re-parsed model; the configured parser ceilings are asserted at exactly max and max+1, and every shared-XML failure maps to its typed variant (audit 22 findings 31, 32, 35).
- Attribute edges are pinned: a non-finite `xs:double`, an inverted byte range, the resolve-to-zero xlink, and which namespace+name a `pssh`/`UrlQueryInfo` child must carry; the inheritance helpers are asserted field by field across Period/AdaptationSet/Representation (audit 22 findings 33, 34).

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- **Behaviour change:** `MpdFeatures::xlink_resolve_to_zero` and `MpdFeatures::inband_event_stream` are derived from what the model keeps, not from any element anywhere in the tree: `xlink_resolve_to_zero` no longer means "a Period or AdaptationSet was removed by resolve-to-zero"; it now reports an xlink the model carries (a `SegmentList`, `EventStream` or `RequestParam`), not the Period or AdaptationSet that the xlink removes, and the `InbandEventStream` flag reports only a stream on a retained AdaptationSet, Representation or Preselection. Content the parser drops no longer raises a flag the writer cannot reproduce, so `parse -> to_xml -> parse` is an identity for both (#3139).

### Fixed

- `MpdFeatures::service_description` is derived from the `ServiceDescription` elements the model keeps (MPD, Period, `Event`), not from any element named `ServiceDescription` anywhere in the tree, so an element the model drops no longer raises a flag the writer cannot reproduce and `parse -> to_xml -> parse` is an identity (#3138).
- `xs_duration`'s doc claimed a hand-rolled `PT{secs}S` spelling while the function delegates to `jiff`'s ISO 8601 duration printer; the doc now states the printed form, the exact output for the common shapes is asserted, and three dead `let _` statements (here and in the MPD reader) are removed (audit 22 finding 69).

## [0.2.1] - 2026-11-17
### Added
- `broadcast_common::xml_chars::WriteRefusal::InvalidChar` (see that crate's changelog): an attribute value or text node holding a character outside the XML 1.0 §2.2 `Char` production is refused instead of written (#2843).

### Fixed
- `Mpd::to_xml` refuses a document holding a character outside the XML 1.0 §2.2 `Char` production (`MpdError::Invalid`, naming the code point) rather than emitting a manifest every player rejects. The writer escapes with `quick-xml`, which escapes only the markup characters, so a control character in a stored label, `BaseURL` or id passed straight through (#2843).

## [0.2.0] - 2026-11-15
### Changed
- BREAKING: the MPD wall-clock fields are `jiff::Timestamp`, not Unix microsecond integers (#2730). `Mpd` is `{ availability_start_time: Option<jiff::Timestamp>, availability_end_time: Option<jiff::Timestamp>, publish_time: Option<jiff::Timestamp> }` (the `_us`-suffixed `i64` fields are removed), `xs_datetime::XsDateTime::unix` is a `jiff::Timestamp` (was `unix_us: i64`), `format_xs_datetime` takes a `jiff::Timestamp`, and `parse_ntp_timestamp` returns a `jiff::Timestamp`. Migration: `Some(unix_us)` -> `jiff::Timestamp::from_microsecond(unix_us)`, `t.unix_us` -> `t.unix.as_microsecond()`.
- `MpdError` gains `From<broadcast_common::xml_chars::XmlCharError>`, the typed character-data and namespace failure the shared XML helper now reports (#2646).
- BREAKING: `BaseInfo::timescale` and `EventStream::timescale` are `Option<Timescale>` (was `Option<u64>` / `Option<u32>`), and `inherit::ResolvedMulti::timescale` and `inherit::DEFAULT_TIMESCALE` are `Timescale`. A present `@timescale="0"` (or one above `u32::MAX`) is `MpdError::Invalid { what: "timescale" }` on every element that carries it, never a silent 1 Hz; an absent one stays `None` in the model, serialises as absent, and resolves to the spec default 1 through the new `BaseInfo::effective_timescale()`. Migration: `Some(90_000)` -> `Some(Timescale::from_nonzero(90_000))`, `multi.timescale` is read with `.get()` (#2657).

### Added
- `BaseInfo::effective_timescale`: `@timescale` with its absent default (1) applied.

## [0.1.0] - 2026-11-14
Initial release: MPEG-DASH (ISO/IEC 23009-1) MPD manifest syntax, parse and write, below
`transmux` (writer) and `dash-runtime` (client), so a consumer that only needs manifest syntax
does not pull in a client or the muxing hub (#2355).

### Added
- The MPD model: `Mpd`/`Period`/`AdaptationSet`/`Representation` with the three Segment addressing layers (`SegmentBase`, `SegmentList`, `SegmentTemplate` with `SegmentTimeline`), the descriptor scheme vocabulary and `Role`, `Label`/`GroupLabel` (`id`, `lang`, text), `cenc:pssh`, `InbandEventStream`, `codingDependency`, `ServiceDescription` (`Latency`, `PlaybackRate`), `EventStream` with its `StreamEvent` children and `RequestParam`s (5.10.2), `ProducerReferenceTime` (5.12, with its `UTCTiming`), `Resync` (5.3.13), `PatchLocation` (5.15), `Preselection` (5.3.11, the full `RepresentationBaseType`) and `ContentSteering`; `Mpd::has_event_streams`/`has_preselections`/`has_patch_location`.
- `Mpd::parse`/`parse_with`: the bounded reader over `broadcast_common::xml` under `limits::Limits` (DOCTYPE and entities refused).
- `Mpd::to_xml`: the writer, the exact inverse of the parser (quick-xml events, no hand-built XML), emitting child elements in ISO/IEC 23009-1 ed6 XSD order and declaring exactly the namespaces the model uses. Every real MPD in the corpus round-trips parse -> write -> parse, a model with every field set round-trips, and the writer reproduces the `transmux` MPD goldens byte-identically. An `Event` whose content is XML (`SelectionInfo`, `InsertPresentation`, `ReplacePresentation`, a foreign-namespace payload such as an SCTE 35 `Signal`) parses, and `to_xml` refuses it with the typed `Unsupported::EventXmlPayload` rather than dropping the payload.
- The attribute-inheritance rules (`inherit`), the `SegmentTemplate` identifier grammar (`template`), the `UTCTiming` scheme identity (`utc_timing`), `duration` (`xs:duration` reader and the one `xs_duration` writer `transmux` and `multimux` use, #2465) and `xs_datetime` (`xs:dateTime` and NTP readers); `availabilityTimeOffset` is written as `INF`/`-INF`/decimal; `ByteRange` implements `Display`.
- Two runnable examples (`parse_mpd`, `build_mpd`) and a `broadcast_dash_round_trip` fuzz target (parse -> `to_xml` -> re-parse).
