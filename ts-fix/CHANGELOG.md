# Changelog

## [Unreleased]

## [0.13.3] - 2026-12-29
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

### Fixed

- A closed output pipe (`ts-fix ... | head`) ends the tool quietly with success instead of panicking in `println!`, through `broadcast_common::cli_pipe::quiet_on_closed_pipe` (#5277).

## [0.13.2] - 2026-12-19
### Added

- `ForeignPtsRestamp` (plus `ForeignPtsBounds`, `ForeignPtsEvent`, `PtsRewrite`, `RelearnReason`, `UnrewritableReason` and the `TsFixBuilder::restamp_foreign_pts` op) re-authors subtitle/teletext/VBI/private-data PES PTS that run on an inserter's own clock back onto the programme PCR (#5083). It follows the PAT/PMT for each programme's `PCR_PID` and eligible PIDs, extrapolates the programme's PCR from its last two PCRs, locks `offset = PTS - PCR` once on an implausible PTS and rewrites that PES and every later one to `PTS - offset + lead` in place (marker bits preserved, DTS shifted with it). The lock holds while the rewritten PTS stays within `drift` of its target `PCR + lead` (so `drift` may be smaller than `lead`); `relearn_after` consecutive out-of-drift PES confirm a new offset (the median of their deltas) as `Relearned`, until then they are rewritten with the old offset. A PCR discontinuity/jump releases the lock (`Released`) and the next implausible PES locks again (`Locked`) on a PCR extrapolated at the rate carried across the break. `observe` is the non-mutating hot path (`Some(PtsRewrite)` only for a PES start on a locked PID, no allocation otherwise); `process` is `observe` + `apply`.

## [0.13.1] - 2026-12-17
### Added

- `TsFix::take_damage()` drains conformance findings. An over-cap PMT is reported once per programme and content on its PID as `MetadataUninterpreted` with the typed cap cause: the PMT is forwarded unchanged because it cannot be rebuilt in-cap.

### Fixed

- Honor and interpolate-restamp modes treat a backward PCR step of 100 ms or less without `discontinuity_indicator` as the 2.3b break it is (#4902): honor sets the indicator, restamp no longer adopts the step. Requires `mpeg-ts` 0.12.1, which carries the signed 2.3b predicate.

- `regen_psi` splits a PAT longer than one section at program boundaries and packetises every section, instead of dropping the PAT when the list passed 253 programs. A split PAT is emitted once per input PAT repetition, not once per packet; a damaged first packet no longer loses its repetition. A failed PAT build is reported and no longer consumes a version number.

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

## [0.13.0] - 2026-12-08

### Changed
- Dependency/epoch bump only (follows broadcast-common, dvb-conformance, dvb-si, mpeg-ts, scte35-splice); no functional change.

## [0.12.0] - 2026-12-04
### Breaking

- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- The `pes` and `discontinuity` modules (`pes::reconstruct_access_units`, `pes::AccessUnit`, `discontinuity::detect_pcr_discontinuities`, `discontinuity::PcrDiscontinuity`), `Error::UnalignedInput` and the `mpeg-pes` dependency: whole-capture APIs with no workspace consumer (#4406, #4496).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Changed

- `PcrDiscDetector` moved to `mpeg_ts::pcr`; ts-fix imports it and passes the TR 101 290 100 ms limit (#4541).
- `--keep-pids` accepts `0x` hexadecimal as well as decimal, through `Pid::from_str` (#4405).
- PCR-discontinuity detection keeps its own per-PID PCR memory (`mpeg_ts::pcr::PcrDiscDetector`) instead of running a whole `ConformanceMonitor` per packet (#4407, #4541).
- the CLI reads its input through `mpeg_ts::reader::PacketReader` instead of driving `TsResync` by hand (#4401).
- The adaptation-field `discontinuity_indicator` mask is `mpeg_ts::ts::AF_DISCONTINUITY` (now public) in `continuity` and `pcr_honor`, in place of two private copies (#4247).
- The `ts-fix` binary streams its input through `TsResync` and writes repaired packets as they are produced, so a multi-gigabyte capture no longer needs to fit in memory; its output, statistics and end-of-run line are unchanged.

## [0.11.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `dvb-conformance` 15 -> 16, `dvb-si` 15 -> 16, `mpeg-pes` 0.9 -> 0.10, `mpeg-ts` 0.9 -> 0.10, `scte35-splice` 7 -> 8). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Fixed

- **A PMT version change no longer carries the replaced PMT's PIDs into a service extract.** The keep-set rebuild treated every non-PSI PID as an EMM PID learned from the CAT, so the old elementary-stream, PCR and ECM PIDs stayed in the keep-set and a replaced stream leaked into the extracted service; the PMT's own PIDs are now tracked separately, so only the CAT-learned EMM PIDs survive the change.

### Tests

- **The service-extract keep-set is pinned from every side.** A clear (non-CA) service now proves it carries neither the CAT nor a CAT-advertised EMM PID, while a CA-signalling PMT keeps the CAT even with an empty CAT; no packet but the PAT may lead the output before the PAT is parsed; and a CAT version change is parsed (a new EMM PID is kept only after it) while a repeat is ignored (audit 23 findings 133-136, #3455/#3456/#3457/#3458).
- **PSI regeneration is pinned at the pointer_field, the flush chain and the unknown-`transport_stream_id` fallback.** A PMT discovered behind a non-zero `pointer_field` is now proven to be classified by its own `table_id`, a flushed PAT is proven to pass through every later op exactly once (three ops), and a program-less PAT with an unknown `transport_stream_id` is proven never to be emitted (audit 23 findings 137-139, #3459/#3460/#3453).
- **The null-packet mask, the inserted-null continuity counters, the interpolated duplicate PCR and the CLI resync diagnostic are pinned.** PIDs 0x00FF/0x01FF are no longer a plausible null packet, inserted nulls now assert the 0-15 wrap, an Interpolate restart from a duplicated PCR is asserted to extrapolate, and the "input resynchronised" line is asserted present only when bytes were dropped (audit 23 findings 130/132/140/141, #3452/#3454/#3461/#3462).

## [0.10.0] - 2026-11-15
### Dependencies
- `scte35-splice` 6 -> 7: `SpliceTime::pts_time` is a validated `broadcast_common::clock33::Clock33`, and `SpliceInsert` carries its flags and times in one `SpliceMode` (see that crate's changelog).

## [0.9.0] - 2026-11-14
### Changed
- Legal-duplicate TS packet detection now imports `mpeg_ts::ts_dup` instead of `broadcast_common::ts_dup` (#2466).
- Internal: the service-extract filter state is boxed (clippy `large_enum_variant` after `SectionReassembler` grew a continuity-counter field).

### Added
- `Error::InvalidPadRate` (the enum is `#[non_exhaustive]`) and `Stuffing::MAX_PACKETS_PER_INPUT`.

### Fixed
- Stuffing now runs before `restamp_pcr` and `honor_pcr_discontinuity` (it was last), so a PCR describes the byte position of the packet in the output instead of its position before nulls were inserted or dropped; `restamp_pcr(from_bitrate)` combined with `pad_to` or `drop_nulls` produced PCRs off by the stuffing ratio.
- `repair_continuity` keeps a legal duplicate of a repaired packet a duplicate (it carries the CC the original was given) instead of renumbering it into a second distinct packet.
- `repair_continuity` records the flagged packet's CC at a signalled discontinuity, so the following packet is checked against it (it was accepted with any CC).
- `Stuffing::pad_to` with a non-finite, below-1.0 or above-`Stuffing::MAX_PACKETS_PER_INPUT` rate fails `build()` with `Error::InvalidPadRate` instead of looping forever (`--pad-to inf`).
- `PidFilter::service` ignores PAT, PMT and CAT sections with `current_next_indicator = 0`.
- The CLI writes the trailing aligned packets of the input, and a capture shorter than five packets, instead of an empty file.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `dvb-conformance` 13 -> 14, `dvb-si` 13 -> 14, `mpeg-pes` 0.7 -> 0.8, `mpeg-ts` 0.7 -> 0.8.

## [0.8.0] - 2026-11-07
### Documentation
- README brought to the common section skeleton (what it does, standards, quick start, what is implemented, design notes, related crates, feature flags, MSRV and licence); the licence heading is spelled consistently (c6 C6-10).
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- Test/example code calls `broadcast_common` directly instead of a local one-line forwarder (dedupe R4).
- TS packet size and sync byte come from `mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE}` instead of a local copy (c6 C6-07).
- BREAKING: `Error::NoSyncByte { found }` is replaced by `InvalidSync(broadcast_common::error::InvalidSync)`.
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `dvb-conformance` 12 -> 13, `dvb-si` 12 -> 13, `mpeg-pes` 0.6 -> 0.7, `mpeg-ts` 0.6 -> 0.7. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.7.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `dvb-conformance` 11 -> 12, `dvb-si` 11 -> 12, `mpeg-pes` 0.5 -> 0.6, `mpeg-ts` 0.5 -> 0.6, `scte35-splice` 3 -> 4). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Fixed (audit 2026-10, `--regen-psi`)
- The original PAT is now reassembled across TS packets (`SectionReassembler`) before its `transport_stream_id` / `network_PID` hints are read. Previously only a single packet was parsed, so a multi-packet PAT yielded no hints and the regenerated PAT silently got `transport_stream_id` 0 and lost its `network_PID`.
- `transport_stream_id` is no longer invented in position: while PAT slots exist but the original has not parsed, no PAT is emitted in position; if it never parses, one PAT (tsid 0, documented) is emitted at end of stream, and only if programs were discovered. A program-less PAT with an unknown tsid is never emitted.
- A PMT that began but never reassembled/parsed is treated as a parse failure, not "no programs": the flush-time program-less PAT is no longer emitted in that case.
- Docs: `current_entries`/`rebuild_pat` no longer claim "Returns None if no programs" unconditionally.

### Fixed (#1288)
- `--regen-psi` after a filter that dropped every PMT (e.g. `--keep-pids 120,130 --regen-psi`) emitted no PAT at all. Two causes: (1) the regen op built no PAT when no PMT was seen; it now emits, at end of stream, a program-less PAT (ITU-T H.222.0 (08/2023) Table 2-30, PDF p. 76 (printed p. 54; verified on the rendered page): the program loop `N` is unconstrained, `network_PID` optional) carrying the original `transport_stream_id` and any `network_PID`, and never lists a PMT PID absent from the output; (2) `TsFix::finish` discarded the flush output of the *last* op in a multi-op pipeline, so any trailing `regen_psi` flush (also the late-PMT fallback PAT) was lost. **BREAKING (behavioural):** output of such pipelines now contains a PAT it previously lacked. Tests: `tests/psi_regen.rs` (`keep_pids_dropping_every_pmt_*`, `two_program_keep_*`).

### Fixed (adversarial review of signalling/captions)
- `PcrRestamp::Interpolate`: the extrapolation rate (used after a corrupt or frozen observation) was the *modular* forward distance from the PID's first anchor to its last observation divided by the packets between them, which aliases by a whole PCR wrap (~26.5 h) once a clean run outgrows one wrap; the anchor-to-observation span is now a running unwrapped total, so it holds for arbitrarily long runs. The in-crate test drives the op with a 1M-packet 99 ms-step run in one reused buffer and fails on the old code.
- **BREAKING (behavioural):** `pes::reconstruct_access_units` returns `Result<Vec<AccessUnit>, Error>` and reports a buffer that is not a multiple of 188 bytes as the new `Error::UnalignedInput { len }` instead of panicking (`assert_eq!`).

### Fixed
- `PcrRestamp::Interpolate` stopped adopting observed PCRs after a legal 33-bit PCR wrap: the forward distance was computed as `obs.wrapping_sub(last) % (2^33 * 300)`, which is garbage whenever `obs < last` (2^64 is not a multiple of the non-power-of-two PCR modulus), so every post-wrap observation was discarded and the output was extrapolated from the pre-wrap rate forever. The constant-rate `pcr_wrap` fixture passed only by coincidence; `tests/pcr_wrap_observed_after_wrap.rs` (post-wrap rate change) fails on the old code and passes now. Both distance computations use `broadcast_common::clock33::pcr_forward_distance` (#1206).

### Changed (BREAKING)

- **BREAKING (#1159):** `PidFilter::keep` takes `IntoIterator<Item = Pid>`; `reconstruct_access_units(ts, &[Pid])`, `AccessUnit::pid` and `PcrDiscontinuity::pid` are `Pid`; `AccessUnit` is now `#[non_exhaustive]` with a new `AccessUnit::new` constructor. CLI: `--keep-pids` now rejects a PID above `0x1FFF` (was silently accepted and never matched).

## [0.6.0] - 2026-10-05
### Fixed
- `--service` (service extract, `PidFilterOp`): the keep-set was built from the
  PMT's `pcr_pid` + `elementary_pid`s only, so every ECM PID (from the
  CA_descriptors in the PMT's program-info/ES-info loops, ISO/IEC 13818-1
  §2.6.16), the CAT (PID 0x0001) and its EMM PIDs were dropped — extracting a
  scrambled service produced an undecryptable output. CA PIDs, the CAT and the
  EMM PIDs it references are now kept, and the previously terminal `Resolved`
  state keeps re-observing PAT/PMT version changes, so a programme whose PMT
  PID moves or whose ES PIDs are added mid-stream is no longer silently
  truncated (#1101).
- Multi-op `finish`: each op's flush output is now fed forward through every
  later op's `process`, exactly as `push` chains packets. Previously only the
  last op drained the staging buffer, so `--regen-psi`'s fallback PAT (emitted
  from `PsiRegenOp::flush` when the input has no PAT slot) bypassed
  `repair_continuity` and `stuffing` — or, with a later op configured, was
  silently dropped from the output entirely (#1101).
- The `ts-fix` CLI no longer aborts the whole run on a capture that is not a
  clean, sync-perfect multiple of 188: it resynchronises the input byte stream
  with `mpeg_ts::resync::TsResync` (like `dvb-tools`) instead of slicing with
  `chunks(188)`, so a capture starting mid-packet, a single corrupted sync
  byte, or a 204-byte RS-coded capture (parity stripped) is now repaired with
  the resync counts reported on stderr, instead of failing with
  `missing TS sync byte` and writing no output. The `--regen-psi` help text
  and `regen_psi` docs also no longer claim the PAT is rebuilt "on flush" —
  it is replaced in-position (#1101).
- `--regen-psi` (`PsiRegenOp`): every regenerated PAT packet was built with a
  fresh `SectionPacketiser`, so `continuity_counter` restarted at 0 on every
  emission instead of incrementing across the PAT's repeat cycle; `PAT`
  `version_number` was hardcoded to 0 forever, even when the discovered
  program mapping changed; and the original PAT's `network_pid` entry
  (`program_number == 0`, ISO/IEC 13818-1 §2.4.4.3) — not derivable from any
  PMT — was silently dropped from the regenerated PAT. The packetiser is now
  reused across emissions, `version_number` bumps only when the mapping
  actually changes, and the `network_pid` entry is preserved from the
  original PAT when present (#1037).


## [0.5.0] - 2026-08-11

### Added
- Feature `cli` (on by default), gating the `ts-fix` binary and its `clap`
  dependency. `cargo install ts-fix` is unaffected; `--no-default-features`
  now yields a library with no `clap` in its tree.

### Changed
- The crate root has carried `#![cfg_attr(not(feature = "std"), no_std)]`
  since 0.1.0, but no build could satisfy it: `clap` was an unconditional
  dependency, so `--no-default-features` still dragged in `anstyle` and the
  std runtime. Gating `clap` behind the new `cli` feature makes the
  attribute reachable, and `ts-fix` is now built for `thumbv7em-none-eabi`
  by CI's `no_std` job. The library itself needed no source change — it uses
  no `std` path.
- `ops::continuity::ContinuityOp`'s legal-duplicate detection (ITU-T H.222.0
  §2.4.3.3) now delegates to the new shared
  `broadcast_common::ts_dup::is_legal_duplicate_pair`, replacing a
  hand-rolled FNV-1a-style hash (`payload_hash`) that independently
  implemented the same byte-identity-except-PCR rule already duplicated in
  `dvb-conformance` and `media-doctor`. `PidState` now stores the previous
  packet's raw bytes instead of a hash of them. No behaviour change: the
  old hash already covered the full packet minus the PCR field (header +
  adaptation-field body + payload), so it was already correct on this
  property — only the *mechanism* (hash vs. direct comparison) was
  duplicated, and a hash carries a theoretical (if astronomically remote)
  collision risk the direct comparison doesn't. Confirmed unchanged by this
  crate's full test suite, including the exact 5-legal-duplicate /
  0-remaining-error assertions on `fixtures/ts/m6-duplicate.ts` and
  `m6-single.ts`; added a new unit test
  (`splice_countdown_difference_is_not_a_legal_duplicate`) pinning the
  AF-body (non-PCR) byte-identity requirement this refactor preserves.
  `tests/cc_repair.rs`'s own hand-rolled `hash_payload_skip_pcr` (a fourth,
  simpler and less complete copy of the same rule, used only to establish
  ground truth in test assertions) is replaced by a direct call to the same
  shared function.
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
## [0.4.2] - 2026-07-30

### Fixed
- Floor `mpeg-ts` to `0.3.1`. The `^0.3` bucket also contains 0.3.0, which is
  built against `broadcast-common` 8, so a consumer could resolve two
  `broadcast-common` majors into one graph and hit trait-resolution errors
  pointing at this crate's internals (#858).

## [0.4.1] - 2026-07-30

### Added
- `tests/label_coverage.rs` + `tests/non_exhaustive_coverage.rs` drift guards
  (issue #806). No public API or behaviour change.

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

## [0.3.1] - 2026-07-21
### Changed
- Widen the internal `mpeg-ts` dependency to `0.3` (was `0.2`; issue #663).
  `ops::psi_regen::PsiRegenOp`'s internal PAT rebuild now calls the renamed
  `mpeg_ts::mux::SectionPacketiser`/`packetise` (was `SectionPacketizer`/
  `packetize`) — an internal identifier rename following `mpeg-ts` 0.3's
  British-spelling rename, no public API or behaviour change to `ts-fix`.

## [0.3.0] - 2026-07-04
### Added
- PCR-discontinuity detection + repair (#562):
  - `discontinuity::detect_pcr_discontinuities` + `PcrDiscontinuity` — scan a TS
    buffer for PCR jumps on every PCR-bearing PID, classified as **flagged**
    (`discontinuity_indicator == 1`, ISO/IEC 13818-1 §2.4.3.5 — a legal
    system-time-base change) or **unflagged** (ETSI TR 101 290 v1.4.1 §5.2.2
    Table 5.0b indicator 2.3b `PCR_discontinuity_indicator_error` — a genuine
    defect). The 2.3b threshold is reused verbatim from
    `dvb_conformance::ConformanceMonitor`, never re-derived.
  - `TsFixBuilder::honor_pcr_discontinuity()` — new **honor** repair mode: sets
    `discontinuity_indicator` on genuine, unflagged PCR breaks without
    rewriting any timestamp byte (only the AF flags bit changes). CLI flag
    `--honor-pcr-discontinuity`.
  - `restamp_pcr` (Interpolate mode) now classifies every observed forward
    jump against the same TR 101 290 2.3b threshold instead of a bare
    modulus-half heuristic: a genuine, unflagged break is never adopted as a
    "sane" observation, and the PID's anchor is permanently frozen onto its
    pre-break rate from that point on, so the restamped output stays on one
    continuous PCR timeline across (and past) the break. `FromBitrate` mode
    already shipped this guarantee for free.
  - New `dvb-conformance` dependency (path, workspace-pinned).

## [0.2.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [0.1.0] — 2026-07-01
### Added
- PES access-unit reconstruction (`pes::reconstruct_access_units` + `AccessUnit`):
  reassemble the PES access units on given PIDs from a TS buffer — framing only,
  no codec bitstream parsing — exposing per-AU PID / PTS / DTS + the reassembled
  PES bytes (via `mpeg-pes`). Gives future ops the AU boundaries they need
  (e.g. clean cut points). Adds `mpeg-pes` dependency.
- SCTE-35 cue preservation guarantee (tests): PID-filter keep-mode passes the
  splice PID + its `splice_info_section`s through byte-intact, and `restamp_pcr`
  leaves SCTE-35 sections untouched while it rewrites the PCR PID (the cue is
  preserved across remux). Shifting the splice PTS to match a restamped PCR is
  tracked separately (#417).

### Fixed
- `restamp_pcr` (Interpolate mode) now handles the 33-bit PCR base wrap: a legal
  wrap (where the raw 27 MHz value appears to decrease) is recognised via a
  modular forward-distance test on `2^33 × 300`, instead of being mistaken for a
  corrupt/non-monotonic observation and recomputed into a bogus discontinuity.
  Computed values wrap at the PCR boundary (ISO/IEC 13818-1 §2.4.3.5).

### Added
- `restamp_pcr(cfg: PcrRestamp)` builder method + `PcrRestamp` config enum with
  `interpolate()` and `from_bitrate(bps)` constructors — recompute PCR values
  on the PCR PID via mpeg-ts `OwnedTsPacket::set_pcr` (ISO/IEC 13818-1 §2.4.3.5).
- `TimingContext` in `ops::StreamModel` — forward-compat 27 MHz clock/anchor
  state, designed for reuse by PTS/DTS-wrap in v0.2.
- Engine canonical ordering now enforced in `TsFixBuilder::build()`:
  filter_pids → regen_psi → repair_continuity → restamp_pcr → stuffing.
- CLI flags `--restamp-pcr-interpolate` and `--restamp-pcr-bitrate <BPS>`.
- Fault-inject PCR restamp integration test (`tests/pcr_restamp.rs`).

### Changed
- **thinned onto mpeg-ts editors**: `continuity.rs` now writes the continuity
  counter via `OwnedTsPacket::set_continuity_counter` instead of raw nibble
  twiddling on `buf[3]`. `stuffing.rs` now builds null packets via
  `OwnedTsPacket::null_packet` instead of raw byte construction. No raw wire
  bytes remain in `ts-fix/src/ops/{continuity,stuffing}.rs`.
