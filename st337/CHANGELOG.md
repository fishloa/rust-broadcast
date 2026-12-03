# Changelog

All notable changes to `st337` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- Parse and serialize reject a burst whose `length_code` leaves unused bits in the final `burst_payload` octet set. SMPTE ST 337 §7.3 requires those bits to be zero; they were previously carried through unchecked.

### Tests

- Pin rejection of a nonzero final-payload pad bit and acceptance of the same burst with the pad cleared.

### Breaking

- Follows the broadcast-core 1.0 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers (the local little-endian `le` helper is gone); accepted input and error values are
  unchanged (owner decision Q5).
- dependencies only tests/examples use moved to dev-dependencies (#4414).

## [0.8.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Pin the ST 337 Table 7 `Pc` burst-info layout (every field at its bit position, both directions) and all four Table 8 `data_mode` codes, so a 20/24-bit-mode burst can no longer be emitted as 16-bit (#3213).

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
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidValue`, `InvalidSync` now wrap `broadcast_common::error` types (tuple variants; `InvalidSync` field `word` is now `what`, values widened to `u32`). Hand-written `From` impls removed.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.4.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured (what it does / does not, standards-supported table, feature table); Cargo.toml description no longer claims "spec-complete" (16-bit `data_mode` only).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

## [0.3.1] - 2026-10-05
### Documentation
- `BurstPreamble::length_code` and the `burst` module doc now explain, in
  rustdoc-visible text (not just the excluded `docs/` tree), why this crate
  always interprets `length_code` as bits (ST 337's own literal text) even
  though a real IEC 61937 E-AC-3 capture writes it as a byte count, and why
  the wire byte order is little-endian-per-16-bit-word (#1118). No behaviour
  change — see `private/specs-verified/smpte/st337/st337.md` scope decision 4, already in place.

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

- `Burst` — parser+serializer for one complete SMPTE ST 337:2015 §7 non-PCM
  data burst: `BurstPreamble` (`Pa`/`Pb` fixed sync words, `Pc` burst-info,
  `Pd` length_code, and the six-word "extended" form's `Pe`/`Pf`) followed by
  the opaque `burst_payload` bytes.
- `BurstPreamble` — `data_type` (5 bits, `0..=31`, `31` escapes to the
  extended form), `data_mode` (`DataMode`, Table 8), `error_flag`,
  `data_type_dependent` (5 bits, opaque — meaning is per-`data_type`, defined
  in companion spec ST 338), `data_stream_number` (3 bits, `0..=7`), and
  `length_code` (the wire `Pd` value, in bits per the spec's literal text,
  including Pe/Pf's 32 bits when the extended form is used — §7.2.5).
- `DataMode` — the `data_mode` field (§7.2.4.3 Table 8): `Mode16`/`Mode20`/
  `Mode24`/`Reserved`. Only `Mode16` is supported by `Burst::parse`/
  `Burst::new` (`Error::UnsupportedDataMode` otherwise) — the 20-/24-bit
  modes imply differently-sized physical preamble words that don't fit this
  crate's uniform 2-bytes-per-word byte-stream abstraction; see
  `private/specs-verified/smpte/st337/st337.md`'s "Scope decisions" for the reasoning. Carries the
  `name()`/`Display` label pair per the workspace's #204 convention.
- `ExtendedPreamble` — `Pe` (`extended_data_type`) + `Pf` (reserved,
  preserved verbatim on round-trip rather than forced to zero). Required
  present iff `data_type == 31`, enforced on both parse and serialize.
- No `data_type` -> codec enum: the mapping is registered in SMPTE ST 338,
  which was not available to independently verify (per this project's
  "no implementation without a truthful source" discipline) — `data_type`
  is a plain validated `u8`.
- `private/specs-verified/smpte/st337/st337.md` — curated transcription of SMPTE ST 337:2015 §1-§8 +
  Annexes A-C (fetched directly from `pub.smpte.org`), the implementation/
  audit oracle for this crate, including the crate's scope decisions.
- `private/specs-verified/smpte/st337/st337-PROVENANCE.md` — a real-fixture + independent-oracle
  (`ffmpeg -f spdif`, IEC 61937) cross-check of the `Pa`/`Pb` sync-word
  constants, byte-order convention, and `Pc` bit layout against real running
  software wrapping a real E-AC-3 elementary stream — including a genuine,
  documented discrepancy between ST 337's own `length_code` semantics (bits)
  and IEC 61937's for the AC-3/E-AC-3 data type (bytes).
- Real-fixture test (`tests/fixture_eac3.rs`) wrapping a real 834-byte E-AC-3
  syncframe (extracted from this workspace's `fixtures/ts/dolby/eac3.ts`,
  committed as `../fixtures/eac3-dep/eac3_frame0.bin`) in a hand-built ST 337
  burst, with byte-identical parse/serialize round-trip coverage and a
  mutation test guarding against a `self.raw`-style passthrough serializer.
- Spec-derived edge-case round-trip tests (`tests/round_trip.rs`): zero-length
  and maximum-length (`length_code` = 65535 bits) payloads, the full
  `data_type`/`data_type_dependent`/`data_stream_number` code spaces, and the
  six-word extended-preamble form (including its `length_code` Pe/Pf-offset
  quirk and verbatim-preserved reserved `Pf`).
- `tests/label_coverage.rs` — the workspace's issue #204 label-convention
  drift-guard.
- Two runnable examples: `build_burst` (construct + serialize from typed
  fields) and `parse_burst` (wrap the real E-AC-3 fixture, parse it back, and
  confirm the byte-identical payload).
- `#![no_std]` (via `#![cfg_attr(not(feature = "std"), no_std)]`) + `alloc`;
  builds standalone with `--no-default-features` and on a bare-metal
  (`thumbv7em-none-eabi`) target.
- `serde` support (`Serialize`/`Deserialize` on owned types, `Serialize`-only
  on the borrowed `Burst`) behind the `serde` feature.
- New fuzz target `st337`: exercises `Burst::parse` + round trip on
  arbitrary bytes.
