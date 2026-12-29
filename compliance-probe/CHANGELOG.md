# Changelog

All notable changes to `compliance-probe` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.14.0] - 2026-12-29
### Changed

- Dependencies: `metrics` 0.25 and `metrics-exporter-prometheus` 0.19. A host that installs its own `metrics` recorder needs `metrics` 0.25; metric names, labels and values are unchanged.
- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).

## [0.13.2] - 2026-12-19

### Changed
- Dependency/epoch bump only (follows media-doctor, media-plane, mpeg-ts, dvb-conformance, dvb-si); no functional change.

## [0.13.1] - 2026-12-17
### Changed

- `Probe::drain_byte_tap` drains `TsResync` losses after each tap chunk and reports them as `compliance_probe_resync_losses_total`, so a long-running probe no longer retains one allocation per sync loss (#4943).

### Documentation

- README and crate-root examples stream a capture in bounded chunks instead of reading it whole into memory.

## [0.13.0] - 2026-12-08
### Changed

- Technically breaking: `PcrLimits` is `#[non_exhaustive]`. Build it with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `PcrLimits::new` is crate-private; build `PcrLimits` with `for_profile(profile)` and `with_discontinuity_guard`/`with_ewma_alpha`.

## [0.12.1] - 2026-12-05

### Added

- `conformance::PcrLimits::for_profile` sizes the PCR discontinuity guard by `broadcast_core::Profile`; the smoothing factor stays 0.1 in every profile and both fields have typed setters (#4766).

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

## [0.12.0] - 2026-12-04
### Breaking

- Follows `scte35-splice`: the tracker's `max_open_events` is a `NonZeroUsize`, so a zero cannot evict every event (#4702, R6-7).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `structural::run_structural_checks` takes the SCTE-35 `TrackerLimits` as a third argument (#4583).
- `Probe::new` and `Probe::with_config` take the caller's `PcrLimits` (`discontinuity_guard`, `ewma_alpha`); `Default for Probe` and the fixed 10 s guard and 0.1 smoothing are gone (#4394).
- `run_structural_checks(ts, max_findings)` takes the finding cap of `media-doctor`'s `Report`; findings past it are still counted in `compliance_probe_structural_findings_total` (#4357).
- `Probe::new(max_tracked_si_keys, pcr)` takes the bound for the conformance monitor's wire-keyed tables and the PCR limits; `Probe::default()` is gone (#4365).
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Probe::drain_byte_tap` takes its `epoch` as `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).

## [0.11.0] - 2026-11-22
### Breaking

- Builds against new caret epochs of workspace siblings (`broadcast-common` 13 -> 14, `dvb-conformance` 15 -> 16, `dvb-si` 15 -> 16, `media-doctor` 0.17 -> 0.18, `media-plane` 0.13 -> 0.14, `mpeg-ts` 0.9 -> 0.10, `scte35-splice` 7 -> 8, `timed-metadata` 0.11 -> 0.12). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each, and the `Trunk`/indicator/`splice_insert` types it takes are those versions' types.

### Tests

- **The PCR drift/jitter tracker's early-return guard, discontinuity boundary and jitter sign are pinned.** Only a first observation reached the repeat guard, and every other test either ran a 0 ppm stream or read drift only, so a repeated PCR at a later arrival, a new PCR at the same arrival, an exact duplicate, a 20 s PCR-side jump, the exact 10 s guard (exclusive) and `|interval - drift|` versus `interval + drift` were unpinned; each now has a test asserting the literal drift/jitter (audit 23 findings 117-119, #3425/#3426/#3427).
- **`Probe::with_config` and `Probe::indicator_counts` are pinned.** No test built a probe with caller thresholds, so a probe silently using the default TR 101 290 intervals would have shipped; and the only `indicator_counts` test compared against media-doctor on a one-packet fixture that raises no events, where an empty return compares equal. A 100 µs PAT interval now raises its indicator only through `with_config`, and a TEI-carrying stream pins the per-indicator map and its sum (audit 23 findings 120-121, #3428/#3429).

## [0.10.0] - 2026-11-17
### Changed
- `feed_ts_packet` exports the per-PID `compliance_probe_pcr_drift_ppm`/`_jitter_ppm` gauges only for PIDs a PMT has declared as its `PCR_PID`; a PCR on any other PID counts `compliance_probe_pcr_undeclared_pid_total` instead of creating a labelled series. The estimate itself is unchanged and still available through `conformance::PcrSample`.

### Fixed
- `Probe::drain_byte_tap` resets its byte re-aligner on `TapItem::Lagged`, so a partial packet buffered before a tap gap is discarded instead of being completed with post-gap bytes (a stitched packet reached the conformance monitor and fabricated TR 101 290 / PCR-drift readings).

## [0.9.0] - 2026-11-15
- `scte35-splice` 6 -> 7: `SpliceTime::pts_time` is a validated `broadcast_common::clock33::Clock33`, and `SpliceInsert` carries its flags and times in one `SpliceMode` (see that crate's changelog).


### Removed
- Removed the unused `metrics-exporter-prometheus` dev-dependency.

## [0.8.0] - 2026-11-14
### Changed
- SCTE-35 cue sanity is the shared `scte35-splice` engine (`splice_event`/`judge_splice_time`) and TR 101 290 accounting is `dvb-conformance`'s own, so `compliance_probe_*` metrics report the same figures `media-doctor` does for the same stream; `Probe::indicator_counts` exposes the counts. Metric names and labels are unchanged.

### Added
- `Scte35Sanity::Cancelled` and `Scte35Sanity::Encrypted` (the enum is `#[non_exhaustive]`), `metric_names::SCTE35_ENCRYPTED_TOTAL`, and a `"cancel"` value of the `kind` label on `compliance_probe_scte35_cues_total`.

### Fixed
- SCTE-35 `check_section`: a `splice_event_cancel_indicator = 1` message is `Scte35Sanity::Cancelled` and a component-mode `splice_insert` is judged by its component times (it was `Immediate` in both cases); `Immediate` now follows `splice_immediate_flag` or an absent `pts_time`.
- A well-formed encrypted `splice_info_section` is `Scte35Sanity::Encrypted` (new `compliance_probe_scte35_encrypted_total` counter), no longer counted malformed.

### Documentation
- `Probe::drain_byte_tap` documents that every packet of one tap chunk shares the chunk's arrival time.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12, `dvb-conformance` 13 -> 14, `media-doctor` 0.14 -> 0.15, `media-plane` 0.10 -> 0.11, `mpeg-ts` 0.7 -> 0.8, `scte35-splice` 5 -> 6, `timed-metadata` 0.9 -> 0.10.

## [0.7.0] - 2026-11-07
### Removed
- BREAKING: `Probe::feed_scte35_section` (an unused-`self` passthrough). Call `compliance_probe::scte35::check_section` directly (dedupe R2).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `dvb-conformance` 12 -> 13, `media-doctor` 0.13 -> 0.14, `media-plane` 0.9 -> 0.10, `mpeg-ts` 0.6 -> 0.7, `scte35-splice` 4 -> 5, `timed-metadata` 0.8 -> 0.9. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.6.0] - 2026-11-03

### Changed
- Builds against `dvb-conformance` 12.1, `media-doctor` 0.13 and `media-plane` 0.9 (were 12.0.1, 0.12 and 0.8); no functional change in this crate.

## [0.5.0] - 2026-11-01

### Changed (BREAKING: epoch)
- Builds against new caret epochs of workspace siblings (`timed-metadata` 0.7 -> 0.8, `media-plane` 0.7 -> 0.8, `media-doctor` 0.11 -> 0.12). A caret-epoch change is major-class for a 0.x crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` section 2), whatever its own API diff, so this release is a minor bump; consumers must resolve a single copy of each of those crates.

## [0.4.0] - 2026-10-17
### Documentation
- README rewritten to the workspace crate-README standard: what the crate does and does not do, a standards table (edition, scope, status), feature flags, a doctested quick start, the implemented API surface, design notes and related crates. Where the crate has a library target the crate-root docs are now `include_str!("../README.md")`, so docs.rs and crates.io show the same text.

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10, `dvb-conformance` 11 -> 12, `media-doctor` 0.10 -> 0.11, `media-plane` 0.6 -> 0.7, `mpeg-ts` 0.5 -> 0.6, `scte35-splice` 3 -> 4, `timed-metadata` 0.6 -> 0.7). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Changed
- Internal: the 27 MHz PCR constants / modular delta / `base * 300 + extension` arithmetic now come from `broadcast_common::clock33` (`PCR_HZ`, `PCR_WRAP_27MHZ`, `pcr_forward_distance`, `pcr_from_parts`, `pcr_split`) instead of a local copy; no behaviour change (#1206).

### Fixed

- PCR drift estimate: the inter-PCR delta used `u64::wrapping_sub(..) % (2^33*300)`, which is wrong whenever the PCR wraps (or steps backward) because 2^64 is not a multiple of the PCR modulus; the delta is now the true modular forward distance, so a steady PCR crossing the ~26.5 h wrap keeps ~0 ppm drift instead of being discarded as a discontinuity.

### Changed

- `PcrSample::pid` is `mpeg_ts::pid::Pid` (#1159); the `TsHeader::pid` type change is absorbed internally.

## [0.3.0] - 2026-10-13
### Changed

- PCR modulus derived from `clock33::WRAP_33BIT`; added `tests/clock33_guard.rs` lexical tripwire.

## [0.2.0] - 2026-10-05
### Fixed
- `scte35::check_section` now applies `pts_adjustment` (ANSI/SCTE 35 §9.6.1)
  to `pts_time` before judging future-vs-past. A cue passed through
  equipment that rebases splice times via `pts_adjustment` was previously
  judged on the raw, un-rebased `pts_time` (#1097, W-CP-1).
- The PCR drift tracker now resets a PID's baseline when the adaptation
  field's `discontinuity_indicator` is set, instead of measuring drift
  across a broadcaster-signalled discontinuity (e.g. an ad-insertion
  splice), which previously reported tens of millions of ppm of spurious
  drift for several seconds after every such splice (#1097, W-CP-2).
- The Trunk-cursor SCTE-35 path (`trunk_bridge::check_event`) now compares
  its already wrap-unrolled `target`/`now` 90 kHz values directly instead of
  reusing `scte35::judge` (which reduces modulo 2^33). On a long-running
  Trunk, a `target` more than ~13.3 hours ahead of `now` was previously
  folded back onto the 33-bit ring and misjudged `InPast` (#1097, W-CP-3).

## [0.1.0] - 2026-08-11

### Changed
- `scte35::judge`'s wrap-aware future-vs-past distance now delegates to
  `broadcast_common::clock33::wrapping_forward_distance` — the shared owner
  of this math (a duplication-audit consolidation with `timed-metadata`,
  `transmux`, `media-doctor`, each of which previously hand-rolled the same
  modular-distance formula). Identical computation, no behaviour change; no
  public API change (internal only).
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
- Repinned `tests/wasm_analyzer_equivalence.rs`, the module docs, `README.md`
  and `examples/fixture_report.rs` to the
  post-#956 `dvb-conformance` numbers on `fixtures/ts/m6-single.ts`:
  `Continuity_count_error` is now **876** (was 803) at every clock rate, and
  the demo-WASM-analyzer reading is now **911** (was 838). No change in this
  crate — `dvb-conformance` #956 fixed the monitor to require a repeated
  packet be byte-identical (bar PCR re-encoding) to count as a legal
  duplicate per ITU-T H.222.0 §2.4.3.3, so the 73 packets that only repeated
  the previous continuity counter without being byte-identical now correctly
  count as `Continuity_count_error`. The cross-tool delta stays exactly
  `[("Buffer_error", 35)]` — the demo WASM analyzer shares the same fix (both
  crates hold a plain path dependency on `dvb-conformance`, so there is no
  duplicated indicator logic to patch twice), so the divergence remains a
  single, understood cause: that analyzer's PCR-anchored clock degenerating
  on a PCR-less fixture, not a second bug.

### Added

Initial implementation (issue #930, `docs/history/IDEAS-2026-07.md` item #4). Not yet
published — no `compliance-probe` version exists on crates.io and no
`compliance-probe-v*` tag exists.

- `Probe::feed_ts_packet` — drives `dvb_conformance::ConformanceMonitor` over
  a live TS packet stream, recording every TR 101 290 indicator event
  through the `metrics` facade (`compliance_probe_tr101290_events_total`,
  `compliance_probe_tr101290_in_sync`).
- `conformance::PcrTracker` (internal) / `compliance_probe_pcr_drift_ppm` +
  `compliance_probe_pcr_jitter_ppm` — a per-PID software-clock estimate of
  PCR interval-error, explicitly distinct from TR 101 290's unimplementable
  `PCR_accuracy_error` (2.4).
- `scte35::check_section` / `Probe::feed_scte35_section` — SCTE-35
  `splice_insert` sanity: well-formedness, cue arrival by kind, and
  wrap-aware future-vs-past `pts_time` judgement
  (`Scte35Sanity`/`compliance_probe_scte35_*` metrics).
- `structural::run_structural_checks` — thin passthrough to `media-doctor`'s
  `Diagnostic` harness, recording `compliance_probe_structural_findings_total`.
- `trunk_bridge` (`std` only) — `Probe::drain_byte_tap` over a
  `media_plane::ByteTap` (the wire-level attachment point TR 101 290 needs)
  and `Probe::drain_event_cursor` over a `media_plane::EventCursor` (the
  Trunk-cursor attachment point for already-demuxed SCTE-35 cues), each
  costing exactly one bounded, non-blocking observer.
- `dashboards/compliance-probe.json` — a Grafana dashboard covering every
  metric this crate exports, including a panel documenting what is
  deliberately not monitored, and a priority-1 TR 101 290 alert rule. The
  PCR rate-estimate row is titled and annotated so it cannot be misread as
  TR 101 290 indicator 2.4 (which is not measured at all).
- `tests/wasm_analyzer_equivalence.rs` — cross-tool equivalence against the
  `demo/` WASM analyzer over `fixtures/ts/m6-single.ts`, pinning **both**
  readings (911 under that analyzer's clock, 876 under a realistic arrival
  clock) and proving the entire difference is the clock model, not indicator
  logic: both tools use the identical default `dvb_conformance::Config`, the
  fixture carries no PCR (so the analyzer's PCR-anchored clock degenerates to
  1 ns/packet ≈ 1.5 Tbit/s), and every one of the 35 extra events is
  T-STD `Buffer_error` (3.3). Also asserts `Continuity_count_error` is
  clock-independent at 876 across every rate from frozen to 2 ms/packet, so
  the two tools stay mutually checkable.

### Documented gaps (not defects — read before filing one)
- `PcrAccuracyError` (TR 101 290 2.4) is never emitted by `dvb-conformance`
  and this crate adds no replacement for it.
- SCTE-35 malformed-section detection is wire-path-only; the Trunk-cursor
  path structurally cannot observe it (the event was already parsed
  upstream before being published).
- `structural::run_structural_checks` is whole-buffer-shaped, not
  incremental — see that module's docs for cadence caveats.
- **The caller-supplied arrival clock is an input to the result**, not
  bookkeeping: `Buffer_error`/`Empty_buffer_error`/`Data_delay_error` are
  statements about arrival timing and are only as trustworthy as that clock.
  See the equivalence test above for a measured 911-vs-876 instance.
