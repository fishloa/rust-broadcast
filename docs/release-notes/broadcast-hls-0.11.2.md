# broadcast-hls 0.11.2

_Released 2027-01-01._

For tools that write or read HLS playlists. Playlists that could not be read or written back before (a title with a quote, a rendition report without `LAST-MSN`, a `PART-HOLD-BACK` between two and three part targets, both preload hints) now work, and a written playlist keeps the order of `EXT-X-MAP` and `EXT-X-KEY`.

## Behaviour change for readers and writers

- A `PART` preload hint and a `MAP` preload hint are both kept; the second no longer replaces the first (#5286). `preload_hint_*` holds the first `PART` hint. An unknown `TYPE` is kept as a line.
- An `#EXT-X-RENDITION-REPORT` without `LAST-MSN` is accepted (it takes the playlist's media sequence number) instead of making the playlist unreadable; an unreadable report or hint is kept as a line and reported as a diagnostic (#5286).
- A `PART-HOLD-BACK` between two and three part targets is kept on reading and writing; it was raised to three (#5286).
- `IV` and `KEYID` are written in uppercase hex digits (#5294).
- An `EXT-X-MAP` written before an `EXT-X-KEY` stays before it when the playlist is written again, so the key does not cover the init section (#5294).
- Only the last `EXT-X-MAP` before a segment counts; a map that repeats the previous segment's map under a different key is written again (#5294).
- Diagnostics are ordered by kind, then line, so a playlist written and read again reports them in the same order (#5286).

## Fixed

- An `#EXTINF` title with a `"` can now be written (#5286). An empty `RECENTLY-REMOVED-DATERANGES` is written back (#5286).

## New

- `MediaPlaylist::render_segments(range)` renders a range in one pass (#5294).
- `PreloadHint`, `LowLatencyConfig::other_preload_hints` (`with_other_preload_hints`), `LowLatencyConfig::preload_hints`, `SkipInfo::states_removed_dateranges`, `ParseDiagnosticKind::{InvalidPreloadHint, InvalidRenditionReport, DuplicateVersion}` (#5286, #5294).
- `TolerantMasterPlaylist::diagnostics` and `MasterPlaylist::parse_with_diagnostics`: a second `#EXT-X-VERSION` is parsed and reported (#5294).
- `SharedMap::map_position` and `with_map_position`.

## Upgrading

No API break. Operators who generate playlists from this crate get the corrected forms automatically.

---

Published from tag `broadcast-hls-v0.11.2`.
