# broadcast-dash 0.5.1

_Released 2026-12-17._

The MPD model reads and writes the ISO/IEC 23009-1:2026 Event bodies (Alternative MPD insertion and replacement, Annex L selections) instead of refusing them, the supplementary video descriptor's `SupVideoInfo`, the rest of the `AdaptationSet` Table 6 attributes (for the DVB-DASH checks in `media-doctor`), `$SubNumber$`, and the 2016 URL-query and HTTP-header parameter descriptors. A Segment Sequence pattern nested inside a pattern is marked `Unsupported::NestedSegmentSequencePattern`, because the edition contradicts itself there (open upstream as MPEGGroup/DASHSchema#175). All additive; `dash-runtime` 0.9.1 builds on it.

## Changes in detail

### Added

- `StreamEvent::payload` (`EventPayload`) types the Event bodies of ISO/IEC 23009-1:2026: `InsertPresentation` and `ReplacePresentation` (5.16.3-5.16.5, `AlternativeMpd`, `ReplacePresentation`) and Annex L's `SelectionInfo`/`Selection`; they are read and written instead of being refused. A document naming the alternative MPD in `@url` (Shaka Player's test asset) where the schema has `@uri` is read, recorded as `UriAttribute::Url` and written back as found. `Descriptor::sup_video_info` carries the `SupVideoInfo` child of a supplementary video descriptor (5.8.5.16; the schema declares `SupVideoInfoType` but no element of it, so the element is read and written in the MPD namespace as the text specifies). Only foreign-namespace payloads remain `Unsupported::EventXmlPayload`; a DASH body that breaks its schema type is kept as `Unsupported::EventPayloadInvalid` instead of refusing the whole MPD, and `SupVideoInfo` is read in any namespace (#4605).
- `AdaptationSet` reads and writes the rest of its 5.3.3.2 Table 6 attributes: `min_bandwidth`/`max_bandwidth`, `min_width`/`max_width`, `min_height`/`max_height`, `min_frame_rate`/`max_frame_rate`, `subsegment_alignment` and `subsegment_starts_with_sap`, for the DVB-DASH clause 4.2.7 and 4.4 checks in `media-doctor` (#4539).
- `template::substitute_sequence` renders `$SubNumber$` alongside `$Number$` or `$Time$` (5.3.9.7.2), and the `ssr:2023` essential-property scheme is understood (#4602).
- `Unsupported::NestedSegmentSequencePattern` marks a `SegmentTimeline` with a Pattern whose `P` carries `@ssp`: ISO/IEC 23009-1:2026 5.3.9.7.1 case 3 contradicts Table 25, so such a Segment Sequence of Segment Sequences is refused rather than given a guessed layout; the question is open upstream as https://github.com/MPEGGroup/DASHSchema/issues/175 (#4602).
- `Descriptor::request_params` models the 2016 `ExtUrlQueryInfo` / `ExtHttpHeaderInfo` children, written back under `urn:mpeg:dash:schema:urlparam:2016`; the 2016 and 2025 URL-parameter schemes are understood essential properties. `@headerParamSource` is parsed but is not implemented by `dash-runtime`, which refuses it with a typed error (#4603).

---

Published from tag `broadcast-dash-v0.5.1`.
