# Changelog

> **Rename lineage:** this crate was published as `dvb-cc` through 0.2.0.
> Starting with 0.2.0 the crate directory was renamed to `cc-data`; a `dvb-cc`
> 0.2.1 shim re-exports everything from `cc-data = "0.2"`.

All notable changes to `cc-data` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.12.2] - 2027-01-01
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.12.1] - 2026-12-05

### Added

- `decode::{SetDepth, CaptionDisparityData, Temporal, DisparitySegment, ServiceLink, CommandType}`: typed CTA-708.1 S-2022 SetDepth commands (caption disparity), with symmetric parse/serialize and the decoded command on `decode::Window::set_depth` (#4757).
- `Cea708Decoder::take_damage`: reports C3 commands it skips without interpreting, including truncated SetDepth commands, instead of dropping them silently; one counter per kind bounds the reports (#4757).

### Fixed

- CEA-708: unknown C3 variable-length commands and non-one-segment service-link commands are skipped by the header's declared body length (the 5-bit length field, b4..b0, counts the bytes after the header) instead of one byte too many, so the following caption command is no longer swallowed; those skips are reported as damage (#4757).
- CEA-708: service-link codes `0x91`..`0x96` are interpreted as SetDepth only on Adjunct Service 6, per CTA-708.1 §3.1; on other services they are skipped generically and reported (#4757).

## [0.12.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.

### Added

- `Cea708Decoder::delay_commands_ignored(service)`: how many `DLY` and `DLC` commands a service has carried, which the decoder reads past without applying a delay (R12-16, #4730).
- `CcData::consumed_len`: the byte length of one structure on the wire (header,
  `cc_count` triplets, marker byte), the same length `Serialize` writes, so a
  caller walking a buffer of concatenated `cc_data()` structures advances by
  the structure's own length instead of recomputing the layout.
- `decode::NUM_WINDOWS` and `decode::SCREEN_ROWS`, the window and row counts their public accessors return, so a caller can size its own arrays from them.

### Changed

- dependencies only tests/examples use moved to dev-dependencies (#4414).

### Fixed

- CEA-608 roll-up honours ANSI/CTA-608-E S-2019 Annex C.10/C.15/C.4: entering roll-up from pop-on or paint-on erases both caption memories, an RU command inside roll-up keeps the displayed base row, and a PAC whose base row is above the roll-up depth moves the base row down to the depth instead of clipping the window (R12-5, #4730).
- CEA-708: `DefineWindow` on an existing window with another row count keeps the text on screen and leaves the pen writable; the grid grows with blank rows or shrinks keeping the rows the pen needs, and the pen is clamped into it (R12-4, #4730).
- CEA-708: `BS` erases the one cell it backs over instead of truncating the rest of the row (R12-9, #4730).
- CEA-708: an extended service block header carrying a number below 7, which §6.2.2 does not permit, is ignored instead of being routed to service 1-6 (R12-14, #4730).
- CEA-708: `SetPenAttributes` with a non-zero text tag leaves the other pen attributes unchanged, as §8.10.5.9 (corrected by the May 2023 errata) requires; a zero text tag still applies them.
- CEA-708: an identical repeated `DefineWindow` is ignored, so it no longer reapplies preset styles over attributes changed by `SetWindowAttributes` or `SetPenAttributes` (§8.10.5.2).
- CEA-708: out-of-range `DefineWindow` row and column counts are clamped to the §8.10.5.2 maxima (12 rows, 42 columns) instead of being exposed as 16 and 64.
- CEA-708: G2 box-drawing codes `0x7A`–`0x7F` decode to their Table 17 glyphs instead of the undefined-character underscore fallback.

## [0.11.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests

- The CEA-608 decoder is pinned one code at a time: every PAC row/indent/colour/italics/underline combination, all 16 special characters, all 32 extended characters of both blocks (including the automatic backspace), every mid-row style, the tab offsets, each misc control (RCL/BS/DER/RU2-4/FON/RDC/TR/RTD/EDM/CR/ENM/EOC), doubled-control suppression, channel/colour/mode labels and `push_triplets` routing are asserted against the exact screen cell (#3220).
- The CEA-708 C1 handlers are pinned to their parameter-byte counts and decoded fields: DefineWindow's bit fields and all seven window/pen style presets, SWA, SPA, SPC, SPL, CW, the CLW/DSW/HDW/TGW/DLW bitmaps, DLY/DLC, RST/decoder reset, every C0/EXT1 length, the G2/G3 tables, packet-sequence resets and the service-6 boundary (#3221).
- The 2-/3-bit screen attribute enums are table-driven through `from_bits` and `name()`, and `CcData` pins its 31-triplet ceiling, the exact `ReservedBits.found` value and every `CcType` label (#3222).

## [0.10.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common); no functional change.

## [0.9.0] - 2026-11-14
### Fixed
- 608 Text Restart (and RTD) no longer erase the caption screen, and characters typed in text mode no longer appear in the channel's caption text: text mode now has its own screen.
- A 608 control pair after a null pair is no longer suppressed as a doubled control code.
- A field-1 608 pair whose first byte is in `0x01`-`0x0F` (the XDS range) no longer prints its second byte as text.
- 708 `SetPenLocation` back over existing text now overwrites the cell instead of appending at the end of the row.
- `CcData::cea608()`/`cea708()` yield nothing when `process_cc_data_flag` is clear (ETSI TS 101 154 Table B.9: discard); new `CcData::processed_triplets()`.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.8.0] - 2026-11-07
### Changed
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The crate-root docs are the README (`#![doc = include_str!("../README.md")]`) instead of a hand-synced `//!` copy (c3 DOC1).
- Test/example code calls `broadcast_common` directly instead of a local one-line forwarder (dedupe R4).
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall` now wrap `broadcast_common::error` types (tuple variants); `InvalidFixedBits { what, got, expected, mask }` is replaced by `ReservedBits(broadcast_common::error::ReservedBits)` (`field`, `expected`, `found`). Hand-written `From` impls removed.
### Added
- `From<broadcast_common::len::BufferTooShort>` and `From<broadcast_common::len::OutputBufferTooSmall>` for the crate error type, producing the identical existing variants (c3 S1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.7.1] - 2026-11-03
### Added
- `Cea608Decoder::has_caption_text(channel)`: whether a displayable character has been written to a CC1-CC4 channel outside text mode (control codes, XDS and null padding never count). `Cea608Channel::number()` (1 to 4) and `PartialOrd`/`Ord`/`Hash` on `Cea608Channel`.
- `Cea708Decoder::services_seen()`: the service numbers 1 to 63 that have received a service block with a non-null byte, including extended service numbers 7 to 63 that the decoder does not interpret (issue #1428).
### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).

## [0.7.0] - 2026-10-17
### Documentation
- README and crate-root docs restructured: scope, standards table (TS 101 154 V2.6.1 vendored; CTA-608-E / 708-E stated as not vendored), feature table, compiled quick-start doctests.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed (BREAKING)
- `CcData` gains `process_em_data_flag` (byte 0 bit 7) and `additional_data_flag` (bit 5), constructed with Table B.9's own defaults (`true` / `false`). `CcData::parse` no longer rejects a header whose bit 7 is clear or bit 5 is set: real ATSC A/53 captures (shaka-player's `captions-test.ts`, all 599 frames) carry `process_em_data_flag = 0`. The bits are preserved verbatim so the round-trip stays byte-exact. `Error::InvalidFixedBits` no longer carries `what: "reserved/zero_bit"` (#1220).

### Fixed
- `Cea608Decoder`: RCL (Resume Caption Loading) no longer erases the non-displayed memory. It only selects pop-on style; ENM erases. Real SCC files (libcaption `tos.scc`, pycaption `example.scc`) re-issue RCL after loading text and before the EDM + EOC pair, and the decoder discarded every such caption (#1220).

### Changed
- Internal: odd-parity encode/check comes from `broadcast_common::parity` instead of a local copy (`timed_metadata::webvtt::teletext::{encode,decode}_odd_parity` stay as thin wrappers, public API unchanged); no behaviour change (#1212).

## [0.6.0] - 2026-10-05
### Fixed
- **#1042**: `Cea708Decoder::push_triplets` unconditionally decoded and
  cleared the partial Caption Channel Packet buffer at the end of every
  call, destroying any CCP spanning more than one `cc_data()` access unit
  (CEA-708 §4/§5) — the common case, since a CCP is typically 32-128 bytes
  and one frame carries far fewer DTVCC bytes. The buffer is now kept
  across calls and only decoded once it is complete or a new packet starts.
- **#1043**: CEA-608 field-2 Miscellaneous Control Code pairs (first byte
  `0x15`/CC3, `0x1D`/CC4 — CTA-608-E §8.4 a/b) were never recognised; the
  fold only matched field-1's `0x14`/`0x1C`. RCL/EOC/EDM/RU2-4/CR and the
  rest of the misc-control set are now recognised on field 2.
- **#1107**: CEA-608 standard (untagged) characters always routed to a
  hardcoded CC1/CC3, instead of the channel targeted by the field's last
  control code — a CC2 caption's text was written into CC1's memory and
  interleaved with it. Now tracked and routed per field.
- **#1107**: a caption control code sent on field 2 while an XDS sub-packet
  was open was silently swallowed by the XDS-active check, which ran
  before the control-code check; CTA-608 allows a caption code to interrupt
  XDS. The control-code check now runs first.
- **#1107**: `Cea708Decoder`'s `Window::text()` kept interior blank rows as
  `"\n\n"`, which truncated the downstream WebVTT cue at the blank line.
  Blank rows (interior or trailing) are now dropped instead of emitted.
- **#1107**: `SetPenColor`'s edge colour (§8.10.5.10 parm3) was written
  into `Window::border_color`, clobbering the window border on every
  `SetPenColor`. It now has its own `Window::edge_color` field.
- **#1107**: `CcData::parse` didn't validate Table B.9's fixed bits
  (`reserved`/`zero_bit`/`one_bit`/`marker_bits`), and the reserved byte
  after `cc_count` (`em_data` in the shared ATSC A/53 lineage) was
  discarded and always re-serialized as `0xFF`, so a real stream whose
  value there wasn't `0xFF` didn't round-trip byte-exact. The fixed bits
  are now validated on parse (`Error::InvalidFixedBits`), and the reserved
  byte is preserved verbatim as `CcData::reserved_byte1`.

### Changed (breaking)
- **#1107**: `CcData` gained a new field, `reserved_byte1: u8` (see above).
  `Window` (cc-data's CEA-708 decode types) gained a new field,
  `edge_color: Color` (see above). Both are additive struct-literal breaks.
- `CcData::parse` now hard-rejects reserved-bit deviations (header byte 0
  `reserved`/`zero_bit`, each triplet's `one_bit`/`reserved`, the trailing
  marker byte) with `Error::InvalidFixedBits`; input it previously accepted
  silently now fails — a behaviour tightening.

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
- **Requires `broadcast-common` 9.** No functional or API change of this
  crate's own; the bump exists solely to carry the new requirement.
  `broadcast-common` 9.0.0 changed `Encrypt::encrypt` to take `&mut self` (so a
  stateful implementor can own a running per-key IV counter — it fixes a
  duplicate-IV/two-time-pad defect), and its `Parse`/`Serialize` traits appear
  in this crate's public API, so a consumer cannot mix a `broadcast-common` 8
  build with this one. That makes it a breaking release even though no line of
  logic here moved.

## [0.3.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.2.1] — 2026-06-29

### Changed
- Dependency `broadcast-common` bump (renamed from `dvb-common`); no API change.

## [0.2.0] — 2026-06-21

### Changed (decode module — audit fixes, part of 0.2.0)
- `Cea608StyledChar::color` is now `Cea608Color` (new typed enum, CTA-608-E
  Tables 51/53) instead of `&'static str`. Variants: `White`, `Green`, `Blue`,
  `Cyan`, `Red`, `Yellow`, `Magenta`. Has `name()` + `impl_spec_display!`.
- `Window::border_type` is now `EdgeType` (reusing the existing screen enum;
  values 0–5 map exactly) instead of `u8`. `apply_window_style` initialises it
  to `EdgeType::None`; `set_window_attributes` decodes via `EdgeType::from_bits`.
- `Window::anchor_point` is now `AnchorPoint` (new typed enum, CTA-708-E §8.4.6,
  values 0–8) instead of `u8`. Variants: `TopLeft`/`TopCenter`/`TopRight`,
  `MiddleLeft`/`MiddleCenter`/`MiddleRight`, `BottomLeft`/`BottomCenter`/
  `BottomRight`. Has `name()` + `impl_spec_display!`.
- Fixed `Cea608Decoder` struct doctest: was passing `field2=true` (routes to CC3)
  while the comment claimed CC1; corrected to `field2=false` and added an
  `assert_eq!` assertion so the doctest now verifies decoded text.

### Added (decode module — audit fixes, part of 0.2.0)
- `tests/label_coverage.rs` drift-guard (issue #204 convention): scans `src/`
  for all `pub enum`s and fails if any lack a `Display` impl. Covers all 14
  public enums in cc-data; SKIP list documents `Error` and `WindowMapOp`.

### Added
- **Caption decode layer** (`decode` feature, default-on; additive → 0.2.0) — the
  CEA-608/708 character/control decode that interprets the demuxed caption byte
  pairs into displayed text. `no_std` + `alloc`, grounded in ANSI/CTA-608-E,
  ANSI/CTA-708-E and 47 CFR §79.102 (`private/specs-verified/captions/cc-data/decode/`).
  - `Cea608Decoder` — line-21 state machine: pop-on (RCL/EOC), roll-up
    (RU2/RU3/RU4 + CR), paint-on (RDC); Preamble Address Codes (row + indent +
    colour/italics/underline); mid-row codes; tab offsets; the standard / special
    / extended Western-European character sets (automatic backspace on extended
    chars); the four data channels CC1–CC4; control-code doubling; field-2 XDS
    detect-and-skip. Exposes a `Cea608Screen` (rows × `Cea608StyledChar` cells)
    and per-channel displayed text.
  - `Cea708Decoder` — DTVCC pipeline: Caption Channel Packet reassembly → Service
    Block parsing (incl. extended-service escape) → the C0/C1/G0/G1/G2/G3 command
    interpreter (DefineWindow DF0–7, SetWindowAttributes, SetCurrentWindow,
    Clear/Display/Hide/Toggle/Delete windows, SetPenAttributes/Color/Location,
    DLY/DLC/RST). Tracks the six standard services; exposes each service's window
    text (`Window` / `service_text`).
  - Typed display model: `Color` (2-bit RGB + 8-colour mapping), `Opacity`,
    `EdgeType`, `PenSize`, `PenOffset`, `FontStyle`, `Justify`, `PrintDirection`,
    `ScrollDirection`, `WindowState`, `Cea608Mode`, `Cea608Channel` — all with the
    project `name()` + `Display` label convention.
  - Both decode entry points are panic-free on arbitrary / truncated / malformed
    byte streams.
  - Two runnable examples (`decode_cea608`, `decode_cea708`).

## 0.1.0 — 2026-06-20

### Added
- Initial release. DVB closed-caption carriage `cc_data()` per ETSI TS 101 154
  §B.5, Table B.9:
  - `CcData` — `process_cc_data_flag` + the caption triplet loop, with byte-exact
    symmetric `Parse`/`Serialize` (computed `cc_count`, reserved/marker bits, 5-bit
    `cc_count` overflow guard).
  - `CcTriplet` / `CcType` — `cc_valid`, `cc_type` (CEA-608 field 1/2, CEA-708
    DTVCC data/start), `cc_data_1/2`.
  - `cea608()` / `cea708()` triplet split by `cc_type`.
- Two runnable examples (`parse_cc_data`, `build_cc_data`); `no_std` + `alloc`.
