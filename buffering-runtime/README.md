# buffering-runtime

Sans-IO playout buffer controller for live MPEG-TS players: it measures delivery jitter, remembers stalls, and tells the caller **when to start, pause and resume** and how deep the buffer has to be. The policy half is **implementation-defined** (no standard specifies it); the measurement half follows RFC 5481 and RFC 3550.

The [crate-root guide](https://docs.rs/buffering-runtime) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

[![crates.io](https://img.shields.io/crates/v/buffering-runtime.svg)](https://crates.io/crates/buffering-runtime)
[![docs.rs](https://docs.rs/buffering-runtime/badge.svg)](https://docs.rs/buffering-runtime)
![licence](https://img.shields.io/badge/licence-MIT%20OR%20Apache--2.0-blue)
![MSRV](https://img.shields.io/badge/MSRV-1.95-orange)

> Status: **0.6.0**. The policy half (sizing, start/resume thresholds, stall memory) is **implementation-defined**: no standard specifies a de-jitter policy, and the owner approved this spec-posture departure for the release. The default numbers come from eight real delivery traces plus Apple TV controller input logs (held in a private fixtures repository); the design and trace analysis are linked below.

## What it does / what it does not

It turns three inputs into decisions:

1. `on_chunk(arrival, bytes, pcr_27mhz)`: a chunk arrived, with its PCR if any (feeds the jitter estimator only). A chunk with several PCRs is one call for each, in order, at the same `arrival`; passing only the last makes a low bit rate stream that arrives in bursts look like a clock that jumps, and it may never start.
2. `on_media(now, media_end)`: the demuxer's media position, **in the playback (PTS) domain** (end of the last demuxed sample). It means *the end of the media playable on ALL rendered tracks*: a TS mux sends video ~1 s ahead of play time and audio near real time, so with audio and video rendered pass the **minimum** of their ends (judging the lead on video alone makes every audio buffer arrive after its play time). Or report each track with `on_track_media(now, track, media_end)` and let the controller take the minimum over the active tracks (`register_track(track)` announces a track before its first delivery; a track silent for `ControllerConfig::track_silence_timeout`, default 3 s, is excluded). `on_media` is shorthand for track 0 (`DEFAULT_TRACK`), so it joins the same minimum. A starvation `Pause` names the limiting track (`Event::Pause::track`, `Stats::limiting_track`).

   **Caller contract (join point).** The first media end the controller sees is its start origin (with several tracks, the earliest first report). Report the first end only from the **join point** (the first video random-access point) and never report an end for media before it: a caller that reports audio before the join point (normal in TS, audio is muxed ~1 s behind video) anchors the origin that much early, so start fires with that much less audio cushion past the join point. The controller cannot see RAPs; ends before the join point must be withheld by the caller (or zero-length first reports sent at the join point).
   **Delivery granularity.** A track that delivers in coarse bursts (MP2 audio in ~0.3 s steps while chunks arrive every 0.1 s with a low PDV) cannot be read from the PDV, so each track also keeps the largest step its end advanced between two delivery instants (max-hold, 30 s hold + 30 s decay, bounded memory) and the target is kept at least `largest step + margin` (still under `max`; `ControllerConfig::track_granularity`, `granularity_hold`, `granularity_decay`). The delivery instant is the chunk boundary: every `on_track_media` call for a track between two `on_chunk` calls is ONE delivery (step = end after the last call - end before the first), so reporting once per delivered chunk and once per demuxed sample give the same floor (a caller that never calls `on_chunk` gets calls under 1 ms apart coalesced). A step across a global data gap, a catch-up faster than real time (more than the arrival interval + `nodata_after`) or a forward jump is not granularity. A starvation with data still arriving (`Reason::DataArriving`) is also charged to the stall memory (the failed target), so repeated track-limited stalls ratchet the target and the resume bar even when the PDV is low (the `TargetChanged` follows the `Pause`). **Start gate.** A start (or resume) is also held until every delivering track has shown two delivery steps, so the floor is known before the lead is compared with the target; bounded by the start fill (`Policy::start()`) for a slow track, off with `track_granularity = false`. Register every track you will render (`register_track`) before the first delivery (at pipeline creation, before any media, is supported; the order of registrations does not matter, and a registered track that has not yet reported blocks the start for up to `track_silence_timeout` counted from the first delivery on any track; the caller may withhold audio ends until the video join point). Instant bulk delivery (two captures back to back) legitimately delays the first `StartPlaying` by the granularity gate (no behaviour change). At a 500 ms fill or more the gate costs no start time on the Apple TV logs (the start is bound by audio arriving in one-PES lumps); see DESIGN 0.7d. A track announced after `StartPlaying` joins behind the playback position and costs a `Pause`.
   **Sparse tracks and silent registered tracks.** A registered track that never delivers blocks a start/resume until it is silent for `track_silence_timeout` (3 s), measured on the delivery clock advanced by at most one learnt delivery step, so a source delivering one picture every 2.29 s (a video-only slate after a programme with audio) is released 3 s after its first delivery, not at the third. If the new timeline has no such track, call `unregister_track` at the discontinuity: the slate then resumes at its first delivery.
3. `on_tick(now, playback_27mhz)`: the renderer clock, also PTS-domain.

and emits `Event`s: `StartPlaying`, `Pause`, `Resume`, `TargetChanged`, `OverMax`, `Rebaselined`. The lead is `media_end - playback`; PCR is never used for it, because PCR runs ahead of PTS by the mux/decoder delay and would overstate what can play.

It does **not**: do any I/O, read a clock, spawn a thread, demux, depend on `transmux`/`mpeg-ts` (PCR arrives as an integer), control playback rate (the only way to rebuild a buffer is to pause), switch variants, or use floating point. It cannot make a lossy link lossless: the total frozen time over a session is conserved (about 1.4 s per delivery gap, whatever the target); a deeper start buffer only moves the first gap's cost from an unpredictable freeze to a predictable start delay.

**Guarantee.** `PolicyConfig::max` is a hard cap on the target and on every start/resume threshold: the controller never asks the caller to hold more than `max` of media (`OverMax` reports when the estimated need was clamped). The actual lead can exceed it if the source delivers faster than real time; size queues as `max` plus a burst allowance.

## PCR pacer (sender side)

`buffering_runtime::pacer::PcrPacer` is the sender-side companion to the playout controller; it and `RtpSendPacer` share the `pacer::clock` core (`PacerCore<C>`, `Pcr27`/`Rtp`). Call `observe(pcr, now)` once per TS packet; `Release::at()` is the `Instant` at which the host may send it, and `None` means "no PCR yet, send now". The target is `anchor_wall + (last_pcr - anchor_pcr) / 27 MHz`, with the 33-bit wrap handled by `broadcast_common::clock33`; non-PCR packets take the newest PCR's target. A stall backlog drains on the original anchor. The anchor moves on a flagged discontinuity, a PCR step beyond `pcr_step_max`, a target more than `max_anchor_offset` from `now` (so a source that hands over more than that span at once, such as a whole file, re-anchors), a lag or lead past `behind_threshold` that every PCR packet keeps for `offset_settle` (an unflagged step below the step limit; the streak restarts when the offset falls more than `drift_rebase_tolerance` below its peak, so a lag that grows and then drains does not re-anchor), and a drift correction. Over each `drift_rebase_interval` the pacer records the largest PCR offset `target - now`, the least-delayed arrival; at the first PCR packet after the interval, when the window held at least two PCR samples and that offset lies outside the `drift_rebase_tolerance` deadband, the anchor moves by it (clamped at `Instant` zero). Stall bursts never raise that offset, an early outlier moves the anchor at most once and the next window moves it back, and an early or late first PCR converges within one interval. The test suite's two-hour soak (a PCR every 40 ms, ±30 ms arrival jitter, a 300-500 ms stall and burst every 3-5 s, the sender clock at +100 ppm for one hour and -100 ppm for the next, a 200 ms late first PCR, default preset) checks that after the first interval no PCR is held more than twice the jitter plus the tolerance, each corrected anchor stays within the jitter plus the tolerance of the sender timeline, and nothing re-anchors. When several events apply to one packet the order is `Reanchored`, `DriftRebased`, `Behind`, `Anchored`; the counters still record each. On PCR packets the anchor also advances by whole microseconds of PCR time, which leaves every target unchanged and keeps the signed PCR distance from flipping on long runs. `PacerStats::behind` counts packets more than `behind_threshold` late, re-anchored ones included. No I/O, no clock read, no numbers chosen by the library: start from `PacerConfig::for_profile` and replace values with its `with_*` setters.

The 1 s PCR step limit is ten times the 100 ms maximum PCR repetition of ISO/IEC 13818-1 §2.7.2 (`private/specs-verified/mpeg/mpeg-ts/tables/h222_0/pcr.md`); the other preset values are sender-side policy. `examples/pace_ts_file.rs` drives a TS file through the pacer on a simulated arrival clock, and the integration suite feeds every PCR of `fixtures/ts/aac-5-1-640k.ts` through it (48 PCRs, 3.008 s span).

## RTP send pacer

`buffering_runtime::pacer::RtpSendPacer` (issue #5019) is the same pacing core as `PcrPacer`, on a 32-bit RTP timestamp (`Rtp<HZ>`, `broadcast_common::modular` wrap) at the caller's clock rate. `push_frame(packets, send_ts, now)` queues one access unit; `peek(now)`, `take_released()` and `poll(now)` release one packet; `next_deadline()` is the next instant to wake.

- **Send clock.** Pass the frame's decode timestamp (DTS) rescaled to the RTP clock, which is monotone by definition; never the RTP timestamp, which is the presentation time and steps back on every reordered (B) frame. A reading behind the previous one by more than the core's step limit is a source restart and goes to the core as a step, which re-anchors once (`ReanchorCause::RtpStep`); at or below the limit it is refused with `RtpSendError::SendClockWentBack`, a repeated reading with `RtpSendError::DuplicateSendTs`, and nothing is queued. `on_discontinuity()` resets the core, the send clock and the interval.
- **Interval.** A frame's interval is its send clock delta to the next frame. Until the next frame arrives the previous delta stands in for it, or the preset's 40 ms `initial_interval` for the first frame; a step beyond the step limit never changes it.
- **Window.** A frame spans its nominal window `spread x interval` from its due time. Its unsent packets are spread when its first packet leaves (on the previous delta) and again when its successor arrives (on the exact delta): evenly from the later of the arrival and their place on the exact line `[start, due + spread x delta]` to the line's end. Sent packets never move, and since the new line starts on or above the exact one and ends on it, no packet leaves early; a live variable frame rate, a dropped frame or a first frame above 25 fps bursts part of one frame at most, never a whole frame. `on_discontinuity()` locks the newest frame's span: it keeps the interval it arrived with and no later frame re-spreads it.
- **Never early.** A frame starts at the latest of its due time, its arrival and the previous frame's last due time, and is spread over what remains of its window (`due + spread x interval - start`, clamped at zero), so it ends where it would have ended; nothing left means release at once. Frames and packets never reorder and no packet leaves before its due time: ten frames pushed at once leave on their own schedule.
- **Hold and limits.** `max_hold` is absolute: no packet of a frame is due after the frame's start + `max_hold`, a re-spread included; a spread that would run past it is compressed into it rather than burst at it. A frame over `max_burst_packets` is spread like any other and reported as `RtpPacingEvent::Overflow`; an empty frame is refused with `RtpSendError::EmptyFrame`; `RtpPacingEvent::Late` needs a lag above `late_threshold`, which `RtpSendPacer::new` requires to exceed the core's `drift_rebase_tolerance` (`ConfigField::RtpLateThreshold` otherwise): the clock drift is corrected only beyond that deadband, so a lag within it is normal, and late means late beyond what the correction tolerates. `RtpSpreadConfig::for_profile` carries the documented preset (`SPREAD_FRACTION` 1/1, `MAX_HOLD` 100 ms, `MAX_BURST_PACKETS` 1024, `LATE_THRESHOLD` 25 ms, `INITIAL_INTERVAL` 40 ms) and `with_*` setters; the core policy is `PacerConfig::for_rtp_profile`, the `for_profile` numbers with the drift-correction window shortened to `RTP_DRIFT_REBASE_INTERVAL` (2 s), so a lasting rise in arrival delay between one frame interval and `behind_threshold` is absorbed within one window instead of a minute.
- **Core.** `pacer::clock::PacerCore<C>` is generic over `MediaClock` (`Pcr27`, `Rtp<HZ>`); a reading whose clock does not match is `ClockError::ClockMismatch`, never a silent no-reading. `PacerConfig::validate_for_clock` (run by `PacerCore::new` against the clock actually in use) refuses a drift-rebase interval plus step limit of half that clock's wrap. Renormalisation advances the anchor by whole units of `u = 1e9 / gcd(1e9, HZ)` ns (= `HZ / gcd(1e9, HZ)` ticks: 90 kHz 100 µs = 9 ticks, 48 kHz 62.5 µs = 3 ticks, 44.1 kHz 10 ms = 441 ticks, PCR 1 µs = 27 ticks); the PCR path keeps the whole-microsecond `pcr_ticks_from_duration` conversion and its original tests.
- **Latency budget.** A producer that hands over a chunk of media at once (a chunked encoder, a tuner's stall-burst) looks the same to the pacer as a stall; whether to keep the live edge or smooth the output is the caller's choice, `PacerConfig::latency_budget`. Over each drift window the spread of the reading offsets (largest minus smallest), up to the budget, is held on the least-delayed reading, so a reading that stays within the largest spread of the recent windows is not late. The held latency (`PacerStats::latency`) rises at once to a larger need; otherwise it approaches the largest need of the last `latency_decay_windows` windows by at most `drift_rebase_tolerance` per window, and each decrease is moved onto the anchor linearly over the following window (an exact integer schedule) from the latency actually applied, never below the held one; a rise moves the anchor later at once by exactly the rise, and only the clock drift correction has a deadband. Every downward anchor movement (a decrease of the held latency, an earlier drift correction) slews over the longer of one drift window and `total / max_slew_rate`; `PacerConfig::max_slew_rate` is the caller's (`MAX_SLEW_RATE`, 10 ms per second of wall time, a 1 % speed-up that keeps a 480 ms chunk gap's shift under 5 ms); rises and later corrections apply at once. A zero budget is the live-edge mode: there a drift correction steps at once, as `PcrPacer` always has; the offset-settle re-anchor measures a lead beyond it, and every re-anchor (step, offset cap, settle) and discontinuity anchors on the held latency and clears the lag measured against the old anchor, so the re-anchoring frame is spread from the new one and smoothing continues without waiting for the next window. The PCR preset's budget is `PCR_LATENCY_BUDGET` (zero: the live edge, unchanged); the RTP preset's is `RTP_LATENCY_BUDGET` (500 ms) with `LATENCY_DECAY_WINDOWS` (15, about 30 s of need memory: stall spans vary, and a shorter memory lets a run of smaller stalls lower the held latency so the next larger stall arrives late; the 25 fps soak needs 10), so a producer delivering 480 ms chunks is paced one interval apart with at most 480 ms plus one interval added. After any re-anchor the anchor first slews out the re-anchoring frame's excess (at most one chunk span, itself at most the budget, since that frame cannot be known to be its chunk's least delayed): until `latency_budget / max_slew_rate` plus one drift window has elapsed a frame's latency is at most twice the budget plus one interval plus `max_hold`, then again at most the budget plus one interval plus `max_hold`, with no whole-frame burst in either phase, at every position in a chunk (an earlier drift slew runs on across window closes until done). A sender clock off by up to 100 ppm either way is never late, bursty or early over 30 minutes. The budget must sit below `max_anchor_offset`.
- **Tests.** Event-driven 10-minute soaks at 25/50/60 fps at budget 0 (the live edge, so every bound is exact against `anchor + DTS`), and the 25 fps soak again on the shipped RTP preset (budget 500 ms): no packet early, latency at most the budget plus one interval plus `max_hold`, and no whole-frame burst and no Late event after the first stall has set the held latency (300-packet I-frames, 5-20 packet P and B frames, ±5 ms jitter, a 200 ms stall, I-P-B-B order with the RTP timestamps reordered and the DTS as send clock): no packet leaves before its place in its frame's window (so a stall backlog bursts only packets already due), every packet is released at most `max(push, due) + max_hold`, frames and packets never reorder, cumulative latency stays within one interval plus `max_hold`, and nothing re-anchors. Six hours of a perfect clock at 90 kHz (3003-tick frames), 48 kHz and 44.1 kHz keep the target error at exactly zero with no drift rebase. Ten frames pushed at once, a variable frame rate pushed ahead, a forward restart, a dropped frame and a lasting 100 ms delay rise each have a named test. The soak is killed by reinstating the overtake flush, by reverting the late-window rule to a full window from the arrival, and by feeding it the RTP timestamps (now `SendClockWentBack`). `rtsp-runtime`'s tokio adapter drives it; `multimux` pushes MPEG-TS and is paced by `PcrPacer` instead (#5018).

## Standards and sources

Nothing here is a wire format, so `Parse`/`Serialize` do not apply. The columns follow `docs/DOC-STANDARD.md`.

| Source | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| RFC 3550, RTP | July 2003 | s6.4.1 and A.8 interarrival jitter `J` (integer form, x16 scaled) | Reference | reported as the RFC 3550 `J` (`rfc3550_jitter`), never used for sizing; tested against the A.8 algorithm |
| RFC 5481, Packet Delay Variation Metrics | March 2009 | s4.2 / s7.1.2 PDV = `D - Dmin` | Reference | the sample definition of the estimator |
| RFC 6298, TCP RTO | June 2011 | exponential back-off (1x/2x/4x) | Reference | source of the 1x/2x/4x stall pattern in the synthetic suite only (a transport that retransmits with exponential backoff); NOT the diagnosis of the real ~1.4 s stalls, whose cause is undetermined |
| RFC 9002 s5, QUIC loss detection (RTT estimation) | May 2021 | minimum-filter idea | Reference | idea only |
| ExoPlayer/Media3, hls.js, Shaka (Apache-2.0), dash.js, libwebrtc (BSD-3) | n/a | live-offset adaptation, 60 s stability window, NetEq 500 ms interval maxima and forgetting histogram, `VCMTiming` 100 ms/s slew | Not implemented as code | ideas only, no code taken; GStreamer (LGPL) idea only |
| Queue/target heuristics (the policy) | n/a | start/resume thresholds, stall max-hold, hysteresis | **Implementation-defined** | every default is tagged tuned / sourced / guess in the design |

## Defaults

All in `JitterConfig::for_profile(Profile::Server)` and `PolicyConfig::for_profile(Profile::Server)` (the owner-approved policy values; `ControllerConfig::for_profile` takes them with the profile's starvation and no-data thresholds and caps (`event_queue_cap`, `max_tracks`), each replaceable with its `with_*` setter: initial target **1.8 s** (owner-approved 2026-10-17), floor 300 ms, cap 3 s, 2 s sliding minimum, 500 ms interval maxima, 10 ms x 400 histogram, q99, forgetting 0.98, 500 ms outlier split, 60 s hold + 60 s decay, resume at 1.25 x the stall depth, target fall limited to 100 ms/s, starvation at 20 ms.

## Feature flags

| Feature | Default | Description |
|---|---|---|
| `std` | yes | Links the standard library; without it the crate is `no_std` + `alloc` (CI builds `thumbv7em-none-eabi`). |
| `serde` | no | `Serialize` on the public data types; `Deserialize` on the configs and `StallMemorySnapshot`. |

## Quick start

```toml
[dependencies]
buffering-runtime = "0.7"
```

```rust
use broadcast_core::stage::Instant;
use core::time::Duration;

use broadcast_common::clock33::Clock27;
use buffering_runtime::{BufferController, ControllerConfig, Event, JitterConfig, PolicyConfig, pts90k_to_clock27};

// The queue and track caps (the last two numbers) are yours; the library supplies none.
let config = ControllerConfig::for_profile(broadcast_core::Profile::Headend).with_jitter(JitterConfig::for_profile(broadcast_core::Profile::Server)).with_policy(PolicyConfig::for_profile(broadcast_core::Profile::Server)).with_starve_threshold(Duration::from_millis(20)).with_nodata_after(Duration::from_millis(200)).with_event_queue_cap(16).with_max_tracks(16);
let mut c = BufferController::new(config, None).unwrap();
let mut now = Duration::ZERO; // your monotonic clock, as a span since its origin
let mut pcr = Clock27::from_27mhz(1_000_000).unwrap(); // 27 MHz tick count, from the TS
let mut pts = 90_000u64; // 90 kHz, from the demuxed video
let mut started = false;
while !started {
    now += Duration::from_millis(35);
    pcr = Clock27::from_27mhz((pcr.ticks() + 35_000 * 27) % broadcast_common::clock33::PCR_WRAP_27MHZ).unwrap();
    pts += 35 * 90;
    c.on_chunk(Instant::after_epoch(now), 1316, Some(pcr));
    c.on_media(Instant::after_epoch(now), pts90k_to_clock27(pts).unwrap());
    c.on_tick(Instant::after_epoch(now), None); // renderer not running yet
    while let Some(ev) = c.poll_event() {
        if let Event::StartPlaying { media_27mhz, .. } = ev {
            // set the renderer clock to media_27mhz and rate 1
            let _ = media_27mhz;
            started = true;
        }
    }
}
assert!(c.target() <= config.policy.max);
```

## Caller contract (decision protocol)

- `StartPlaying { media_27mhz }`: set the renderer clock to it and rate 1.
- `Pause { hold_at_27mhz }`: **immediately** set rate 0 and hold the clock there; keep queueing every chunk that arrives while paused (it is the refill, never drop or render it). Tick at <= 50 ms; while paused the controller uses the held position, not yours.
- `Resume { media_27mhz }`: re-seed the clock to exactly this position and set rate 1 in one step. Rate 1 without the time re-creates the measured permanent starvation (a free-running clock is already ahead of the late data). After a discontinuity this differs from the pause position: it is a time jump on the caller's side, and if the audio renderer flushes on a time jump, re-enqueue from there.
- **`StartPlaying` and `Resume` are both "go".** After a `Hint::PcrDiscontinuity` (also `SyncLoss`/`Reconnected`) while playing, the controller emits `Pause` then `Resume`, never a new `StartPlaying` (that fires once until `reset`). So `Resume` can be the first "go" after a re-baseline; handle the two identically.
- `unregister_track(track)` drops a replaced or dead track from the per-track minimum so it cannot hold back the lead (unknown track: no-op; no tracks left: no effective end until one delivers).
- `StallMemorySnapshot` is `#[non_exhaustive]`: build it from FFI/other crates with the `const fn StallMemorySnapshot::new(peak, age)` (`Default` and the public fields stay); `aged(elapsed)` moves it in time.
- Two shared types, one per concept: a host *reading* is `broadcast_core::stage::Instant`, a host *span* (interval, target, timeout) is `core::time::Duration`, and a playback-domain *position* is `broadcast_common::clock33::Clock27` (the workspace's validated 27 MHz clock value), so `on_chunk(now, bytes, pcr)` and `on_media(now, media_end)` cannot be given each other's argument and a PCR value cannot be built off the clock.
- Persist the stall memory as its `peak`/`age` spans: the JSON from `serde` keeps the field names and writes each span as seconds and nanoseconds. A position serializes as its 27 MHz tick count.
- Send `Hint::SourceEnded`/`SourceError` when a connection drops and `Hint::Reconnected` **before** feeding the first chunk of the new one (re-baselines, keeps the stall memory, resumes at the target, not the post-stall threshold).
- Persist `snapshot_memory()` for the app session; on the next zap call `StallMemorySnapshot::aged(elapsed)` and pass it as the seed.
- C ABI: `ABI_VERSION`, `Hint::code`/`from_code`, `State::code`, `Reason::code`, `Event::to_record` (a `#[repr(C)]` `EventRecord`, 40 bytes since ABI version 2, field table in the rustdoc), `ControllerConfig::for_profile`; see section 7 of the design.

## Design notes

- Integer-only (Q8/Q15 fixed point, `u128` only inside one widening helper); no `f32`/`f64` in `src` (guarded by a test).
- Bounded memory: the sliding-minimum deque is pre-sized to `max_samples`, the histogram to `buckets`, and the event queue to the caller's `ControllerConfig::event_queue_cap` (the oldest non-critical event is dropped first; `Pause`/`Resume`/`StartPlaying` survive unless the queue holds only those).
- Time helpers re-exported from `time`: `instant_micros`, `micros_as_duration`, `window_micros`, `duration_add`, `duration_between` and `MAX_DIFFERENCE_ERROR` (the bound on subtracting two floored readings). `Clock27` comes from `broadcast_common::clock33`.
- PCR wrap arithmetic only through `broadcast_common::clock33` (a `clock33_guard` test bans `abs_diff` and a literal 2^33).
- Public enums carry `name()` and `Display` (workspace label convention; `workspace-guards/tests/guards/label.rs`).
- No panics on any input: `u64` extremes, non-monotonic clocks and zero config values return typed errors or are ignored and counted.
- Oracles: a brute-force sliding window, an exact Q15 reference, the RFC 3550 A.8 algorithm, the RFC 5481 definition and the stdlib Python scripts in `docs/buffering-runtime/analysis/` (an independent second implementation) against the real traces. The traces live in the private fixtures repo; the public suite carries a synthetic generator (1x/2x/4x stall patterns, loss, ramping jitter, drift, reconnect).

Full design and evidence: [`docs/buffering-runtime/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/buffering-runtime/DESIGN.md), [`TRACE-ANALYSIS.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/buffering-runtime/TRACE-ANALYSIS.md).

## Examples

- `input_log` records every call a host makes into the controller as a self-describing text log (`config` rows, then one row per `Input`) and replays it with `InputLog::replay`; `cargo run -p buffering-runtime --example replay_input_log -- <log.csv>` prints the decisions.
- `cargo run -p buffering-runtime --example replay_trace` replays a built-in synthetic trace (clean link, one 1.4 s stall, a burst); pass a CSV path (`arrival_ns,bytes,pcr_27mhz`) to replay a real trace.
- `cargo run -p buffering-runtime --example live_loop` shows the caller loop and the pause/resume contract with a mock renderer.
- `cargo run -p buffering-runtime --example multi_track` compares a video-only `on_media` caller with a two-track `on_track_media` caller and prints the limiting track.

## Related crates

`broadcast-common` (clock33 PCR arithmetic) and `broadcast-core` (the contract and the label macro) are the only dependencies. A caller typically feeds it from `transmux` / `mpeg-ts` output, but this crate depends on neither. See `docs/CRATES.md`.

## MSRV and licence

MSRV 1.95.0. MIT OR Apache-2.0.
