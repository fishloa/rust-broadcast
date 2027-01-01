# Changelog

All notable changes to `rmt-flute` (formerly `dvb-flute`) will be documented
in this file.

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
- `LctHeader::parse` and `HeaderExtension::parse` (the `(value, used)` forms)
  are `broadcast_core::ParsePrefix::parse_prefix`; their `Parse` impls are
  unchanged.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it; `UnsupportedVersion::found` is `u32`.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `EXT_CONTENT_LEN` (the fixed-length EXT_FDT/EXT_CENC content width, RFC 6726 §3.4.1/§3.4.3) and `SUBTYPE_TRAILING_LEN` (the reserved trailing bytes of a NORM_CMD sub-type word, RFC 5740 §4.2.3): the lengths those crates' public accessors name, so the signatures resolve to documented constants.

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).
- dependencies only tests/examples use moved to dev-dependencies (#4414).

## [0.11.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- Pin LCT CCI/TSI/TOI and `HDR_LEN` validation plus the close flags, EXT_TIME lengths with several values, NORM `serialize_into` return values and truncation guards, and the ALC SPI, partition accessors, emptiness and ack labels (#3182, #3183, #3184, #3185).

## [0.10.0] - 2026-11-15
### Changed
- BREAKING: `LctHeader::tsi` is a `Tsi` and `toi` a `Toi` (new types) carrying the decoded identifier and the field width the `S`/`O`/`H` flags give it, instead of raw borrowed bytes; `Tsi::new`/`Toi::new` reject a width the flags cannot describe and a value the width cannot hold (#2770).
- BREAKING: `fec_payload_id` is a `FecPayloadId` (new type) in `AlcPacket`, `NormData`, and `NormCmdBody::{Flush, Squelch}`, replacing the borrowed `&[u8]`; the value owns its bytes and reports its own length, so serialization no longer pairs a slice with a separately supplied length. `NormCmdBody` loses its lifetime parameter along with the borrowed field (#2770).
- BREAKING: `SourceBlockPartition`'s fields are private; read them with the `transfer_length()`/`encoding_symbol_length()`/`source_symbols()`/`num_blocks()`/`larger_block_len()`/`smaller_block_len()`/`larger_blocks()` accessors (#2766, #2771).
- The `panic_idioms` workspace guard now covers this crate; the NORM_CMD CC `send_time_sec`/`send_time_usec` reader builds the 4-byte arrays directly instead of `.try_into().unwrap()` (#2773).
- `SourceBlockPartition::new` returns `Error::FieldOverflow` when the partition exceeds what a `FecPayloadId128` can address (more than `u32::MAX` source blocks, or more than `u16::MAX` symbols in a block) (#2766).

### Fixed
- A TSI/TOI wider than eight bytes (e.g. a fourteen-byte TOI, `O=3`, `H=1`) serializes big-endian with its leading zero bytes instead of panicking on an out-of-range offset (#2770).
- `LctHeader` rejects a version other than `LCT_VERSION` (1) on parse and serialize with `Error::UnsupportedVersion` (RFC 5651 §5.1) (#2766).

## [0.9.0] - 2026-11-14
### Changed
- BREAKING: `LctHeader` gained the `reserved: u8` field and `NormCmd` the `reserved: [u8; 3]` field (struct literals need them; senders write 0); `ExtTime::to_content` returns `Result<Vec<u8>>` and `ExtTime::to_extension` returns `Result<HeaderExtension>`.

### Added
- `broadcast_common::Parse` implemented for `LctHeader`, `HeaderExtension` and `ExtTime` (delegating to the existing inherent methods).

### Fixed
- `LctHeader` keeps the two reserved `Res` bits (RFC 5651 §5.1) so parse then serialize is byte-exact; a value over 2 bits is rejected on serialize (#1937).
- `NormCmd` keeps the sub-type word bytes that EOT, CC, REPAIR_ADV, ACK_REQ and APPLICATION leave reserved (RFC 5740 §4.2.3), so parse then serialize is byte-exact (#1938).
- `ExtTime::to_content` and `to_extension` no longer emit SCT-Low without SCT-High, which `ExtTime::parse` rejects; they return `Error::InvalidField` instead (#1939).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.8.0] - 2026-11-07
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidField` now wrap `broadcast_common::error` types (tuple variants; `InvalidField` field `what` is now `field`); `FieldTooWide { what, value, bits }` is replaced by `FieldOverflow(broadcast_common::error::FieldOverflow)`. Hand-written `From` impls removed.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
- `broadcast_common::Parse` / `Serialize` implemented for the crate's wire types, delegating to the existing inherent methods (which stay); each type is round-trip tested through the traits (c6 C6-06).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.7.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: what is / is not covered, standards table (RFC 5651/5775/6726/5740/5052), feature flags, design notes.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

## [0.6.0] - 2026-10-05
### Changed (breaking)
- `ExtCenc` gained a `reserved: u16` field (the 16 reserved bits, preserved
  verbatim instead of always re-encoded as 0). `ExtTime` gained
  `use_reserved: u16` (the reserved-by-LCT Use bits, preserved instead of
  rejected) and `trailing: Vec<u8>` (any content bytes past the last
  present time value, preserved instead of dropped); it also no longer
  derives `Copy` (`trailing` is a `Vec`). All are needed for a byte-exact
  round-trip on input carrying either (audit run-09 RMT-W1).
- `ExtTime::parse` no longer rejects a non-zero reserved-by-LCT Use bit as
  an error: RFC 5651 makes it sender-MUST-zero / receiver-MUST-ignore, not
  receiver-MUST-reject (audit run-09 RMT-W1).
- `NormCmd::parse` now takes a `fec_payload_id_len: usize` parameter (the
  FEC-scheme-defined size of `fec_payload_id`, unused outside FLUSH/SQUELCH),
  matching `NormData::parse`'s existing convention. `NormCmd`'s `head`/
  `content`-only representation is replaced by a typed `body: NormCmdBody<'a>`
  field, one variant per sub-type (#1070).

### Fixed
- `NormCmd` (NORM_CMD, RFC 5740 §4.2.3) parsed FLUSH/SQUELCH's `fec_payload_id`
  and CC's fixed `send_time_sec`/`send_time_usec` as if they were
  header-extension bytes, instead of the sub-type's own fixed body ahead of
  the (genuinely optional) extension chain. A conformant sender's `hdr_len`
  includes that fixed body ("hdr_len (no ext) = 4 + size of fec_payload_id"
  for FLUSH/SQUELCH, "= 6" for CC — Figures 10/12/13), so real probes in that
  exact, spec-conformant shape were rejected outright (`HeaderExtension`
  parsing rejects `HEL=0`), and a value constructed with those bytes in
  `content` instead of the fixed body wrote a short `hdr_len` on serialize
  (#1070).
- `NormInfo`/`NormData`/`NormCmd`/`NormFeedback::parse` now check
  `common.message_type` against the type each parses, instead of accepting
  any message type and producing a "valid"-looking struct with garbage
  fields from the wrong wire layout (#1122).
- `NormFeedback::serialize_into` now rejects a non-word-aligned header
  (`hdr_len` not a whole number of 32-bit words) instead of silently
  truncating it, matching the check `NormInfo`/`NormData`/`NormCmd` already
  had; all four now share one `hdr_len_words` helper (#1122).

## [0.5.0] - 2026-08-11

### Fixed
- **`O` (TOI word-count) bound corrected from `0..=7` to `0..=3`.** `O` is a
  two-bit field (RFC 5651 §5.1) masked `& 0x03` on serialize, but the
  validator allowed up to 7. A TOI of 16/20/24/28/30 bytes passed validation
  and then encoded as `O = 0`, so the wire declared a shorter TOI than the
  bytes actually written and a reparse read the surplus as a
  header-extension chain — a byte-exact round-trip failure reachable by a
  well-behaved sender, since wide TOIs are legitimate in FLUTE. Such headers
  are now rejected with `InvalidField { what: "O" }`. Behaviour change:
  input that previously serialized (incorrectly) now errors.

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Added
- `SourceBlockPartition` — the RFC 5052 §9.1 Block Partitioning Algorithm:
  given a transport object's Transfer-Length, Encoding-Symbol-Length and
  Maximum-Source-Block-Length, derives the number of source blocks and each
  block's length in symbols (`SourceBlockPartition::new`, `block_len`,
  `last_symbol_len`). This is the scheme-agnostic common substrate both
  `dvb-mabr` and a future `atsc3-route` need for FEC transport-object /
  super-object construction (issue #944); it operates purely on symbol
  counts and deliberately does not define any FEC Payload ID or
  Scheme-specific FEC OTI byte layout — those remain FEC-scheme dependent and
  opaque, per the crate's existing stance (`FecPayloadId128`).

## [0.4.0] - 2026-08-08

### Changed
- **Renamed `dvb-flute` → `rmt-flute`.** No code, API or behaviour change —
  this is a naming correction.

  The crate implements only **IETF RMT** standards: LCT (RFC 5651), ALC
  (RFC 5775), FLUTE (RFC 6726) and NORM (RFC 5740). It implements **no DVB
  standard**; its own description and keywords never claimed one — only the
  crate name did. DVB is one of several *consumers* of these formats,
  alongside 3GPP MBMS/eMBMS and ATSC 3.0 ROUTE.

  The name became actively misleading with ATSC 3.0 ROUTE work planned:
  A/331 Annex A is written as a profile-and-delta on RFC 5651/5775/6726, so
  an `atsc3-route` crate would have depended on a crate named `dvb-*` for
  something that is neither ATSC nor DVB.

  Version continues the existing line rather than restarting at 0.1.0 — the
  code is five releases in, audited and fuzzed, and a fresh `0.1.0` would
  misrepresent its maturity. This follows the workspace's own rename
  precedents (`smpte2038` → `st291` continued at 0.2.0; `ll-hls-runtime` →
  `hls-runtime` continued at 0.4.0). The minor bump reflects that a rename is
  breaking for consumers, and for a 0.x crate minor is the breaking axis.

  **All `dvb-flute` versions (0.1.0, 0.1.1, 0.2.0, 0.3.0, 0.3.1) are yanked.**
  No compatibility shim is published — the same approach taken for
  `smpte2038`/`dvb-smpte2038`. There were zero reverse dependencies on
  crates.io at the time of the rename.

### Fixed
- Crate-root docs and README reframed to lead with IETF RMT and to name DVB,
  3GPP MBMS and ATSC 3.0 ROUTE as consumers rather than owners.

## [0.3.1] - 2026-07-30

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

### Added

- `NormInfo` — NORM_INFO (type = 1) parser+serializer (RFC 5740 §4.2.2, Figure 8):
  common header + sender word + `flags | fec_id | object_transport_id` + optional
  header extensions + payload. Unlike NORM_DATA there is **no** `fec_payload_id`
  field; base `hdr_len` is 4 words (16 bytes). `NORM_INFO_FIXED_LEN` constant
  exported. Three round-trip tests: basic construct-from-fields + byte-exact
  check, mutated-field bite test, and EXT_FTI extension chain test.
- `tests/label_coverage.rs` — drift-guard for the `name()`+`Display` label
  convention (#204): scans `src/` for `pub enum`s and fails CI if any lacks a
  `Display` impl.

### Changed

- `lct.rs`: flag-bit literals `0x0002` (A = close_session) and `0x0001`
  (B = close_object) replaced with named private constants `FLAG_A` / `FLAG_B`.
- `lct.rs`: `h_flag()` corrected from `||` to `&&` — the RFC 5651 §5.1 H-bit
  constraint requires TSI **and** TOI to agree on half-word parity.
- `lct_ext.rs`: bare Use-field sub-masks `0x00FF` and `0x0F00` replaced with
  named private constants `USE_PI_SPECIFIC_MASK` / `USE_RESERVED_MASK`.


### Added

- `LctHeader` — parser+serializer for the Layered Coding Transport header
  (RFC 5651 §5): the fixed first word (`V`/`C`/`PSI`/`S`/`O`/`H`/`A`/`B`,
  `HDR_LEN`, Codepoint) plus the flag-driven variable fields **CCI**
  (`4*(C+1)` bytes), **TSI** (`4*S+2*H` bytes) and **TOI** (`4*O+2*H` bytes).
  The shared `H` half-word feeds both TSI and TOI; the `C`/`S`/`O`/`H` flag bits
  and `HDR_LEN` are recomputed on serialize from the typed field lengths (no raw
  passthrough). Mismatched-`H` and out-of-range widths are rejected.
- `HeaderExtension` + `parse_chain`/`serialize_chain` — the LCT/NORM
  header-extension chain (RFC 5651 §5.2 / RFC 5740 §4.1): variable-length
  (`HET` 0..=127, carries `HEL`) and fixed-length (`HET` 128..=255, one 32-bit
  word) forms; `HEL` recomputed on serialize.
- `LctExtType` registry (EXT_NOP 0 / EXT_AUTH 1 / EXT_TIME 2) and the `ExtTime`
  typed EXT_TIME extension (RFC 5651 §5.2.2) with the SCT-High/SCT-Low/ERT/SLC
  `Use` bit field and ordered 32-bit time values.
- `AlcPacket` — an Asynchronous Layered Coding packet (RFC 5775 §4): LCT header
  + an opaque (FEC-scheme-dependent, caller-sized) FEC Payload ID + the
  encoding-symbol payload, with the SPI PSI bit and `EXT_FTI` (HET 64).
  Data-less control packets (LCT header only) round-trip with empty
  `fec_payload_id`/`payload`.
- `FecPayloadId128` — the Small-Block-Systematic (`fec_id` 128/129) FEC Payload
  ID (32-bit source_block_number + 16-bit source_block_length + 16-bit
  encoding_symbol_id), reproduced from RFC 5445 as one concrete layout.
- FLUTE (RFC 6726): `ExtFdt` (EXT_FDT, HET 192 — FLUTE version + 20-bit FDT
  Instance ID), `ExtCenc` (EXT_CENC, HET 193 — `CencAlgorithm`
  null/ZLIB/DEFLATE/GZIP), and the `TOI_FDT` = 0 FDT-Instance convention. The
  FDT Instance body is XML and is **out of scope** — exposed as the opaque
  packet payload.
- NORM (RFC 5740): `NormCommonHeader` (version/type/hdr_len/sequence/source_id),
  the `NormMessageType` registry (INFO/DATA/CMD/NACK/ACK/REPORT), `SenderWord`
  (instance_id/grtt/backoff/gsize), and the message types `NormData`,
  `NormCmd` (with the `NormCmdType` sub-type registry FLUSH/EOT/SQUELCH/CC/
  REPAIR_ADV/ACK_REQ/APPLICATION) and `NormFeedback` (NORM_NACK / NORM_ACK with
  the `NormAckType` registry). `hdr_len` recomputed on serialize; FEC Payload
  IDs and length-inferred trailing regions kept opaque.
- A committed FLUTE FDT-packet fixture (`tests/fixtures/flute_fdt.bin`, built to
  the RFC 6726 §3.4 shape: TOI = 0 + EXT_FDT + 8-byte FEC Payload ID + XML body)
  with a fixture test exercising the flag-driven LCT widths, EXT_FDT decode, and
  a byte-exact round-trip.
- Two runnable examples: `build_lct` (construct + serialize a FLUTE/ALC packet
  from typed fields) and `parse_flute` (parse the committed fixture).
- `#![no_std]` + `alloc`; builds with `--no-default-features`.
- `serde` support behind the `serde` feature.
