# Changelog

All notable changes to `dvb-simulcrypt` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.12.1] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` and the code conversions of these enums are now `const fn`.

## [0.12.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- dependencies only tests/examples use moved to dev-dependencies (#4414).

## [0.11.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Every registry `name()` label and its `Display` rendering (including each `reserved(0x…)` arm) is pinned to its ETSI TS 103 197 token (#3124).
- Generic-message framing is pinned at its boundaries: a header-only frame, a zero-length parameter value, a truncated parameter value and a trailing partial TLV header (#3125).

## [0.10.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [0.9.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.8.0] - 2026-11-07
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall` now wrap `broadcast_common::error` types (tuple variants); `FieldTooWide { what, value, bits }` is replaced by `FieldOverflow(broadcast_common::error::FieldOverflow)` (built with `fit_u16`). Hand-written `From` impls removed.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.7.0] - 2026-10-17
### Documentation
- `docs/`: the protocol_version registry now lists ACG-EIS (`0x04`, TS 103 197 §11.5) and SIMCOMP-MUXCONFIG (`0x04`, §12.3), both verified on the rendered pages (PDF pp.166, 177); the "not transcribed" notes are removed. The crate models only ECMG-SCS, EMMG/PDG-MUX and C(P)SIG-(P)SIG; no code change.
- README and crate-root docs rewritten to the workspace documentation standard: what the crate does and does not do, a standards-supported table (edition, scope, status), feature flags, a doctested quick start, and related crates.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

## [0.6.0] - 2026-10-05
### Changed (breaking)
- Removed the generic `Parse` impl for `SimulcryptMessage` (#1098). It always
  decoded against the ECMG⇔SCS interface, so a message from any other
  interface reached through generic `T: Parse` tooling came back silently
  mislabelled. Use `SimulcryptMessage::parse_on(interface, bytes)`, which was
  already required for correct decoding and is now the only entry point.

### Added
- `SimulcryptMessage::frame_len(&[u8]) -> Option<usize>` (#1098): lets a
  TCP-stream caller tell "read more" from "malformed" before `parse_on`,
  whose `InvalidMessageLength` could not distinguish the two.

## [0.5.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806). No public API
  or behaviour change.

## [0.4.0] - 2026-07-29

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

## [0.3.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.2.1] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.2.0] — 2026-06-22

### Added

- C(P)SIG ⇔ (P)SIG interface (TS 103 197 clause 8): `Interface::CpSigPSig`,
  `CpSigMessageType` (22 channel/stream/trigger/table/descriptor/PID-provision
  message types `0x0301`–`0x0321`), and `CpSigParameterType` (46 parameter
  types from Table 36, `0x000D`/`0x0100`–`0x012C`/`0x7000`–`0x7001`), all in
  `registry.rs`. Wired into the unified `MessageType`/`ParameterType` dispatch
  enums. Round-trip drift and message-round-trip tests in `tests/framing.rs`.

## [0.1.0] — 2026-06-21

### Fixed

- Added `tests/label_coverage.rs` drift-guard (issue #204 convention): scans
  every `pub enum` in `src/` and fails if any lacks a `Display` / `name()` impl.
  SKIP = `["Error"]`. Enforces the convention for all 11 public spec enums
  (`Interface`, `EcmgScsMessageType`, `EmmgMuxMessageType`, `MessageType`,
  `EcmgScsParameterType`, `EmmgMuxParameterType`, `ParameterType`, `DataType`,
  `SectionTspktFlag`, `EcmgErrorStatus`, `EmmgErrorStatus`).
- Expanded `error_status_values` test in `tests/framing.rs` into exhaustive
  loop-tables (`ecmg_error_status_values` / `emmg_error_status_values`) covering
  all 23 `EcmgErrorStatus` and 22 `EmmgErrorStatus` named variants with
  `to_u16`/`from_u16` round-trips and `Reserved(v)` pass-through assertions.
- Added `emmg_message_type_reserved_passthrough` test for `EmmgMuxMessageType`
  (mirrors the existing `EcmgScsMessageType` reserved pass-through check).
- Guarded `cpcw.value[0..2]` in `examples/parse_cw_provision.rs` against short
  values — uses `get(0..2)` and prints a graceful message instead of panicking.
- Added `#[cfg(feature = "serde")]` `serde_cw_provision_smoke` test serialising
  a `CW_provision` message to JSON and asserting the expected field names
  (`message_type`, `parameters`, `CwProvision`) are present; puts the existing
  `serde_json` dev-dependency to use.


### Added

- `SimulcryptMessage` — parser+serializer for the DVB SimulCrypt generic
  message (ETSI TS 103 197 §4.4.1, Table 1b): a 5-byte header
  (`protocol_version` + `message_type` + `message_length`, big-endian) followed
  by an ordered list of TLV `Parameter`s (`parameter_type` + `parameter_length`
  + value). `message_length` and every `parameter_length` are **recomputed on
  serialize** from the typed fields (no raw passthrough). `parse_on` validates
  the header, the `message_length` bound, and each `parameter_length`.
- `Parameter` — one TLV: a typed `ParameterType` + a borrowed, **opaque**
  `parameter_value` (CW/ECM/EMM/datagram bytes are carried, never interpreted).
- `Interface` — scopes the interface-dependent `message_type`/`parameter_type`
  numeric spaces (the interface is fixed by the TCP connection, supplied as a
  hint to `parse_on`). `EcmgScs` and `EmmgPdgMux` are modelled.
- ECMG⇔SCS (clause 5): `EcmgScsMessageType` (channel/stream
  setup/test/status/close/error, `CW_provision` `0x0201`, `ECM_response`
  `0x0202`), the Table 5 `EcmgScsParameterType` registry (`Super_CAS_id`
  `0x0001` … `ECM_id` `0x0019`, `error_status` `0x7000`, `error_information`
  `0x7001`), and the Table 6 `EcmgErrorStatus` codes.
- EMMG/PDG⇔MUX (clause 6): `EmmgMuxMessageType` (channel/stream messages,
  `stream_BW_request`/`allocation`, `data_provision` `0x0211`), the Table 7
  `EmmgMuxParameterType` registry, the Table 8 `EmmgErrorStatus` codes, and the
  `DataType` (§6.2.3) and `SectionTspktFlag` value tables.
- Interface-tagged `MessageType` / `ParameterType` enums + per-interface
  `name()` + `impl_spec_display!` labels on every public spec enum.
- A hand-built `CW_provision` fixture (`tests/fixtures/cw_provision.bin`,
  TS 103 197 §5.5.7) with an integration test parsing its fields and byte-exact
  round-tripping it; the CW inside `CP_CW_combination` stays opaque.
- Two runnable examples: `build_channel_setup` (construct + serialize from
  typed fields) and `parse_cw_provision` (read + walk + round-trip the fixture).
- `#![no_std]` + `alloc`; builds with `--no-default-features`.
- `serde` support behind the `serde` feature.
