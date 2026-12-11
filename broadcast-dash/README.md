# broadcast-dash

MPEG-DASH (ISO/IEC 23009-1:2026, sixth edition) manifest syntax: the MPD model, its bounded parser, the `SegmentTemplate` substitution grammar and the `xs:duration` reader.

```toml
[dependencies]
broadcast-dash = "0.5"
```

## What it does / what it does not

**Does:** parse an MPD into a typed model (`Mpd`, `Period`, `AdaptationSet`, `Representation`, the three Segment addressing layers, `UTCTiming`, `ContentProtection` and the descriptor lists), under hostile-input bounds (`limits::Limits`, every number the caller's), with the DASH role, continuity, URL-parameter and essential-property scheme vocabulary (`descriptors`), the attribute-inheritance rules a segment description needs (`inherit`), the `$Identifier$`/`%0Nd` template grammar (`template`), and the W3C XML Schema `xs:duration` reader (`duration`) every duration-valued attribute uses.

It is the syntax layer of DASH, kept below the container hub, and it writes an `Mpd` back to XML via `Mpd::to_xml` (the parser's inverse for everything it can represent; the Event bodies `SelectionInfo`, `InsertPresentation` and `ReplacePresentation` are typed; an Event with a foreign-namespace XML payload is parsed as unsupported and refused on write). Its XML reader is `broadcast_common::xml`, shared with the Smooth Streaming manifest reader.

**Does not:** plan, address or fetch segments, track the live edge, read a clock or talk to a server. Those are `dash-runtime`'s (`DashClient`) and `broadcast-client`'s.


It also models the sixth edition's `ByteRangeSpec`, `ServiceDescription` children, `SegmentTimeline` patterns, `SegmentSequenceProperties`, `RequestParam` and `BaseURL@byteRange`/`@rangeAccess`; see the changelog for the full set.

This crate has no optional features.

## Examples

- `parse_mpd` — parse a committed MPD and print its Periods, AdaptationSets and
  Representations (`id`, bandwidth, codecs, segment addressing kind).
- `build_mpd` — build a small static MPD (one video + one audio Representation
  with `SegmentTemplate`) in code and render it with `Mpd::to_xml`.

- `segment_urls` — resolve each Representation's `SegmentTemplate` through
  inheritance and list its initialization and media Segment URLs.
- `live_mpd` — read a live MPD's availability start, update period, time-shift
  buffer and Segment cadence.

Run with `cargo run -p broadcast-dash --example <name>`.
