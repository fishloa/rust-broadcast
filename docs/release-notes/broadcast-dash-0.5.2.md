# broadcast-dash 0.5.2

_Released 2027-01-01._

For code that reads or writes MPEG-DASH MPDs: a manifest with two Periods sharing an `@id` is now read and flagged instead of refused, a relative `BaseURL` stays usable as a fallback, an infinite rate is written the way XML Schema spells it, and a long namespace URI in a manifest no longer costs memory.

## Security

**Bounded namespace text.** A long namespace URI in a manifest is no longer copied for every element and prefixed attribute below it, so memory and work follow the length of the manifest (#5214).

## Behaviour changes

- An MPD in which two Periods have the same `@id` is read and `Mpd::has_repeated_period_id` says so; it was refused as `MpdError::Invalid` (#5258).
- An infinite `ImportedMPD@earliestResolutionTimeOffset` or `@maxPlayoutRate` is written as `INF` instead of `inf`, which readers (this crate included) refuse (#5286).
- A manifest with a long namespace URI over the new limit is refused.
- `Mpd::to_xml` writes the common attributes (`@profiles`, `@width`, `@height`, `@sar`, `@frameRate`, `@audioSamplingRate`, `@mimeType`, `@codecs`, `@maxPlayoutRate`, `@codingDependency`) in one order on `Preselection`, `AdaptationSet` and `Representation`, and the Segment information attributes in one order on `SegmentBase`, `SegmentList` and `SegmentTemplate`. The document means the same; only the attribute order in the text moves (#5349).

## New

- `Descriptor::timescale` and `Descriptor::presentation_time_offset`, and `Mpd::parse_with_dropped` with `Dropped`: `InbandEventStream` timescale and offset are kept instead of dropped, and `parse_with_dropped` names what the model does not hold (#5294).
- `AdaptationSet::selection_priority`: `@selectionPriority` is read and written (#5276).
- `inherit::resolve_segment_info_borrowed`, `BorrowedSegmentInfo`, `Inherited`: effective Segment information with borrowed timelines, URL lists and template strings (#5179).
- `Mpd::has_repeated_period_id` (#5258).

## Upgrading

No API break. Code that matched on `MpdError::Invalid` for a repeated Period `@id` no longer gets that error; check `has_repeated_period_id`. A test that compares a written MPD byte for byte with an old one sees the new attribute order.

---

Published from tag `broadcast-dash-v0.5.2`.
