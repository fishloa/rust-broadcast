# Changelog

All notable changes to `broadcast-hls` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.2] - 2027-01-01
### Added

- `MediaPlaylist::render_segments(range)`: the segments of a range in one pass; `render_segment` works out what the segments before it leave in effect, which costs as much as they are many (#5294).
- `PreloadHint`, `LowLatencyConfig::other_preload_hints` (`with_other_preload_hints`) and `LowLatencyConfig::preload_hints`; `SkipInfo::states_removed_dateranges`; `ParseDiagnosticKind::{InvalidPreloadHint, InvalidRenditionReport}` (#5286).
- `ParseDiagnosticKind::DuplicateVersion`, `TolerantMasterPlaylist::diagnostics` and `MasterPlaylist::parse_with_diagnostics`: a second `#EXT-X-VERSION` is still parsed and reported (RFC 8216bis §4.4.1.2) (#5294).

### Changed

- Tests only: the wall-clock complexity tests measure thread CPU time through `test_harness::growth::assert_linear` (a pair of sizes 16 times apart), or keep a generous hang guard, so a busy machine does not fail them.
- Documentation: the standards table says what of each standard can be used, whether that part is read or written, and what is still missing (#5269).

### Fixed

- `DecimalSeconds::from_duration` gives the `f64` nearest to the duration's decimal seconds: a duration of 2.28 s was written as `2.2800000000000002`, the sum of its seconds and its fraction as two `f64` (#5310).
- A playlist with a `PART` and a `MAP` preload hint keeps both (RFC 8216bis §6.2.6): the second replaced the first and could take over its byte range. The `preload_hint_*` fields hold the first `PART` hint. A hint of a `TYPE` this crate does not know was read as `PART`; it is now only kept as a line (#5286).
- An `#EXT-X-RENDITION-REPORT` without `LAST-MSN`, which §4.4.5.4 allows, has the media sequence number of the playlist it is in; it made the whole playlist unreadable. A report or a preload hint that cannot be read is kept as a line and reported as a diagnostic, and the playlist stays usable (#5286).
- A `PART-HOLD-BACK` between two and three part targets, which §4.4.3.8 allows, is kept on reading and writing; it was raised to three, so a client played further from the live edge than the server asked for. One under two part targets still becomes three (#5286).
- An `#EXTINF` title with a `"` can be written; such a playlist parsed and then failed to render (#5286).
- An empty `RECENTLY-REMOVED-DATERANGES` is written back (#5286).
- The diagnostics of a parsed playlist are ordered by kind and then line, so a playlist written and read again reports them in the same order; an invalid preload hint or rendition report, kept as a line in the header, used to swap places with a dangling segment tag when re-rendered (#5286).
- `IV` and `KEYID` are written in uppercase hex digits, the form RFC 8216bis §4.2 gives a hexadecimal-sequence (#5294).
- An `EXT-X-MAP` written before an `EXT-X-KEY` stays before it when the playlist is written again, so the key is not read as applying to the initialization section (RFC 8216bis §4.4.4.4, §4.4.4.5). The parse records where the map line stood among its segment's `pre_tags` on the map handle (`SharedMap::map_position`, `SharedMap::with_map_position`; `None` on `OpenSegment::map_position` for an open segment), and `to_m3u8` writes the `#EXT-X-MAP` line from the map there; `pre_tags` holds no map text. A hand-built map has no position and is written after the pre-tags as before (#5294).
- Only the last `#EXT-X-MAP` line before a segment counts (RFC 8216bis §4.4.4.5); an earlier one is dropped. A map that repeats the previous segment's map under a different key is written again (RFC 8216bis §4.4.4.4) (#5294).

## [0.11.1] - 2026-12-17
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

## [0.11.0] - 2026-12-08
### Changed

- Technically breaking: `Limits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

### Added

- `LowLatencyConfig::with_preload_hint_byte_range_start`, `with_preload_hint_byte_range_length`, `with_sc_extra_attrs`, `with_pi_extra_attrs` and `with_ph_extra_attrs`: every field now has a setter.

## [0.10.1] - 2026-12-05

### Added

- `limits::Limits::for_profile(broadcast_core::Profile)`, a preset whose every value is a documented constant, with a typed `with_*` setter for every field (#4766, #4775). The `Server` preset is the bound `multimux` always parsed under. Every profile accepts a 64 MiB segment (a per-unit cap is a ceiling, not an allocation, so it is the same on all four) and a playlist of at least 4 MiB.

### Changed

- `limits::Limits::for_profile` accepts a 16 MiB playlist on every profile (was 4/4/4/16 MiB); the segment cap stays 64 MiB but now comes from the shared 4K unit ceiling (#4809).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.10.0] - 2026-12-04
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

## [0.9.0] - 2026-11-22
### Breaking

- **BREAKING:** `jiff` 0.2 -> 1.0. `ProgramDateTime::from_timestamp` and `ProgramDateTime::timestamp` take and return a jiff 1.x `Timestamp`.
- **BREAKING:** builds against `broadcast-common` 14 (the `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single `broadcast-common` 14.

### Changed

- The `daterange`, `custom_tag` and `options` module docs now cite the private RFC 8216bis transcription paths alongside the clause numbers (#3997).

- `EXT-X-KEY` `IV` parsing decodes through `broadcast_common::hex::hex_decode_into`, replacing a hand-rolled hex loop that carried an `.expect`. Accepted and rejected inputs are unchanged (#3957).
- README and crate-root documentation corrected: `EXT-X-DATERANGE` is typed (`DateRange`/`Cue`/`Scte35Kind`), and `CustomTag`/`CustomTagName`, `ParseOptions`, the append-only renderers and the dangling-segment-tag diagnostic are documented (#4010).

### Added

- `OpenTag` and `OpenSegment::trailing_tags`: the segment-scoped tag lines an open (LL-HLS live-edge) segment carries after at least one of its parts, each with its `pre_tags` index and the number of parts preceding it. A key rotation between two parts now applies only to the parts after it, and a torn playlist re-renders byte-identically (#3931).
- `ParseDiagnosticKind::DateRangeWithoutStartDate`: `MediaPlaylist::parse` reports an `#EXT-X-DATERANGE` with no `START-DATE` that no earlier tag with the same `ID` and a `START-DATE` precedes (RFC 8216bis §4.4.5.1 makes `START-DATE` REQUIRED except for that case). The tag is kept in place. `ParseDiagnostic`'s docs no longer say every reported tag is dropped (#3996).
- `OpenTag` and `OpenSegment::trailing_tags` (`OpenTag` is `#[non_exhaustive]`, built outside the crate with `OpenTag::new`): the segment-scoped tag lines an open (LL-HLS live-edge) segment carries after at least one of its parts, each with its `pre_tags` index and the number of parts preceding it. A key rotation between two parts now applies only to the parts after it, and a torn playlist re-renders byte-identically (#3931, #3995).
- `Scte35Kind` and `DateRange::set_scte35`/`with_scte35`: build an `SCTE35-CMD`/`-OUT`/`-IN` hexadecimal payload on a new DATERANGE through a validated, typed setter (#3925).
- `ParseDiagnosticKind::DanglingSegmentTags`: an `#EXTINF` or `#EXT-X-BYTERANGE` with no following URI line before end of input, or one overwritten by another such tag before its URI, is reported through `MediaPlaylist::diagnostics` instead of being silently dropped, so a reader of a playlist caught mid-write can see the incomplete record (#3925).
- `MediaPlaylist::render_header`, `render_segment(index)` and `render_endlist`: the playlist split into the three pieces an append-only writer emits. Each validates exactly the fields it writes, so no incremental renderer can emit a line `to_m3u8` would reject; with `version` pinned the header and every already-written segment record are unchanged as segments are appended (a property test pins this over every committed media playlist). An out-of-range index is `Error::SegmentIndexOutOfRange` (#3925).
- `ParseOptions` and `MediaPlaylist::parse_with_options`: a vendor tag named in `ParseOptions::segment_scoped_tags` stays attached to the following segment (in its `pre_tags`) instead of being hoisted to the playlist-level `extra_tags`, so a per-segment tag re-renders in its original position. `parse`/`parse_with` delegate with default options and are unchanged (#3925).
- `CustomTag`, `CustomTagName`, `AttributeListError` and `CustomTagNameError`: a vendor tag (`EXT-` prefixed name plus an attribute list) with `parse_tag_line`/`to_tag_line`. The name must be a non-empty §4.1 tag that this crate does not parse as a standard tag (the `EXT-X-CUE-*` SCTE/Adobe cue tags are not RFC 8216bis tags, so `EXT-X-CUE-OUT` is a legal name); the private attribute list is built through `set_attr`/`with_attr`, which enforce the strict §4.2 wire rules (legal name, no empty bare value, no control characters, a repeated name replaces rather than duplicates) and keep wire order, so a parsed tag re-renders byte-identically (#3925).
- `DateRange`, `ClientAttrName`, `Cue`, `CueTrigger`, `DateRangeError` and `ClientAttrNameError`: a typed `#EXT-X-DATERANGE` (RFC 8216bis §4.4.5.1) with `new`/`parse_tag_line`/`to_tag_line`, typed getters, and setters/builders (`set_id`/`with_id`, `set_class`/`with_class`, the date, duration, `END-ON-NEXT`, `CUE` and client-attribute pairs). The single ordered attribute list is the only storage: an untouched parsed tag round-trips byte-for-byte (order, quoting and decimal text included), a setter replaces its entry in place or appends a new one, and `PartialEq` compares the decoded values rather than spelling or order. Known attributes with the wrong value kind and every local §4.4.5.1 rule are typed errors, including `END-ON-NEXT`'s `CLASS`/`DURATION`/`END-DATE` constraints, date order, `END-DATE = START-DATE + DURATION`, the three allowed `X-` value kinds (quoted-string, hexadecimal-sequence, signed-decimal-floating-point), hexadecimal `SCTE35-*`, typed `CUE` triggers (`PRE`/`POST`/`ONCE`, `PRE`+`POST` rejected), and a non-empty `ID` (#3925).

### Fixed

- `MediaPlaylist::render_endlist` now renders an open (LL-HLS live-edge) segment's tag lines in their wire positions: its segment-scoped pre-tags that precede the first `#EXT-X-PART` come before its `#EXT-X-DISCONTINUITY`/`#EXT-X-MAP`/`#EXT-X-PROGRAM-DATE-TIME`/parts (matching `render_segment`'s closed-segment order), while a tag that followed a part stays after that part. A segment therefore renders with the same tag order before and after it closes, and a key rotation between parts is not moved ahead of the parts it does not cover (#3931).
- The new typed DATERANGE/vendor-tag paths reject C0, DEL and C1 control characters in attribute values; the general `AttrValue` and whole-playlist parser keep their prior tolerance of a tab in an unknown attribute, so existing callers see no patch-release regression. `Cue`'s trigger list is private behind `triggers()`, so only the validating constructor can make a `CUE` value. A hexadecimal-sequence may have an odd digit count (so `X-A=0xABC` round-trips); only `SCTE35-*` keeps the whole-byte even-length rule (#3925).
- An empty quoted-string is accepted where the attribute is a quoted-string (`CLASS=""`, `X-A=""`, a vendor attribute), matching RFC 8216bis §4.2; only a value with its own non-empty rule (`ID`) is rejected. A negative `X-` decimal is rejected, since the allowed kinds are unsigned decimal-floating-point, hexadecimal-sequence or quoted-string (#3925).
### Tests
- `DateRange` accepts a negative `X-` decimal value (`X-A=-1.5`) in `parse_tag_line`, `set_client_attr` and `to_tag_line`: RFC 8216bis §4.4.5.1 allows an `X-` value to be a quoted-string, hexadecimal-sequence or signed-decimal-floating-point. The unreleased typed DATERANGE wrongly required the decimal to be unsigned (#3986).
- `CustomTagName` accepts an `EXT-X-CUE-*` name: no RFC 8216bis tag carries that prefix (the cue tags are SCTE/Adobe vendor tags), so reserving it refused a legal vendor tag (#4001).
- An empty quoted-string is accepted where the attribute is a quoted-string (`CLASS=""`, `X-A=""`, a vendor attribute), matching RFC 8216bis §4.2; only a value with its own non-empty rule (`ID`) is rejected (#3925).
- `render_header`'s documentation and test now pin the negative append case: with `version` unpinned, appending a fractional-duration segment changes an already-written header from no `#EXT-X-VERSION` line to one (#3925).
- `MediaPlaylist::parse_with`/`MasterPlaylist::parse_with` and the `limits` defaults are now pinned at their inclusive boundaries: a playlist of exactly `max_playlist_bytes` parses, `+ 1` fails reporting that observed length, and `MAX_PLAYLIST_BYTES`/`MAX_SEGMENT_BYTES`/`MAX_SEGMENTS` are asserted by literal value (audit 21 finding 40, #2935).
- `parse_iv` is pinned against a wrong-length hex `IV`: 31 or 33 digits and a 32-character non-hex value are a typed `Error::InvalidIv` (never the slice-overrun panic an `||`-joined validator would cause), the open-segment key and the `EXT-X-SESSION-KEY METHOD=NONE` refusal are asserted, and the `EXT-X-MAP`/preload-hint `TYPE=MAP`/`SESSION-DATA FORMAT=RAW`/`VIDEO`/`CLOSED-CAPTIONS` parse arms and the segment-scoped tag routing each have a test that fails if the arm is deleted (audit 21 finding 41, #2936).
- Every RFC 8216bis §8 row-8 variable-substitution trigger in `MasterPlaylist::computed_version` (each `MEDIA` string field, variant and I-frame URIs, an opaque tag, an `EXT-X-DEFINE` value) and the media-playlist counterpart are exercised alone, so an `||` turned into `&&` now declares a too-low version only at the cost of a failing test; likewise the `EXT-X-KEY` `KEYFORMAT*`/`SAMPLE-AES` row-5 triggers and the `REQ-` row-12 triggers on a map, a part and the open segment (audit 21 finding 42, #2937).
- `dangling_group_references` requires a matching `TYPE` and `GROUP-ID` (and reports a dangling `CLOSED-CAPTIONS` group), `mark_init_discontinuities` marks a two-entry init change, a UTF-8 BOM is stripped only on line 1, the attribute-list tokenizer's end-of-input boundaries are pinned, `format_signed_secs(-0.0)` renders `0`, and every `AttrValue::bare`/`for_attr` rejection character is asserted on its own (audit 21 finding 43, #2938).
- The LL-HLS builder methods (`PartSpec::with_*`, `RenditionReport::with_last_part`, `LowLatencyConfig::with_*`) are asserted through the rendered playlist, `EXT-X-MAP` re-emits only on a change, `MediaSequence`/`PartIndex` conversions and serde round-trip as bare numbers, and the `DecimalSeconds`/`SignedDecimalSeconds`/`SessionDataFormat` display forms are pinned (audit 21 finding 44, #2939).
- `render_header`'s documentation and test now pin the negative append case: with `version` unpinned, appending a fractional-duration segment changes an already-written header from no `#EXT-X-VERSION` line to one (#3925).

## [0.8.1] - 2026-11-17
### Added
- `limits` module: `Limits` with `MAX_PLAYLIST_BYTES` (4 MiB), `MAX_SEGMENTS` (1 000 000, a backstop behind the byte cap) and `MAX_SEGMENT_BYTES` (64 MiB) defaults; `MediaPlaylist::parse_with` / `MasterPlaylist::parse_with` take them, `parse` delegates to the defaults, and `Error::TooLarge` reports an over-limit document or segment count (audit 20 finding 41, #2852).
- `Error::InvalidTagLine`: a verbatim `extra_tags`/`pre_tags` line must be non-empty and start with `#EXT`, so it can no longer render as a URI line or a bare terminator (audit 20 finding 51, #2862).

## [0.8.0] - 2026-11-15
### Added
- `MediaSequence` (RFC 8216 §4.3.3.2, 64-bit) and `PartIndex` (RFC 8216bis §4.4.4.9 part index, 32-bit) in the new `seq` module: one type per HLS sequence number, with checked arithmetic (`checked_add`, `checked_next`, `checked_sub`, `checked_distance_from`) so a number never wraps silently, `Display` as the bare wire number and (feature `serde`) the bare number on the wire. Added/removed by `1`/`0` through the `From<u64>`/`From<MediaSequence>` (and `u32` counterparts) conversions (#2699).
- `DecimalSeconds::from_duration(Duration)` and `DecimalSeconds::from_duration_scaled(Duration, f64)`: infallible constructors for a value a `Duration` already guarantees valid (finite, non-negative), saturating at a finite maximum instead of overflowing to an infinity the renderer may never emit. An origin computing `PART-TARGET`/`PART-HOLD-BACK` from its part target no longer needs a fallible construction it cannot fail (#2654).

### Changed
- BREAKING: `MediaPlaylist::media_sequence: u64` is `MediaPlaylist::msn: MediaSequence` (same wire tag), and `RenditionReport::last_msn`/`last_part` are a `MediaSequence` and an `Option<PartIndex>`, so a playlist, an LL-HLS segmenter and a client no longer disagree about a sequence number's width (#2699). Migration: wrap a literal with `MediaSequence::new(..)`/`PartIndex::new(..)` and read a number back with `.value()`.
- BREAKING: `LowLatencyConfig`, `PartSpec`, `SkipInfo` and `RenditionReport` are now `#[non_exhaustive]`; build them with `Default::default()` + `with_*` (or `PartSpec::new`/`SkipInfo::new`/`RenditionReport::new`) instead of struct literals (#2664).

## [0.7.0] - 2026-11-14
### Changed
- BREAKING: a malformed `#EXT-X-PROGRAM-DATE-TIME` no longer fails `MediaPlaylist::parse`: the tag is dropped (its segment has no `program_date_time`) and recorded in the new `MediaPlaylist::diagnostics` (`ParseDiagnostic { kind: ParseDiagnosticKind::InvalidProgramDateTime, line_no, line }`, never serialised). `ProgramDateTime::parse` itself stays strict (#2591).
- BREAKING: `ProgramDateTime::parse` rejects a bare date (`2026-10-02`): RFC 8216 §4.3.2.6 asks for an ISO 8601 date-time. A zone-less date-time is still accepted and taken as UTC (#2591).

### Added
- `MasterPlaylist::dangling_group_references` lists the groups a variant names that no `#EXT-X-MEDIA` declares, for validators (#1948).
- `OpenSegment::discontinuous`: an `#EXT-X-DISCONTINUITY` ahead of the live-edge parts is kept on parse and rendered back (#1943).

### Fixed
- `MediaPlaylist::parse` no longer drops an `#EXT-X-DISCONTINUITY` that precedes the open segment's parts (#1943).
- BREAKING (behaviour): `MasterPlaylist::to_m3u8` no longer fails with "group not found" for an `#EXT-X-STREAM-INF` whose AUDIO/VIDEO/SUBTITLES/CLOSED-CAPTIONS group has no `#EXT-X-MEDIA`; parse keeps the reference and render emits it unchanged, so a non-conformant third-party playlist round-trips byte-identical (#1948). Callers that relied on `to_m3u8` as a validator must now call `dangling_group_references()`.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.6.0] - 2026-11-07
### Documentation
- README and crate-root documentation corrections; no behaviour change.
### Changed
- The `serde_json` dev-dependency is dropped and the unit tests assert the exact error variant instead of `is_err()`; no public API change.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.5.0] - 2026-11-01
### Added
- Test pinning `SUPPLEMENTAL-CODECS` (carried in `extra_attrs`) as a quoted string through render and parse.
- `SUPPLEMENTAL-CODECS` round-trip test also covers the HDR10+ `/cdm4` brand (issue #1428).
- `MediaPlaylist::segment_keys` and `MediaPlaylist::open_segment_key`: the `#EXT-X-KEY` in effect for each closed segment / the open segment per RFC 8216 §4.3.2.4 (carry-forward until the next tag of the same `KEYFORMAT`, `METHOD=NONE` resets, only `identity` participates), returned as the new `MediaKey` type alias (`SessionKey`), with `KEYFORMAT_IDENTITY`. New typed errors `Error::KeyWithoutUri` and `Error::UnsupportedKeyFormat`.
- `MasterPlaylist::media: Vec<MediaRendition>` for `#EXT-X-MEDIA` (RFC 8216bis §4.4.6.1), with typed `MediaType`, `InstreamId`, `ClosedCaptionsRef` and a validated `MediaRendition` struct (`media_type`, `uri`, `group_id`, `language`, `assoc_language`, `name`, `stable_rendition_id`, `default`, `autoselect`, `forced`, `instream_id`, `bit_depth`, `sample_rate`, `characteristics`, `channels`, `extra_attrs`). Rendered before variants; `#EXT-X-MEDIA` lines are no longer retained in `extra_tags`.
- `Variant::audio`/`video`/`subtitles: Option<String>` (GROUP-ID) and `Variant::closed_captions: Option<ClosedCaptionsRef>` for the `AUDIO`/`VIDEO`/`SUBTITLES`/`CLOSED-CAPTIONS` attributes of `#EXT-X-STREAM-INF` (RFC 8216bis §4.4.6.2); these are no longer retained in `extra_attrs`.
- `MediaPlaylist::always_emit_discontinuity_sequence: bool` (default `false`). Serializer emits `#EXT-X-DISCONTINUITY-SEQUENCE:<n>` when `discontinuity_sequence > 0 || always_emit_discontinuity_sequence`; parse sets it `true` when the tag is present, so `#EXT-X-DISCONTINUITY-SEQUENCE:0` round-trips byte-stably (Apple authoring 8.17).
- `MediaSegment::program_date_time: Option<ProgramDateTime>` and `OpenSegment::program_date_time: Option<ProgramDateTime>` for `#EXT-X-PROGRAM-DATE-TIME` (RFC 8216bis §4.4.4.6). `ProgramDateTime` is a `Copy` newtype over a millisecond-precision UTC `jiff::Timestamp` with `parse(&str)` (ISO 8601 / RFC 3339, offsets and zone-less-as-UTC) and canonical render `YYYY-MM-DDThh:mm:ss.SSSZ`. The tag is no longer retained in `pre_tags`.
- `Variant::frame_rate: Option<FrameRate>` for the `FRAME-RATE` attribute of `#EXT-X-STREAM-INF` (RFC 8216bis §4.4.6.2; Apple HLS Authoring Specification item 9.15). `FrameRate` is a small `Copy` newtype over millihertz with `from_millihertz(u32)`/`millihertz()`; it parses as `decimal-floating-point` (rounded half-up to three decimals) and renders as `<int>.<3 digits>` after `RESOLUTION`. An absent attribute renders nothing and parses as `None`. It is no longer retained in `extra_attrs`.
- `Variant::average_bandwidth: Option<u32>` for the `AVERAGE-BANDWIDTH` attribute of `#EXT-X-STREAM-INF` (RFC 8216bis §4.4.6.2; Apple HLS Authoring Specification item 9.14). It parses as a `decimal-integer` (a non-integer is `Error::HlsParse`, like `BANDWIDTH`), is no longer retained in `extra_attrs`, and renders right after `BANDWIDTH`; an absent attribute renders nothing and parses as `None`.
- `IFrameVariant::average_bandwidth: Option<u32>` for the `AVERAGE-BANDWIDTH` attribute of `#EXT-X-I-FRAME-STREAM-INF` (RFC 8216bis §4.4.6.2). It parses as a `decimal-integer` (a non-integer is `Error::HlsParse`, like `BANDWIDTH`), is no longer retained in `extra_attrs`, and renders right after `BANDWIDTH`; an absent attribute renders nothing and parses as `None`.
- `VideoRange` enum (`Sdr`/`Hlg`/`Pq`) with `name()`, `from_transfer_characteristics(u8)` and `attr()` for the `VIDEO-RANGE` attribute of `#EXT-X-STREAM-INF` (RFC 8216bis §4.4.6.2), derived from a track's VUI transfer characteristics.
- `MediaPlaylist::segment_key_results`: like `segment_keys`, but a segment covered only by a non-identity `KEYFORMAT` yields its own `Error::UnsupportedKeyFormat` entry instead of failing the whole playlist. `Error` now derives `Clone`.

### Fixed
- `LowLatencyConfig::effective_part_hold_back` returns `part_hold_back` as given when `part_target` is `None`, so a playlist without `EXT-X-PART-INF` can still render `PART-HOLD-BACK` in its `EXT-X-SERVER-CONTROL`. It used to return `None` and the attribute was silently dropped (issue #1589).
- `METHOD=NONE` in `#EXT-X-KEY` now ends every `KEYFORMAT`, not only `identity` (RFC 8216bis §4.4.4.4: a key applies until the next `EXT-X-KEY` "with the same KEYFORMAT attribute or a METHOD of NONE"), so clear segments after a FairPlay/Widevine key no longer make `segment_keys` fail.
- A missing `AUTOSELECT` on `#EXT-X-MEDIA` parses as `NO` (RFC 8216bis §4.4.6.1) instead of taking the value of `DEFAULT`, and a `DEFAULT=YES` rendition without `AUTOSELECT` round-trips without gaining `AUTOSELECT=YES`.
- `FRAME-RATE` accepts a `decimal-floating-point` with any number of fraction digits (RFC 8216bis §4.2); a fraction of 39 or more digits was rejected.
- `#EXT-X-KEY:METHOD=NONE` with any other attribute is rejected (RFC 8216bis §4.4.4.4: "other attributes MUST NOT be present").

### Changed (BREAKING)
- Audit #1485 items 17-19, all as new typed `Error` variants: `InstreamId::parse_closed_captions` uses a strict grammar (`CC1`..`CC4`, `SERVICE1`..`SERVICE63`; no sign, no leading zero) and returns `Error::InvalidInstreamId`; `MasterPlaylist::to_m3u8` rejects an out-of-range `Cc`/`Service` and a form that does not match the `TYPE` (`Error::InstreamIdTypeMismatch`); Rendition Group rules (RFC 8216bis §4.4.6.1.1) are enforced on parse and render (`Error::DuplicateDefaultInGroup`, `Error::DuplicateNameInGroup`); `DEFAULT`/`AUTOSELECT`/`FORCED` accept only the exact tokens `YES`/`NO` (`Error::InvalidYesNo`); `IV` requires the `0x`/`0X` prefix (`Error::InvalidIv`, was `HlsParse`).
- Typed parsers tokenise with the new `parse_attribute_list_strict`: an unterminated quoted-string is `Error::UnterminatedQuotedString` and a repeated attribute name is `Error::DuplicateAttribute` (RFC 8216bis §4.2). `parse_attribute_list` keeps its lenient, infallible behaviour for `ssai-runtime`/`timed-metadata`.
- `MediaSegment` and `OpenSegment` gained `program_date_time`, so every struct literal must add the field (or use `..Default::default()`).
- `Variant` gained a public field, so every `Variant { .. }` struct literal outside this crate must add `average_bandwidth` (or use `..Default::default()`). The held `AVERAGE-BANDWIDTH` value that used to appear in `Variant::extra_attrs` for a parsed playlist is now the typed field.
- `IFrameVariant` gained a public field `average_bandwidth`, so every `IFrameVariant { .. }` struct literal outside this crate must add `average_bandwidth` (or use `..Default::default()`). The held `AVERAGE-BANDWIDTH` value that used to appear in `IFrameVariant::extra_attrs` for a parsed playlist is now the typed field.
- `Variant` gained another public field `frame_rate`, so every `Variant { .. }` struct literal outside this crate must add `frame_rate` (or use `..Default::default()`). The held `FRAME-RATE` value that used to appear in `Variant::extra_attrs` for a parsed playlist is now the typed field.
- `MasterPlaylist` gained `media: Vec<MediaRendition>` and `Variant` gained `audio`/`video`/`subtitles`/`closed_captions`, so every struct literal outside this crate must add those fields (or use `..Default::default()`). `#EXT-X-MEDIA` lines and the `AUDIO`/`VIDEO`/`SUBTITLES`/`CLOSED-CAPTIONS` attributes are now typed fields rather than `extra_tags` entries.

## [0.4.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed
- `computed_version` no longer counts the open segment's `EXT-X-MAP` (or its `REQ-` attributes) when low-latency is off and the segment is not rendered (audit BH-O3, #1111).

## [0.3.1] - 2026-10-13
### Fixed

- `MediaPlaylist::to_m3u8` now rejects an `EXT-X-SKIP` `RECENTLY-REMOVED-DATERANGES` id containing `"`, CR, LF or the tab separator (tag-line injection) instead of rendering it.

## [0.3.0] - 2026-10-05
### Added

- New public API (all part of the 0.3.0 surface; most are described in the
  entries below): `DecimalSeconds` / `SignedDecimalSeconds` (checked duration
  newtypes), `AttrValue` (a validated quoted/bare attribute value),
  `parse_attribute_list` / `render_attribute_list`, `MediaSegment::title`,
  `MediaSegment::pre_tags` / `OpenSegment::pre_tags`, and the new `Error`
  variants `InvalidDecimalSeconds`, `InvalidSignedDecimalSeconds`,
  `InvalidQuotedString` and `InvalidUri`.

### Fixed
- **`cenc_ext_x_key` now emits `METHOD=SAMPLE-AES-CTR` for the `cenc`
  scheme instead of returning `None`** (audit BH-W1, #1111): the function
  and the module doc above it claimed "CTR is not a valid HLS METHOD",
  contradicting this crate's own `EncryptionMethod::SampleAesCtr` and RFC
  8216bis §4.4.4.4 — that method is exactly the `cenc` scheme for fMP4, and
  the spec says the `IV` attribute MUST NOT be present for it (none is
  emitted). `cenc`-protected CMAF can now be signalled in HLS at all;
  `CencScheme::Cbcs` is unchanged (`METHOD=SAMPLE-AES`).
- **`#EXT-X-RENDITION-REPORT` now requires `LAST-MSN`** (audit BH-W2,
  #1111): RFC 8216bis §4.4.5.3 makes it REQUIRED, but parse silently
  defaulted it to `0`, so `#EXT-X-RENDITION-REPORT:URI="b.m3u8"` parsed `Ok`
  into a report telling a client to request `_HLS_msn=0` — a long-gone
  segment — and re-rendering fabricated `LAST-MSN=0`. An absent attribute is
  now `Error::HlsParse`.
- **Segment-defining tags now re-render in place instead of being hoisted
  into one playlist-level block before every Media Segment** (audit BH-W5,
  #1111): `#EXT-X-KEY`, `#EXT-X-PROGRAM-DATE-TIME`, `#EXT-X-DATERANGE` and
  the `#EXT-X-CUE-*` family carry no typed field in this crate, so `parse()`
  kept them verbatim — but in a flat `MediaPlaylist::extra_tags` list that
  `to_m3u8` emitted as a single block *before all segments*. Per RFC 8216bis
  §4.4.1 such a tag applies "until the next occurrence of the tag or the end
  of the Playlist", so its position is load-bearing: a playlist with a
  `METHOD=AES-128` key A before segment 1 and key B before segment 50
  re-rendered with both keys at the top, applying key B to every segment and
  leaving segments 1-49 undecryptable, and every `#EXT-X-PROGRAM-DATE-TIME`
  landed at the top so the last one won and the wall-clock timeline was
  wrong. They now attach to the *following* segment (new public
  `MediaSegment::pre_tags` and `OpenSegment::pre_tags`) and are re-emitted
  immediately before it, so a key rotation, a per-segment PDT and a
  mid-playlist DATERANGE survive parse → render byte-for-byte; the open
  segment at the live edge keeps its own. Playlist-level unmodeled tags
  (`#EXT-X-MEDIA`, `#EXT-X-DEFINE`, …) still go to
  `MediaPlaylist::extra_tags`.
- **The strict RFC 8216bis §4.2 decimal grammar now gates every numeric
  attribute parse** (audit BH-W4, #1111): `PART-TARGET`, `PART-HOLD-BACK`,
  `HOLD-BACK`, `CAN-SKIP-UNTIL` and `EXT-X-PART DURATION` already went
  through it, but `EXT-X-VERSION`, `EXT-X-TARGETDURATION`,
  `EXT-X-MEDIA-SEQUENCE`, `EXT-X-DISCONTINUITY-SEQUENCE`, `EXT-X-BITRATE`,
  `BANDWIDTH`, `RESOLUTION`, `BYTERANGE`/`BYTERANGE-START`/
  `BYTERANGE-LENGTH`, `LAST-MSN`, `LAST-PART` and `SKIPPED-SEGMENTS` still
  used raw `from_str`, which accepts a leading `+` (`BANDWIDTH=+7` parsed)
  on integer fields; `#EXTINF`-style float fields were already strict.
  All integer attributes now share one strict `decimal-integer` lexer
  (no `+`, no exponent, no `nan`/`inf`, no decimal point), and the float
  and integer lexers are the only numeric entry points in the crate.
- **A Multivariant Playlist whose `#EXT-X-STREAM-INF` has no following URI
  line is now an error** (audit BH-W9, #1111): RFC 8216bis §4.4.6.2 requires
  the tag to be followed by the URI line of the Variant it describes. A
  second `#EXT-X-STREAM-INF` before that line silently **overwrote** the
  pending Variant, and EOF with one pending silently **dropped** it — either
  way a truncated multivariant playlist lost a variant with no error, and no
  downstream validator could flag it because the information was already
  gone from the parsed struct. Both now return `Error::HlsParse`.
### Changed
- **Docs only — no behavior change.** `MasterPlaylist::extra_tags` was
  documented as emitting its verbatim lines "after the variant/I-frame-variant
  entries"; `to_m3u8` actually emits them **first**, before
  `#EXT-X-INDEPENDENT-SEGMENTS`/`DEFINE`/`START`, the `SESSION-*` tags and the
  variant list (audit BH-W10, #1111). A caller relying on the old wording to
  place a `#EXT-X-DEFINE` (carried in `extra_tags`) after the variants that
  use it got the actual, opposite behaviour.
- **`#EXTINF` titles now survive the round trip** (audit BH-W11,
  #1111): the title after the duration's comma (RFC 8216bis §4.4.4.1)
  was split off and discarded, so any playlist carrying one lost it on
  re-render. `MediaSegment` gains a `title: Option<String>` field —
  `None` (the common case) renders the bare `#EXTINF:<dur>,` exactly
  as before, so existing output is unchanged; a title is validated
  like any other quoted-string (a CR or LF in it is rejected, per
  BH-W7).
### Changed (breaking)
- `broadcast_hls::Error` no longer derives `Eq` (now `PartialEq` only): the new `InvalidDecimalSeconds`/`InvalidSignedDecimalSeconds` variants carry an `f64`. Code requiring `Error: Eq` must relax the bound.
- **`Variant::codecs` is now `Option<String>`** (audit BH-W6, #1111): the
  `CODECS` attribute of `#EXT-X-STREAM-INF` (RFC 8216bis §4.4.6.2) is
  optional, but an absent one was parsed into `codecs: String = ""` and the
  renderer emitted the invalid empty `CODECS=""` — a malformed codec list a
  strict client (Apple `mediastreamvalidator`, AVPlayer) rejects. `None` now
  round-trips: the attribute is simply not rendered, matching
  `IFrameVariant::codecs`, which already modelled it this way.
- **`LowLatencyConfig::part_target`/`part_hold_back` are now
  `Option<DecimalSeconds>` and `effective_part_hold_back()` returns
  `Option<DecimalSeconds>`** (audit BH-W3, #1111): a Media Playlist may
  carry `#EXT-X-SERVER-CONTROL` (blocking reload or delta updates) without
  any Partial Segments, which RFC 8216bis §4.4.3.8 allows. Previously such
  a playlist parsed into `low_latency = Some` with both fields defaulted
  to `0`, and `to_m3u8` unconditionally re-rendered a bogus
  `#EXT-X-PART-INF:PART-TARGET=0` and `PART-HOLD-BACK=0`, telling clients
  the stream was LL-HLS with a zero part target. The two tags now render
  only when actually present (parse or explicitly set).
- **New checked newtypes `DecimalSeconds`/`SignedDecimalSeconds` replace
  `f64`/`Option<f64>` on every public duration field** (issue #1140,
  coordinator follow-up to BH-W4/T12): `MediaSegment::duration`,
  `PartSpec::duration`, `StartPoint::time_offset`,
  `LowLatencyConfig::part_target`/`part_hold_back`/`can_skip_until`/
  `hold_back`. Each is validated once at construction —
  `DecimalSeconds::new`/`SignedDecimalSeconds::new` (`-> Result<Self,
  Error>`, new `Error::InvalidDecimalSeconds`/`InvalidSignedDecimalSeconds`
  variants) reject NaN/infinite (and, for the unsigned form, negative)
  values; `get()` reads the validated `f64` back. This closes the last gap
  BH-W4's parser-side fix left open: a struct built directly (bypassing
  `MediaPlaylist::parse`) could still hold a NaN/inf/negative duration,
  which the (necessarily infallible) `to_m3u8` renderer previously had to
  silently clamp to `"0"` rather than reject — the same
  never-silently-mangle discipline `AttrValue` applies to quoted
  strings, now applied to decimals. `effective_part_hold_back()` returns
  `DecimalSeconds`, not `f64`. `AttrValue` has hand-written
  `Serialize`/`Deserialize` (feature `serde`) that goes through
  `quoted`/`bare` on deserialize, so a downstream crate's `#[derive(...)]`
  struct holding `Vec<(String, AttrValue)>` can't deserialize an
  unvalidated value either.
- **`to_m3u8()` is now fallible — `Result<String>`** (audit BH-W7,
  #1111): a model field rendered inside an RFC 8216 §4.2 quoted-string
  (`CODECS`, `KEYFORMAT`, `SERVER-URI`, `DATA-ID`/`VALUE`/`LANGUAGE`,
  `#EXT-X-DEFINE` `NAME`/`VALUE`, …) or emitted as a URI (segment,
  part, map, variant, rendition-report, preload-hint) that contains
  `"`, CR or LF is now rejected (`Error::InvalidQuotedString` /
  `Error::InvalidUri`) instead of being written out raw. Those three
  characters are forbidden in a quoted-string, and a newline in an
  unmodeled or caller-supplied URI (`"seg.m4s\n#EXT-X-ENDLIST"`)
  injected a whole tag line into the rendered playlist while an
  embedded `"` broke out of the attribute list and truncated the
  value. The same characters are now rejected by the per-tag
  renderers (the private `push_part_line`/`push_map_line`/`push_define_line`/
  `push_session_data_line`/`push_session_key_line`, internally now
  `-> Result<()>`; not public API). `transmux::ts_hls::StreamingTsHlsSegmenter::playlist`
  and `multimux::catchup::render_playlist` are fallible in step.
- **`LowLatencyConfig::extra_attrs` is removed** (audit BH-W8, #1111):
  the struct carried each unmodeled `#EXT-X-SERVER-CONTROL` /
  `#EXT-X-PART-INF` / `#EXT-X-PRELOAD-HINT` attribute twice — once in
  the per-tag `sc_extra_attrs`/`pi_extra_attrs`/`ph_extra_attrs` lists
  the renderer actually reads, and once in a playlist-wide
  `extra_attrs` union. The §8 row-12 `REQ-` version scan read only the
  union, so a config built directly with e.g.
  `sc_extra_attrs = [("REQ-X","1")]` rendered `REQ-X` while leaving
  `#EXT-X-VERSION` at its lowered value, an under-declaration §8
  forbids. The three per-tag lists are now the single source: the scan
  covers all three and the union is gone. `parse` is unaffected (it
  always populated all four identically).
- **Every `extra_attrs: Vec<(String, String)>` field is now
  `Vec<(String, AttrValue)>`, and the new `AttrValue` is an opaque struct**
  (issue #1045 / audit BH-C1, T12): quoting is recorded losslessly from
  the real wire token at parse time instead of being guessed on render
  from a small table of known RFC 8216bis attribute names. Previously,
  rendering an unmodeled quoted-string attribute (`AUDIO`, `VIDEO`,
  `SUBTITLES`, `CLOSED-CAPTIONS` unless `NONE`, `PATHWAY-ID`,
  `STABLE-VARIANT-ID`, `STABLE-RENDITION-ID`, `SUPPLEMENTAL-CODECS`,
  `REQ-VIDEO-LAYOUT`, `ALLOWED-CPC`, or any attribute this crate hasn't
  been taught about — e.g. a private `X-` extension) could silently drop
  its surrounding `"`: `AUDIO="a1"` round-tripped to the invalid
  `AUDIO=a1`, which a strict client (Apple `mediastreamvalidator`,
  AVPlayer) rejects or misinterprets. Fixed for every attribute name, known
  or not. Verified against a committed real Apple HLS fixture, a private
  `X-` attribute, and `mediastreamvalidator` directly.
  - `AttrValue` is new in 0.3.0 (it did not exist at 0.2.1) and is an opaque
    struct with no public `Quoted`/`Bare` variants. Construct it through `AttrValue::quoted(s)` or `AttrValue::bare(s)`
    (both `-> Result<Self, Error>`), or `AttrValue::for_attr(name, value)`
    (a convenience choosing `quoted`/`bare` from the same known-name
    table the old fix used, for a caller that doesn't already know the
    correct kind — also fallible). Read a value back with `as_str()`/
    `is_quoted()`.
  - **T12**: a quoted value containing `"`, CR or LF (forbidden by RFC
    8216 §4.2), or a bare value containing a character that would
    require quoting (`,`, `"`, CR, LF, whitespace — reachable from
    caller-supplied data, e.g. a third-party ad-decision service feeding
    `ssai-runtime`) is now **rejected at construction** (`Err`) rather
    than silently mangled (e.g. percent-encoded) or emitted raw, closing
    a line/attribute-list-injection vector without ever letting an
    invalid value exist. Rendering (`to_m3u8`) stays infallible — the
    checks live entirely in the `AttrValue` constructors, so a value that
    reaches rendering is already known-valid; the attribute-list renderer's
    signature is unchanged (see below for its rename), and callers across
    the workspace (`hls-runtime`, `multimux`, `ssai-runtime`, `transmux`,
    `media-doctor`) are unaffected since they only ever populate
    `extra_attrs` from parsed values or `Vec::new()`.
- **The private attribute-list tokenizer/renderer are now one public
  API — `parse_attribute_list`/`render_attribute_list`** (issue #1140,
  audit T12/r14-SSAI-O1): `ssai-runtime` and `timed-metadata` each carried
  their own copy of the quoted-comma-honouring splitter, and both
  `ssai-runtime`'s interstitial `DATERANGE` and `timed-metadata`'s base
  `DATERANGE` hand-formatted `,NAME="VALUE"` with no validation of the
  interpolated content — an injection vector when that content is
  ad-decision-service or upstream-SCTE-35-`segmentation_upid` data. Both
  crates now build a `Vec<(String, AttrValue)>` and call
  `render_attribute_list`, so a `"`/CR/LF in any value is rejected before
  it ever reaches the wire, not just for attributes this crate models.
  (Renamed from the former private `parse_attr_list`/`push_extra_attrs`.)
- **`cenc_ext_x_key` now returns `Result<Option<String>>`** (was
  `Option<String>`): `key_uri` is validated through `AttrValue::quoted`
  and rendered through `render_attribute_list` instead of hand-formatting
  the tag (issue #1140 / audit r05-W10 — the sibling copy in `transmux`'s
  `ExtXKey::to_tag` had the same bug; both now share this validation
  discipline), so a `"`/CR/LF in a key-server URL is now `Err` instead of
  producing a malformed or injectable tag line.
- **`EXTINF`/`PART-TARGET`/`PART-HOLD-BACK`/`CAN-SKIP-UNTIL`/`HOLD-BACK`/
  `EXT-X-PART DURATION`/`TIME-OFFSET` now parse a strict RFC 8216bis §4.2
  decimal-floating-point grammar** (issue #1140 / audit BH-W4), rejecting
  `nan`/`inf`/`infinity`/exponent notation/a leading `+`/an out-of-place
  `-` that `f64::from_str` alone accepts but the spec does not.
  `#EXTINF:nan,` previously parsed `Ok` into a NaN duration that a
  downstream range check silently treated as in-range, or that panicked a
  later `Duration::from_secs_f64`. `format_secs`/`format_extinf` also now
  clamp a non-finite or negative value to `"0"` rather than ever emitting
  `"NaN"`/`"inf"`/a stray `-`, for the (parser-unreachable) case of a
  struct built directly with an invalid `f64` field.

## [0.2.1] - 2026-08-14
### Fixed
- `MediaPlaylist::parse` now rejects `BYTERANGE` (on segments, `EXT-X-MAP`,
  and `EXT-X-PART`) whose `offset + length` overflows `u64`, and
  `EXT-X-PRELOAD-HINT` whose `BYTERANGE-START + BYTERANGE-LENGTH` overflows.
  Previously these parsed cleanly and any downstream arithmetic on the pair
  could wrap in release builds or panic in debug (issue #958).

## [0.2.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [0.1.1] - 2026-08-08

### Fixed
- **Docs only — no code behavior changed.** `README.md`'s "Round-trip
  fidelity" section described `#EXT-X-VERSION` backwards (issue #935):
  it claimed the tag is "always emitted, even if the input omitted it" and
  that this crate "renders the `version` field as given" without computing
  a §8 minimum. Both were the *inverse* of the actual (and correct, per
  issue #871) behavior: `to_m3u8()` computes the tag from playlist content
  (`computed_version()`) and omits it entirely when nothing triggers a
  version requirement; `version` is a floor, not the rendered value. The
  README now matches `src/lib.rs`'s module doc.
- **"All 32 tags parse and serialize" corrected to the true split.**
  `README.md` claimed all 32 RFC 8216bis §4.4 tags parse *and* serialize
  through a typed field. Four — `#EXT-X-KEY`, `#EXT-X-PROGRAM-DATE-TIME`,
  `#EXT-X-DATERANGE`, `#EXT-X-MEDIA` — have no typed field and are carried
  opaquely in `extra_tags` (recognized, round-tripped verbatim, but not
  exposed as structured data). The README now states 28 typed / 4 opaque.
- **`tests/hls_tag_completeness.rs`'s drift guard is now behavioral.** The
  original guard only grepped `src/` for each of the 32 tag names — a
  presence check satisfiable by a doc comment, unable to detect a missing
  or deleted typed `parse` handler (it admitted this in its own doc
  comment). Two new tests parse a fixture playlist carrying every one of
  the 32 tags and assert: for each of the 28 typed tags, the corresponding
  struct field is actually populated; for the 4 opaque tags, the tag line
  survives verbatim in `extra_tags`. Verified to bite: temporarily removing
  the `#EXT-X-GAP` parse arm turns `typed_tags_populate_their_struct_field_on_parse`
  red while the old presence-only test stays green.

## [0.1.0] - 2026-08-02

### Added
- `LowLatencyConfig::hold_back` (`Option<f64>`) — the `HOLD-BACK` attribute
  of `#EXT-X-SERVER-CONTROL` (RFC 8216bis §4.4.3.8). Parsed from and rendered
  to the `#EXT-X-SERVER-CONTROL` line; absent when `None`.
- `LowLatencyConfig::can_skip_dateranges` (`bool`) — the
  `CAN-SKIP-DATERANGES` attribute of `#EXT-X-SERVER-CONTROL`
  (RFC 8216bis §4.4.3.8). Rendered only when `can_skip_until` is `Some`.

### Changed
- **`EXT-X-SESSION-KEY` now rejects `METHOD=NONE` at parse time**
  (RFC 8216bis §4.4.6.5 MUST NOT). Previously accepted and round-tripped
  unchanged; the module doc previously documented this as an intentional gap.

### Fixed
- **An exactly-whole `#EXTINF` duration now renders as an integer** (`4.0` ->
  `#EXTINF:4,`, was `#EXTINF:4.000,`) — a conformance fix, found while
  testing issue #873's classic TS-HLS output. RFC 8216bis §8 row 3 requires
  `EXT-X-VERSION` >= 3 for a playlist that *contains* floating-point
  `EXTINF` values, and §4.4.4.1 conversely requires durations to be integers
  when the compatibility version is below 3. `to_m3u8` rendered `4.000` — a
  floating-point value — while `computed_version()` reported no requirement,
  so the emitted playlist declared itself version-1 compatible and then
  handed a v1/v2 client a duration it cannot parse.
  - `is_fractional_duration` (the §8 row-3 predicate) is now **defined as**
    "does `format_extinf` emit a decimal point", so the renderer and the
    version derivation cannot diverge again. They had diverged in both
    directions: the integral case above, and — since the sub-millisecond
    precision fix — a `4.0004` that rendered at full precision while the
    integer-millisecond predicate still called it integral.
  - Issue #882's precision work is unaffected: `9.9766` still renders as
    `9.9766` and `2.00004` still does not collapse to `2`. Only the
    exactly-integral case changed.
  - `#EXT-X-PART`'s `DURATION` never had the bug — it already routed through
    `format_secs`, which renders a whole value as an integer.
- `EXT-X-VERSION` is now **computed** from the playlist's actual content
  (RFC 8216bis §8), not chosen ahead of time (issue #871): `to_m3u8` takes
  the `max()` of the minimums the content triggers, per the feature-to-row
  table transcribed at `private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md`. A playlist that
  triggers nothing emits no `EXT-X-VERSION` tag at all (per §8's opening
  rule). This fixes a real over-declaration bug — `hls-runtime`'s LL-HLS
  origin previously baked in a hardcoded version 9 even though none of the
  low-latency tags it emits carry any version requirement; the true minimum
  for its fMP4 playlist is 6, and over-declaring locked out every client on
  protocol version 6/7/8 (RFC 8216 §7: a client MUST NOT play back a
  version it does not support).
- `MediaPlaylist::version`/`MasterPlaylist::version` stay settable as an
  explicit floor rather than becoming computed-only: `0` means "no explicit
  floor"; a nonzero value is raised — never lowered — to the computed
  minimum, so an explicit value can never silently under-declare an invalid
  playlist. New `MediaPlaylist::computed_version`/
  `MasterPlaylist::computed_version` expose the derived minimum directly.
- `MasterPlaylist` gained its own `extra_tags: Vec<String>` (mirroring
  `MediaPlaylist::extra_tags`): `parse` now preserves an unrecognized
  `#EXT-...` tag (e.g. `#EXT-X-MEDIA`, `#EXT-X-DEFINE`) verbatim instead of
  silently dropping it, and `to_m3u8` re-renders it. This closes a
  previously-documented round-trip gap and is also the substrate
  `computed_version` scans for the §8 rows this crate does not (yet) model
  with typed fields (rows 7/8/11/12/13).
- **Stale documentation corrected in README and MANIFEST.md** (issue #890):
  `MasterPlaylist::extra_tags` was documented as non-existent ("no
  `extra_tags` escape hatch on `MasterPlaylist`") despite being fully
  wired since the previous release. The README's round-trip-fidelity
  section now correctly distinguishes "reordered" (tag ordering is
  canonical rather than input-preserving) from "dropped" (no longer true —
  every parsed tag survives). MANIFEST.md's §9.10/§9.11 Findings section
  was similarly corrected.
- **Unknown attributes on modeled tags are now retained** (issue #884).
  Every tag struct that carries an attribute list now holds an
  `extra_attrs: Vec<(String, String)>` for attribute names this crate
  does not model. These survive parse → serialize and feed the RFC
  8216bis §8 row 12 `REQ-` version-derivation check, which previously
  only fired on unmodeled tags in `extra_tags`.

### Testing
- `tests/spec_fixture_version.rs` cross-checks the derivation against the
  RFC's own §9 example playlists (`fixtures/hls/spec/`, issue #877) — the
  only independent check, since every other version test compares the code
  against our own reading of the transcription. All three §9 Media Playlist
  examples that declare a version (9.1/9.2/9.3) compute exactly the `3` the
  spec authors declared, and all five Multivariant examples
  (9.4/9.5/9.6/9.7/9.12) compute `None`, agreeing with the authors' choice
  to leave them untagged. Compares `computed_version()` rather than rendered
  output, because a parsed playlist's `version` field acts as a floor and
  would make a rendered comparison circular.
- Two hand-built fixtures covering the tag combinations demonstrated by the
  RFC's abridged §9 examples (issue #890):
  `handbuilt/daterange-scte35-media.m3u8` (EXT-X-DATERANGE with SCTE35-OUT
  and SCTE35-IN, the DATERANGE lines landing in `extra_tags` because the tag
  is not structurally modeled — derived from §9.10 by supplying the Media
  Segments the spec elides with `...`) and
  `handbuilt/low-latency-parts-preload-report.m3u8` (EXT-X-PART,
  EXT-X-PRELOAD-HINT, EXT-X-RENDITION-REPORT, EXT-X-DISCONTINUITY, and
  EXT-X-MAP — all as typed fields — derived from §9.11 by replacing its
  leading `...` with a real LL-HLS header block). Both round-trip and their
  `computed_version()` matches the derivation recorded in MANIFEST.md.
- `tests/hls_fixture_corpus.rs::unmodeled_ext_x_media_survives_master_parse_round_trip`
  proves an unmodeled `EXT-X-MEDIA` tag on a Multivariant Playlist survives
  parse→serialize→re-parse; a mutation that disables the `extra_tags`
  retention arm makes it fail (issue #890).

### Added
- Initial release. HLS (M3U8) playlist syntax (RFC 8216 / RFC 8216bis)
  extracted from `transmux/src/hls.rs` (issue #878): `MediaPlaylist`,
  `MasterPlaylist`, `MediaSegment`, `Variant`, `IFrameVariant`,
  `LowLatencyConfig`, `OpenSegment`, `PartSpec`, `MapTag`, `ByteRange`,
  `PreloadHintType`, `RenditionReport`, `SkipInfo`, `mark_init_discontinuities`,
  `cenc_ext_x_key`. `#![no_std]` + `alloc`; depends only on `broadcast-common`;
  builds for `thumbv7em-none-eabi`.
- This is a pure move plus one adaptation forced by the dependency direction
  (`transmux` now depends on this crate, not the reverse): a crate-local
  `Error` type, replacing `transmux::Error::HlsParse`. No parsing or rendering
  behaviour changed.
- `CencScheme` (which `cenc_ext_x_key` takes) is **re-exported from
  `broadcast-common` 9.2**, not redefined here — it is the very same type
  `transmux` uses, so nothing converts at the boundary. CENC is *Common*
  Encryption, a container-independent scheme identity, so it lives below both
  crates rather than once per crate (issues #564, #878). `hex_encode` comes
  from `broadcast_common::hex` for the same reason.
- Requires `broadcast-common` **9.2** for those two items.
- The remaining 9 of RFC 8216bis §4.4's 32 tags (issue #872), all parsing
  *and* serializing with a round-trip test:
  `#EXT-X-INDEPENDENT-SEGMENTS` (`MediaPlaylist`/`MasterPlaylist`
  `independent_segments: bool`), `#EXT-X-START` (`StartPoint`,
  `MediaPlaylist`/`MasterPlaylist` `start`), `#EXT-X-DEFINE` (`Define`,
  `MediaPlaylist`/`MasterPlaylist` `defines`), `#EXT-X-PLAYLIST-TYPE`
  (`PlaylistType`: `Vod`/`Event`, `MediaPlaylist::playlist_type`),
  `#EXT-X-GAP` (`MediaSegment::gap`), `#EXT-X-BITRATE`
  (`MediaSegment::bitrate`, carry-forward + dedup-render like
  `MediaSegment::map`), `#EXT-X-SESSION-DATA` (`SessionData`,
  `SessionDataContent`, `SessionDataFormat`, `MasterPlaylist::session_data`),
  `#EXT-X-SESSION-KEY` (`SessionKey`, `EncryptionMethod`,
  `MasterPlaylist::session_keys`), `#EXT-X-CONTENT-STEERING`
  (`ContentSteering`, `MasterPlaylist::content_steering`). All 32 §4.4 tags
  now parse; `tests/hls_tag_completeness.rs` is a drift-guard enumerating
  all 32 by name so a future spec revision (or a regression) surfaces as a
  red test. Three new hand-built fixtures under `fixtures/hls/handbuilt/`
  (authored from the confirmed attribute grammar, for the tags the spec's
  own §9 examples don't cover as complete playlists) join the corpus in
  `tests/hls_fixture_corpus.rs`, which now also asserts a
  parse → serialize → re-parse round trip for **every** passing fixture in
  every tier. Round-trip divergences (unmodeled `#EXT-X-MEDIA`, canonical
  tag ordering, always-emitted `#EXT-X-VERSION`, dropped whitespace/
  comments) are enumerated in the README.

- **Integration with the §8 version derivation (#871/#880).** The rows that
  read tags #872 made typed now read the typed data instead of
  string-matching `extra_tags`: **row 11** (`EXT-X-DEFINE` with
  `QUERYPARAM`) reads `defines`, and **row 8** (variable substitution) also
  scans the typed string fields (`EXT-X-DEFINE` values, `EXT-X-SESSION-DATA`
  `VALUE`/`URI`, `EXT-X-SESSION-KEY` `URI`, `EXT-X-CONTENT-STEERING`
  `SERVER-URI`, plus the already-typed `EXT-X-MAP`/`EXT-X-PART`/preload-hint/
  rendition-report URIs). Without this, row 11 would have silently stopped
  firing the moment `EXT-X-DEFINE` became typed, since a parsed tag no longer
  reaches `extra_tags`. Rows 7/12/13 still scan `extra_tags` — they are
  attributes of `EXT-X-MEDIA`, which this crate still does not model.
  `fixtures/hls/MANIFEST.md`'s per-fixture version derivations are now
  asserted by `tests/spec_fixture_version.rs`, making that table executable.
- **Known gap (documented, tested):** §8 row 12 (`REQ-` attribute) is matched
  only on tags that reach `extra_tags`. A `REQ-` attribute on a tag this
  crate models with typed fields is discarded at parse time and cannot reach
  the check. Closing it needs unknown-attribute retention on every modeled
  tag — an API change beyond this issue — so it is pinned by
  `req_attribute_on_a_modeled_tag_is_a_known_gap` rather than left implicit.

### Fixed
- **Sub-millisecond durations were silently corrupted on render.**
  `to_m3u8()` emitted `#EXTINF` via a hardcoded `{:.3}` and every other
  seconds value (`EXT-X-PART:DURATION`, `PART-TARGET`, `PART-HOLD-BACK`,
  `CAN-SKIP-UNTIL`, `EXT-X-START:TIME-OFFSET`) via integer-millisecond
  math, so any finer value was rounded away: Apple's real
  `#EXTINF:9.9766` came back as `9.977`, and RFC 8216bis §9.11's
  `DURATION=2.00004` as `2`. Rendering is now lossless — the compact
  historical form is kept whenever it re-parses bit-exactly (so ordinary
  ms-granular output is byte-for-byte unchanged), otherwise the shortest
  exactly-round-tripping decimal is emitted. Caught by round-tripping the
  real `fixtures/hls/real/` Apple playlists; no hand-made fixture in the
  repo could have surfaced it, since all were authored at exactly the
  3-decimal precision the bug preserved.
