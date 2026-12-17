# Changelog

All notable changes to `buffering-runtime` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `pacer::PcrPacer`: a sans-IO, integer-only sender pacer that releases TS packets at `anchor_wall + PCR elapsed`, drains stall backlogs on the original anchor, re-anchors on a PCR step beyond `pcr_step_max`, a target beyond `max_anchor_offset`, or a lag or lead past `behind_threshold` held for `offset_settle` (`ReanchorCause::PersistentOffset`; the streak restarts when the offset falls more than the deadband below its peak, so a lag that grows and then drains never triggers it), corrects drift once per `drift_rebase_interval` with a minimum-delay estimate: the largest PCR offset of a window of at least two PCR samples moves the anchor when it lies outside the `drift_rebase_tolerance` deadband (clamped at `Instant` zero), so stall bursts never move it, an early outlier moves it at most once before the next window restores it, and an early or late first PCR converges within one interval; a two-hour soak with ±30 ms jitter, stall bursts and ±100 ppm sender drift holds no PCR more than twice the jitter plus the tolerance after the first interval. It advances its anchor by whole microseconds so the 33-bit wrap and runs past 13.25 h stay continuous, reports the true lag even when the target would fall before `Instant` zero, and counts a re-anchored packet past `behind_threshold` in `PacerStats::behind`. `PacerConfig::validate` refuses a `drift_rebase_interval` plus `pcr_step_max` of half the PCR wrap or more. `PacerConfig::for_profile` carries the documented preset values, `PacerStats` exports the counters, and `examples/pace_ts_file.rs` drives a real capture on a simulated arrival clock (#5017).

## [0.7.0] - 2026-12-08
### Changed

- Technically breaking: `ControllerConfig::new` is removed. Build a `ControllerConfig` with `ControllerConfig::for_profile(profile)` and its `with_*` setters; `BufferController::new` and `ControllerConfig::validate` still refuse an unworkable configuration.

## [0.6.1] - 2026-12-05

### Added

- `JitterConfig`, `PolicyConfig` and `ControllerConfig` carry `for_profile(broadcast_core::Profile)` presets, with a typed `with_*` setter for every field of `JitterConfig` and `PolicyConfig` and for `ControllerConfig::{jitter, policy, starve_threshold, nodata_after, event_queue_cap, max_tracks}` (#4766, #4775).

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `input_log::Input::now` serialises as u64 microseconds under `serde` (it was a `Duration` `{secs,nanos}` map), and its accessor is `Input::now()`; no other public helper was added for the conversion.
- Technically breaking: A clock reading is a `broadcast_core::stage::Instant` backed by u64 nanoseconds, so `Instant::as_micros` saturates above about 1.8e16 microseconds and a CSV row with such a `now_us` value no longer round-trips byte for byte.
- Technically breaking: Every clock input and stored reading is `broadcast_core::stage::Instant`, not a `Duration` since the host's origin: `BufferController::{on_chunk, on_media, on_track_media, on_tick, on_hint}`, `DeliveryJitter::{on_chunk, stall_peak_at, snapshot_at}` and `Policy::follow`. `broadcast_core::stage::Instant::from_micros` converts a host microsecond reading; spans, targets and the C-ABI event records stay `Duration`. `input_log::Input` carries `now: Instant`, its accessor is `now()` (was `now_us()`), and the CSV keeps its microsecond `now_us` column (#4802).
- Technically breaking: `JitterConfig::DEFAULT` and `PolicyConfig::DEFAULT` are deleted: `JitterConfig::for_profile(Profile::Server)` and `PolicyConfig::for_profile(Profile::Server)` carry the same values (#4560, #4775).
- Technically breaking: The public constants `DEFAULT_TRACK_SILENCE_TIMEOUT` (3 s), `DEFAULT_TRACK_GRANULARITY` (`true`), `DEFAULT_GRANULARITY_HOLD` (30 s) and `DEFAULT_GRANULARITY_DECAY` (30 s) are deleted. `ControllerConfig::new` and a configuration file that omits those keys keep the same values, and `ControllerConfig::for_profile` states them on every profile (#4560, #4775).

## [0.6.0] - 2026-12-04
### Breaking

- The root re-exports of `broadcast_common::clock33::Clock27` (`buffering_runtime::Clock27` and `time::Clock27`) are deleted: import it from `broadcast_common::clock33`.
- The caps are the caller's (audit 25): `ControllerConfig::new` takes `event_queue_cap` and `max_tracks`, and a serialised configuration must state both (the serde defaults are gone). `Default` for `JitterConfig`, `PolicyConfig` and `ControllerConfig`, `ControllerConfig::DEFAULT`, `DEFAULT_EVENT_QUEUE_CAP`, `DEFAULT_MAX_TRACKS` and `MAX_TRACKS` are removed; `JitterConfig::DEFAULT` and `PolicyConfig::DEFAULT` stay as the owner-approved policy values a caller may pass. `InputLog::parse(text, fallback)` takes the configuration under any key a log does not state.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `US_PER_S` is removed; use `broadcast_common::units::MICROS_PER_SEC`, the workspace's one microseconds-per-second constant.

### Added

- `ControllerConfig::event_queue_cap` and `max_tracks` (with `ConfigField::EventQueue`/`MaxTracks`, and `event_queue_cap`/`max_tracks` input-log config rows): the event queue length and tracked-track count are the caller's; `DEFAULT_EVENT_QUEUE_CAP` and `DEFAULT_MAX_TRACKS` (16, as before) are what `ControllerConfig::DEFAULT` carries. A log without the rows replays under those defaults (#4395).

## [0.5.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Tests
- The label accessors (`State`/`Reason`/`Input`/`SampleOutcome`), `EventQueue::clear`, `MinWindow::is_empty` and the input-log error text arms are pinned by literal-value tests, so an empty or placeholder label, a no-op `clear` or a dropped field/error detail fails the suite (audit 22 finding 62).
- The jitter estimator's exact PDV sequence, its discontinuity and outlier boundaries, the minimum-window overflow count, the anchored stall memory, the forgetting histogram's weights/quantile/interval count and the per-track liveness and step rules are pinned by value tests, so an off-by-one comparison, a wrong weight or a dead track that stays live fails the suite (audit 22 finding 61).
- The config validators' boundaries (min window, bucket, quantile, sample cap, policy order, histogram range), the policy accessors, the controller's over-max/re-arm arithmetic, target reporting boundary and granularity floor, and the re-prime/starve hold rules are pinned by value tests, so an accepted invalid configuration, a constant accessor or a broken re-arm fails the suite (audit 22 finding 60).

## [0.4.0] - 2026-11-15
### Changed
- BREAKING: `time::duration_micros` (which rounded every span *up*) is split by what the span is, so a reading and a difference of two are truncated to the microsecond they are in and only a configured window still rounds up: `time::instant_micros` (a clock instant or a difference, floored, the `time::duration_sub` `ceil(a) - ceil(b)` replaced by a real `ceil`-free `duration_between`) and `time::window_micros` (a configured window, rounded up so a sub-microsecond setting is one microsecond, never a zero-length window). A logged "now" is now the microsecond it is in, so a replayed log no longer runs a microsecond in the future; the rule is documented once in the `time` module and the maximum a difference of two floorings can understate it is the new `time::MAX_DIFFERENCE_ERROR` (999 ns). `time::duration_sub` is gone (`duration_between` is the one difference). Node tags and the C-ABI record fields are unchanged plain integers; only their rounding moves (#2728).
- BREAKING: the public time surface is the workspace's shared types, not the crate's own: every span (config field, `on_chunk`/`on_media`/`on_track_media`/`on_tick`/`on_hint` argument, `Event`/`Stats`/`JitterEstimate`/`StallMemorySnapshot`/`Input` field, and the `Policy`/`MinWindow`/`DeliveryJitter` parameters) is `core::time::Duration`, and every playback (PTS) position is `broadcast_common::clock33::Clock27`, the validated 27 MHz clock value. The `Micros` and `Ticks27` newtypes are gone, and the `_us` / `_27mhz` suffixes went with them where the type already says it: `policy.initial_us` is `policy.initial`, `Event::StartPlaying::lead_us` is `lead`, `Pause::depth_us`/`resume_target_us` are `depth`/`resume_target`, `TargetChanged::old_us`/`new_us` are `old`/`new`, `OverMax::need_us`/`max_us` are `need`/`max`, `StallMemorySnapshot::peak_us`/`age_us` are `peak`/`age`, and `ControllerConfig::starve_threshold_us`/`nodata_after_us`/`track_silence_timeout_us`/`granularity_hold_us`/`granularity_decay_us` are `starve_threshold`/`nodata_after`/`track_silence_timeout`/`granularity_hold`/`granularity_decay` (the `jitter`/`policy` spans keep their names minus the suffix: `min_window`, `interval`, `outlier`, `bucket`, `hold`, `decay`, `discontinuity`, `min`, `initial`, `max`, `margin`, `max_step_down_per_s`, `reprime_floor`, `reprime_hold`). `Controller::target_us()` is `target()`, `Policy::target_us`/`start_us`/`resume_us`/`max_us` are `target`/`start`/`resume`/`max`, `JitterEstimate::{pdv_last_us,baseline_us,stall_peak_us,rfc3550_jitter_us}` are `{pdv_last,baseline,stall_peak,rfc3550_jitter}`, `DeliveryJitter::baseline_us`/`stall_peak_at(now)` take and return spans, and `InputLog::replay` returns `(Duration, Event)`. `pts90k_to_27mhz(pts)` is `pts90k_to_clock27(pts) -> Result<Clock27, ClockOutOfRange>`. Migration: build a span with `Duration::from_micros(n)` and a position with `Clock27::from_27mhz(ticks)?` (a reduced tick count is always on the clock), read a position back with `.ticks()`. New `time` module (`duration_micros`, `micros_as_duration`, `duration_add`, `duration_sub`, `duration_between`, re-exporting `Clock27`) for the boundary between a span and the whole microseconds the engine computes in. A sub-microsecond span rounds up to one microsecond, so a caller cannot set a zero-length window by accident. `Clock27` now serializes as its 27 MHz tick count (it carried no `Serialize` before).
- BREAKING: the input-log `config` row token for a span drops the unit suffix (`jitter.min_window`, `policy.initial`, `starve_threshold`, `policy.max_step_down_per_s`, ...). A log recorded with the old `_us` tokens still parses: `ConfigKey::from_name_or_legacy` accepts both, so an archived log replays unchanged.
- BREAKING: `EventRecord` is now `#[non_exhaustive]`; it is built by `Event::to_record` and field-assigned, never by an external struct literal (#2664).
- `Micros` and `Ticks27` (0.3.0, removed above) were `#[repr(transparent)]` newtypes over `u64` instead of type aliases, so a microsecond "now" and a 27 MHz media position could no longer be swapped at a call site (`on_chunk(now, bytes, pcr)`, `on_media(now, media_end)`). That distinction now comes from `Duration` vs `Clock27`. Migration: build with `Micros(n)`/`Ticks27(n)` (or `::new`/`From<u64>`), read with `.0`/`get()`, and compare/print against the same newtype (`target_us() == Micros(300_000)`). Still plain data (`#[repr(transparent)]`, `serde` transparent, one `u64` per field on the C ABI); `Micros` has `saturating_add`/`saturating_sub`, `+=`/`-=` and `Ord`, and `Display`/`FromStr` on both for the input-log text format.

## [0.3.0] - 2026-11-14
### Changed
- `Error` derives its `Display` from `thiserror` like the workspace's other error enums; the messages are unchanged, and the crate gains a `thiserror` dependency (c6 C6-14).

### Fixed
- A track registered while `Playing` (an audio switch, a PMT update) no longer turns off starvation detection: while playing the effective end is taken over the tracks that have delivered, and the registered-but-silent rule gates only a start or resume. A global delivery stall in that window used to let the renderer clock run past the data with no `Pause` (DESIGN 0.7f).
- PCR-less mode feeds the jitter estimator one track's own end series (the first track to deliver; another takes over with a fresh baseline only once it is unregistered or silent), not the minimum over tracks. With a second track joining more than `discontinuity_us` behind, every chunk read as a discontinuity, rebaselined and dropped the unregistered tracks, and the stream never started (DESIGN 0.7f).
- A restored stall memory keeps its exact age when the controller's first clock reading is smaller than that age (a host clock starting at 0 per session): the anchor was `now - age` clamped at 0, so the peak was held and decayed up to `age` too late.
- `BufferController::on_track_media` clamps a `now_us` earlier than the latest instant seen to that instant, as `on_hint` does. A stepped-back caller clock stamped a track's first delivery in the past, so the silence rule read the track as silent at once, excluded it from the minimum and let a start or resume go ahead on the other tracks alone.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.2.1] - 2026-11-08
### Added
- `input_log` module: record what a host fed a `BufferController` and replay it offline with one format and one implementation. `Input` (typed, `#[non_exhaustive]`, one variant per controller call) with `apply` (the single place a recorded input becomes a controller call), `write_row`/`parse_row` (symmetric, typed `InputLogError` carrying the row), and `InputLog` (`ControllerConfig` as one `config` row per field via `ConfigKey`, an optional stall-memory `seed` row, then the inputs) with `write`, `parse`, `parse_with_config` (logs recorded before `config` rows existed, such as the Apple TV goldens), `rebase`, `controller` and `replay`. `hint` rows carry the hint's `name()` token. New example `replay_input_log` replays a log from the command line.
### Tests
- `reregistered_track_start`: a track re-registered after `unregister_track` holds the start until it delivers, like a first registration; a tick between the unregister and the register releases the start (the documented rule). Goldens on the tf-1 tvOS logs of 2026-11-08: the field start came from a tick while audio was unregistered (lead 1.000 s); without the two churn rows the same log starts at +0.681 s with lead 0.688 s covered by audio; the passing log is unchanged (+1.734 s, lead 0.544 s). No behaviour change: the controller was correct for its inputs (DESIGN 0.7e).

## [0.2.0] - 2026-11-07
### Documented
- Start-fill cost of the granularity gate, measured (DESIGN 0.7d): on the Apple TV input logs (rai-3, rai-3 per-chunk, rai-3-stall, france-5; closed loop, tracks registered up front) the gate costs nothing at `initial_us` 500 ms and 1.8 s; the first frame is bound by the audio lead filling in one-PES lumps (lead 703 ms at the rai-3 start for a 500 ms fill) and by audio's first delivery arriving ~0.43-0.62 s after video's. A one-step gate would start 0.1-0.2 s earlier at 300 ms but stalls rai-3 and rai-3 per-chunk, so the two-step gate and its bound are unchanged. No behaviour change.

### Tests
- `start_gate_is_free_at_500ms_and_prevents_the_300ms_stall` (real logs at 300 ms / 500 ms / 1.8 s fill: exact start instants, zero pauses) and `gate_adds_no_start_delay_at_500ms_and_above` (closed-loop simulation, jittered and steady audio, registered and not). Mutation-proved: one learnt step stalls rai-3 at 300 ms, three delays france-5 by 119 ms at 500 ms, dropping the `start_us()` bound delays the simulation start by 100 ms.
### Removed
- BREAKING: The `WRAP_27MHZ` re-export; use `broadcast_common::clock33::PCR_WRAP_27MHZ` (c2 TH8).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.1.0] - 2026-10-18

Initial release. Sans-IO live-TS playout buffer controller for players that cannot change playback rate. The measurement half follows RFC 5481 / RFC 3550; the policy half (sizing, thresholds, stall memory) is **implementation-defined**: no standard specifies a de-jitter policy (owner-approved spec-posture departure).

### Added
- `DeliveryJitter`: RFC 5481 PDV over a sliding-minimum window (with a long-gap rule so a stall longer than the window is still measured), burst-aware per-interval maxima, a Q15 forgetting histogram (outlier split at 500 ms, the interval after a stall skipped once as burst aftermath), a stall max-hold (60 s hold + 60 s linear decay) and the RFC 3550 A.8 jitter `J` (integer form) for reporting.
- `Policy`: need = `max(k1 x baseline + margin, k2 x stall peak)`, asymmetric slew-limited follower, start and post-stall resume thresholds (`after_rebuffer` x1.25 of the stall depth); `max_us` is a hard cap on all of them.
- `BufferController`: Buffering / Playing / Starved state machine with explicit `StartPlaying` / `Pause` / `Resume` events, `Hint`s (`Reconnected`, `SourceEnded`, ...), PCR for the estimator only and a separate PTS-domain media position for the lead, PCR-less fallback, per-session `StallMemorySnapshot` (seed / snapshot / restore with aging; `StallMemorySnapshot::new` is the `const fn` FFI constructor). After a `PcrDiscontinuity` while playing the controller emits `Pause` then `Resume`, never a new `StartPlaying`.
- Per-track media ends: `on_track_media(now, track, end)`, `register_track(track)`, `unregister_track(track)`; the lead is measured against the minimum over the active tracks (a TS mux sends video ~1 s ahead and audio near real time). A track silent relative to the others for `track_silence_timeout_us` (default 3 s, validated non-zero) is excluded; a global delivery gap excludes nobody. A track registered before any media starts its silence clock at the first delivery on any track, so registration order and time do not change behaviour. `on_media` is track-0 (`DEFAULT_TRACK`) shorthand. `Event::Pause::track` and `Stats::limiting_track` name the starving track. New `tracks` module, `MAX_TRACKS`.
- Per-track delivery-granularity floor: each track remembers the largest media-end step between delivery instants (max-hold, `granularity_hold_us` / `granularity_decay_us`, 30 s + 30 s) and the target is kept at least `largest step + margin` (capped by `max_us`, slew-limited when falling). The delivery instant is the chunk boundary: all `on_track_media` calls for a track between two `on_chunk` calls are one delivery (a caller that never calls `on_chunk` gets calls under `COALESCE_US`, 1 ms, coalesced), so reporting per delivered chunk or per demuxed frame gives the same floor. Steps across a global data gap, faster-than-real-time catch-ups and forward jumps are ignored. Config: `track_granularity`, `with_track_granularity`, `with_granularity_memory_us`, `ConfigField::GranularityDecay`, `Policy::need_with_granularity_us`.
- Start/resume granularity gate: a `Buffering -> Playing` transition waits until every delivering track has shown two closed delivery steps, so the floor is already in the target; bounded by `policy.start_us()` for a slow or one-shot track, off with `track_granularity = false`.
- A starvation with data still arriving (`Reason::DataArriving`) is charged to the stall memory (the failed target), so repeated track-limited stalls ratchet the target and the resume bar even when the PDV is low; such a `Pause` is followed by a `TargetChanged`.
- Plain-data C-ABI surface: `ABI_VERSION` (2), stable `u32` codes, `#[repr(C)] EventRecord` (40 bytes, with `track` / `track_valid`), and `Default` configs as the single source of defaults (initial target 1.8 s, floor 300 ms, cap 3 s).
- Documented caller contract: report the first media end only from the join point (first video random-access point) and register every rendered track up front.
- Examples `replay_trace`, `live_loop` and `multi_track` (all run with no arguments); fuzz target `buffering_runtime`; synthetic generator and oracle tests; real-trace goldens against `docs/buffering-runtime/analysis/golden_oracle.py` (eight delivery traces) and Apple TV controller input-log goldens (private fixtures; they skip loudly where the private repository is not checked out).

### Fixed (found in integration soak before this release)
- A sparse-but-regular track (a video-only still-image slate: one picture every 2.29 s) is no longer charged the quantisation of its own cadence by the track silence rule. The silence clock was the arrival time of the latest delivery, so a registered track that never delivers (audio of a programme that switched to a video-only slate) was excluded only at the first delivery landing the silence timeout (3 s) after the first one, up to a whole step late: the real slate log resumed 6.876 s after the discontinuity, now 5.303 s (3 s after the first slate delivery). The clock now runs past the last delivery by at most the largest held delivery step (the time the next delivery is expected), so a global delivery gap still excludes nobody. The 0.7b start gate was not the cause (DESIGN 0.7d). A caller that knows the new timeline has no audio should `unregister_track` it at the discontinuity (the slate then resumes at its first delivery, 2.288 s).

### Tests (slate and baseline)
- `tests/slate_start.rs`: slate log golden (resume 5.303 s, was 6.876 s; mutation-proven), the unregistered-audio variant (2.288 s), a fixture-free synthetic of the same shape, and the rai-gulp 600 s clean baseline golden (one `StartPlaying` at 0.597 s, 0 pauses, final target 412 ms).

