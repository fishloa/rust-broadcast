# Changelog

The `mp4-emsg` crate was absorbed into `isobmff`; this file records its history up to the absorption.

All notable changes to `mp4-emsg` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.10.0] - 2026-12-04

### Deprecated

- Final tombstone release. `mp4-emsg` moved to `isobmff` as `isobmff::emsg` (#4084). This release contains no code or dependencies, only migration documentation so the crates.io page points to the new home.

## [Unreleased]

## [0.9.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- `EmsgBox::parse`'s declared-size guard is pinned at every boundary: a size of 8..=11 is `InvalidSize`, a size of exactly 12 is a valid empty FullBox whose body parse fails (not a size error), and a version-1 body of 0..=19 bytes is `BufferTooShort { need: 20 }` at each length (#3032).
- `PresentationTime::name()` and its `Display` form are asserted literally against the DASH-IF Part 10 Table 6-2 tokens (#3033).

## [0.8.0] - 2026-11-15
### Changed
- BREAKING: `EmsgBox::timescale` is a `Timescale` (was `u32`). A zero `timescale` on the wire is the new `Error::InvalidValue` instead of a box that carries an unusable time base. The `serde` feature now also enables `broadcast-common/serde`. Migration: `timescale: 90_000` -> `timescale: Timescale::from_nonzero(90_000)` (#2657).

## [0.7.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.6.0] - 2026-11-07
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
- `broadcast_common::Parse` / `Serialize` implemented for the crate's wire types, delegating to the existing inherent methods (which stay); each type is round-trip tested through the traits (c6 C6-06).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `UnsupportedVersion` now wrap `broadcast_common::error` types (tuple variants; `UnsupportedVersion { version }` becomes `{ what: "emsg", found }`); `FieldTooWide { what, value, bits }` is replaced by `FieldOverflow(broadcast_common::error::FieldOverflow)`. Hand-written `From` impls removed.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.5.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed (BREAKING)
- `EmsgBox` gains a typed `flags: u32` field (the `FullBox` 24-bit flags,
  mandated 0, `EMSG_FLAGS`): plain `parse` now keeps it and `serialize_into`
  writes it back, so a non-conformant box round-trips byte-exactly (#1104 W2).
  The `parse_with_flags` / `serialize_into_with_flags` pair added in 0.4.1 is
  removed (superseded by the field). Migrate struct literals with
  `flags: EMSG_FLAGS`.

### Fixed
- `EmsgBox::is_scte35` matches the prefix with its colon
  (`urn:scte:scte35:`), so `urn:scte:scte35x...` is no longer classed as
  SCTE 35 (#1104 O1).

## [0.4.1] - 2026-10-05
### Fixed
- `EmsgBox::serialize_into` now rejects `scheme_id_uri`/`value` containing an
  embedded NUL byte with `Error::InvalidString` (#1104). Previously it wrote
  the byte verbatim, which silently misframed the box on reparse (the
  null-terminated string ended early and every following field shifted).

### Added
- `EmsgBox::parse_with_flags`/`serialize_into_with_flags` (#1104): preserve a
  non-conformant non-zero `flags` value byte-exactly. The plain
  `parse`/`serialize_into` pair is unchanged and still always reads/writes 0.

## [0.4.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

## [0.3.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9.** No functional or API change of this
  crate's own; the bump exists solely to carry the new requirement.
  `broadcast-common` 9.0.0 changed `Encrypt::encrypt` to take `&mut self` (so a
  stateful implementor can own a running per-key IV counter — it fixes a
  duplicate-IV/two-time-pad defect), and its `Parse`/`Serialize` traits appear
  in this crate's public API, so a consumer cannot mix a `broadcast-common` 8
  build with this one. That makes it a breaking release even though no line of
  logic here moved.

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.2] — 2026-07-01
### Tests
- Added a real-world v1 fixture (`tests/fixtures/emsg_v1_scte35_livesim.bin`) — a
  genuine SCTE-35 inband `emsg` (version 1, `urn:scte:scte35:2013:bin`) extracted
  from a DASH-IF live-simulator segment — with parse + byte-exact round-trip
  tests, complementing the constructed v0 fixture.

## [0.1.1] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.1.0] — 2026-06-21

Renamed from `dvb-emsg` (code unchanged); `dvb-emsg` continues as a deprecated re-export shim at 0.1.1.

### Fixed

- `EmsgVersion` and `PresentationTime` are now `#[non_exhaustive]` — forward-compat signal for downstream matchers if new spec versions are ever defined.
- `PresentationTime` now implements `name()` + `Display` via `dvb_common::impl_spec_display!` (issue #204 label convention): `Delta` renders as `"presentation_time_delta(0x…)"` and `Absolute` as `"presentation_time(0x…)"`.
- `examples/parse_emsg.rs`: guard `message_data[0]` access with `.first()` to avoid a panic when `is_scte35()` is true but `message_data` is empty (legal per spec).
- Added `tests/label_coverage.rs` drift-guard: fails CI if any public spec/field enum in `mp4-emsg` lacks a `Display` impl (SKIP: `Error`).


### Added

- `EmsgBox` — parser+serializer for the MPEG-DASH Event Message Box (`emsg`):
  the `'emsg'` ISOBMFF `FullBox` header (`size` u32 / `'emsg'` / `version` u8 /
  `flags` u24) plus both version bodies — the two null-terminated UTF-8 strings
  (`scheme_id_uri`, `value`), the integer fields (`timescale`, `event_duration`,
  `id`), the version-discriminated presentation-time field, and the opaque
  `message_data[]` (box-size-derived length). `size` is **recomputed** and
  `version` is **derived** from the typed fields on serialize (no raw
  passthrough); `parse` validates the box type, size, and version.
- `PresentationTime` — the version-discriminated timing field:
  `Delta(u32)` (version 0, segment-relative `presentation_time_delta`) vs
  `Absolute(u64)` (version 1, representation-relative `presentation_time`).
  Selecting a variant selects the box version. The **v0/v1 field ordering
  differs** (strings-first in v0; integers-first / strings-last in v1) and both
  orderings are handled.
- `EmsgVersion` — the `version` byte (`SegmentRelative` 0 / `RepresentationRelative`
  1) with `name()` + `Display`. Constants `VERSION_0`, `VERSION_1`.
- `EmsgBox::is_scte35` + `SCTE35_SCHEME_PREFIX` (`urn:scte:scte35`) — recognises
  the SCTE 35 scheme, in which case `message_data` carries a SCTE 35
  `splice_info_section`.
- Constants `EMSG_BOX_TYPE` (`b"emsg"`), `FULLBOX_HEADER_LEN` (12), `EMSG_FLAGS`
  (0), `STRING_TERMINATOR` (0x00).
- A committed fixture `tests/fixtures/scte35_emsg_v0.bin` (a v0 `emsg` carrying
  the canonical SCTE 35 `splice_insert()` example as `message_data`), exercised
  by `tests/fixture_scte35.rs` (decoded fields + byte-exact round-trip + size
  recompute + message_data mutation bite).
- Two runnable examples: `build_emsg` (construct + serialize a v0 and a v1 box,
  showing the field-order difference) and `parse_emsg` (parse the SCTE 35
  fixture + byte-exact round-trip).
- `#![no_std]` + `alloc`; builds with `--no-default-features`.
- `serde` support behind the `serde` feature.

### Source footing

- The `emsg` **field semantics/types** are render-verified from the **free**
  DASH-IF IOP Part 10 V5.0.0 §6.1 / Table 6-2 (`private/specs-verified/mpeg/mp4-emsg/emsg.md`). The normative
  ISOBMFF box syntax (`FullBox('emsg', …)` ordering, the `version`-gated branch,
  the null-terminated-string layout) lives in **ISO/IEC 23009-1 §5.10.3.3**
  (**paid, not vendored**). The box layout is implemented from the well-known
  public `emsg` structure + DASH-IF semantics, with ISO 23009-1 cited as the
  formal source — **softer footing** than the fully-free crates, flagged per
  project policy.
