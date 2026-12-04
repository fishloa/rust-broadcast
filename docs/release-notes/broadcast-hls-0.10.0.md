# broadcast-hls 0.10.0

_Released 2026-12-04._

This release makes HLS playlist parsing and rendering preserve the producer's text more faithfully, and it moves the bounds on playlist reads to the caller. It follows broadcast-hls 0.9.0 and brings the crate onto the broadcast-core 0.1 contract. It is a breaking release: parse calls now take explicit limits, several names and re-exports changed, and error variants are non-exhaustive.

## Highlights

- Playlist models now preserve what a producer wrote, even when the tag is malformed or unmodelled. Duplicate unmodelled attributes are replaced by name, dangling `EXTINF` lines stay in their wire position, and an `EXT-X-PROGRAM-DATE-TIME` line that does not parse is kept verbatim so `parse(render(parse(x)))` equals `parse(x)` again (#4706, #4712, #4713).
- `#EXT-X-KEY` is written once, from the segment's own `pre_tags` line. A key whose wire spelling differs from the typed rendering (an uppercase `IV`, for instance) no longer produces two key tags on re-parse, including at a key change and after `METHOD=NONE` (#4215).
- `DateRange` is the workspace's single `EXT-X-DATERANGE` model. `DateRange::from_parts` builds the base attributes in canonical order, `DateRange::scte35` decodes the SCTE 35 payload, and the `X-` setters accept quoted values, identifier lists and decimals while refusing `"`, CR or LF in ad-server text (#4227).
- Reading a key in effect at an `#EXT-X-MAP` line is now a playlist-syntax question answered by `MediaPlaylist::keys_at_maps`. Clients no longer have to infer it from segment order, and a map restating the current map is handled (#4233).
- A caller can identify a playlist without parsing it: `PlaylistKind::of` and `PlaylistSignature::of` work from the signature tags of a text, and `PlaylistLines::daterange` gives the `EXT-X-DATERANGE` lines with their line numbers (#4233, #4451).
- `SessionKey::to_tag_line` and `SessionKey::parse` are the one renderer and parser for a key tag; `MediaPlaylist::to_m3u8` and `segment_keys` use them, so a key has the same line whether parsed or built in code.

```rust
use broadcast_hls::MediaPlaylist;

let keys_at_maps = MediaPlaylist::keys_at_maps(text);
```

## Breaking changes and migration

### Type names and imports

- `ByteRange` is renamed `SubRange`; fields, `Display` and the `<n>[@<o>]` wire form are unchanged. Import the resolved range type from `broadcast_core::range` instead.
- `CencScheme` is no longer re-exported: use `broadcast_core::cenc::CencScheme` (#4560).
- Wire-contract items (`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) come from `broadcast_core`, not `broadcast_common`. Use `broadcast_core::{Parse, Serialize}`.
- The conversions to and from the resolved byte range and `ZeroLengthRange` are deleted; use `broadcast_net::range_conv` (feature `hls`) over `broadcast_core::range::ByteRange` (#4403, #4672).

### Limits and parsing

- `MediaPlaylist::parse` and `MasterPlaylist::parse` take `&limits::Limits`. The limit-less `parse` and `parse_with` are gone, `Limits` has no `Default` and is no longer `#[non_exhaustive]`, and the `MAX_*` constants are deleted (#4489). Change `MediaPlaylist::parse(text)` to `MediaPlaylist::parse(text, &limits)`.
- Struct-like error variants are `#[non_exhaustive]`: add `..` to patterns and build them through their constructors.

### Contract and values

- Follows the broadcast-core 0.1 contract: shared error kinds are `#[non_exhaustive]` with `Kind::new(..)`, bit writes past the end are `OutputBufferTooSmall`, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage reports carry `broadcast_core::ids::TrackId` with `with_*` builders.
- An `X-` client attribute may now be lowercase hexadecimal as well as uppercase and both decode identically; `SCTE35-*` still requires uppercase, and `set_scte35` writes the canonical spelling.
- `DateRange::set_scte35`/`with_scte35` write an uppercase `0x`-prefixed value, so a render cannot produce a hexadecimal sequence the parser refuses.

## Fixed

- **Round trips:** overflowing `BYTERANGE` and preload-hint ranges (#4710); duplicate unmodelled attribute names found by `dvr_playlist` (#4713); dangling `EXTINF`/`BYTERANGE` (#4712); malformed `EXT-X-PROGRAM-DATE-TIME` (#4706); duplicated key and `PROGRAM-DATE-TIME` lines, with a pin that a hand-built segment needs no timing tag (#4215, #4216).
- **Attribute lists:** file order is preserved for unmodelled attributes and a parsed `EXT-X-PART-INF` without `PART-TARGET` keeps its extras; `PART-HOLD-BACK` is never fabricated (#4215).

## Full changelog

### Fixed

- An overflowing `BYTERANGE` or preload-hint range parses and keeps its values; the consumer that resolves it refuses only that segment (#4710).
- A repeated `#EXT-X-SERVER-CONTROL`, `#EXT-X-PART-INF` or `#EXT-X-PRELOAD-HINT` tag no longer collects the same unmodelled attribute twice: a later occurrence replaces an attribute of that name (as it does the modelled ones) and the list stays one entry per name, sorted, so the playlist rendered from it parses back instead of failing with `DuplicateAttribute`. Found by the `dvr_playlist` fuzz target (#4713).
- A dangling `EXTINF` or `EXT-X-BYTERANGE` (no URI follows) is still reported as `DanglingSegmentTags`, and its line is now kept in the next segment's (or the open segment's) `pre_tags`, so a render reproduces it and a re-parse reports it again (#4712).
- Unmodelled attributes of every attribute-list tag are carried in file order, not sorted by name, so a render reproduces them in place; a parsed `EXT-X-PART-INF` with no `PART-TARGET` keeps its extra attributes; a stated `PART-HOLD-BACK` parses to the value a render writes (never below three part targets) while an absent one stays absent and is no longer fabricated by a render; a `MAP` before any part is not recorded on the open segment; a dangling `EXTINF`/`BYTERANGE` keeps its wire position among the pre-tags.
- A malformed `EXT-X-PROGRAM-DATE-TIME` is still reported as `InvalidProgramDateTime`, and its line is now kept verbatim in the segment's tags so a render reproduces it and a re-parse reports it again: `parse(render(parse(x)))` equals `parse(x)` (#4706).
- `MediaPlaylist::to_m3u8` and `render_segment` wrote an `#EXT-X-KEY` twice when its wire line differed from the typed rendering of the same key (an uppercase `IV`, for one): the segment's own line and a normalised copy both appeared, so a re-parse held two key tags. The key tag is now written once, verbatim, from `pre_tags`, and parse, render and re-parse give an equal model. Regression tests cover a key before the first segment, a key change mid-playlist and `METHOD=NONE` after a keyed run, plus every committed playlist (#4215).
- A hand-built segment whose `pre_tags` also held its `#EXT-X-PROGRAM-DATE-TIME` line rendered it twice; it is now written once from the typed field (#4215).
- `render_segment` documents that a hand-built segment needs no timing or other tag, and a test pins it: broadcast-hls refuses no such segment (#4216).

### Breaking

- `ByteRange` is renamed `SubRange` (type name only: its fields, `Display` and wire form `<n>[@<o>]` are unchanged). It is a manifest syntax type with an optional offset, not a resolved range, and no longer shares a name with `broadcast_core::range::ByteRange`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `CencScheme` is no longer re-exported; import `broadcast_core::cenc::CencScheme` (#4560).
- `MediaPlaylist::parse` and `MasterPlaylist::parse` take the caller's `&limits::Limits`; the limit-less `parse` and `parse_with` are gone, and `Limits` has no `Default`, is no longer `#[non_exhaustive]` (a caller builds the literal) and the `MAX_PLAYLIST_BYTES`, `MAX_SEGMENTS` and `MAX_SEGMENT_BYTES` constants are deleted (#4489).
- The conversions to and from the resolved byte range, and `ZeroLengthRange`, are deleted: they are the functions of `broadcast_net::range_conv` (feature `hls`) over `broadcast_core::range::ByteRange`, so this crate does not name that type (#4403, #4672).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- An `X-` client attribute may now be a lowercase hexadecimal-sequence as well as an uppercase one: §4.4.5.1's `X-` value kinds admit a producer's byte-exact spelling (`X-TITLE-UTF8=0x446965…`), and the two decode identically. `SCTE35-CMD`/`-OUT`/`-IN` still require uppercase digits (their own rule), and `set_scte35` writes the canonical uppercase spelling.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `PartIndex::saturating_next`, which `hls-runtime`'s origin used on `media_plane::ids::PartIndex` before that type was merged into this one.
- `PlaylistLines::daterange` and `DateRangeLine`: the `#EXT-X-DATERANGE` lines of a playlist text with their line numbers, each readable through `DateRangeLine::parse` (#4560).
- `SessionKey::to_tag_line`: renders a key as the one `#EXT-X-KEY:<attribute-list>` line a Media Playlist carries (`METHOD` first, then the present `URI`/`IV`/`KEYFORMAT`/`KEYFORMATVERSIONS`, then the unmodeled attributes), plus `SessionKey::parse`, its exact inverse. `MediaPlaylist::segment_keys` and `to_m3u8` render through the one helper, so a key's rendered line is the same whether it came from a parse or was built in code.
- `MediaPlaylist::keys_at_maps`: every `#EXT-X-MAP` line of a Media Playlist text with the identity-`KEYFORMAT` `#EXT-X-KEY` in effect at that line (RFC 8216bis §4.4.4.4, §4.4.4.5). It reads the text because the parse keeps neither the order of a key and a map written before the same segment nor a map line restating the map in effect (#4233).
- `MediaSegment::key_tags`: each `#EXT-X-KEY` line of a segment's `pre_tags`, verbatim, with the key it states (#4233).
- `SessionKey::effective_keyformat`: the key's `KEYFORMAT`, `"identity"` when the attribute is absent (#4233).
- `PlaylistKind` and `PlaylistKind::of`: whether a text is a Multivariant or a Media Playlist, by the `#EXT-X-STREAM-INF` tag only a Multivariant Playlist carries, without parsing it (#4233).
- `KEY_MATERIAL_LEN`: the 16 bytes of a CENC key id and an `EXT-X-KEY` `IV`, already the array length in `SessionKey::iv` and `cenc_ext_x_key`, is now public so callers can name it.
- `DateRange` is now the workspace's one `EXT-X-DATERANGE` model: `timed-metadata` maps SCTE-35 onto it and `ssai-runtime` renders its Interstitial tag with it, so neither hand-builds tag text any more (#4227). New on it:
  - `DateRange::from_parts`, building the base §4.4.5.1 attributes (`ID`, `CLASS`, `START-DATE`, `DURATION`, `PLANNED-DURATION`, the `SCTE35-*` payload) in canonical order.
  - `DateRange::scte35`, decoding an `SCTE35-CMD`/`-OUT`/`-IN` hexadecimal-sequence to its `Scte35Kind` and splice_info_section bytes.
  - `DateRange::set_quoted_client_attr`, `set_identifier_list` and `set_float_client_attr` (and the `identifier_list`/`float_client_attr` readers): typed setters for a quoted `X-` value, a quoted comma-separated identifier list (`X-SNAP`, `X-RESTRICT`; a `"`, `,`, CR or LF in an identifier is `DateRangeError::InvalidIdentifierListToken`) and an unquoted decimal (`X-RESUME-OFFSET`, `X-PLAYOUT-LIMIT`). A `"`, CR or LF in an ad-server-supplied value is refused, never rendered into the tag list.
  - `INTERSTITIAL_CLASS` and the `INTERSTITIAL_ASSET_URI`/`_ASSET_LIST`/`_RESUME_OFFSET`/`_PLAYOUT_LIMIT`/`_SNAP`/`_RESTRICT` attribute-name constants, the HLS Interstitials set of Appendix D §D.2.
  - `DateRange::set_start_text`, `start_text`, `set_client_attr_hex`, `set_float_client_attr_text` and `client_attr_str`: producers that keep a caller's own spelling write it unchanged — a `START-DATE` in its original text (`...:44Z`, `...:44.500Z`, a `+01:00` offset), a decimal as the producer fixed it, a lowercase hex payload (the DVR archive's byte-exact `X-TITLE-UTF8=0x446965…` title). `DateRange::from_parts` takes the `START-DATE` text.
  - A setter on a name the tag does not carry yet now installs the value and validates the tag with it, instead of leaving the stored tag unrenderable (`set_client_attr`/`set_quoted_client_attr`/`set_client_attr_hex`).
- `DateRangeError::InvalidIdentifierListToken`.
- `PlaylistSignature::of` (Multivariant, Media, Both or Undetermined, from the signature tags of a text) and `PlaylistLines::scan` (the `#EXTM3U`, `#EXT-X-TARGETDURATION` and `#EXTINF` lines, with their line numbers, of a text that may not parse), so a validator need not re-read the tag lines itself (#4451).

### Changed

- `DateRange::set_scte35`/`with_scte35` write the canonical `0x`-prefixed uppercase spelling, so a caller cannot render a hexadecimal-sequence that `parse_tag_line` would then refuse.
- `PlaylistKind::of` treats `#EXT-X-I-FRAME-STREAM-INF` as a Multivariant Playlist tag, and both tags must now be followed by the `:` of their attribute list (#4451).

---

Published from tag `broadcast-hls-v0.10.0`.
