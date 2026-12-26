# broadcast-dash

[![crates.io](https://img.shields.io/crates/v/broadcast-dash.svg)](https://crates.io/crates/broadcast-dash)
[![docs.rs](https://img.shields.io/docsrs/broadcast-dash)](https://docs.rs/broadcast-dash)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Reads and writes MPEG-DASH manifests (MPD files, ISO/IEC 23009-1:2026, sixth edition) as typed Rust values. It handles the manifest only; fetching segments and playing them is `dash-runtime`.

```toml
[dependencies]
broadcast-dash = "0.5"
broadcast-core = "0.1"
```

## Quick start

Parse a static MPD, read a Representation, and render it back to XML:

```rust
use broadcast_core::ParseWith;
use broadcast_dash::limits::Limits;
use broadcast_dash::{Mpd, PresentationType};

let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"
    profiles="urn:mpeg:dash:profile:isoff-live:2011"
    mediaPresentationDuration="PT6S" minBufferTime="PT2S">
  <Period id="0">
    <AdaptationSet contentType="video" mimeType="video/mp4">
      <SegmentTemplate timescale="1000" duration="2000" startNumber="1"
          initialization="init-$RepresentationID$.mp4"
          media="seg-$RepresentationID$-$Number%03d$.m4s"/>
      <Representation id="v720" bandwidth="3000000" codecs="avc1.64001f"
          width="1280" height="720"/>
    </AdaptationSet>
  </Period>
</MPD>"#;

let limits = Limits::for_profile(broadcast_core::Profile::Server)
    .with_max_bytes(1 << 20)
    .with_max_depth(32)
    .with_max_elements(10_000)
    .with_max_attribute_bytes(8 * 1024)
    .with_max_attributes(256)
    .with_max_periods(100)
    .with_max_adaptation_sets(100)
    .with_max_representations(100)
    .with_max_timeline_entries(100_000)
    .with_max_base_urls(16)
    .with_max_segment_urls(100_000);
let mpd = Mpd::parse_with(xml.as_bytes(), &limits)?;
assert_eq!(mpd.kind, PresentationType::Static);
let set = &mpd.periods[0].adaptation_sets[0];
assert_eq!(set.representations[0].id, "v720");
assert_eq!(set.representations[0].bandwidth, 3_000_000);

let rendered = mpd.to_xml()?;
assert_eq!(Mpd::parse_with(rendered.as_bytes(), &limits)?, mpd);
# Ok::<(), broadcast_dash::MpdError>(())
```

## What it does

- Parses an MPD into `Mpd`, `Period`, `AdaptationSet`, `Representation`, the three segment addressing layers (`SegmentBase`, `SegmentList`, `SegmentTemplate` with `SegmentTimeline`), `UTCTiming`, `EventStream`, `ContentProtection` and the descriptor lists, under the caller's `limits::Limits` (no default; `for_profile` gives a preset).
- Writes an `Mpd` back with `Mpd::to_xml`, the parser's inverse for everything the model represents.
- Resolves inherited attributes down Period, AdaptationSet and Representation (`inherit`), expands the `$Identifier$` and `%0Nd` template grammar (`template`), and reads `xs:duration` and `xs:dateTime` (`duration`, `xs_datetime`).
- Models the sixth edition's `ByteRangeSpec`, `ServiceDescription` children, `SegmentTimeline` patterns, `SegmentSequenceProperties`, `RequestParam`, and `BaseURL@byteRange` and `@rangeAccess`; the changelog lists the full set.
- Keeps a construct it cannot represent as a typed `Unsupported` instead of dropping it.

## What it does not do

- It does not plan, address or fetch segments, track the live edge, read a clock or talk to a server. That is `dash-runtime` and `broadcast-client`.
- An `EventStream` Event whose payload is foreign-namespace XML is parsed as unsupported and refused on write, with a typed error.
- It is `std` only.

## Standards

| Standard | Edition | Scope | Status |
|---|---|---|---|
| ISO/IEC 23009-1 (MPEG-DASH) | 2026, sixth edition | MPD model, segment addressing, descriptors, `xs:duration` | Partial: the model above; writer checked against the ISO edition 6 XSD |

## Feature flags

None.

## Examples

`parse_mpd`, `build_mpd`, `segment_urls` and `live_mpd`, run with `cargo run -p broadcast-dash --example <name>`.

## Related crates

Reads XML through `broadcast-common` (its `xml` flag), which Smooth Streaming's `broadcast-smooth` shares. Used by `dash-runtime`, `transmux` and `broadcast-net` (its `dash` flag). [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0.

## Licence

MIT OR Apache-2.0, at your option.
