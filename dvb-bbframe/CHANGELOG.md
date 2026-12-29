# Changelog

## [Unreleased]

## [17.5.0] - 2026-12-29
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [17.4.0] - 2026-12-19

### Changed
- Dependency/epoch bump only; no functional change.

## [17.3.0] - 2026-12-17
### Changed

- Lockstep release; no functional changes.

## [17.2.0] - 2026-12-08

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [17.1.0] - 2026-12-05

### Changed

- Lockstep version bump with `dvb-si`, `dvb-t2mi`, `dvb-conformance` and `dvb-tools`; builds against `broadcast-common` 15.1 and `broadcast-core` 0.1.1. No functional change.

## [17.0.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- the UP-size and sync-byte constants document their spec basis and why they are not imported from `mpeg-ts` (#4411).
- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers (the local `be_u16_at` is gone); accepted input and error values are
  unchanged (owner decision Q5).
- Internal: the BBHEADER's multi-byte fields are read and written through their slices instead of byte-by-byte offset pairs. No output byte change.

### Fixed
- `CarryOverExtractor` no longer panics (debug) or indexes out of bounds (release) when a frame's user-packet layout changes while a partial packet is carried over (#4049). The carry records the mode and stride it was collected under; an NM frame whose `UPL`/ISSYI/NPD stride differs, or a HEM frame after an NM carry (or the reverse), now discards the partial packet, counts one `partial_discards`, and resyncs at `SYNCD`. Before, `stride - pos` underflowed when the new stride was not larger than the carried byte count, against the crate's never-panic-on-malformed-input contract.

### Added
- `SYNCD_NO_UP_START` (`0xFFFF`), the `SYNCD` value meaning no user packet starts in the data field. The extractor, CRC-8, roll-off and ISSY decoders now use named constants in place of bare numeric literals; behaviour is unchanged.

## [16.0.0] - 2026-11-22
### Breaking

