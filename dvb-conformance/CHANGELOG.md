# Changelog

## [Unreleased]

## [17.5.0] - 2026-12-29
### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Documented: test comments, doc comments and release notes state the rules of ITU-T H.222.0 and the other cited standards in our own words with the clause cited, instead of quoting them word for word (#5294).

## [17.4.0] - 2026-12-19

### Changed
- Dependency/epoch bump only (follows broadcast-bitstream, mpeg-pes, mpeg-ts, dvb-si); no functional change.

## [17.3.0] - 2026-12-17
### Fixed

- Indicator 2.3b fires on a backward PCR step of any size without `discontinuity_indicator` (#4902); `rules::pcr_discontinuity` returns `Backward` for it instead of `WithinRange` when the step is 100 ms or less.


### Added

- `tstd_model`: a sans-IO H.222.0 §2.4.2 model of Bsys, the audio Bn and the video MBn/EBn (#4532). Each access unit is removed from EBn or Bn at its own decoding time by `Tstd::advance_to`, so bytes that arrive late are an underflow at `tdn(j)`, with the missing byte count. MBn leaks into EBn at Rbxn by the leak method (MPEG-2, H.264, H.265, H.266) with PES header bytes discarded; Bn sizes follow §2.4.2.4 and, for DVB AC-3/Enhanced AC-3 and DTS, ETSI TS 101 154 §4.1.6.11; the one-second MBn empty rule and the 1/10/60 s data-delay limits are checked. Codec level tables are the caller's `LevelValues`; anything the model cannot size is a typed `Event::Unmodelled`, never a guess.
- `ConformanceMonitor` drives that model for one program when `Config::with_tstd_reporting` is set (`with_tstd_levels`, `with_tstd_program`): bytes are timed from the program's PCR by H.222.0 equations 2-4 and 2-5, PTS/DTS are carried onto that clock wrap-safely, audio PES packets are split into coded frames with `broadcast-bitstream`, and a continuity gap marks the access unit damaged. Overflow/underflow are emitted as 3.3 `Buffer_error`, MBn not emptied as 3.9 and data delay as 3.10, each with the typed finding in `ConformanceEvent::tstd`; every finding, including `Unmodelled`, is in `ConformanceMonitor::tstd_findings`. An unbounded (`PES_packet_length` 0) access unit is judged once the next PES packet fixes its size, and the packets held for PCR timing are bounded by `Config::with_tstd_max_held_packets` (`for_profile` presets), past which `Event::HoldLimit` is reported. With reporting off the indicator stream is unchanged. MPEG-2 video is reported unmodelled because the monitor does not parse `vbv_buffer_size` from the sequence header, so 3.9 cannot fire through the monitor; H.264/H.265/H.266 streams are sized from the caller's one level table at the level maximum, since neither the stream's level nor its HRD `cpb_size` is read. The DVB AC-3/E-AC-3 and DTS Bn sizes are TS 101 154's recommended values. New dependency: `broadcast-bitstream` (its `aac` feature is enabled only because `frame.rs` does not build without it).

### Changed

- `ConformanceMonitor::feed` skips presence and EIT P/F sweeps until an armed timer can expire and parses/CRC-validates each PAT, PMT and SI section once instead of up to four times; indicator events and timings are unchanged. On a 300-sub-table EIT load the measured median feed time fell 95.0% (66.3 ms to 3.33 ms on `france2.ts`) and 75.7% (266 ms to 64.6 ms on the SI-heavy France TNT capture).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

## [17.2.0] - 2026-12-08
### Changed

- Technically breaking: `Config::new` is crate-private; build a `Config` with `Config::for_profile(profile)` and its `with_*` setters. `Config` is `Copy`.

## [17.1.0] - 2026-12-05

### Added

- `Config::for_profile` and `ConformanceMonitor::for_profile` size the tracked-SI-key cap by `broadcast_core::Profile` (Headend: the production 1024 keys); every TR 101 290 timing keeps the specification's value, and a typed `with_*` setter replaces any field (#4766).
- `rules::pcr_discontinuity_with_limit` judges TR 101 290 indicator 2.3b against a caller-supplied limit, keeping sub-millisecond precision and saturating instead of overflowing on a huge one.

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

### Fixed

- `ConformanceMonitor` now judges continuity counters, PCR discontinuities and the sync byte through `dvb_conformance::rules`, the same functions the file analyser uses. An adaptation-only packet no longer replaces the last payload-bearing packet, so a legal duplicate followed by the same payload packet is judged identically by both callers (#4784).

## [17.0.0] - 2026-12-04
### Breaking

- `Config::new(max_tracked_si_keys)` and `ConformanceMonitor::new(max_tracked_si_keys)` take the caller's bound (a `NonZeroUsize`); `Config::default()`, `ConformanceMonitor::default()` and the unlimited default are gone (#4365).
- `rules::pcr_discontinuity_exceeds` (added and removed within this release) is not part of the API; the monitor and every other caller use `mpeg_ts::pcr::pcr_step_exceeds` (#4541).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.

### Added

- `Config::max_tracked_si_keys`, a required `NonZeroUsize` with no default, caps the SI minimum-gap timers (oldest evicted) and the EIT P/F sub-tables paired for 3.6.c; the fixed 1024 EIT constant is gone (#4365).
- `rules`: the per-indicator rule trackers of ETSI TR 101 290 v1.4.1 Tables 5.0a and 5.0b, so one function owns each clause for the monitor and for callers that already hold the structured field: `sync_byte_error` (1.2), `ContinuityCounterTracker` with `CcObservation` and `CcVerdict` (1.4), `PcrDiscontinuity` with `pcr_discontinuity` (2.3b) and `PtsRepetitionTracker` with `PtsBaseline` and `DecodeStamp` (2.5), and the constants `SYNC_BYTE`, `PTS_WRAP`, `PCR_DISCONTINUITY_LIMIT` and `PTS_REPETITION_LIMIT`. `ts-fix` calls these directly instead of keeping its own copies (#4239, #4278).
- `repetition`: `RepetitionTable` (`#[non_exhaustive]`, `RepetitionTable::STANDARD`) with the section repetition intervals of ETSI TR 101 211 §4.4 and TR 101 290 v1.4.1 Table 5.0c, and the constants `MINIMUM`, `NIT_ACTUAL`, `SDT_ACTUAL`, `EIT_PF_ACTUAL`, `TDT`, `TOT` and `OTHER_TABLES`, for the monitor and for `dvb-si`'s section scheduler (#4239, #4278).

### Changed

- Version-only lockstep patch with `dvb-bbframe` 16.0.1; no change in this crate.

- The PAT interval default's citation names ETSI TS 101 154 V2.10.1 clause 4.1.7; no behaviour change (#4548).
- indicator 2.5 reads the PES header through `mpeg-pes` (`PesPacket::announces_pts`) instead of a local copy of the stream_id list and flag offsets; new dependency on `mpeg-pes` (#4398).

### Tests

- `tests/it/real_faults.rs` proves each indicator on a real faulty stream (a TSDuck-suite or off-air recording) or on a clean real capture with one documented fault injected, and asserts agreement with `tsp -P continuity` and `tsanalyze` where TSDuck reports the same fault. Seven indicators with no such stream are listed in the test as hand-built only, and the README gains a "Proved on" column (#4566).

## [16.0.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `dvb-si` 15 -> 16, `mpeg-ts` 0.9 -> 0.10). A caret-epoch change is major-class under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever this crate's own API diff, so this release is a lockstep major; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Fixed
- Per-PID `TBn` `Empty_buffer_error` (TR 101 290 indicator 3.9) can fire: each PID's transport buffer now arms its empty-interval window at creation, rather than only at the first in-sync packet, when no per-PID buffer exists yet (#3483).

### Tests
- The per-PID TBn leak-rate estimator and `Data_delay_error` (3.10) are pinned: clean 1.5 and 15 Mbit/s CBR flows raise no T-STD event, a burst after a floor-rate warm-up raises exactly one latched 3.10, and data queued exactly 1.000 s after its first byte is clean (audit 23 finding 142, #3484).
- The TBn eligibility set is pinned: the burst recipe trips 3.10 on an ES PID and never on PAT, CAT, NIT, SDT/BAT, EIT, RST, TDT/TOT or the null PID (audit 23 finding 143, #3485).
- The empty-interval window is pinned at its exact deadline: a clean 3.5 s PAT run spans several windows, and `StdBuffer` does not report a first window that saw the buffer empty and does not verdict before the deadline (audit 23 finding 144, #3486).
- The drain clamp is pinned against a multi-year caller-clock gap on an occupied, over-capacity buffer, so `elapsed_us * leak_rate` can no longer overflow into a bogus occupancy (audit 23 finding 145, #3487).
- The TBsys strict limits are probed exactly: a 512-byte buffer is full but not overflowed, and TBsys data queued for 1.000 s is clean while 1.001 s trips 3.10 (audit 23 finding 146, #3488).
- CAT and NIT payloads are proven to feed TBsys: six same-instant packets on either PID raise one `Buffer_error` with the "TBsys overflow" detail (audit 23 finding 147, #3489).
- Wrong-table_id sections repeated every 200 ms no longer mask 1.3.a/1.5.a: the PAT and PMT presence timeouts are asserted to fire by the first packet past 500 ms from the anchor (audit 23 finding 148, #3490).
- A PAT is CRC-checked exactly once: a corrupted PAT raises one `CRC_error`, not one from the PAT path and another from the generic SI path, and a valid PAT raises nothing (audit 23 finding 149, #3491).
- A 7 s healthy stream on an epoch-based clock (plain and PCR-bearing, so the 5 s PID window is crossed) raises no 1.3.a, 1.5.a or 1.6 event, pinning the presence-timer refresh (audit 23 finding 150, #3492).
- A persistent PMT or referenced-PID absence is reported once: 20 further packets past the timeout raise exactly one 1.5.a and one 1.6 (audit 23 finding 151, #3493).
- Every strict timing limit is probed at exactly the limit (clean) and one tick past it (error): PAT/PMT 500 ms, PID 5 s, SI repetition 10 s, Unreferenced_PID 500 ms, PCR repetition 100 ms, PCR delta 2 700 000 ticks, PTS 700 ms, `_other` repetition 10 s and EIT P/F pairing 2 s (audit 23 finding 152, #3494).
- EIT P/F per-section absence (3.6.a) is pinned both ways: an alternating section 0/1 stream is clean, and a section '1' that vanishes while '0' continues is reported exactly once at 2.001 s, never blaming the surviving section (audit 23 finding 153, #3495).
- Every legal non-`_actual` table_id is proven clean: NIT stuffing, SDT_other, BAT, stuffing on the SDT/EIT PIDs, TOT and stuffing on the TDT PID raise no `*_error` (audit 23 finding 154, #3496).
- The reserved-for-future-use PID range (0x0002..=0x000F) is exempt from Unreferenced_PID, while 0x0020 just past it is flagged once (audit 23 finding 155, #3497).
- PCR silence on a PID that keeps sending is timed: exactly 100 ms without a PCR is clean, 110 ms trips 2.3a once, and a further packet does not repeat it (audit 23 finding 156, #3498).
- The PTS check's PES-header guards are pinned: payloads of 0..=7 bytes and one-byte-wrong start codes neither panic nor arm 2.5, while an exactly 8-byte header with `PTS_DTS_flags=0b10` does (audit 23 finding 157, #3499).
- The public label and event-text tables are asserted literally: every `Priority::name`, every `Indicator::clause`, the PCR discontinuity's 150 ms delta text, and the NIT_other/SDT_other table names with their own clauses (audit 23 finding 158, #3500).

## [15.1.0] - 2026-11-17
### Added
- `ConformanceMonitor::declares_pcr_pid`: whether a PID is the `PCR_PID` the latest PMT of a PAT-referenced program declares, so a consumer exporting per-PCR-PID series can restrict them to the PIDs the stream designates.

## [15.0.0] - 2026-11-15

### Changed
- Dependency/epoch bump only (follows broadcast-common, dvb-si, mpeg-ts); no functional change.

## [14.0.0] - 2026-11-14
### Changed
- Legal-duplicate TS packet detection now imports `mpeg_ts::ts_dup` instead of `broadcast_common::ts_dup` (#2466).

### Added
- `ConformanceMonitor::indicator_counts` with the `IndicatorCount` record, so a live monitor publishes exactly the accounting the monitor itself keeps.
- `ConformanceMonitor` now accumulates per-indicator event counts, exposed via `indicator_counts()`.

### Fixed
- A CRC-failed PAT, PMT, NIT, SDT, EIT or other SI section no longer changes monitor state: it no longer rebuilds the referenced PID sets (false PMT_error_2 / lost tracking) or refreshes the 3.2 repetition timers, min-gap trackers, `_other` trackers and EIT P/F pairing, so a permanently corrupt NIT now raises 3.2 and a bit-flipped service_id no longer creates a phantom EIT_PF_error.
- The `_other` repetition errors (3.1.b, 3.5.b, 3.6.b) are raised again on every later outage; the per-key once-per-lifetime latch is gone.
- 2.3b compares the PCR step with the limit at 27 MHz resolution, so a 100.5 ms step is flagged (it was floored to 100 ms).
- A legal duplicate packet (H.222.0 2.4.3.3) is no longer fed to section reassembly, which appended it to the section in progress and raised a false CRC_error.
- EIT_PF_actual section '0' or '1' vanishing while its partner keeps arriving is detected after the P/F interval (3.6.a, reported as `EitError`).
- 2.3a is raised when a PCR PID keeps sending packets but stops carrying a PCR, instead of only when the next PCR finally arrives.
- 2.3a is reported once per gap: after it fires for a silence the on-PCR-arm 2.3a stays latched until a fresh PCR on that PID resets it, so a later distinct outage (PCR recovered in between) raises a separate 2.3a.
- 2.5 skips PES packets whose `stream_id` has no optional header (program_stream_map, padding, private_stream_2, ECM, EMM, DSMCC, H.222.1 type E, program_stream_directory).
- The EIT P/F pairing map is bounded (1024 sub-tables).

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `dvb-si` 13 -> 14, `mpeg-ts` 0.7 -> 0.8.

## [13.0.0] - 2026-11-07
### Changed
- BREAKING: `serde` is no longer a default feature; enable `features = ["serde"]` (owner decision 2026-11-07).
- `Monitor::feed` delegates sync hysteresis, scrambling checks and PAT, PMT and SI section reassembly to private methods (internal, c3 t:S7).
- TS packet size and sync byte come from `mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE}` instead of a local copy (c6 C6-07).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `dvb-si` 12 -> 13, `mpeg-ts` 0.6 -> 0.7. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [12.1.0] - 2026-11-03

### Changed
- Builds against `dvb-si` 12.1 (was 12.0.1); no functional change in this crate.

## [12.0.1] - 2026-11-01

### Changed
- Lockstep release with `dvb-si` 12.0.1; no functional changes.

## [12.0.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `dvb-si` 11 -> 12, `mpeg-ts` 0.5 -> 0.6). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- Internal: the 27 MHz PCR constants / modular delta / `base * 300 + extension` arithmetic now come from `broadcast_common::clock33` (`PCR_HZ`, `PCR_WRAP_27MHZ`, `pcr_forward_distance`, `pcr_from_parts`, `pcr_split`) instead of a local copy; no behaviour change (#1206).

### Changed
- The per-PID continuity-counter state reuses its `last_packet` buffer instead
  of allocating a fresh `Vec` on every payload-bearing packet (~9% less time
  per packet on the 2.4 MB T2-MI fixture, release build; r11-O-CONF-1, #1096).

### Changed (BREAKING)

- **BREAKING (#1159):** `ConformanceEvent::pid` is `Option<mpeg_ts::pid::Pid>` instead of `Option<u16>` (serde output unchanged: `Pid` is transparent).

### Fixed

- TR 101 290 indicator 3.3 (`Buffer_error`): the T-STD `TBsys` model fed a
  whole reassembled PSI/SI section's byte length in one instant, at
  section-completion time, so any legally-paced section over 512 bytes
  (routine for SDT/NIT/EIT) raised a false `Buffer_error` regardless of how
  the bytes were actually spread across TS packets. `TBsys` is now fed per
  TS packet, as each packet's payload physically arrives (ISO/IEC 13818-1
  §2.4.2.3), so it drains correctly between packets instead of receiving
  the whole section at once (#1035).
- Indicator 3.3 (`Buffer_error`), second half of #1035: TBsys is now fed only
  by PSI (PAT, CAT, PMT, NIT — H.222.0 §2.4.2.1 "system information for the
  program being decoded"), not by DVB SI (SDT/BAT, EIT, RST, TDT/TOT), whose
  back-to-back packets overflowed it seven times in 20 s of a real conformant
  multiplex (france-tnt-uhf32, PCR-timed; PID 0x0012). The report is also
  latched per overflow episode (re-armed when TBsys drains empty) instead of
  one event per packet while the buffer stays full.

## [11.0.1] - 2026-10-11
### Changed
- Version bump with the lockstep (11.0.1); no functional changes in this crate.

## [11.0.0] - 2026-10-05

Lockstep minor alongside `dvb-si` 10.1.0; no source changes in this crate.

### Fixed
- TR 101 290 v1.4.1 Table 5.0a indicators 1.3.a (`PAT_error_2`) / 1.5.a
  (`PMT_error_2`): the presence timers were refreshed by any payload-bearing
  TS packet on PID 0x0000 / a `program_map_PID`, so a stream whose PAT/PMT
  sections never complete, fail CRC-32, or carry the wrong `table_id` — the
  exact condition a Priority-1 "service not decodable" indicator exists for —
  kept the timer fresh forever and never fired. The indicators read "Sections
  with table_id 0x00 (0x02) do not occur at least every 0,5 s", so the timers
  are now refreshed only by a completed, CRC-valid section of the monitored
  `table_id` (#1096).
- TR 101 290 v1.4.1 Table 5.0a 1.5.a / 5.0b 1.6 / 5.0c 3.4: the
  `pmt_trackings` and `es_trackings` sets only ever grew, so a PAT version
  that removes a programme kept firing false `PMT_error_2` on its old
  `program_map_PID`, and a PMT version that drops or moves an ES PID kept
  firing false `PID_error` — while the removed-but-still-transmitting PID was
  never classed `Unreferenced_PID` (3.4) because it still looked referenced.
  The referenced sets are now rebuilt from every new PAT/PMT version (lineup
  changes such as regional opt-outs are routine), stale entries are dropped
  — including the 1.6 absence tracking, so 3.4 can actually fire — and newly
  discovered references are anchored at their discovery time (#1096).
- TR 101 290 v1.4.1 Table 5.0c indicator 3.2 (`SI_min_gap_error`) (and the
  3.1.a/3.5.a/3.6.a/3.7/3.8 rows sharing that timer): the 25 ms minimum-gap
  key was `(pid, table_id, section_number)`, but ETSI TR 101 211 §4.4 — the
  clause Table 5.0c cites for this dimension — defines the interval per
  sub-table: same `pid` and `table_id` with the same or a different
  `section_number`. The wrong key produced false `SI_min_gap_error` on
  EIT P/F actual (0x4E) in a multi-service multiplex (every service has its
  own sub-table — `table_id_extension = service_id` — with a section 0, and
  muxers emit them back to back), and false negatives for one sub-table's
  sections 0/1/2 sent 1 ms apart. The key is now
  `(pid, table_id, table_id_extension)` (#1096).
- Callers whose monotonic clock does not start at zero — `elapsed()` since
  the UNIX epoch (the obvious choice for an ingest service), a PCR-derived
  clock, or a capture `Timestamp` without an epoch subtraction — got an
  immediate false `PAT_error_2` (1.3.a) on the first in-sync packet, plus
  `TBsys`/`TBn` empty-interval (3.9) and data-delay (3.10) artefacts, because
  every presence timer and T-STD window was based on `Duration::ZERO`. All
  timers and windows are now anchored to the first observed `t`, and a
  reference (program_map_PID or ES PID) that a new PAT/PMT version only just
  started to list is measured from its discovery (#1096).
- Indicator 1.4 (`Continuity_count_error`): `check_cc` re-parsed
  `discontinuity_indicator` from raw bytes (magic masks over `raw[3..6]`)
  although the caller had already decoded the adaptation field via
  `TsPacket::parse`, so the two decoders could disagree — and the raw path
  read past the end of a packet whose `adaptation_field_length` pointed
  beyond the truncated buffer. The discontinuity decision now comes from the
  single parsed adaptation field (ISO/IEC 13818-1 §2.4.3.4) (#1096).

## [10.0.1] - 2026-08-30
Lockstep patch alongside `dvb-si` 10.0.1; no source changes in this crate.

## [10.0.0] - 2026-08-11

### Changed
- `check_cc`'s legal-duplicate detection (the #956 fix below) now delegates
  to the new shared `broadcast_common::ts_dup` (`is_legal_duplicate_pair` /
  `check_duplicate`), replacing the local `canonical_packet_for_dup_check`.
  No behaviour change — same byte-identity-except-PCR comparison, same
  "two, and only two consecutive" `dup_used` state machine, verified by this
  crate's existing test suite passing unchanged. Consolidates what used to
  be three independently hand-rolled, disagreeing copies of ITU-T H.222.0
  §2.4.3.3 (`dvb-conformance`, `media-doctor`, `ts-fix`) into one.
  - **Correction to the #956 note below**: that note claimed `media-doctor`
    "already implemented the payload-comparison rule correctly" — it did
    not. `media-doctor`'s `CcAnomalyCheck` compared only the elementary-
    stream payload slice, which would have accepted a changed
    `splice_countdown` or OPCR as a legal duplicate, and never enforced the
    "two, and only two" cardinality rule at all (an unbounded run of
    byte-identical repeats was silently accepted). Both are fixed in
    `media-doctor`'s own CHANGELOG, delegating to the same shared function.
  - This crate's own property (2) (`adaptation_field_control` must be `01`
    or `11`) and property (3) ("two, and only two consecutive") were
    already correctly enforced before #956 — that fix addressed property
    (1) (byte-identity, PCR excepted) only. Confirmed by reading `check_cc`
    prior to this change: property (2) via the pre-existing
    `header.has_payload` gate (`AdaptationFieldControl::from_flags` maps
    `has_payload == true` to exactly AFC `01`/`11`), property (3) via the
    pre-existing `dup_used` flag emitting a second `Continuity_count_error`
    on a third consecutive repeat.

### Fixed
- **`Continuity_count_error` (1.4) under-reported legal duplicates** (issue
  #956). The check treated ANY packet repeating the previous
  `continuity_counter` on a PID as a legal duplicate — it never compared
  payload bytes. ISO/IEC 13818-1:2023 §2.4.3.3 makes a duplicate a copy of
  the original packet byte for byte, allowing only its PCR fields to carry
  a freshly encoded valid value, so a same-CC repeat is legal only when the
  original and the copy differ in nothing but a re-encoded PCR field. Any
  other same-CC repeat is a genuine continuity fault that was previously
  silent.
  - **Behaviour change**: a stream this monitor previously reported clean
    (zero indicator-1.4 events) may now report `Continuity_count_error` —
    correctly. This is not a false positive: the new events fire only on
    packets that repeat a CC with a payload that has genuinely changed. On
    the committed `m6-duplicate.ts` fixture, the fixed monitor now
    distinguishes 5 genuine legal duplicates (still silent) from 77 real
    same-CC/different-payload repeats (now flagged) that the old code
    silently absorbed into "duplicate". The `m6-single.ts` fixture carries
    the same pattern: its `Continuity_count_error` count under
    `ConformanceMonitor` rises from 803 to 876 (confirmed by running
    `compliance-probe`'s test suite against this fix). That crate's
    `tests/wasm_analyzer_equivalence.rs` pins the old 803/838 figures against
    a reference WASM analyzer that shares this same class of bug — it is now
    failing as expected and needs its pinned numbers (and the matching
    `838 events vs. 803` prose in `compliance-probe/src/lib.rs`'s module
    docs) updated when that crate picks up this fix; left untouched here as
    out of this crate's scope.
  - Per-PID memory cost increases by up to one TS packet's worth of bytes
    (`Vec<u8>`, ≤188 bytes) to retain the previous packet for the
    byte-identity comparison; this is bounded per distinct PID, not
    per-packet.
  - Brings this crate's rule in line with `media-doctor`'s
    `CcAnomalyCheck`, which already implemented the payload-comparison rule
    correctly (`media-doctor/src/diagnostics/cc_anomaly.rs`) — the two
    crates previously disagreed on the same stream.

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.

## [9.2.0] - 2026-08-05

### Added
- Five new TR 101 290 v1.4.1 Priority-3 indicators (#736):
  - `SiMinGapError` — 25 ms minimum-gap violation between sections of the same
    `(table_id, section_number)` on the same PID, shared by dimensions 3.1.a /
    3.2 / 3.5.a / 3.6.a / 3.7 / 3.8. Tracked per-`(table_id, section_number)`,
    not per `table_id`, to avoid false positives on dense multi-section tables.
  - `NitOtherError` (3.1.b) — NIT_other (0x41) sections with same
    `section_number` > 10 s apart on PID 0x0010
  - `SdtOtherError` (3.5.b) — SDT_other (0x46) sections with same
    `section_number` > 10 s apart on PID 0x0011
  - `EitOtherError` (3.6.b) — EIT P/F other (0x4F) sections with same
    `section_number` > 10 s apart on PID 0x0012
  - `EitPfError` (3.6.c) — EIT P/F sub-table missing one of its two sections;
    per-sub-table (`service_id, transport_stream_id, original_network_id`),
    not global
- `_other` repetition checks only fire after the sub-table's presence is
  established (observed at least twice), so streams that legitimately carry no
  `_other` table are never flagged.
- New `Config` fields: `si_min_gap` (default 25 ms), `si_other_interval`
  (default 10 s per ETSI TR 101 211 §4.4)

## [9.1.1] - 2026-07-30

### Fixed
- Floor `mpeg-ts` to `0.3.1`. The `^0.3` bucket also contains 0.3.0, which is
  built against `broadcast-common` 8, so a consumer could resolve two
  `broadcast-common` majors into one graph and hit trait-resolution errors
  pointing at this crate's internals (#858).

## [9.1.0] - 2026-07-30
### Added
- T-STD buffer model and four new indicators (#737):
  - `BufferError` (3.3): TBsys overflow detection; TBn overflow deferred
  - `EmptyBufferError` (3.9): TBn/TBsys empty-at-least-once-per-second
  - `DataDelayError` (3.10): data delay > 1 s through transport buffers
  - `PcrAccuracyError` (2.4): documented as not implemented (needs ±500 ns hardware timing)
- Partial ISO/IEC 13818-1 T-STD buffer model in `src/tstd.rs`:
  - Per-PID TBn (512 bytes) with dynamic leak-rate estimation
  - Global TBsys (512 bytes, 1 Mbit/s drain) fed at PSI section completion
  - Named constants with spec citations for all buffer sizes and rates
- TBsy overflow fires `BufferError` when a completed PSI section exceeds
  the 512-byte capacity with insufficient drain time

### Changed
- `Indicator` enum is now `#[non_exhaustive]` with 4 new variants
- Indicator-coverage documentation updated in README, private/specs-verified/dvb/dvb-conformance/tr_101_290.md,
  and lib.rs module doc

## [9.0.0] - 2026-07-27
### Changed (Breaking)
- Lockstep major bump alongside `broadcast-common` 9.0.0, whose `Encrypt::encrypt`
  now takes `&mut self` instead of `&self` (needed so a stateful implementor can
  own a running per-key IV counter — see `broadcast-common`'s own CHANGELOG for
  the full rationale and the migration note for external `impl Encrypt`s).
  `dvb-conformance` itself does not implement `Encrypt`/`Decrypt` and has no
  functional or public API change of its own in this release.

## [8.6.0] - 2026-07-22
### Added
- TR 101 290 v1.4.1 Table 5.0c Priority-3 indicators (#732): `NitError` (3.1),
  `UnreferencedPid` (3.4), `SdtError` (3.5), `EitError` (3.6), `RstError`
  (3.7), `TdtError` (3.8) — bad-`table_id` checks on PID 0x0010/0x0011/
  0x0012/0x0013/0x0014, plus the presence/absence dimension for NIT_actual/
  SDT_actual/EIT P/F actual/TDT sharing the existing 3.2 SI-repetition timer.
  New `PID_RST` (0x0013) well-known PID; new `Config::unreferenced_pid_period`
  (default 500 ms). `Indicator` gains 6 new `#[non_exhaustive]` variants —
  additive, no breaking change. See `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` for the full spec
  transcription and per-clause coverage mapping.

## [8.5.0] - 2026-07-21
### Changed
- Internal: consume renamed `mpeg-ts` 0.3 `mux::SectionPacketiser` (was
  `SectionPacketizer`) in the crate's own test helpers; widen the internal
  `mpeg-ts` dependency to `0.3` (issue #663). No public API change to
  `dvb-conformance`.

## [8.4.0] - 2026-07-03
### Changed
- Rust **edition 2024**; MSRV raised to **1.86**; format-argument modernisation. No functional or API change.

## [8.3.0] - 2026-07-03
### Changed
- Lockstep release with the DVB core crates; no functional changes to `dvb-conformance`.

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
- Lockstep major release; parity bump. Now depends on `mpeg-ts` transitively
  via `dvb-si` for TS framing. No API changes.

## [7.9.0] — 2026-06-22

### Changed

- Lockstep release; no functional changes to this crate.

## [7.8.0] — 2026-06-21

### Changed

- Lockstep release; no functional changes to this crate.

## [7.7.1] — 2026-06-21

### Changed
- Lockstep release; no functional changes to this crate.

## [7.7.0] — 2026-06-20

### Changed
- Lockstep release; no functional changes to this crate.

## [7.6.0] — 2026-06-20

### Changed
- Lockstep release; no functional changes to this crate.

## [7.5.0] — 2026-06-19

### Added
- `examples/`: `monitor_stream` (run the TR 101 290 monitor over a capture) and
  `priority_breakdown` (tally findings by measurement priority + indicator).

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
- Lockstep release; rebuilt against the dvb-* parser-hardening pass (#207). No
  functional changes.

## [7.0.0] — 2026-06-14

**BREAKING (MSRV 1.75 → 1.81).**

### Added
- **no_std + alloc support** (#63; HashMap→BTreeMap).

### Changed (breaking)
- MSRV **1.81**.

## [6.7.0] — 2026-06-14

### Added
- `Display` on `Priority` and `Indicator`, and `name()` on `Priority`, via
  `impl_spec_display!`; `label_coverage` drift-guard test (#204).

## [6.6.0] — 2026-06-14

Version-lockstep release with the workspace (dvb-t2mi L1-pre/L1-post signalling parser #54; dvb-si BIOP object-carousel layer #64; criterion benchmark suites #62). No changes to this crate.

## [6.5.0] — 2026-06-13

Version-lockstep release with the workspace (#47 T2 emission-time accessors; #50 SSU GroupInfoIndication + data_broadcast_id 0x000A selector; #53 S2Xv2 0x24 extension descriptor). No changes to this crate.

## [6.4.0] — 2026-06-13

Version-lockstep release with the workspace (#158 spec-table drift-guards + spec-fidelity audit; dvb-si PMT section/last-section fields; dvb-bbframe DVB-S2 BUFSTAT ISSY decode). No changes to this crate.

## [6.3.0] — 2026-06-13

Version-lockstep release with the workspace (new `dvb-scte35` crate; dvb-si `TsResync` byte-stream resync helper). No changes to this crate.

## [6.2.0] — 2026-06-13

### Added
- New crate `dvb-conformance`: ETSI TR 101 290 v1.4.1 transport-stream
  conformance monitor (#57).
- Priority-1 indicator set implemented: `TS_sync_loss` (1.1),
  `Sync_byte_error` (1.2), `PAT_error_2` (1.3.a),
  `Continuity_count_error` (1.4), `PMT_error_2` (1.5.a),
  `PID_error` (1.6).
- Priority-2 indicator set implemented: `Transport_error` (2.1),
  `CRC_error` (2.2), `PCR_repetition_error` (2.3a),
  `PCR_discontinuity_indicator_error` (2.3b), `PTS_error` (2.5),
  `CAT_error` (2.6).
- Indicator 2.4 (`PCR_accuracy_error`) is intentionally not implemented: the
  ±500 ns spec tolerance requires hardware arrival timestamps, which are not
  available under the caller-supplied-time model.
- Priority-3 indicator `SI_repetition_error` (3.2, maximum-interval dimension)
  implemented for NIT_actual (10 s), SDT_actual (2 s), EIT P/F actual (2 s),
  and TDT (30 s). Timers are lazily armed — checking starts only after the
  first section of each table is seen.
- The 25 ms minimum-gap dimension of indicator 3.2 is deferred: it needs
  per-`(table_id, section_number)` tracking to avoid false positives on dense
  multi-section tables.
- CRC checking generalised across all well-known SI/PSI PIDs (PAT, CAT, NIT,
  SDT/BAT, EIT, TDT/TOT) plus dynamically discovered PMT PIDs.
- Configurable PCR repetition, PCR discontinuity, and PTS repetition limits
  via new `Config` fields.
- Configurable SI repetition intervals (`si_nit_interval`, `si_sdt_interval`,
  `si_eit_pf_interval`, `si_tdt_interval`) via new `Config` fields.
- Caller-supplied-time model: `ConformanceMonitor::feed(packet, t)` takes a
  monotonic `Duration` timestamp per packet for all timeout checks.
- Configurable hysteresis and timeout parameters via `Config`.
