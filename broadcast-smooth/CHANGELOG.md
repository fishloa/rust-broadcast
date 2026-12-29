# Changelog

All notable changes to `broadcast-smooth` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.2] - 2026-12-29
### Added

- The attributes MS-SSTR §2.2.2 lists and the model dropped: `ProtectionHeader@SystemID` (`Protection::system_id`, and `Protection::further_headers` for the second and later `ProtectionHeader` of a `Protection`), `StreamIndex@MaxWidth`/`MaxHeight`/`DisplayWidth`/`DisplayHeight`/`ParentStreamIndex`/`ManifestOutput`, and `QualityLevel@NALUnitLengthField`. An unprefixed attribute the specification does not define (`VendorExtensionAttribute`) on `SmoothStreamingMedia`, `StreamIndex` or `QualityLevel` is kept in `extra_attributes` and written back; foreign-namespace attributes are still dropped (#5284).

### Changed

- Dependencies: `quick-xml` 0.43; the XML error message of a malformed manifest keeps its wording and position.
- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Fixed

- `SmoothStreamingMedia@LookaheadCount`, the name the specification gives, is read as well as `LookAheadFragmentCount`, which servers write; the writer keeps `LookAheadFragmentCount` (#5284).

### Security

- A long namespace URI in a manifest is no longer copied for every element and prefixed attribute below it, so memory and work follow the length of the manifest (#5214).

## [0.5.1] - 2026-12-17
### Documentation

- README example reads its one small document through `broadcast_common::bounded` with an explicit limit instead of `std::fs::read`.

## [0.5.0] - 2026-12-08
### Changed

- Technically breaking: `SmoothLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## [0.4.1] - 2026-12-05

### Added

- `SmoothLimits::for_profile` sizes the chunk-run and codec-private-data caps for the four deployment profiles (#4766).

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).
- `SmoothLimits::for_profile` codec-private-data cap is 256 KiB on every profile (was 4/16/64/256 KiB) (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.4.0] - 2026-12-04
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

## [0.3.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Changed
- Internal: `SmoothParseError` derives `thiserror::Error` (messages unchanged) and now implements `core::error::Error` without the `std` feature too (#3962).
### Tests
- A second `Protection`/`ProtectionHeader` never replaces the first, malformed XML keeps its reader position and message, and every `SmoothParseError` variant's `Display` text is asserted literally (#3040).
- `hex_decode` accepts exactly `MAX_CODEC_PRIVATE_DATA_HEX_LEN` characters and rejects more, and `default_limits` admits twice that so an oversized `CodecPrivateData` reports the typed error rather than a generic limit (#3039).
- `enumerate_chunks`' `c@r` caps are pinned at their edges: a zero-length run between equal explicit times is accepted, one run of exactly `MAX_CHUNK_RUN` is accepted, `MAX_CHUNK_RUN + 1` and several runs summing over the cap are `ChunkRunTooLong` (#3038).
- `StreamIndex::same_stream` is pinned on `Type` + `Name` + `Url` separately, including two audio streams distinguished only by `Name` (#3037).

## [0.2.1] - 2026-11-17
### Fixed
- `SmoothManifest::to_xml` refuses an attribute value or `ProtectionHeader` text holding a character outside the XML 1.0 §2.2 `Char` production (`ManifestWriteError::InvalidChar`, the shared `broadcast_common::xml_chars::WriteRefusal`) instead of writing a manifest every reader rejects (#2843).

## [0.2.0] - 2026-11-15
### Changed
- `SmoothParseError` gains `From<broadcast_common::xml_chars::XmlCharError>`, the typed character-data and namespace failure the shared XML helper now reports (#2646).
- BREAKING: `SmoothManifest::timescale` is `Timescale` and `StreamIndex::timescale` is `Option<Timescale>` (was `u64` / `Option<u64>`); `StreamIndex::with_timescale` takes a `Timescale`. A present `TimeScale` that is zero, wider than 32 bits or not a number is `SmoothParseError::InvalidAttributeValue`; an absent root `TimeScale` resolves to the new `SMOOTH_DEFAULT_TIMESCALE` (10 000 000) and an absent `StreamIndex@TimeScale` stays `None` (#2657).

### Added
- `SMOOTH_DEFAULT_TIMESCALE`: `SMOOTH_TIMESCALE` as a `Timescale`.

### Removed
- Removed the unused `thiserror` dependency and the `thiserror/std` entry in the `std` feature.

## [0.1.0] - 2026-11-14
Initial release: Microsoft Smooth Streaming (MS-SSTR) client Manifest syntax, parse and write,
moved out of `transmux` so the manifest has one model shared by the packager, the client and the
origin (#2356). Plain `std` (the shared XML reader is std-only); `manifest` is a named feature, on with `std`.

### Added
- The MS-SSTR client Manifest model, `SmoothManifest`/`StreamIndex`/`QualityLevel`/`C`, with `parse`/`parse_with_limits` (through the bounded `broadcast_common::xml` reader) and `to_xml`. It covers the live/DVR attributes, `Protection`/`ProtectionHeader`, `StreamIndex@QualityLevels` and the `c@n` fragment number. `to_xml` writes exactly the model (one `c` per `chunks_list` entry, each attribute only when set), so `parse(to_xml(m)) == m`.
- `SmoothManifest::new`/`with_duration`/`live`/`with_protection` and the `StreamIndex`/`QualityLevel`/`C` builders; the public structs are `#[non_exhaustive]`.
- `StreamIndex::enumerate_chunks`: bounded `c@r` expansion with MS-SSTR §2.2.2.6 semantics: `r` is one-based (`r = 0` is `SmoothParseError::InvalidRepeatCount`), a `c` without `@d` takes its duration from the next `@t` (`MissingDuration` when there is none; `IndivisibleRun` when a run does not divide the span), and an explicit `@t` that repeats or steps back is `NonMonotonicTime`.
- `resolve_fragment_url` (fragment-URL token substitution) and the input caps `MAX_CHUNK_RUN` and `MAX_CODEC_PRIVATE_DATA_HEX_LEN`.
