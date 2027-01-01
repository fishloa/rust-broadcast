# Changelog

All notable changes to `rdd29` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.10.1] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.10.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `broadcast_core::bits::BitError` variants carry `what` (the field being read or written) and `BitReader`/`BitWriter`/`BitBuf` calls take it; `BitError::into_error` takes no argument and the lossy `From<BitError> for BufferTooShort` is gone.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- dependencies only tests/examples use moved to dev-dependencies (#4414).

## [0.9.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Pin the element-strictness checks: trailing bits in a declared BedDefinition1/ObjectDefinition1 body are rejected, AlignBits is validated at both extremes, and the ChannelCount ceiling is exclusive (#3218).
- Pin the AtmosFrame empty-frame body length and trailing-byte count, BedDefinition1's serialized length per channel count, the BitDepth/ZoneGain wire bits, and every spec label in this crate's enums (#3219).

## [0.8.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [0.7.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.6.0] - 2026-11-07
### Fixed
- Serializers report a too-small output buffer as the new `Error::OutputBufferTooSmall { need, have }` (with `From<broadcast_common::len::OutputBufferTooSmall>`) instead of the input-side `Error::BufferTooShort` (c6 C6-02).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidValue` now wrap `broadcast_common::error` types (tuple variants); `InvalidReserved` is renamed `ReservedBits` and wraps `broadcast_common::error::ReservedBits`. Hand-written `From` impls removed.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.5.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: what it does / does not, standards-supported table, feature table, real-fixture caveat (no real Atmos capture), design notes.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

## [0.4.0] - 2026-10-05

### Security
Includes fixes for privately reported security issues; no public advisory is published.

### Fixed
- `ObjectDefinition1::parse` now bounds-checks before indexing the audio description flag byte, preventing panic on truncated input.
- The `rdd29` fuzz target now checks that a parsed `AtmosFrame` reserializes to the original input bytes (not just to a stable canonical form), so it can catch a parser that silently drops or normalizes input; the real-fixture round trip in `tests/fixture_eac3.rs` already checks the same property deterministically in CI.

- `read_plex` now rejects a non-minimally-encoded `Plex` escape (a value that
  fits the previous, narrower escalation level's direct range) with the new
  `Error::NonMinimalPlex`, instead of silently accepting it and reserializing
  different bytes (#1114).
- `ObjectDefinition1::serialize_into` now rejects, instead of silently
  misframing the output for: a pan sub-block whose `decor_coef_prefix`/
  `decor_coef` are inconsistent; an `AudioDescription` whose `flag_byte`
  `0x80` bit disagrees with whether `text` is present; and sub-block 0's
  `pan` being `None` (previously only `ObjectDefinition1::new` checked the
  last one, not `serialize_into` itself, so the public fields could still
  bypass it) (#1114).
- `AtmosFrame::serialize_into` now rejects an `ObjectDefinition1` sub-element
  whose `pan_sub_blocks.len()` does not match the frame's own
  `frame_rate.num_pan_sub_blocks()` (#1114).

### Changed (breaking)
- `BedDefinition1`/`ObjectDefinition1` gained a new `align_bits: u8` field
  (#1114): RDD 29 gives its `AlignBits` byte-alignment padding no documented
  value (unlike this crate's other reserved fields, which all carry an
  explicit "set to X"), so it is now preserved verbatim instead of being
  discarded on parse and forced to zero on serialize — the same "no fixed
  value given" treatment already used for `st337`'s `Pf`. `BedDefinition1::
  new`/`ObjectDefinition1::new` set it to `0`.

### Changed
- The pan-sub-block-count check `AtmosFrame::serialize_into` performs (new in
  this release, see Fixed) reports the offending `pan_sub_blocks.len()` as
  `InvalidValue::value` (release audit; no earlier release had this check or
  error).
- That same new check looks up `FrameRate::num_pan_sub_blocks()` (Table 7)
  only when an `ObjectDefinition1` element needs it, so an `AtmosFrame` with a
  reserved `FrameRate` and no `ObjectDefinition1` still parses and
  reserializes byte-identically (caught by the CI fuzz target while the check
  was being added; 0.3.1 had no such lookup, so this was never a released
  defect).

## [0.3.1] - 2026-08-14
### Fixed
- **Unbounded allocation from a wire-supplied Plex count (DoS).**
  `ATMOSFrame.SubElementCount` and `BedDefinition1.ChannelCount` are Plex
  fields read straight from the input. Plex escalates 8 -> 16 -> 32 bits, so
  twelve bytes encode a count of `0x7FFF_FFFF`, which was passed directly to
  `Vec::with_capacity` — a reserve of roughly **240 GB**. Found by the CI fuzz
  run: AddressSanitizer aborted with
  `out of memory: allocator is trying to allocate 0x37cbb80000 bytes`.

  Both counts are now **rejected** when they exceed what the remaining input
  could possibly contain, rather than merely capped. Capping alone would be
  untestable: `Vec::with_capacity(2^31)` succeeds under ordinary overcommit and
  only a sanitizer refuses it, so a cap can be verified by the fuzzer and by
  nothing else. An explicit `InvalidValue` error is observable and carries a
  regression test (`tests/oom_regression.rs`), mutation-verified.

## [0.3.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Changed (Breaking)
- `ZoneId` (`object_definition`) now carries `#[non_exhaustive]` (issue
  #806's non_exhaustive drift-guard audit). A downstream `match` on
  `ZoneId` now needs a wildcard arm.

### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806).

## [0.2.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9** (issue #819). No functional or API change of
  this crate's own.

  Staying on `broadcast-common` 8 was not neutral: this crate's types implement
  `Parse`/`Serialize` from whichever major it links, so a consumer that used it
  alongside a 9-based crate (`transmux` 0.20, `dvb-si` 9, …) got **both majors
  in one graph**, and the trait methods resolved against the wrong one —
  surfacing as `no method named to_bytes found` / `no function named parse
  found` on types that plainly have them, with the compiler pointing at
  `broadcast-common-8.x/src/traits.rs`.

  The 9.0.0 wave originally shipped only the crates needed to publish
  `transmux`/`media-plane`/`multimux`, on the reasoning that everything else
  stayed coherent on its own 8 line. That reasoning was wrong: these crates
  exist to be composed, and the breakage only appears in a consumer that mixes
  them.

## [0.1.0] - 2026-07-12

### Added

- `AtmosFrame` — parser+serializer for one complete SMPTE RDD 29:2019
  `ATMOSFrame` element (§2.1/§4.2): `ATMOSVersion`, `SampleRate`, `BitDepth`,
  `FrameRate`, `MaxRendered`, and its `SubElementCount` sub-elements.
- `AnyElement` — dispatch enum over the three concrete sub-element types
  plus `Unknown` (reserved/unrecognized `ElementID`s, round-tripped
  verbatim per §5.1.1's "the decoder shall skip the element").
- `BedDefinition1` — a channel-based audio bed's channel list (§2.2/§4.3):
  `MetaID` + `ChannelId`/`AudioDataID` pairs. `ChannelId` (Table 6) carries
  the `name()`/`Display` label pair per the workspace's #204 convention.
- `ObjectDefinition1` — one panned audio object's per-`NumPanSubBlocks`
  (Table 7, derived from `FrameRate`) rendering metadata (§2.3/§4.4):
  `ObjectPosX`/`Y`/`Z`, `ObjectSnap`, per-zone `ZoneGain` (Table 9, 9 zones
  per Table 8), `ObjectSpreadMode`/`ObjectSpread` (Table 10), decorrelation
  (`DecorCoefPrefix`, Table 11), and `AudioDescription` (NULL-terminated
  ASCII text, gated by a flag bit — the only field in the whole disclosure
  document with no `§5.4.x` prose description; see `private/specs-verified/smpte/rdd29/rdd29.md` scope
  decision 2 for how this crate handles the gap honestly). Cannot implement
  `broadcast_common::Parse` (its pan-info loop length needs the enclosing
  `ATMOSFrame`'s `FrameRate` as context) — exposes `parse_with_frame_rate`
  instead; still implements `Serialize`.
- `AudioDataDlc` — one track's audio-essence pointer (§2.4/§4.5):
  `AudioDataID` + `DLCSize` + the opaque remainder as `&[u8]`. The Dolby
  Lossless Coding (DLC) codec's own predictor/residual bitstream past those
  two fields is never parsed — this crate's audio-essence/metadata boundary
  (see `private/specs-verified/smpte/rdd29/rdd29.md` scope decision 3).
- `distance` module — `distance_xy`/`distance_z` (§3.2): decode the raw
  `DistanceXY`/`DistanceZ`-coded position/spread fields to their `[0,1]`
  linear values. Read-only derived views; the raw wire code is always the
  round-tripped source of truth.
- `Plex(n)` variable-length integer coding (§3.4), used for `ElementID`,
  `ElementSize`, `MetaID`, `AudioDataID`, `MaxRendered`, `SubElementCount`,
  `ChannelCount`, and `ChannelID`. Implements the general escape-doubling
  algorithm per the spec's prose + worked example rather than the literally
  printed (and internally inconsistent) `Plex(8)` pseudocode — see
  `private/specs-verified/smpte/rdd29/rdd29.md` scope decision 1.
- `ElementId` (Table 1), `SampleRate` (Table 2), `BitDepth` (Table 3),
  `FrameRate` (Table 4, also driving `NumPanSubBlocks` via
  `FrameRate::num_pan_sub_blocks`), `ZoneId`/`ZoneGain` (Tables 8/9),
  `ObjectSpreadMode` (Table 10), `DecorCoefPrefix` (Table 11) — each with
  the `name()`/`Display` label pair per the workspace's #204 convention.
- All "Reserved (set to `0xNN`)" fields are hard-validated against their
  documented literal constants on parse (`Error::InvalidReserved`), and
  always re-emitted literally on serialize — see `private/specs-verified/smpte/rdd29/rdd29.md` scope
  decision 4 for why this differs from `st337`'s soft-preserved `Pf`.
- `private/specs-verified/smpte/rdd29/rdd29.md` — curated transcription of SMPTE RDD 29:2019 §1-§5
  (fetched directly from `pub.smpte.org`), the implementation/audit oracle
  for this crate, including the crate's scope decisions and the two honest
  gaps this disclosure document itself left unresolved.
- Real-fixture test (`tests/fixture_eac3.rs`) wrapping the same real
  834-byte E-AC-3 syncframe already committed for `st337`'s own real-fixture
  test (`../fixtures/eac3-dep/eac3_frame0.bin`, originally extracted from this
  workspace's `fixtures/ts/dolby/eac3.ts`, issue #426) as an opaque
  `AudioDataDLC` payload, with byte-identical parse/serialize round-trip
  coverage and a mutation test guarding against a `self.raw`-style
  passthrough serializer.
- Integration round-trip tests (`tests/round_trip.rs`): full multi-element
  frames at every `FrameRate`, `Plex`-escalated `ElementSize`s (payload
  large enough to force the 8-to-16-bit escape), reserved/unknown-element
  pass-through, and (behind the `serde` feature) serde round-trips.
- `tests/label_coverage.rs` — the workspace's issue #204 label-convention
  drift-guard (nine spec/field enums).
- Two runnable examples: `build_atmos_frame` (construct a bed + object +
  audio essence from typed fields and serialize) and `parse_atmos_frame`
  (wrap the real E-AC-3 fixture as an opaque `AudioDataDLC` payload, parse
  it back, and confirm the byte-identical payload).
- `#![no_std]` (via `#![cfg_attr(not(feature = "std"), no_std)]`) + `alloc`;
  builds standalone with `--no-default-features` and on a bare-metal
  (`thumbv7em-none-eabi`) target.
- `serde` support (`Serialize`/`Deserialize` derives) behind the `serde`
  feature.
- New fuzz target `rdd29`: exercises `AtmosFrame::parse` + round trip on
  arbitrary bytes.
