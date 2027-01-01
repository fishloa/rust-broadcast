# Changelog

All notable changes to `ule` will be documented in this file.
This crate was previously published as `dvb-ule` (0.1.0). The rename
reflects that ULE (RFC 4326) is an IETF standard, not a DVB standard.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.1] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.11.0] - 2026-12-08

### Changed
- Now depends on `mpeg-ts` 0.12 (was 0.11), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.10.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- `UleReceiver` is built on `mpeg_ts::unit::UnitReassembler` (SNDU framing, `DiscardRest`, `MatchRemaining`); new dependency on `mpeg-ts` (#4402).
- The CRC-32 trailer is written and checked through `broadcast_common::crc32_mpeg2::{seal, verify, verify_trailer}`; the local copies are gone, with no change in behaviour (#4408).

### Fixed

- `UleReceiver::push_with_continuity` discards a legally repeated TS packet (same counter, identical payload) instead of appending it twice (#4402).

## [0.9.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Pin `UleReceiver` multi-packet reassembly, packed follow-on SNDUs and the `PUSI=0` leftover rules, the `Sndu::Length` boundaries, and the `TypeField`/extension-header wire values and lengths (#3179, #3180, #3181).

## [0.8.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [0.7.0] - 2026-11-14
### Fixed
- `Sndu::parse` rejects the `0xFFFF` End Indicator (`D=1`, `Length=0x7FFF`) with `Error::InvalidLength`, matching what `serialize_into` already refused (#1946).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.6.0] - 2026-11-07
### Removed
- BREAKING: Unused public items, with no use in the workspace beyond their own unit tests: `is_mandatory`, `is_next_header`.
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `CrcMismatch` now wrap `broadcast_common::error` types (tuple variants; `CrcMismatch { computed, found }` becomes `{ what: "SNDU", computed, expected }`); `FieldTooWide { what, value, bits }` is replaced by `FieldOverflow(broadcast_common::error::FieldOverflow)`. Hand-written `From` impls removed.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
- `broadcast_common::Parse` / `Serialize` implemented for the crate's wire types, delegating to the existing inherent methods (which stay); each type is round-trip tested through the traits (c6 C6-06).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.5.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: what is / is not covered, standards table (RFC 4326, RFC 5163), feature flags, design notes.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Removed
- **BREAKING:** the never-constructed `Error::TsMapping` variant (audit r14-ULE-O1, #1120).
### Changed
- The TS receiver hands a completed SNDU out by move (`split_off`) instead of copying it and its tail (audit r14-ULE-O1, #1120).

## [0.4.1] - 2026-10-05
### Added
- `ExtensionHeader::validate()`: public check that an `Optional` header's `h_len` is `1..=5` and
  its `body.len()` equals `2*h_len-2` (what `PayloadChain::serialize_into` now enforces before
  writing; see Fixed) (#1120).

### Fixed
- `ExtensionHeader::validate` (called by `PayloadChain::serialize_into`
  before any bytes are written) now rejects an `Optional` header whose
  `body.len()` does not equal exactly `2*h_len-2`, or whose `h_len` is
  outside `1..=5` (#1120). Previously a mismatched `body` could panic
  (`h_len` too small for `body`) or silently misframe the chain (`h_len` too
  large), and `h_len == 0` panicked computing `wire_len() - 2` inside
  `serialized_len()` itself.
- `Sndu::serialize_into` now rejects `D=1` with `Length=0x7FFF`: that exact
  combination is the reserved End Indicator (`0xFFFF` on the wire, §6), and
  every receiver (including this crate's own `ts::UleReceiver`) stops the
  packet there (#1120).
- `ts::UleReceiver` no longer treats a leading `0xFF` byte alone as padding —
  only the genuine 2-byte `0xFFFF` End Indicator, or a single trailing `0xFF`
  byte too short for any header, stop the packing walk. A legal `D=1` SNDU
  with `Length` in `0x7F00..=0x7FFE` also starts with `0xFF` and was
  previously discarded as if it were padding (#1120).
- `ts::UleReceiver` no longer walks non-padding bytes left over after a
  PUSI=0 continuation completes an SNDU as a new packed SNDU — RFC 4326 §6/§7
  only lets an SNDU start where a PUSI=1 packet's Payload Pointer says one
  does. Such bytes now reset the receiver to the Idle State instead (#1120).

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

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.1] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.1.0] — 2026-06-21

### Fixed

- **Reassembly PP consistency check (RFC 4326 §7.2.1):** `UleReceiver` now
  validates the Payload Pointer on a PUSI=1 packet arriving mid-reassembly. If
  `PP ≠ remaining_bytes` the partial SNDU is discarded per §7.2.1 instead of
  being silently contaminated with bytes from the wrong offset. A regression
  test (`pusi_mid_reassembly_wrong_pp_discards_partial`) verifies this bites
  against the pre-fix code and passes after the fix.
- **`Sndu::type_field` field removed:** the former `pub type_field: TypeField`
  field was ignored by `serialize_into` (which always derived the type from the
  `payload` chain), meaning a manually-constructed `Sndu` with a divergent
  `type_field` serialized incorrectly. The field is replaced by a
  `type_field()` accessor method that delegates to `payload.base_type()`,
  eliminating the divergence entirely.

### Added

- `MandatoryHType` and `OptionalHType` enums — typed H-Type values for the two
  separate IANA H-Type registries (RFC 4326 §5 / RFC 5163 §3). Both carry
  `name()` + `impl_spec_display!` and `#[non_exhaustive]`, and are accessible
  via `ExtensionHeader::mandatory_h_type()` / `ExtensionHeader::optional_h_type()`.
- `tests/label_coverage.rs` drift-guard: fails CI if any `pub enum` in `src/`
  is missing a `Display` impl (issue #204 convention).

### Changed

- `TypeField` and `ExtensionHeader` are now `#[non_exhaustive]`.
- Private named constants `D_BIT_MASK` (`0x8000`) and `LENGTH_MASK` (`0x7FFF`)
  replace all raw hex literals for the D-bit and Length field masks across
  `sndu.rs` and `ts.rs`.
- `is_end_indicator` rewritten to use the existing `PADDING_BYTE` constant
  instead of bare `0xFF` literals.


### Added

- `Sndu` — parser+serializer for the ULE SubNetwork Data Unit (RFC 4326 §4,
  Figure 1): the `D` bit + 15-bit `Length` + 16-bit `Type`, an optional 6-byte
  Destination NPA address (present iff `D = 0`), the PDU, and the 4-byte CRC-32
  trailer. `Length` and the CRC are **recomputed on serialize** from the typed
  fields (no raw passthrough); `parse` re-validates the CRC and rejects a
  mismatch.
- `TypeField` — the RFC 4326 §4.4 Type-field interpretation, split at `0x0600`:
  a Next-Header (`H-LEN` 3 bits + `H-Type` 8 bits) below the boundary, an
  EtherType at or above. Constants `ETHERTYPE_IPV4` (`0x0800`), `ETHERTYPE_IPV6`
  (`0x86DD`), `ETHERTYPE_BOUNDARY` (`0x0600`).
- `ExtensionHeader` / `PayloadChain` — the chained extension-header model
  (RFC 4326 §5, RFC 5163 §3): Optional headers (`H-LEN = 1..=5`, total `2·H-LEN`
  bytes including the 2-byte Type field) and a terminating EtherType or
  Mandatory header. H-Type registry constants for Test-SNDU (`0x00`),
  Bridged-Frame (`0x01`), TS-Concat (`0x02`), PDU-Concat (`0x03`), TimeStamp
  (`0x01`/H-LEN 3), and Extension-Padding (`0x00`/H-LEN 1–5).
- `UleReceiver` — a de-fragmenting/reassembling depacketizer (RFC 4326 §6, §7):
  feed it each TS packet payload + PUSI flag; it handles the 1-byte Payload
  Pointer, SNDU fragmentation across packets, packing of multiple SNDUs per
  packet, and the End-Indicator (`0xFFFF`) / `0xFF` padding, yielding complete
  SNDU byte vectors. `TS_PAYLOAD_LEN` constant (`184`).
- CRC-32 reused from `dvb-common::crc32_mpeg2` — verified byte-exact against
  RFC 4326 Appendix B's worked example (an ICMPv6-over-IPv6 SNDU with CRC
  `0x7C171763`), committed as the `tests/fixtures/appendix_b.bin` fixture and
  exercised by `tests/fixture_appendix_b.rs` (decoded fields + byte-exact
  round-trip + CRC-match + corrupt-CRC rejection).
- Two runnable examples: `build_sndu` (construct + serialize from typed fields)
  and `receive_sndu` (fragment the Appendix B fixture across two TS packets and
  reassemble it).
- `#![no_std]` + `alloc`; builds with `--no-default-features`.
- `serde` support behind the `serde` feature.
