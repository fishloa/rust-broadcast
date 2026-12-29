# Changelog

All notable changes to `container-probe` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.3] - 2026-12-29
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.8.2] - 2026-12-19

### Changed
- Dependency/epoch bump only (follows broadcast-bitstream, mpeg-pes, mpeg-ts); no functional change.

## [0.8.1] - 2026-12-17
### Changed

- The unused `mpeg-ps` dev-dependency is gone; the PS drift guard pins `mpeg-pes::PACKET_START_CODE_PREFIX` instead (#4566).

### Documentation

- README example reads only the probe-budget prefix of the capture instead of the whole file.

## [0.8.0] - 2026-12-08

### Changed
- Now depends on `mpeg-ts` 0.12 (was 0.11), `mpeg-ps` 0.12 (was 0.11), `isobmff` 0.2 (was 0.1) and `broadcast-bitstream` 0.2 (was 0.1), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.7.0] - 2026-12-04
### Breaking

- `BRAND_LEN` is no longer re-exported from `isobmff`: import it from there.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `broadcast-bitstream` (features `aac` + `mpeg-audio`) is a second runtime
  dependency: the ADTS and MPEG audio header parsers are the workspace's one
  copy (`broadcast_bitstream::aac_asc::parse_adts_header` and
  `broadcast_bitstream::mpeg_audio::MpegAudioFrameHeader::parse`) instead of
  this crate's own. The chain walk, the scoring, the ID3v2 skip and the
  synthetic fixture builder stay. A probe that only needs a container verdict
  now links the parsers as well.

### Added

