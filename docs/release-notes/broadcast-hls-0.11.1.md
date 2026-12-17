# broadcast-hls 0.11.1

_Released 2026-12-17._

## Security

A playlist with a large `EXT-X-MAP` or `EXT-X-KEY` URI used to be copied into every segment it applied to, so a hostile playlist could make a parser hold the URI size times the segment count. Maps and keys are now shared handles (`SharedMap`, `SharedKey`) held once, and whole-playlist rendering is linear instead of re-reading every earlier key for each segment (#4938, #4957).

## Highlights

- `MasterPlaylist::parse_tolerant` and `parse_with_options` read `#EXT-X-MEDIA`, `#EXT-X-STREAM-INF` and `#EXT-X-I-FRAME-STREAM-INF` with safe defaults where a value cannot be represented, and keep each entry's source line and original attributes for validators (#4878).
- A strict parse that refuses an `#EXT-X-MEDIA` rule returns `Error::MasterAttributeViolation` with a typed `MasterAttributeViolationKind` instead of prose.

## Upgrading

`MediaSegment::map` and `OpenSegment::map` hold a `SharedMap`; `segment_keys`, `segment_key_results`, `open_segment_key` and `keys_at_maps` yield `SharedKey`; `Error::UnsupportedKeyFormat::keyformat` is an `Arc<str>`. These are technically breaking and ship as a patch under the workspace's 0.x policy.

## Changes in detail

### Changed

- Technically breaking: `MediaSegment::map` and `OpenSegment::map` now hold `SharedMap`, a cheap shareable handle to one `EXT-X-MAP`: parsing a playlist with a large map no longer allocates a copy of it for every segment (#4938). `OpenSegment::with_map` accepts either a `MapTag` or a `SharedMap`; `SharedMap::same_source` compares handles without reading their contents.
- Technically breaking: `MediaPlaylist::segment_keys`, `segment_key_results` and `open_segment_key` now yield `SharedKey` handles instead of `MediaKey` values, and `Error::UnsupportedKeyFormat::keyformat` is an `Arc<str>` instead of a `String`, so resolving keys is linear in the input rather than the product of key size and segment count (#4938).
- Technically breaking: `MediaPlaylist::keys_at_maps` now returns `Option<SharedKey>` for each map line instead of an owned `MediaKey` (#4938).
- `SharedMap::source_id` now documents that its identity is valid only while the handle is alive (#4938).
- Whole-playlist rendering carries key-validation state forward instead of re-parsing every preceding segment's key lines for each segment, so `to_m3u8` is linear in the playlist (#4957). Output bytes are unchanged.
- Strict `#EXT-X-MEDIA` attribute refusals that previously returned `Error::HlsParse` now return `Error::MasterAttributeViolation` with a typed `MasterAttributeViolationKind`, so a caller can match the exact rule without inspecting prose (#4878).

### Added

- `SharedMap::source_id` exposes a process-local identity so a caller can intern repeated handles without reading their contents (#4938).
- `MasterPlaylist::parse_with_options` and `MasterPlaylistParseOptions::tolerant` extend the existing parser with a tolerant read of `#EXT-X-MEDIA`, `#EXT-X-STREAM-INF` and `#EXT-X-I-FRAME-STREAM-INF`: typed fields keep safe defaults where the wire value cannot be represented. Strict `parse` still rejects the same inputs; its failures are now typed where a master-attribute rule names the construct (#4878).
- `Error::MasterAttributeViolation` and `MasterAttributeViolationKind` report which `#EXT-X-MEDIA` rule a strict parse refused, so a validator can match the rule without inspecting the error text (#4878).
- `MasterPlaylist::parse_tolerant` returns a `TolerantMasterPlaylist`; `media_source`, `variant_source` and `iframe_variant_source` expose each entry's 1-based source line and original, quoted/bare attributes through `SourceMeta`. The public `MediaRendition`, `Variant` and `IFrameVariant` structs keep their original field sets, so existing struct literals and pattern matches still compile (#4878).

### Documentation

- README example reads its one small document through `broadcast_common::bounded` with an explicit limit instead of `std::fs::read`.

---

Published from tag `broadcast-hls-v0.11.1`.
