# Changelog — ssai-runtime

All notable changes to this crate. Format: [Keep a Changelog](https://keepachangelog.com/).

## [Unreleased]

### Added

- `InterstitialDateRange::other_attrs` (and `other_attr`) keeps every `X-` attribute the crate does not interpret — the Appendix D.2 `X-CONTENT-MAY-VARY`, `X-TIMELINE-OCCUPIES`, `X-TIMELINE-STYLE`, the D.3 `X-SKIP-CONTROL-OFFSET`, `X-SKIP-CONTROL-DURATION`, `X-SKIP-CONTROL-LABEL-ID` and vendor extensions such as D.6's `X-COM-EXAMPLE-BEACON` — so parse then render keeps them instead of dropping them. `InterstitialDateRange` gains that public field, plus `with_other_attrs` and `other_attr`: a struct literal outside the crate needs `other_attrs: Vec::new()` added (this is a source-breaking change of the public struct and the changelog says so; no other API changed).

### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Fixed

- `SessionLimits::max_decision_text_bytes` now counts the session id and every `X-SNAP` / `X-RESTRICT` identifier as well as the decision `ID` and asset URI, so a hostile ad-server answer can no longer render a multi-megabyte tag line under a small limit (#5216).

## [0.10.0] - 2026-12-08
### Changed

- Technically breaking: `SessionLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.

## [0.9.1] - 2026-12-05

### Added

- `SessionLimits::for_profile` sizes the session and decision caps for the four deployment profiles (#4766).

### Changed

- `SessionLimits::for_profile` decision document cap is 256 KiB on every profile (was 4/16/64/256 KiB) (#4809). Session counts still scale.
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.9.0] - 2026-12-04
### Breaking

- `SessionStore::new` takes the caller's `SessionLimits` (`max_sessions`, `max_decision_items`, `max_decision_text_bytes`); `Default for SessionStore`, `with_max_sessions` and `DEFAULT_MAX_SESSIONS` (65 536) are deleted. A decision over the size limits is refused with `Error::DecisionTooLarge` (#4396).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `SessionStore::advance` (the session clock) takes `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- The Interstitial `EXT-X-DATERANGE` is `broadcast_hls::DateRange`, the workspace's one model of that tag (issue #4227): `InterstitialDateRange::to_tag_line` builds one through its typed setters and `parse_tag_line` reads one back, and this crate's private renderer and parser are deleted. Rendered tag lines are byte-identical (attribute order, quoting and decimal spelling included). Behaviour that follows from the shared model:
  - A `DURATION` or `X-PLAYOUT-LIMIT` that is NaN, infinite or negative, and a `resume_offset` that is not finite, are still `Error::InvalidDuration`.
  - Parsing now applies §4.4.5.1's own rules — an unquoted `ID`, a quoted `DURATION`, `END-ON-NEXT` with `END-DATE` — and a malformed date such as `START-DATE="not-a-date"` is refused instead of rendered back verbatim. All of these are `Error::HlsAttrValue`, the diagnosis the tag model returns.
  - A `START-DATE` keeps the caller's spelling (`...:44Z`, `...:44.500Z`, a `+01:00` offset, a zone-less local time) on render and on read-back.
  - A parsed tag's `X-SNAP=""`/`X-RESTRICT=""` reads as no identifiers rather than one empty one, and a negative `X-PLAYOUT-LIMIT` reads as absent.

## [0.8.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `broadcast-hls` 0.8 -> 0.9, `mp4-emsg` 0.8 -> 0.9, `scte35-splice` 7 -> 8). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch, and the `DateRange` values it renders are `broadcast-hls` 0.9 ones.

### Tests

- **`SessionStore::is_empty` is checked while the store is populated.** It was only asserted empty, so a constant answer could make a host discard a populated store (audit 22 finding 48, #3016).

## [0.7.0] - 2026-11-15
- `scte35-splice` 6 -> 7: `SpliceTime::pts_time` is a validated `broadcast_common::clock33::Clock33`, and `SpliceInsert` carries its flags and times in one `SpliceMode` (see that crate's changelog).

### Changed
- BREAKING: one splice-point conditioner. `condition_splice_point(requested_pts: Clock33, candidates: &[Clock33], max_delta: Duration)` replaces both the linear `condition_splice_point(u64, &[u64], u64)` and `condition_splice_point_wrapping(.., modulus)` (audit 19, issue #2726): the linear twin measured a cue just before the 33-bit wrap against a boundary just after it as ~8.6 × 10⁹ ticks and dropped the break, and a caller picking it (it came first in the docs) got a wrong nearest boundary. Every instant is now a `broadcast_common::clock33::Clock33` and the tolerance a `core::time::Duration` (rounded up to 90 kHz ticks), so there is no unit or wrap left for a caller to get wrong. `ConditionedSplicePoint::{requested_pts, snapped_pts}` are `Clock33`. `PTS_MODULUS_33` and `Error::PtsOutOfRange` are deleted (the shared `clock33::WRAP_33BIT` and `Clock33::try_new` own them).
- BREAKING: `SessionStore::expire_idle(ttl)` takes the idle lifetime as a `core::time::Duration` instead of `ttl_us: u64` (#2693).
### Changed
- BREAKING: `SessionStore::advance` takes a `broadcast_common::stage::Timestamp` (the caller's own monotonic clock, as every sans-IO engine takes) instead of `now_us: u64`; `expire_idle`'s TTL stays in microseconds.

## [0.6.0] - 2026-11-14
### Added
- `SessionStore` is bounded: `DEFAULT_MAX_SESSIONS` (65 536) by default, `with_max_sessions` to change it, `Error::SessionStoreFull` when `begin_break` is called for a new session at the bound. `advance(now_us)` feeds the store a clock and `expire_idle(ttl_us)` evicts sessions untouched for longer than the TTL. `Error::BreakAlreadyResumed` (`Error` is `#[non_exhaustive]`).

### Fixed
- `SessionStore::resume` on an already-resumed break returns `Error::BreakAlreadyResumed` and keeps the first resumption point; it overwrote it silently.
- BREAKING: `InterstitialDateRange::parse_tag_line` keeps an unknown `X-SNAP`/`X-RESTRICT` identifier verbatim in the new `SnapMode::Other` / `RestrictMode::Other` (it dropped it, so a parse then render changed the tag); `token()` returns the wire token. Both enums lose `Copy` (they carry a `String` now). It also rejects a quoted `DURATION`/`X-RESUME-OFFSET`/`X-PLAYOUT-LIMIT` or an unquoted `ID`/`START-DATE`/`X-ASSET-URI`/`X-ASSET-LIST`/`X-SNAP`/`X-RESTRICT`, as typed in `private/specs-verified/hls/ietf/rfc8216bis-interstitials.md` (Appendix D attribute table) and RFC 8216bis section 4.2.
- `X-RESUME-OFFSET` is a signed-decimal-floating-point (RFC 8216bis, `private/specs-verified/hls/ietf/rfc8216bis-interstitials.md`): a negative value now renders and parses instead of failing with `Error::InvalidDuration`. `DURATION` and `X-PLAYOUT-LIMIT` stay non-negative.
- A `DURATION` of exactly 2^63 seconds no longer renders as `i64::MAX`; the integer shortcut is used only below 2^53.
- `X-SNAP` and `X-RESTRICT` tokens are trimmed and empty tokens are dropped when parsing (`X-SNAP=" OUT , IN "` is `[Out, In]`, `X-SNAP="OUT,"` is `[Out]`); unknown tokens are still kept as `Other`."

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `broadcast-hls` 0.6 -> 0.7.

## [0.5.0] - 2026-11-07
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- `AdBreakDecision::asset_list` and `SessionPlaylistBase::render_plain` are now test-only: nothing outside the unit tests used them (c2 TH1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `broadcast-hls` 0.5 -> 0.6. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.4.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`broadcast-hls` 0.4 -> 0.5). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.
### Changed
- `InterstitialDateRange::parse_tag_line` now propagates malformed attribute-list errors from `broadcast_hls::parse_attribute_list_strict` (unterminated quoted-string, duplicate attribute name) as `Error::HlsAttrValue` instead of silently half-parsing them (#1485 R15).


## [0.3.0] - 2026-10-17
### Documentation
- README and crate-root docs rewritten to the cluster standard: what it does / does not, standards table (HLS Interstitials draft, SCTE 35), feature table, compiling quick start.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `broadcast-hls` 0.3 -> 0.4, `mp4-emsg` 0.4 -> 0.5, `scte35-splice` 3 -> 4). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

## [0.2.1] - 2026-10-13
### Changed

- `PTS_MODULUS_33` is now an alias of `clock33::WRAP_33BIT`; added `tests/clock33_guard.rs` lexical tripwire (the linear `condition_splice_point` `abs_diff` is the one allowlisted, documented exception).

## [0.2.0] - 2026-10-05
### Added
- `splice::condition_splice_point_wrapping` + `PTS_MODULUS_33`: circular
  distance/direction on a wrapping clock, so a cue at `2^33 - 100` snaps to a
  boundary at `50` (150 ticks `After`) instead of being dropped as
  `NoAlignedBoundary` once per ~26.5 h; new `Error::PtsOutOfRange`. Two
  equidistant candidates resolve to the one `After` the cue (also in
  `condition_splice_point`), whatever the slice order (#1125).
- `playlist::SessionPlaylistBase`: renders the base playlist once and splices
  each viewer's tag line into the text (no per-viewer deep clone of every
  segment; pinned by a counting-allocator test). The line goes before the
  first `#EXT-X-PART:` or `#EXTINF:`, so for an LL-HLS base it lands before the
  first segment's parts, never between a segment's parts and its `EXTINF`
  (#1125).

### Changed (breaking)
- `render_session_playlist` (and `SessionPlaylistBase::render_into`) now
  return the new `Error::MissingProgramDateTime` when a break is requested but
  the base playlist has no `#EXT-X-PROGRAM-DATE-TIME` (RFC 8216bis §4.4.5.1
  requires one alongside any `EXT-X-DATERANGE`); previously the tag was
  emitted unconditionally (#1125).
- **`InterstitialDateRange::to_tag_line` now returns `Result<String>`**
  (was `String`), and `render_session_playlist` now returns
  `Result<MediaPlaylist>` (was `MediaPlaylist`) — issue #1140 / audit
  r14-SSAI-W1/W4/O1 (T12):
  - Every attribute value (`ID`, `START-DATE`, the `X-ASSET-URI`/
    `X-ASSET-LIST` from an `AdDecisionProvider` — typically a third-party
    ad server — plus `X-SNAP`/`X-RESTRICT`) now goes through
    `broadcast_hls::AttrValue`'s checked constructors and the shared
    `broadcast_hls::render_attribute_list`, instead of hand-formatting
    `,NAME="VALUE"` with no validation. A `"`, CR or LF in an ad-decision
    value previously terminated the attribute list and injected arbitrary
    tag lines into every viewer's session playlist; it is now `Err` from
    the rendering entry point.
  - `DURATION`/`X-RESUME-OFFSET`/`X-PLAYOUT-LIMIT` are now rejected (the
    new `Error::InvalidDuration`) if NaN, infinite, or negative, both on
    parse and on render — previously `NaN as i64 == 0` let a NaN duration
    render as the bare token `NaN`.
  - The module's own quoted-comma attribute splitter is replaced by the
    shared `broadcast_hls::parse_attribute_list` (the same tokenizer
    `timed-metadata` now also uses — audit r14-SSAI-O1 found the same
    algorithm duplicated three times across the workspace).
  - New public error variants (`Error` is `#[non_exhaustive]`):
    `Error::HlsAttrValue(broadcast_hls::Error)`, `Error::InvalidDuration`,
    `Error::TagParse` and `Error::MissingProgramDateTime`. **`HlsAttrValue`
    puts `broadcast_hls::Error` in this crate's public API**, so a
    `broadcast-hls` caret-epoch move is a major-class change here too (this
    release builds against `broadcast-hls` 0.3).

## [0.1.0] - 2026-08-11

### Added
- Initial release (issue #929): sans-IO SCTE-35 SSAI session core.
  - `session::SessionStore` / `session::BreakState` — per-session ad-break
    state (session id -> decision -> conditioned splice points), not a
    per-viewer media cursor.
  - `decision::AdDecisionProvider` trait, `decision::AdBreakDecision`,
    `decision::BreakContext` — the pluggable ad-decision extension point
    (no HTTP client, no VAST/VMAP in this crate).
  - `splice::condition_splice_point` — splice-point conditioning against
    real candidate boundaries, verified against a real, non-IDR-aligned
    SCTE-35 cue (`fixtures/scte35-ssai/`, DASH-IF `livesim2`, Apache-2.0).
  - `playlist::InterstitialDateRange` / `playlist::render_session_playlist` —
    per-session HLS Interstitial (`EXT-X-DATERANGE
    CLASS="com.apple.hls.interstitial"`) playlist rendering over
    `broadcast-hls`.
