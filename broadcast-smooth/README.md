# broadcast-smooth

[![Crates.io](https://img.shields.io/crates/v/broadcast-smooth.svg)](https://crates.io/crates/broadcast-smooth)
[![docs.rs](https://img.shields.io/docsrs/broadcast-smooth)](https://docs.rs/broadcast-smooth)

Microsoft Smooth Streaming (MS-SSTR) client Manifest syntax: a typed model with parse and serialize.

```toml
[dependencies]
broadcast-smooth = "0.5"
```

## What it does / what it does not

**Does:** parse an MS-SSTR client Manifest (the `SmoothStreamingMedia` document a Smooth server serves at `/Manifest`) into `SmoothManifest`/`StreamIndex`/`QualityLevel`/`C`, and render it back with `to_xml()`. It covers the elements and attributes of the client manifest listed under "Standards supported": `MajorVersion`/`MinorVersion`/`Duration`/`TimeScale`, the live/DVR attributes (`IsLive`, `DVRWindowLength`, `LookAheadFragmentCount`), `Protection`/`ProtectionHeader`, each `StreamIndex` (`Type`, `Name`, `Subtype`, `Chunks`, `QualityLevels`, `TimeScale`, `Url`), its `QualityLevel`s (bitrate, FourCC, `CodecPrivateData`, geometry and audio parameters) and its `c` timeline (`t`/`d`/`r`/`n`). The `FourCc` of a `QualityLevel` is typed, `<CustomAttributes>` are parsed and written, and fragment-URL templates resolve through `StreamIndex::resolve_fragment_url` (with `FragmentUrlPattern` and `stream_name`, shared with the origins), and the `c` timeline expands (bounded) through `StreamIndex::enumerate_chunks`. It was extracted from `transmux` (issue #2356) so a caller that only needs the manifest does not pull in the container-muxing hub; `transmux` keeps the Smooth fragments and the codec-config glue (`track_spec_from_quality_level`).

**Does not:** fetch anything or run a client (`broadcast-client` drives Smooth pull, `multimux` serves it), produce fragments (`transmux`'s `SmoothPackager`), synthesise an init segment from `CodecPrivateData` (`transmux::track_spec_from_quality_level`), or interpret the `ProtectionHeader` text (it is carried opaquely; PlayReady parsing belongs to a DRM crate).

## How output differs from input

The serializer builds the document from the typed model alone; nothing is echoed from the parsed source. Byte-identity with a parsed document is therefore not promised. In practice a real manifest round-trips to the same model, with these differences:

- attribute order is the writer's, not the source's; the declaration is always `<?xml version="1.0" encoding="utf-8"?>`, indentation is two spaces, and elements without children are written self-closing;
- attributes the model has no field for are dropped, as are unknown child elements and foreign-namespace content (`ProtectionHeader@SystemID` is such an attribute);
- `IsLive` is written `"TRUE"` when set (a source spelling it another way, e.g. `"1"`, is read as false);
- a duplicate attribute keeps its first value.

Every `c` element is written exactly as the model holds it — one element per entry, each attribute only when set (`n`, `t`, `d`, `r`) — so a model re-parses to itself; a writer that numbers its chunks or expands a `t` + `r` run does that in the model it builds.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| Microsoft MS-SSTR, client manifest (section 2.2.2; held revision 11.0, 19 Nov 2024) | `SmoothStreamingMedia`: version, duration, timescale, `IsLive`, DVR window; `Protection` headers with their system id; `StreamIndex` type, name, subtype, chunks, URL pattern, largest and display size, parent stream; `QualityLevel` bitrate, FourCC, codec private data, size, NAL length size, audio parameters; custom attributes; the look-ahead count under both names (`LookaheadCount` of the text, `LookAheadFragmentCount` that real manifests write); the `c` timeline | both | the `HTTPLiveStreamingMedia` element; vendor attributes of another XML namespace |
| MS-SSTR section 2.2.2.4 | Fragment URL pattern: substitute bitrate and start time, expand the `c` timeline (bounded) | read | none known (not compared with the text) |
| MS-SSTR | `ProtectionHeader` content | read | kept as text, not taken apart (PlayReady is not parsed here) |

Not there at all: fragment responses (section 2.2.4; `transmux` has them). By design: no fetching and no client (`smooth-runtime`).

## Features

| Feature | Default | Description |
|---|---|---|
| `std` | yes | Links the standard library and enables `broadcast-common/xml`; the crate is plain `std` (like `dash-runtime`). |
| `manifest` | yes | Implies `std` and `broadcast-common/xml`; the client Manifest surface is always compiled, so this feature only selects those dependencies. |

## Quick start

Parse the committed fixture ffmpeg's `smoothstreaming` muxer wrote (`fixtures/smooth/av/Manifest`) and render it back:

```rust
use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;
use broadcast_smooth::{SmoothLimits, SmoothManifest};
use std::path::Path;

const MANIFEST_FILE: Limit = Limit::new("Smooth manifest file", 4 << 20);

let limits = || SmoothLimits::for_profile(broadcast_core::Profile::Server)
    .with_xml(XmlLimits::for_profile(broadcast_core::Profile::Server)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(2 * 65_536)
        .with_max_attributes(256))
    .with_max_chunk_run(100_000)
    .with_max_codec_private_data_hex_len(65_536);

// A committed fixture, resolved at run time (here: the workspace path).
let path = Path::new(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../fixtures/smooth/av/Manifest"
));
let xml = read_file_bounded_string(path, MANIFEST_FILE)?;
let manifest = SmoothManifest::parse(&xml, limits())?;
for stream in &manifest.streams {
    println!(
        "{}: {} quality level(s)",
        stream.stream_type.name(),
        stream.qualities.len()
    );
}
assert_eq!(SmoothManifest::parse(&manifest.to_xml()?, limits())?, manifest);
# Ok::<(), Box<dyn std::error::Error>>(())
```

## Runnable examples

- `cargo run -p broadcast-smooth --example parse_manifest` parses the committed fixture and prints its streams.
- `cargo run -p broadcast-smooth --example build_manifest` builds a live/DVR manifest with a `Protection` header from the typed model.

## Testing

- Round trip on real data: every manifest under `fixtures/smooth/**` and `fixtures/golden/smooth/*.xml` (the byte goldens recorded from `transmux`'s writer) must serialize and re-parse to an equal model, and the serializer must be a fixed point.
- The `smooth_manifest_parse` fuzz target parses arbitrary input and round-trips every accepted document.

Fixtures are resolved with the workspace `test-fixtures` crate.

## Licence

MIT OR Apache-2.0.