- **BREAKING:** `num_enum` is no longer a dependency (#3963). `TsGs` and `Mode` implement a hand-written `TryFrom<u8>` whose error is the crate's own `Error` (`Error::UnsupportedTsGs { ts_gs }` / `Error::InvalidMode { mode }`) instead of `num_enum::TryFromPrimitiveError<TsGs>` / `<Mode>`; the `From<num_enum::TryFromPrimitiveError<_>> for Error` impls are removed. `Mode` gains `From<Mode> for u8`.
- **BREAKING:** builds against `broadcast-common` 14 (the `jiff` 1.0 epoch). A caret-epoch change is major-class under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever this crate's own API diff, so this release is a lockstep major; consumers must resolve a single `broadcast-common` 14.

### Tests
- Internal: the `wire_enum!` macro now comes from `broadcast_common` (passing this crate's `Error` as its error type) instead of a crate-local copy; the generated enums and conversions are unchanged (#3989).
- Tests pin the framing arithmetic and diagnostics that survived mutation: the cross-frame `CarryOverExtractor` carry (a user packet split across BBFrames, `SYNCD=0xFFFF` continuation, a mismatched `SYNCD` discarding the partial), `BbframePump` per-PLP counter aggregation and PLP carry discard, the `DFL` ceiling on parse and serialize, `nm_stride_bytes` rejecting a non-byte-aligned `UPL`, the roll-off decode and `Matype::roll_off`, field-enum labels, and `HemTsIter`/`UpIter` `size_hint`. No functional change.

## [15.1.0] - 2026-11-17

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [15.0.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [14.0.0] - 2026-11-14
### Changed
- The `crc` module doc now states that it is CRC-8/DVB-S2 (0xD5, 8-bit), a different check from `broadcast_common`'s CRC-32/MPEG-2; the code is unchanged (c6 C6-12).

### Fixed
- `CarryOverExtractor`/`BbframePump` reset the NM CRC-8 chain and any pending partial UP when a frame is skipped (bad BBHEADER, wrong mode, invalid UPL, non-TS), so the next intact UP is no longer emitted with the transport error indicator set (#1944).
- A `SYNCD=0xFFFF` frame no longer drops the data-field bytes that follow the UP it completes; whole UPs and a trailing partial are kept, in both NM and HEM (#1949).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [13.0.0] - 2026-11-07
### Removed
- BREAKING: Unused public items, with no use in the workspace beyond their own unit tests: `bufstat_bytes`.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall` now wrap `broadcast_common::error` types (tuple variants); hand-written `From` impls removed; messages follow the common wording.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [12.1.0] - 2026-11-03

### Changed
- Lockstep version bump with `dvb-si` 12.1.0 (was 12.0.1); no functional change in this crate.

## [12.0.1] - 2026-11-01
### Changed
- The optional `yoke` feature now derives `yoke` 0.8's `Yokeable` (was 0.7). Only users who enable `yoke` and name `yoke` 0.7 types directly need to update their own `yoke` dependency.

## [12.0.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- **BREAKING**: `Bbheader::serialize()` now returns
  `Result<[u8; BBHEADER_LEN], Error>` (was a bare array that panicked, via
  `to_bytes()`, on a hand-built header violating a wire constraint such as
  `dfl > DFL_MAX_BITS`). It also serializes straight into a stack array
  (r11-W-BB-2 / r11-O-BB-2, #1094).

## [11.0.1] - 2026-10-11
### Changed
- Version bump with the lockstep (11.0.1); no functional changes in this crate.

## [11.0.0] - 2026-10-05

Lockstep minor alongside `dvb-si` 10.1.0; no source changes in this crate.

### Fixed
- Normal-Mode (NM) CRC-8 mismatches are now detected and flagged with the
  Transport Error Indicator (TEI, ISO/IEC 13818-1 §2.4.3.2) to alert
  downstream receivers of corruption (EN 302 755 §5.1.6). Previously the
  CRC-8 chain was checked but only counted diagnostically; corrupted packets
  went undetected. `CarryOverStats` now includes `crc8_mismatches` (#1094).
- `BbframePump` now allocates its 256-element extractor array on the heap
  (via `Box`) instead of the stack, preventing a 59 KB stack overflow on
  embedded or small-stack contexts (#1094).
- `Bbheader::serialize_into` now validates `dfl <= DFL_MAX_BITS` and rejects
  mode-field inconsistencies (NM cannot carry `issy_in_header`, HEM cannot
  carry non-zero `upl`/`sync`), preventing silent data loss from serializing
  into a stream the parser refuses (#1094).
- Normal-Mode user-packet extraction (`NmTsIter`/`up_iter`/
  `CarryOverExtractor::feed_nm`/`feed_nm_into`) always cut every 188 bytes,
  ignoring `UPL`; a real off-air capture with ISSYI=1 (190-byte stride) was
  misframed after the first UP, and NPD/DNP framing was never accounted for
  either. The per-UP stride is now derived from `UPL`/ISSYI/NPD per EN 302
  755 §5.1.8 (new `packet::nm_stride_bytes`), and the per-UP CRC-8 chain (EN
  302 755 §5.1.6) is now checked, exposed via new `CarryOverStats` fields
  `nm_upl_invalid` and `crc8_mismatches` (#1033).

### Changed (breaking)
- `packet::NmTsIter::new` now takes an explicit `stride: usize` (previously
  assumed a fixed 188 bytes) — part of the #1033 fix above — and is now
  fallible: a non-zero stride below 188 returns the new
  `Error::InvalidStride` (it previously panicked in `next()` on short input);
  the iterator also no longer overflows on `pos + stride`.

## [10.0.1] - 2026-08-30
Lockstep patch alongside `dvb-si` 10.0.1; no source changes in this crate.

## [10.0.0] - 2026-08-11

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Fixed
- Doc accuracy (#941 row 2): README now documents that
  `CarryOverExtractor::feed_hem`/`feed_hem_into` emit no output for any HEM
  frame with `npd=true` (DNP reinsertion is not implemented), and that
  `CarryOverStats::npd_unsupported` counts this. No behaviour change — this
  was already disclosed in rustdoc; the README lacked the caveat.

## [9.2.0] - 2026-08-05
Lockstep minor alongside `dvb-conformance` 9.2.0; no functional changes of
this crate's own.

## [9.1.1] - 2026-07-30
Lockstep patch alongside `dvb-conformance` 9.1.1; no functional changes of
this crate's own.

## [9.1.0] - 2026-07-30
Lockstep release alongside `dvb-conformance` 9.1.0; no functional changes.

## [9.0.0] - 2026-07-27
### Changed (Breaking)
- Lockstep major bump alongside `broadcast-common` 9.0.0, whose `Encrypt::encrypt`
  now takes `&mut self` instead of `&self` (needed so a stateful implementor can
  own a running per-key IV counter — see `broadcast-common`'s own CHANGELOG for
  the full rationale and the migration note for external `impl Encrypt`s).
  `dvb-bbframe` itself does not implement `Encrypt`/`Decrypt` and has no
  functional or public API change of its own in this release.

## [8.5.0] - 2026-07-21
### Changed
- Lockstep minor release riding the `mpeg-ts` 0.3.0 compatibility cycle
  (issue #663). No functional or API change to `dvb-bbframe`.

## [8.4.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [8.3.0] - 2026-07-03
### Changed
- Lockstep release with the DVB core crates; no functional changes to `dvb-bbframe`.

## [8.2.1] — 2026-07-02

### Changed
- Lockstep release tracking `broadcast-common` 8.2.1 (mux-trait documentation). No API/behaviour change to this crate.

## [8.2.0] — 2026-07-02

### Changed
- Lockstep release tracking `broadcast-common` 8.2.0 (new `mux` container-mux
  traits). No API or behavioural change to this crate.

## [8.1.0] — 2026-06-29

### Changed
- Lockstep release. Internal dependency `dvb-common` renamed to `broadcast-common`; no API change.

## [8.0.0] — 2026-06-27

### Changed
- Lockstep major release; parity bump. No functional changes to this crate.

## [7.9.0] — 2026-06-22

### Changed

- Lockstep release; no functional changes to this crate.

## [7.8.0] — 2026-06-21

### Changed

- Lockstep release; no functional changes to this crate.

## [7.7.1] — 2026-06-21

### Changed
- Value-enum accessors (`to_u8`/`to_u16`/`to_u32`) are now `const fn`, so they can be used in `const` initializers downstream. Non-breaking.

## [7.7.0] — 2026-06-20

### Changed
- Lockstep release; no functional changes to this crate.

## [7.6.0] — 2026-06-20

### Changed
- Lockstep release; no functional changes to this crate.

## [7.5.0] — 2026-06-19

### Added
- `examples/`: `parse_bbheader` (parse one BBHEADER) and `walk_capture`
  (reassemble BBFrames from a real DVB-S2 capture and parse every header).

## [7.4.0] — 2026-06-18

Lockstep release; no functional changes.

## [7.3.0] — 2026-06-17

### Changed
- Lockstep release; no functional changes to this crate.

## [7.2.0] — 2026-06-16

### Changed
- Lockstep release; no functional changes to this crate.

## [7.1.0] — 2026-06-15

### Changed
- Internal: byte-readers hardened with bounds-checked `split_first_chunk` /
  `split_last_chunk` / `first_chunk`, folding manual length checks into the read.
  No API or behaviour change (#207).

## [7.0.0] — 2026-06-14

**BREAKING (MSRV 1.75 → 1.81).**

### Added
- **no_std + alloc support** (#63).

### Changed (breaking)
- Every public enum is `#[non_exhaustive]` (#208) — incl. `TsGs`, `UpIter`.
- MSRV **1.81**.

## [6.7.0] — 2026-06-14

### Added
- `name()` + `Display` on every public spec/field enum (`Mode`, `TsGs`,
  `RollOff`, `BufsUnit`, `SignallingKind`, `Issy`) via `impl_spec_display!`, plus
  a `label_coverage` drift-guard test (#204).

### Changed
- `RollOff` labels aligned to the `α=` style (`α=0.35`) for cross-crate
  consistency.

## [6.6.0] — 2026-06-14

### Added
- Criterion benchmark suite (`benches/bbframe_hot_paths.rs`) measuring
  `BbframePump::feed` on the TNT real-capture fixture and `up_iter`/`NmTsIter`
  iterator throughput on a synthetic NM data field — dev-only, no API change (#62).

## [6.5.0] — 2026-06-13

Version-lockstep release with the workspace (#47 T2 emission-time accessors; #50 SSU GroupInfoIndication + data_broadcast_id 0x000A selector; #53 S2Xv2 0x24 extension descriptor). No changes to this crate.

## [6.4.0] — 2026-06-13

### Added
- `SignallingKind::BufStat { bufstat, units }` — decodes the DVB-S2 **BUFSTAT**
  ISSY signalling type (`[5:4]=0b10`, the `0xEXXXXX` code range) per EN 302 307-1
  Annex D Table D.1, with `bufstat_bits()` / `bufstat_bytes()` accessors.
  Previously this code range decoded to `SignallingKind::Reserved` (#182).
- `private/specs-verified/dvb/dvb-bbframe/` Annex C — Table C.1 (ISSY field coding) transcribed
  verbatim from the PDF; the `issy.rs` ISCR/BUFS/TTO decode was verified
  cell-by-cell against it (#183).
- New `tests/spec_drift.rs` with drift-guard coverage for two code-backing enums
  (#158): `TsGs` (EN 302 755 Table 1, 4 variants) and `BufsUnit` (Annex C Table
  C.1, 4 variants). Adds `spec_tables/ts_gs.toml` and `spec_tables/bufs_unit.toml`
  data mirrors. Test/data only.

### Fixed
- `Bbheader::serialize_into` in HEM with `issy_in_header = None` left stale bytes
  at positions `buf[2]`, `buf[3]`, and `buf[6]` when the caller's buffer was not
  zero-initialised, corrupting the CRC-8.  Those positions are now explicitly
  written to zero, making `serialize_into` fully deterministic regardless of
  incoming buffer content and matching the output of `to_bytes()`.
- `CarryOverExtractor::feed_hem_into` / `feed_nm_into` mishandled `SYNCD = 65535`
  (0xFFFF) — the spec-defined sentinel meaning "no UP starts in the DATA FIELD"
  (EN 302 755 Table 2).  The old code computed `syncd_bytes = 65535 / 8 = 8191`,
  which never matched the actual `need`, so the pending partial was discarded
  (`partial_discards++`) instead of being continued.  `SYNCD = 0xFFFF` is now
  handled as a distinct case before the stride-mismatch logic in both the HEM and
  NM paths: the entire data field is appended to the pending partial; if the
  partial thereby reaches its full length it is emitted, otherwise it continues to
  the next frame.

## [6.3.0] — 2026-06-13

Version-lockstep release with the workspace (new `dvb-scte35` crate; dvb-si `TsResync` byte-stream resync helper). No changes to this crate.

## [6.2.0] — 2026-06-13

Version-lockstep release with the workspace (new `dvb-tools` and
`dvb-conformance` crates; dvb-t2mi per-PLP inner-TS filter). No changes to this
crate.

## [6.1.0] — 2026-06-12

Lockstep minor with the workspace; #55 chain conveniences for this crate.

### Added
- Decoded ISSY accessors `BufsUnit::multiplier_bits`,
  `SignallingKind::bufs_bits` / `bufs_bytes` / `tto_t_over_256`
  (#55, EN 302 755 Annex C).
- `BbframePump` + `BbframePumpStats` (#55) — per-PLP BBFrame→inner-TS pump that
  orchestrates BBHEADER parse, mode detection, and per-PLP carry-over extraction
  in one infallible `feed(plp_id, df_bytes) -> &[[u8; 188]]` call. Composes
  `CarryOverExtractor`; no `dvb-t2mi` dependency. (DVB-S2 NM/HEM user-packet
  framing, EN 302 307-1 §5.1.4 / EN 302 755 Annex F.)
- GSE handoff doc example (#55c) — crate-root section showing the `TsGs::Gse`
  match arm and how to pass the data field to the `dvb-gse` crate for GSE packet
  parsing.

## [6.0.0] — 2026-06-11

Lockstep major with the workspace decode-completeness release; additive decode
accessors here.

### Added
- `Matype::roll_off()` — decodes the MATYPE `ext` roll-off bits `[1:0]`
  (`RollOff`: α 0.35 / 0.25 / 0.20, reserved) in the DVB-S2 context.
- `Issy::Signalling` BUFS/TTO sub-coding accessor (EN 302 755 Annex C) — decodes
  the previously-raw 22-bit signalling payload.
- `Bbheader::issy()` — typed accessor decoding the raw `issy_in_header` bytes.
- `CarryOverExtractor::stats()` → `CarryOverStats`: diagnostic counters
  (`npd_unsupported`, `header_parse_failures`, `mode_mismatches`,
  `partial_discards`) making the extractor's resilient skips observable.
  `npd_unsupported` flags valid HEM frames dropped because NPD/DNP reinsertion is
  unsupported. The `feed_*` API stays infallible.

### Changed
- `decode_issy_short` / `decode_issy_long` return `Result` (was `Option`) — a
  form/prefix mismatch is now a diagnosable error; ISSY bit-masks are named consts.
- `up_iter()` returns a concrete iterator (was `Box<dyn Iterator>` — drops the
  heap alloc); `remaining()` is panic-free on an out-of-range cursor.

## [5.0.0] — 2026-06-11

Lockstep major across the workspace. `dvb-bbframe` adopts the shared
`Parse`/`Serialize` contract and the unified error model, and hardens the
user-packet extractor against wire-derived input.

### Added
- **`Bbheader` implements the workspace `dvb_common::Parse` / `Serialize`
  contract** (#106) — symmetric, byte-identical round-trip — alongside the
  existing inherent `parse` / `serialize` convenience methods.

### Changed
- **Unified cross-crate error model** (#112): `Error` is now structured
  `thiserror` variants consistent with the rest of the workspace. (Breaking:
  error type / variants changed.)
- **`Issy` is now `#[non_exhaustive]`** (#106) — matching it requires a
  wildcard arm. (Breaking for exhaustive matches.)

### Fixed
- `CarryOverExtractor::feed_hem_into` / `feed_nm_into` no longer panic on
  wire-derived input (a `no_payload_data` HEM packet, or a header whose mode
  doesn't match the called path); they emit no packets for that frame instead
  of asserting.
- Magic `0x47` sync-byte literals replaced with the named `TS_SYNC_BYTE`.

## [4.3.0] — 2026-06-10

### Added
- `CarryOverExtractor::feed_hem_into` / `feed_nm_into` — buffer-reusing variants
  that append completed TS packets into a caller-provided `Vec` (cleared each
  call), avoiding the per-frame allocation of `feed_hem`/`feed_nm` (now thin
  wrappers). Behaviour unchanged (#45).

## [4.2.0] — 2026-06-09

Version-lockstep release with the workspace (dvb-si DSM-CC `ModuleReassembler`
hardening, #42 / #43); no changes to this crate.

## [4.1.0] — 2026-06-09

Version-lockstep release with the workspace (`dvb-si` decoded accessors); no
changes to this crate.

## [4.0.0] — 2026-06-08

Version-lockstep release with the workspace (the `dvb-si` 4.0 section/table
split — `*Section` parsers and the new `collect` module); no changes to this
crate.

## [3.1.2] — 2026-06-07

Version-lockstep release with the workspace (dvb-si spanning-into-PUSI section fix); no changes to this crate.

## [3.1.1] — 2026-06-07

Version-lockstep release with the workspace (dvb-si `SectionReassembler`
concatenated-section fix); no changes to this crate.

All notable changes to the `dvb_bbframe` crate are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.1.0] — 2026-06-05

Lockstep release with the `dvb-si` 3.x line.

### Breaking
- **serde is Serialize-only.** Every `Deserialize` derive is removed from
  `Bbheader`, `Issy`, and the matype/mode types. JSON is a display/export
  format; re-`parse` from wire bytes to reconstruct. `Serialize` output is
  unchanged.

### Added
- **`yoke` feature (off by default, additive).** `yoke::Yokeable` is derived on
  the public borrowing user-packet iterator view types `NmTsIter<'a>` and
  `HemTsIter<'a>` (both also gain `Clone`/`Copy`), so a parsed view can be
  retained past the input buffer's borrow without a re-parse. (`Bbheader`, the
  crate's actual parse output, is a fully owned `Copy` struct with no lifetime
  and needs no yoking.) Optional; adds no dependencies to default builds.

## [2.1.0] — 2026-06-05

Version-lockstep release with the workspace (Any* `name()` additions in
dvb-si / dvb-t2mi); no functional changes.

## [2.0.0] — 2026-06-05

Version-lockstep release with the workspace (dvb-si 2.0 typed client API);
no functional changes.

## [1.1.0] — 2026-06-04

Version-lockstep release with the workspace (dvb-si: complete EN 300 468
Table 12 descriptor coverage); doc-comment formatting/link cleanup only,
no functional changes.

## [1.0.1] — 2026-06-04

Version-lockstep release with the workspace (dvb-si README overhaul); no code changes.

## [1.0.0] — 2026-06-04

### Fixed

- Removed the fictitious "HEM CRC-8 init = 0xB5" model (`CRC8_INIT_DVB_T2`,
  `crc8_with_init`). EN 302 755 §5.1.7 defines the wire byte as
  `crc8(header) XOR MODE`; 0xB5 was init-0 propagated through exactly nine
  zero bytes and only coincided for 9-byte inputs. Parse now uses the spec
  formula directly; the `Crc8Mismatch` error variant (unreachable by
  construction — the XOR already constrains the byte) was removed. The only
  integrity signal the spec's scheme supports is `InvalidMode`.

## [0.1.0] — internal

Initial release. DVB-S2 / S2X / T2 Base-Band Frame (BBFRAME) header parser and
builder, Normal Mode (NM) and High Efficiency Mode (HEM).

### Added

- **`Bbheader`** — the 10-byte BBHEADER (MATYPE-1/2, UPL, DFL, SYNC, SYNCD,
  CRC-8) with `Parse` + `Serialize` round-trip (CRC-8 recomputed on serialize).
- **`Mode`** (NM/HEM) recovered from `computed_crc8 ^ stored_byte`
  (EN 302 307-1 §5.1.4 / EN 302 755 Annex F).
- **`Matype`** / **`TsGs`** decoding — SIS/MIS, CCM/ACM, ISSYI, NPD, ext, ISI.
- **`packet::up_iter`** — user-packet extraction from the data field honouring
  SYNCD and the UPL stride.
- **`issy`** — ISSY (Input Stream Synchronizer) field parser, EN 302 755 Annex C.
- **`serde` feature** — optional `Serialize`/`Deserialize` derives on the public
  data types (off by default).
- **Error handling** — `Error` enum with `thiserror`. The `DflOutOfRange`
  ceiling (`DFL_MAX_BITS` = 64800) is the DVB-S2 normal-FECFRAME bound
  (EN 302 307-1 §5.1.4); DVB-T2 is tighter (EN 302 755 Table 2).

### Known Limitations

- **Physical layer out of scope** — LDPC/BCH coding and modulation are not
  implemented; this crate handles the BBHEADER and data-field framing only.
- **No `no_std` support** — `thiserror` requires `std`.