- `probe_within(data, budget, max_prefix)`: `probe_with_budget` that answers `Unknown` when `need_at_least` passes the caller's `max_prefix`, so a header (an ID3 size field) cannot make the documented read-more loop read hundreds of MiB. The README loop uses it (#4350).
- `BRAND_LEN`: the byte length of an ISO/IEC 14496-12 major brand, already the type of `Detail::Isobmff`'s `major_brand` field, is now public so callers can name it.

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).
- The drift guard pins the M2TS (192) and Reed-Solomon (204) strides to `mpeg_ts::resync` as well as the sync byte and 188-byte packet; the constants stay private because `mpeg-ts` would be a new runtime dependency (#4247).
- The four-character-code width is `broadcast_core::wire::FOURCC_LEN` (the crate-private copy is gone).

### Fixed

- MP3 frame length: the `padding_bit` is bit 1 of the header's third byte, not
  of the fourth (whose bit 1 is the low bit of `emphasis`). Sharing the
  workspace parser corrects it, so a frame whose `emphasis` is 2 or 3 no longer
  gains a spurious byte.

## [0.6.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `mpeg-ps` 0.9 -> 0.10, `mpeg-ts` 0.9 -> 0.10, `st377-1` 0.8 -> 0.9). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Fixed
- MP3 probing with a leading ID3v2 tag whose declared length ends exactly at the region boundary now reports `Insufficient` (the first frame has not been examined) instead of `Unknown`, so a streaming caller is told to read more (#3069).

### Tests
- FLV probe detail: `TypeFlags` audio/video bits, big-endian `DataOffset`, the header-length floor and reserved-bit rejection (#3067).
- MP3: ID3v2 syncsafe size across all four bytes plus the footer, and the frame-length / header-field boundaries (#3068, #3069).
- ADTS/Annex B: one-header and start-code boundaries, frame-length bounds, and the structural weak-chain need (#3070).
- The shared frame-chain walker's tie, truncation and boundary rules (#3071).
- EBML VINT widths, unknown-size elements, and the clipped-parent truncation rule (#3072).
- MPEG-PS: every pack-header marker bit is required (#3073).
- Per-format exact-length boundaries for ISOBMFF, RIFF, MXF, TS and the segment structure checks (#3074).
- The stable `PartitionKind` wire bytes and every `name()`/`Display` label (#3075).

## [0.5.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common, mpeg-ps, mpeg-ts, st377-1); no functional change.

## [0.4.0] - 2026-11-14
### Added
- The ISOBMFF prober and `segment::{media_fragment, progressive_movie}` recognise the compressed top-level boxes of ISO/IEC 14496-12:2026 §8.16: `!mov` counts as `moov` (progressive layout), `!mof` as `moof` (fragmented layout / media fragment), and either may be the first box. Nothing is inflated; an `otyp` after `ftyp`/`styp` is walked as an ordinary box (#1910).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.3.0] - 2026-11-07
### Changed
- Six probers (ASF, EBML, FLV, MPEG-PS, MXF, Ogg) share one `signature_gate` prologue (internal).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.2.1] - 2026-11-01
### Documentation
- Fixed documentation links/citations to resolve to existing paths (docs/tools hygiene).
### Added
- `segment::{ts_structure, media_fragment, progressive_movie}`: structural checks that a fetched HLS/DASH segment body is media (TS at any packet phase, ISO/IEC 14496-12 §8.8.4 `moof`+`mdat`, a `moov` without `moof`), moved out of `hls-runtime` so the HLS and DASH clients share one definition. Additive.

## [0.2.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `mpeg-ps` 0.5 -> 0.6, `mpeg-ts` 0.5 -> 0.6, `st377-1` 0.4 -> 0.5). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- A prefix too short for a literal magic that already contradicts it (`XY` for `OggS`, `FLV`, ASF GUID, MXF key, PS start code, EBML magic, `RIFF`..`WAVE`) is now `None` ("stop") for that prober instead of `Insufficient` ("read more"); a genuine truncated prefix of the same magic stays `Insufficient`. Consequence: eight zero bytes now ask for the TS lattice's structural need (1504) instead of the geometric floor (13) (audit r01-O6, #1076).
- The ADTS and MP3 chain walkers are one generic `chain::longest_chain` (r01-O5); the crate docs' allocation claim is now accurate and pinned by `tests/alloc_bound.rs` (r01-O7).

## [0.1.1] - 2026-10-05
### Fixed

- ADTS chain walker: a chain ending exactly at a frame boundary, or with only
  a partial next header visible at the buffer end, now reports `Insufficient`
  rather than `None`, mirroring the MP3 prober's identical branch (#1076).

## [0.1.0] - 2026-08-14

### Added

- **Core detection API** — `probe(&[u8]) -> Probe` and
  `probe_with_budget(&[u8], usize) -> Probe`, where `Probe` is either
  `Identified { format, confidence, detail }`, `Ambiguous { candidates }`,
  `Insufficient { need_at_least }`, or `Unknown`. One-shot over a caller-owned
  byte slice; no IO, no state.

  `need_at_least` is guaranteed to **exceed the bytes the probe examined**,
  which is `min(len, budget)` — not `len`. That distinction is load-bearing:
  `probe` never reads past `DEFAULT_BUDGET` however long the buffer, so a
  caller that only grows the buffer can stall. See the crate root's "The loop
  that terminates" for the loop that does not; `DEFAULT_BUDGET` is public so a
  caller can implement it.

  The guarantee is enforced centrally rather than trusted from each prober,
  after two probers shipped it wrong. Reporting `region.len() + 1` looks like
  strict progress but is not — `region.len()` saturates at the budget, so the
  answer froze at 65537 and any larger buffer got `need_at_least <= supplied`,
  a fixed point a conforming caller spins on forever. Reachable from a 12-byte
  attacker-chosen prefix.

  The answer is also required to **converge**, not merely to advance. Where a
  prober can name a structural need it reports that — the offset the element
  itself declares — and where none can be named the floor grows geometrically
  rather than by a fixed step. An arithmetic step satisfies "more than
  examined" and still crawls: at `+4` bytes a turn (Annex B) a caller needed
  65 536 reads to cross a 256 KiB file, and at `+188` (TS) 1 394. Terminating
  and usable are different properties, and only a bound on the number of reads
  distinguishes them.
- **Scored confidence model** — the `Confidence` tiers `CERTAIN` (240),
  `STRONG` (192), `STRUCTURAL` (160), `LATTICE_STRONG` (128), `LATTICE_WEAK`
  (96) and `HEURISTIC` (64). All probers always run; the highest score wins;
  two candidates within `TIE_THRESHOLD` (16) yield `Ambiguous`, never an
  arbitrary pick.

  Every adjacent pair of tiers is at least 32 apart — strictly more than
  `TIE_THRESHOLD` — so two candidates sitting on *different* tiers can never be
  reported as tied; only a genuine same-tier tie yields `Ambiguous`. That
  spacing is an invariant rather than an accident of the chosen numbers, and
  the `adjacent_tiers_are_further_apart_than_the_tie_threshold` unit test fails
  if a tier is later added or moved so that neighbours can collide.
- **Detected formats** — MPEG-2 TS (188/192/204/208-byte stride lattice),
  ISOBMFF (box-chain walk), Matroska and WebM (EBML magic + `DocType`), MXF
  (partition-pack key + BER length), MPEG-PS (pack header marker bits), FLV,
  WAV, Ogg, ASF (magic signatures), and the elementary streams ADTS AAC, MP3
  and Annex B H.264 (frame/NAL length chaining).
- **Cross-prober suppression** — a container matched at `LATTICE_STRONG` or
  above zeroes every elementary-stream candidate.
- **`Detail`** — prober-specific findings (TS stride/phase, ISOBMFF major brand
  + box count + `IsobmffLayout`, EBML DocType) so a caller need not re-derive
  them.
- **`IsobmffLayout`** (`Fragmented` / `Progressive` / `Unknown`) on
  `Detail::Isobmff` — the discriminator a consumer needs to choose between a
  fragmented demuxer (`moof` movie fragments) and a progressive one (`moov`
  sample tables). The box walk visits every top-level box anyway, so reporting
  what it saw costs nothing and spares the consumer re-walking the chain.

  `Progressive` is claimed **only** when the walk consumed the whole supplied
  buffer, unclipped by the probe budget. Every fragmented file *opens* with a
  `ftyp` + `moov` init segment and reaches its first `moof` later, so a
  truncated prefix of a fragmented file is indistinguishable in shape from a
  progressive one; anything short of a complete walk reports `Unknown` rather
  than guessing. `Fragmented` is definitive on sight, since only a fragmented
  file carries a `moof`.

  The major brand cannot substitute for this: `fixtures/mp4/cmaf/av_frag.mp4`
  is fragmented yet carries the `isom` brand, identical to every progressive
  fixture. A test pins that shared brand so the box walk is not later
  "optimised" into a brand lookup.
- **`no_std` + `alloc`** — the crate builds without default features; runtime
  dependency is `broadcast-common` only.
- **Tests** — real-fixture verdict tests for every format, a whole-repository
  corpus sweep asserting zero false positives and zero ambiguous results, a
  constant drift guard against `mpeg-ts`/`mpeg-ps`/`st377-1`, mutation proofs
  for the detection discriminators that guard a *verdict* (the chain
  thresholds, the `forbidden_zero_bit` check, the ISOBMFF `largesize` width
  decision, and the TS all-sync rejection), and a `fuzz/` target registered by
  the orchestrator. Not every internal guard is mutation-proven: the ran-out
  decision each prober makes is covered by the exhaustive prefix sweep instead.
