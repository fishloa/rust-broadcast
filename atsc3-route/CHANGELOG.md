# Changelog

All notable changes to `atsc3-route` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.1] - 2026-12-29
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.8.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The whole-crate `rmt_flute` re-export is deleted: depend on `rmt-flute` for the LCT types `RoutePacket` embeds.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.

### Changed

- Reads the LCT header through `broadcast_core::ParsePrefix`.
- dependencies only tests/examples use moved to dev-dependencies (#4414).

## [0.7.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `rmt-flute` 0.10 -> 0.11). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Tests
- Pin the three FEC Payload ID `serialized_len` values and their short-buffer rejection (#3232).

## [0.6.0] - 2026-11-15
### Changed
- BREAKING: follows `rmt-flute`'s typed `Tsi`/`Toi` — a `RoutePacket`'s LCT identifiers are built with `Tsi::new`/`Toi::new` rather than raw `to_be_bytes()` slices (#2770).

## [0.5.0] - 2026-11-14
### Changed
- Dependency/epoch bump only (follows broadcast-common, rmt-flute); no functional change.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `rmt-flute` 0.8 -> 0.9.

## [0.4.0] - 2026-11-07
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidField` now wrap `broadcast_common::error` types (tuple variants; `InvalidField` field `what` is now `field`); `FieldTooWide { what, value, bits }` is replaced by `FieldOverflow(broadcast_common::error::FieldOverflow)`. Hand-written `From` impls removed.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `rmt-flute` 0.7 -> 0.8. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.3.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: archived status, what is / is not covered, standards table (A/331 Annex A, delegated RFCs), feature flags, known repair-flow coverage gap.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `rmt-flute` 0.6 -> 0.7). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

## [0.2.0] - 2026-10-05
### Changed (breaking)
- **Removed `ExtRoutePresentationTime`** and **`ExtTol`** typed decoders removed from the
  public API. No publicly-available ATSC 3.0 ROUTE capture contains either
  extension (14,000+ real packets from three independent sources scanned, zero
  hits). This crate's fixture discipline requires every implemented type to be
  exercised by a byte-exact round-trip against a real capture. The HET constants
  (`HET_EXT_ROUTE_PRESENTATION_TIME`, `HET_EXT_TOL_24`, `HET_EXT_TOL_48`)
  remain for callers walking extension chains. The typed decoders will be
  re-added when a real capture containing these extensions surfaces.

## [0.1.0] - 2026-08-11

Split out of `atsc3` (issue #943): `atsc3` keeps the signalling half (LLS +
SLS XML), this crate is the binary ROUTE delta over `rmt-flute`'s RFC
5651/5775/6726 LCT/ALC/FLUTE implementation. First release of the split crate.

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

### Added

- `RoutePacket` — a composed ROUTE ALC/LCT packet: an `rmt_flute::LctHeader`
  validated against A/331 Annex A's mandated field widths (§A.3.4/§A.3.6 —
  `V`=1, `C`=00, `S`=1, `O`=01, `H`=0, and the PSI/SPI rule for source vs.
  repair packets), the SPI-bit-dispatched `RouteFecPayloadId`, and the opaque
  delivery-object payload. Implements `broadcast_common::Parse`/`Serialize`.
- `ExtRoutePresentationTime` — `EXT_ROUTE_PRESENTATION_TIME` (HET 66,
  §A.3.7.1): the full 64-bit NTP presentation time of an MDE Random Access
  Point.
- `ExtTol` — `EXT_TOL` (HET 194 fixed-length / 67 variable-length,
  §A.3.8.1): the delivery object's post-content-encoding transfer length, in
  its 24-bit (`Bits24`) and 48-bit (`Bits48`) forms.
- `SourceFecPayloadId` / `RepairFecPayloadId` / `RouteFecPayloadId` — the two
  ROUTE FEC Payload ID layouts (§A.3.5.1/§A.3.5.2): Compact No-Code
  `start_offset` for source flows, RaptorQ `SBN`/`ESI` (RFC 6330 §3.2) for
  repair flows, dispatched by the packet's LCT SPI bit.
- `Codepoint` / `FormatId` / `FragMode` / `CodepointSemantics` — the LCT
  Codepoint field's ROUTE-defined delivery-object semantics (§A.3.6, Table
  A.3.6), including `Codepoint::known_semantics()` for the directly
  resolvable `CP` values 1-9.
- Real-fixture tests (`tests/fixture_route.rs`) against
  `fixtures/atsc3/route-*.bin` (the FDT-Instance packet, both media
  fragments, and a cross-check against the reassembled SLS package's S-TSID
  XML): parse, decoded-field assertions, byte-exact round trip, and mutation
  bite-proofs (HDR_LEN corruption, SPI-bit flip, payload mutation).
- Two runnable examples: `parse_route_fdt` (parse the real FDT-Instance
  fixture, walk its extension chain, decode Codepoint) and
  `build_route_media_fragment` (construct + serialize a media-segment
  fragment matching the real video-fragment fixture's shape).
- `#![no_std]` + `alloc` (via `rmt-flute`); builds with `--no-default-features`.
- `serde` support behind the `serde` feature.
- `tests/label_coverage.rs` / `tests/non_exhaustive_coverage.rs` drift
  guards (issues #204/#806).

### Known gap

- `RepairFecPayloadId`'s RaptorQ FEC Payload ID layout has **no real-capture
  corroboration** — every packet in the fixtures this crate was verified
  against ran with the LCT SPI bit set (source-data), so no repair-flow
  packet exists to test against. Implemented directly from A/331's own
  Figure A.3.4 bit-diagram (SBN 8 bits / ESI 24 bits, matching RFC 6330 §3.2 —
  corrected 2026-08-09 in `private/specs-verified/atsc/atsc3/a331-route.md` after the transcription
  previously read SBN 16 / ESI 16) and unit-tested against hand-built
  vectors only. See the crate root / `fec.rs` module docs.
