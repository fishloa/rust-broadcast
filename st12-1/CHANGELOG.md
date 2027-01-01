# Changelog

All notable changes to `st12-1` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.9.1] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.9.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `BINARY_GROUPS`: the number of ST 12-1 binary groups ("user bits") carried by one frame (§8.1/Table 4).

## [0.8.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Pin `LtcFrame::serialized_len` to the ten-byte codeword and the `FrameRate`/`BinaryGroupUsage` labels to ST 12-1 Table 3/Table 1 text (#3212).

## [0.7.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [0.6.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.5.0] - 2026-11-07
### Fixed
- Serializers report a too-small output buffer as the new `Error::OutputBufferTooSmall { need, have }` (with `From<broadcast_common::len::OutputBufferTooSmall>`) instead of the input-side `Error::BufferTooShort` (c6 C6-02).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidValue` now wrap `broadcast_common::error` types (tuple variants; `InvalidValue.value` is now `u64`); `SyncWordMismatch { expected: [u8; 2], found: [u8; 2] }` is replaced by `InvalidSync(broadcast_common::error::InvalidSync)` (words widened to `u32`). Hand-written `From` impls removed.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.4.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: what it does / does not, standards-supported table (ST 12-1:2014 LTC codeword; ST 12-2/12-3 not implemented), feature table, design notes.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Added
- `FrameRate::max_frame` and `LtcFrame::validate_for_rate`: rate-aware frame-number
  bound (29/24/23) for callers that know the stream's counting mode (r13-S12-W1, #1117).

## [0.3.1] - 2026-10-05
### Fixed
- `LtcFrame::parse` now rejects a time-address field whose units nibble is
  above 9 (not a legal BCD digit) with the new `Error::InvalidBcdDigit`
  (#1117). Previously an out-of-range units nibble (e.g. `0xF`) folded into a
  plausible `frames <= 29`-passing decimal value that did not correspond to
  the original bytes, so `parse(x).to_bytes() != x` for such input.

## [0.3.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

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

- `LtcFrame` — parser+serializer for the SMPTE ST 12-1:2014 §9.2 80-bit LTC
  codeword: BCD hours (`00`-`23`)/minutes/seconds (`00`-`59`)/frames
  (`00`-`29`, the widest per-rate bound), the drop-frame flag (bit 10) and
  color-frame flag (bit 11, fixed positions across all frame rates), the
  eight 4-bit binary groups ("user bits", Table 4), and the fixed
  synchronization word (`0xFC 0xBF`, Table 5 — validated on parse, always
  written on serialize).
- `FrameRate` — which of Table 3's three flag-bit-position columns (30-frame
  / 25-frame / 24-frame) applies to the four remaining flag bits (positions
  27/43/58/59): 30-frame and 24-frame share one mapping (polarity
  correction/BGF0/BGF1/BGF2), while 25-frame swaps bit 27 and bit 59's
  meaning. `LtcFrame::polarity_correction`/`LtcFrame::binary_group_flags`
  resolve these bits against a caller-supplied `FrameRate`, since the 80-bit
  codeword itself carries no self-describing frame-rate field.
- `BinaryGroupUsage`/`BinaryGroupFlags` — Table 1's classification of what
  the binary groups contain, from the three binary group flag bits
  (BGF2/BGF1/BGF0).
- `private/specs-verified/smpte/st12-1/st12-1.md` — curated transcription of ST 12-1:2014 §8/§9 (fetched
  directly from `pub.smpte.org`), including a note on Table 3's
  frame-rate-dependent bit-position swap verified against the rendered PDF
  page image (not just a plain-text extraction, since a column-transposition
  bug there would silently produce a plausible but wrong table).
- Spec-derived vectors (`tests/spec_vectors.rs`): no real captured LTC
  bitstream exists in this workspace (LTC is normally carried as an
  out-of-scope biphase-mark-encoded analog signal, so there is nothing to
  extract a logical codeword from), so every byte vector is computed
  directly from the ST 12-1 Tables 2-5 bit diagrams by a standalone script,
  independently of this crate's own `Serialize` — documented per
  `docs/CRATE-ACCEPTANCE.md`'s fallback provenance rule.
- Two runnable examples: `build_frame` (construct + serialize from typed
  fields) and `parse_frame` (parse a spec-derived vector, decode
  `FrameRate`-dependent flags, and byte-exact round-trip).
- `#![no_std]` (via `#![cfg_attr(not(feature = "std"), no_std)]`); builds
  standalone with `--no-default-features` and on a bare-metal
  (`thumbv7em-none-eabi`) target. Needs no heap allocation at all (every
  field is a fixed-size scalar).
- `serde` support behind the `serde` feature (`Serialize` + `Deserialize`,
  since every type here is owned with no borrowed lifetime).
- `tests/label_coverage.rs` — the workspace's issue #204 label-convention
  drift-guard; both public spec/field enums (`FrameRate`, `BinaryGroupUsage`)
  carry `name()` + `impl_spec_display!`.
- New fuzz target `st12_1`: exercises `LtcFrame::parse` + round trip on
  arbitrary bytes.
