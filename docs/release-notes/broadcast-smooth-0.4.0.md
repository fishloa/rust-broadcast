# broadcast-smooth 0.4.0

_Released 2026-12-04._

This release gives Smooth Streaming one typed name and URL-pattern model, and moves the manifest's hostile-input bounds to the caller. It follows broadcast-smooth 0.3.0 and joins the broadcast-core 0.1 contract. It is a breaking release: parsing takes a `SmoothLimits`, fragment URLs take a `QualityLevel`, and several constants and re-exports are gone.

## Highlights

- `FragmentUrlPattern` is the one MS-SSTR §2.2.2.4 name and expansion model shared by clients, origins and writers. It accepts both token spellings the grammar allows, validates strictly, and `StreamIndex::resolve_fragment_url` uses it; a client no longer requests a literal `{CustomAttributes}` (R4-1, #4697).
- `QualityLevel` carries its `<CustomAttributes>` as typed `CustomAttribute` values, parsed and written round-trip exact. URL expansion fills `{CustomAttributes}` with `<name>=<value>` pairs in document order (#4697).
- `FourCc` types the `QualityLevel@FourCC` spellings (`H264`, `AVC1`, `AACL`, `AACH`, `stpp`, `wvtt` and the HEVC forms) with `name()`, `Display` and case-insensitive `parse`/`matches`, replacing string constants in `transmux` (#4246).
- Hostile-manifest bounds are caller-supplied: `SmoothManifest::parse` takes `SmoothLimits { xml, max_chunk_run, max_codec_private_data_hex_len }`, and overrun errors name the breached bound (#4560).

```rust
use broadcast_smooth::{SmoothLimits, SmoothManifest};
use broadcast_common::xml_chars::XmlLimits;

let limits = SmoothLimits {
    xml: XmlLimits {
        max_bytes: 16 * 1024 * 1024,
        max_depth: 64,
        max_elements: 100_000,
        max_attribute_bytes: 64 * 1024,
        max_attributes: 256,
    },
    max_chunk_run: 10_000,
    max_codec_private_data_hex_len: 64 * 1024,
};
let manifest = SmoothManifest::parse(text, limits)?;
```

## Breaking changes and migration

### Limits and parsing

- `MAX_CHUNK_RUN` and `MAX_CODEC_PRIVATE_DATA_HEX_LEN` are deleted; MS-SSTR sets neither, so pass them in `SmoothLimits` (#4560).
- `SmoothManifest::parse` takes the caller's `XmlLimits`; `parse_with_limits` and `default_limits` are deleted (#4489). Change a call to `SmoothManifest::parse(text, &limits)`.
- `SmoothParseError::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` names the bound) instead of `{ limit: XmlLimit, max }`.
- `ChunkRunTooLong` and `CodecPrivateDataTooLong` carry `max`, the bound that was breached (#4560).

### Fragment URLs and types

- `StreamIndex::resolve_fragment_url`, `expand_fragment_url` and `FragmentUrlPattern::expand` take `&QualityLevel` instead of a bitrate, so expansion can fill `{CustomAttributes}` (MS-SSTR §2.2.2.4, §2.2.3). `QualityLevel` gains `custom_attributes` and `with_custom_attribute`; `FragmentUrlPattern` gains `with_custom_attributes` and `has_custom_attributes` (#4697).
- Wire-contract items come from `broadcast_core`, not `broadcast_common`; use `broadcast_core::{Parse, Serialize}`.
- Struct-like error variants are `#[non_exhaustive]`: use `..` in patterns and constructors from other crates.

### Contract

- Follows the broadcast-core 0.1 contract: shared error kinds are `#[non_exhaustive]` with `Kind::new(..)`, bit writes past the end are `OutputBufferTooSmall`, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage reports carry `broadcast_core::ids::TrackId` with `with_*` builders.

## Fixed

- No fixes are listed in this release's CHANGELOG section; the changes above are the whole entry set.

## Full changelog

### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `MAX_CHUNK_RUN` and `MAX_CODEC_PRIVATE_DATA_HEX_LEN` are deleted: neither number is protocol-derived (MS-SSTR bounds neither), so the caller supplies both. `SmoothManifest::parse` takes a `SmoothLimits { xml, max_chunk_run, max_codec_private_data_hex_len }`, `StreamIndex::enumerate_chunks(max_chunk_run)` and `hex_decode(s, max_len)` take the bound, and `ChunkRunTooLong`/`CodecPrivateDataTooLong` carry the `max` they breached (#4560).
- `SmoothManifest::parse` takes the caller's `XmlLimits`; `parse_with_limits` and `default_limits` are deleted (#4489).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `SmoothParseError::TooLarge` carries `broadcast_core::error::LimitExceeded` (`what` is the bound name) instead of `{ limit: XmlLimit, max }`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `StreamIndex::resolve_fragment_url`, `expand_fragment_url` and `FragmentUrlPattern::expand` take the `&QualityLevel` instead of a bitrate, so the one expansion fills `{CustomAttributes}` (MS-SSTR §2.2.2.4, §2.2.3) with the level's `<name>=<value>` pairs, comma-separated, in document order. `QualityLevel` gains `custom_attributes: Vec<CustomAttribute>` (parsed from, and written as, the `CustomAttributes` child, round-trip exact) and `with_custom_attribute`; `FragmentUrlPattern` gains `with_custom_attributes`/`has_custom_attributes` and parses and prints the placeholder. A client no longer requests the literal `{CustomAttributes}`.

### Added

- `FragmentUrlPattern` (the `UrlPattern` of MS-SSTR section 2.2.2.4, buildable only from a valid track name or parsed strictly, with `for_stream`, `track_name` and `expand`), `UrlPatternError`, `stream_name`, `FIRST_STREAM_ORDINAL` and `expand_fragment_url`: the one name, pattern and expansion that clients, origins and writers share (both token spellings the grammar allows are expanded); `StreamIndex::resolve_fragment_url` is that expansion (R4-1, #4697).
- `FourCc`: the `QualityLevel@FourCC` values (`H264`, `AVC1`, `AACL`, `AACH`, `stpp`, `wvtt`, and the HEVC spellings) as a typed enum with `name()`, `Display`, case-insensitive `parse`/`matches` and `canonical`, replacing the string constants in `transmux` (#4246).

---

Published from tag `broadcast-smooth-v0.4.0`.
