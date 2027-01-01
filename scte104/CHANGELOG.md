# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.1] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` and the code conversions of these enums are now `const fn`.

## [0.11.0] - 2026-12-04
- `insert_audio_provisioning` cites ANSI/SCTE 242-1:2022 §7 Table 1 (`private/specs-verified/scte/audio/scte-242-1-2022.md`) for `channel_mode`; its `u8` field is unchanged.

### Breaking

- `traits::OperationDef` is sealed: it is dispatch plumbing implemented by this crate's own operations only, so an associated item can be added later without breaking an implementor.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `ISO_CODE_LEN`: the byte width of an insert_audio_descriptor entry's `ISO_code` field (§9.8.11, Table 9-33), now named in the public `AudioEntry::iso_code` type.

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).

## [0.10.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Dispatch every single-operation opID through the public entry point and assert its own variant and body round-trip, plus the declared `OperationDef::OP_ID` table (#3228).
- Pin the time_type, Timestamp, SpliceInsertType, SpliceScheduleCommand and CodecIndex byte mappings, labels and `Time::zero` (#3229).
- Pin the variable-length operation layouts: injector component list, component-mode entry loops and their exact `need`, the segmentation-descriptor tail offsets, control-word lengths and message-size arithmetic (#3230).

## [0.9.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [0.8.0] - 2026-11-14
### Changed
- Major-class release for epoch purity only: no API or behaviour change in this crate; its sibling dependencies move to new caret epochs.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.7.0] - 2026-11-07
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- `insert_avail_descriptor` and `start_schedule_download` share one `provider_avail_id` loop parser/writer (internal).
- BREAKING: `Error::InvalidValue { field, reason }` (no value) is replaced. `Error::InvalidValue` now wraps `broadcast_common::error::InvalidValue { field, value, reason }` and is returned for an unknown `time_type`; a serializer value above its field's range returns `Error::FieldOverflow { field, value, max }` (`TAI_seconds` over 48 bits, `messageSize` over 16 bits); the `component_mode`/`injector_component_list` presence mismatch returns `Error::InvalidField { field, reason }`. New variant: `InvalidField`.
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall` now wrap `broadcast_common::error` types (tuple variants); `ReservedSet { field, expected: u16, got: u16 }` is replaced by `ReservedBits(broadcast_common::error::ReservedBits)` (`found` replaces `got`, widened to u64). Hand-written `From` impls removed. `InvalidValue` stays crate-specific (carries no offending value).

### Removed
- BREAKING: `Error::UnexpectedOpId`: never constructed; the operation data parsers take the body after `opID` dispatch and cannot see the `opID`.
- BREAKING: `SingleOpDef` and `MultiOpDef` marker traits (no impls or bounds anywhere).
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.6.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: scope, standards table (ANSI/SCTE 104 2023), operation coverage by group, feature table; the README quick start now matches the compiled doctest.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed (BREAKING)
- `insert_audio_descriptor`, `insert_audio_provisioning` and
  `insert_alternate_break_duration` are now typed from Tables 9-33..9-36
  (re-transcribed into `private/specs-verified/scte/scte104/ansi_scte_104/audio-and-alternate-break.md`)
  instead of raw passthrough structs: `InsertAudioDescriptor { entries }`,
  `InsertAudioProvisioning { entries }` (+ `CodecIndex`, Table 9-35) and
  `InsertAlternateBreakDuration { alternate_break_duration }` (milliseconds);
  none carries a lifetime any more (#1103 W5).
- `SingleOperationMessage::message_size`, `MultipleOperationMessage::message_size`
  and `InjectSectionData::scte35_command_length` are no longer stored fields
  (they could disagree with the data); `message_size()` is now a derived
  accessor and the command length is derived on serialize (#1103 W1).
- Operation bodies must now be exactly the length the typed structure
  re-serializes to; a `data_length` with trailing bytes is rejected instead of
  parsing and silently losing them (#1103 W4).

### Fixed
- `MultipleOperationMessage::parse` compared `messageSize` against
  `pos as u16`, accepting a 64 KiB+ buffer whose size matched modulo 65 536.
- `InsertTimeDescriptor` serialize rejects a `TAI_seconds` above 48 bits
  instead of masking it.
- `UtcTimestamp` docs: `UTC_seconds` is GPS-epoch (1980-01-06), and
  `UTC_microseconds` is the top 16 bits of the microsecond offset, not a
  0..=999_999 count (#1103 O2).

## [0.5.0] - 2026-10-05

### Security
Includes fixes for privately reported security issues; no public advisory is published.

### Fixed
- `SingleOperationMessage::parse` now rejects messages with `messageSize < 13` (HEADER_LEN, per ANSI/SCTE 104 2023 §8.2.2).
- `SingleOperationMessage::serialize_into` computes message size from fields instead of trusting the stored value, preventing panics on malformed input.

- `MultipleOperationMessage::serialized_len` now recomputes the true size
  from `operations` instead of returning the cached `message_size` field,
  which goes stale the moment a caller mutates the `pub operations` vec
  after construction (audit run-09 S4-W1).
- `ProvisioningService`'s `write_prefix` now rejects a `component_mode`/
  `injector_component_list` pair where one says a list is present and the
  other doesn't (`component_mode != 0` iff `injector_component_list.is_some()`):
  the parser decides whether to read a list solely from `component_mode`, so
  a mismatched pair would serialize a frame that reads back differently
  (audit run-09 S4-W1).
- `insert_segmentation_descriptor_request_data()`'s `TAIL_LEN` (the fixed
  region after `segmentation_upid`) was 13 bytes; Table 9-29 lists exactly 12
  one-byte fields there (`segmentation_type_id` .. `sub_segments_expected`),
  so every conformant message — not just an edge case — was rejected as one
  byte short (#1068).
- `MultipleOperationMessage::new` accumulated `message_size` in raw `u16`
  arithmetic, panicking in a debug build (`attempt to add with overflow`) or
  silently wrapping in release for large operation bodies; `serialize_into`
  now recomputes the true size in `usize` and rejects it, instead of trusting
  a stale or wrapped `message_size`, when it does not fit the 16-bit wire
  field (#1129).
- `num_ops`, `operation.data_length`, `dtmf_length`,
  `segmentation_upid_length`, `service_count`, `number_of_DPI_PIDs`, and the
  injector component-list audio/data counts were written with unchecked
  `as u8`/`as u16` casts, wrapping to a small value for 256+ items or 64
  Ki+ bytes while every item was still serialized (#1129).

### Changed (breaking)
- New `Error::FieldOverflow` variant (wrapping `broadcast_common::len::FieldOverflow`),
  returned when a length or count does not fit its wire field instead of the
  value silently wrapping (#1129); `Error` is `#[non_exhaustive]`.
- `InsertDescriptor::descriptor_count`, `InsertAvailDescriptor::num_provider_avails`,
  and `StartScheduleDownload::num_provider_avails` are removed as stored fields;
  each is now derived from its vec's length at serialize time (via
  `broadcast_common::len::fit_u8`, erroring past 255 items rather than
  wrapping) and available as a `descriptor_count()`/`num_provider_avails()`
  method. A separately-stored count could disagree with the vec it
  described — e.g. a stored count of 2 with only one item in the vec would
  misframe the following operation for a peer reading the declared count
  (audit run-09 S4-W1).

### Changed
- Requires `broadcast-common` 9.4 (`broadcast_common::len`).
- `MultipleOperationMessage::new` now saturates the stored `message_size` at
  `u16::MAX` for operation bodies too large for the 16-bit wire field (it
  previously overflowed `u16` arithmetic); `serialize_into` still recomputes
  the true size and rejects one that does not fit.

## [0.4.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [0.3.1] - 2026-08-08

### Added
- `tests/label_coverage.rs` + `tests/non_exhaustive_coverage.rs` drift guards
  (issue #806). No public API or behaviour change.
- The 8 remaining Table 8-3 (`single_operation_message`) operations (issue
  #936): `config_request`/`config_response` (§10.4, opID `0x0009`/`0x000A`),
  `provisioning_request`/`provisioning_response` (§10.5, opID
  `0x000B`/`0x000C`), `fault_request`/`fault_response` (§10.6, opID
  `0x000F`/`0x0010`), and `as_alive_request`/`as_alive_response` (§10.7, opID
  `0x0011`/`0x0012`). These were previously falling through to
  `AnySingleOperation::Unknown` (opaque, round-tripped but untyped). All 15
  Table 8-3 opIDs are now typed, alongside the already-complete 22/22 Table
  8-4. Field layouts transcribed into new
  `private/specs-verified/scte/scte104/ansi_scte_104/pams_operations.md` (§10, pp. 69-81, verified via
  `pdf2md` against the PDF text layer). **User-visible**: new public types
  `scte104::operations::{ConfigRequest, ConfigResponse, ProvisioningResponse,
  FaultRequest, FaultResponse, AsAliveRequest, AsAliveResponse}` and
  `scte104::operations::provisioning_request::{ProvisioningRequest,
  ProvisioningService, DpiPidEntry, InjectorComponentList}`, plus new
  `AnySingleOperation` variants — additive, no breaking change.
- `tests/spec_vectors.rs` (issue #936): hand-derived byte vectors computed
  directly from the ANSI/SCTE 104 2023 syntax tables (Tables 8-1/8-2/9-5/
  10-1/10-3/10-5), independently of this crate's own serializer, asserting
  field values at documented byte offsets before round-tripping. Closes the
  gap where every prior test was self-referential (build → serialize → parse
  → compare against itself), which cannot distinguish a correct
  implementation from a self-consistent wrong one.

### Fixed
- `src/lib.rs` crate-doc coverage claim ("All operations from Tables 8-3 and
  8-4") was false — only 7 of 15 Table 8-3 opIDs were dispatched (issue #936).
  Now genuinely true (15/15 + 22/22).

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

## [0.1.0] — 2026-06-20

### Added

- Initial release.
- `SingleOperationMessage` framing (§8.2.2) with all basic operations:
  `general_response`, `init_request`, `init_response`, `alive_request`,
  `alive_response`, `inject_response`, `inject_complete_response`.
- `MultipleOperationMessage` framing (§8.2.3) with `timestamp()` support
  (none/UTC/VITC/GPI).
- All Normal operations: `inject_section_data`, `splice_request`,
  `splice_null_request`, `start_schedule_download`, `time_signal_request`,
  `transmit_schedule`, `proprietary_command`.
- All Supplemental operations: `component_mode_DPI`, `encrypted_DPI`,
  `insert_descriptor`, `insert_DTMF_descriptor`, `insert_avail_descriptor`,
  `insert_segmentation_descriptor`, `schedule_component_mode`,
  `schedule_definition`, `insert_tier`, `insert_time_descriptor`,
  `insert_audio_descriptor`, `insert_audio_provisioning`,
  `insert_alternate_break_duration`.
- All Control operations: `delete_ControlWord`, `update_ControlWord`,
  `insert_audio_provisioning`.
- `time()` structure (§12.4): 8-byte GPS-epoch timestamp used in alive messages.
- `timestamp()` structure (§12.5): variable-length timestamp with time_type
  discriminator.
- `AnyOperation` dispatch enum with opID drift test.
- Symmetric `Parse`/`Serialize` on every wire type (no raw passthrough).
- `#![no_std]` + alloc compatible; serde behind `serde` feature.
- Two runnable examples: `build_splice` and `multi_op_round_trip`.

[0.1.0]: https://github.com/fishloa/rust-dvb/releases/tag/v0.1.0-scte104
