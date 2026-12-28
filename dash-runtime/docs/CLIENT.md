# dash-runtime: `DashClient`

[dash-runtime: the client](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/CLIENT.md) · [dash-runtime README](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/README.md) · [docs.rs](https://docs.rs/dash-runtime) · Other pages: [standards and coverage](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/COVERAGE.md) · [mutation tables](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/MUTATION-TABLES.md)

`DashClient` plays a static (VOD) or dynamic (live) MPD to ordered `Mp4Demux` samples. It performs no I/O and reads no clock: the host executes each `Action` (`FetchMpd`, `FetchInit`, `FetchIndex`, `FetchSegment`, `FetchUtcTiming`, `FetchAlternativeMpd`, `FetchImportedMpd`, ...), reports each answer through the matching `on_*` call with its own monotonic `Instant`, and reads `Output` values (`Manifest`, `Tracks`, `Sample`, `Discontinuity`, `PeriodChanged`, `Damage`, `Fatal`, ...). Failure classification is `FailureClass`: the caller backs off and calls `retry`, or the client has already decided (`GiveUp`, `NotYetAvailable`, `Expired`, `SegmentSkipped`, `EndTail`).

## Static presentations: behaviour worth knowing

- **One timeline.** The selected video and audio Representations of a Period are requested interleaved by media start time (the stream that is furthest behind goes first), inside one window of `max_inflight_segments` that counts requested and arrived-but-undelivered segments. In a live presentation a stream leaves one place for every other stream that has none, so one whose segments fail does not hold up the others. Track ids are 1-based, video then audio, and a Representation switch keeps them.
- **Samples keep the container timeline** (`tfdt`), not a Period-rebased one; `Output::PeriodChanged` carries the PeriodStart for a host that wants to rebase. A restart Period (media timeline reset) is announced with `Discontinuity`; a `period-continuity` Period with an unchanged init joins silently.
- **The GPAC 13 ms tail (decision).** GPAC declares `Period@duration="PT6.013S"` for a Period whose files hold 6.000 s of media, so the segment plan has a fourth segment per stream that no file backs (`fixtures/dash/multiperiod-restart/`; the 404 is real, the plan follows 5.3.9.5.3's `PeriodEnd - start` rule). The client follows the plan, requests the segment once, and treats a 404 or 410 on the *last* segment of a Period whose planned duration is under 50 ms (a frame of the slowest common video rate, `MISSING_TAIL_MAX_US`) as the end of that Period: `FailureClass::EndTail`, not counted, not retried, no `Discontinuity`. Why not plan only the files that exist: the client cannot know what exists before asking, and trimming plans by a guessed threshold would also drop a genuinely short last segment. Why not retry: the 404 is permanent and a retry loop would end the whole presentation as `SegmentFetchFailed`. A missing last segment of full length, a missing middle segment, and any non-404/410 failure of the tail stay ordinary counted failures (tests `a_missing_full_length_last_segment_is_not_a_tail`, `a_short_segment_in_the_middle_is_not_a_tail`).
- **A `425` counts for a static presentation only.** DESIGN section 5.4 never counts `425` (too early) for live; a static presentation has no availability window, so there it is an ordinary counted failure and cannot loop forever. A dynamic presentation treats it as not-yet-available (never counted, retried at 250 ms doubling to 1 s).
- **Ranged responses must be exact.** A response to a byte-range request must have exactly the requested length (an adapter slices a `200` that ignored `Range` before delivering); anything else is `Rejection::WrongLength`, counted.

## Live presentations: behaviour worth knowing

- **The clock ladder.** `Auto` (default): `UTCTiming` (it is the packager's own time authority, sampled at the midpoint of the exchange, uncertainty half the round trip plus the source's resolution) over the host clock (`set_wall_clock`, 500 ms uncertainty by default) over the MPD response `Date` (whole seconds, so +-0.5 s more). `PreferHost` takes the host clock first. No source at all is `FatalKind::ClockUnavailable`. A static presentation needs none. Inits are fetched while the UTC sample is taken; the join waits at most `utc_wait`.
- **Never early.** A segment is requested at its availability start (plus `availability_margin`, and minus `availabilityTimeOffset` only with `use_availability_time_offset`). Every timeline-listed segment is gated by the formula too, stricter than the IOP's "listed means available" note. With a wrong clock the error is absorbed: early answers are `NotYetAvailable`, never counted; a `404` that persists past the grace window is `Missing`.
- **Joining.** `T_join = utc - delay - (AST + PeriodStart)`; each Representation joins on the segment that contains `T_join` on its own timeline (audio and video boundaries differ), clamped to the window. The delay is `suggestedPresentationDelay`, else `max(4 s, 3 x maxSegmentDuration)`, clamped to the time-shift buffer.
- **Falling behind.** A segment that left the time-shift window is `Expired` (not counted): the client skips to the oldest segment still there with a `Discontinuity` and `Notice::FellBehind`; three expiries in a row rejoin the live edge.
- **Refresh.** Next fetch at `FetchTime + max(minimumUpdatePeriod, min_mpd_refresh)`; also forced (at most once per floor) when the listed segments run out, on the first in-window error of a Representation, on a clock step and on a BaseURL rotation. The request is conditional (`FetchMpd { validators }`, `304` is `on_mpd_unchanged`), a byte-identical body changes nothing, an older `publishTime` is ignored and retried at the floor.
- **State is bounded.** A day of live playback, with or without a new Period every ten minutes, leaves every internal collection at a constant size (`DashClient::state_size`, tests `live_longrun`).
- **A wrong host clock.** More than a time-shift buffer ahead of or behind the packager cannot be repaired without a better source: ahead, the client waits for the future and then skips; behind, it plays late. A `UTCTiming` element or the response `Date` is the cure; `Auto` prefers the host clock over `Date`, so a host with a bad clock and no `UTCTiming` plays wrongly rather than silently trusting `Date`.

## Damage reports

Every skip reaches the caller as `client::Output::Damage`, alongside the typed
`Output::Notice` that names the structure it stands for, and
`DashClientConfig::damage_policy` decides whether a report also ends the
presentation (`client::FatalKind::Damage`). Nothing follows a terminal output.

Reported: a structure the client does not interpret (`EventStream`,
`Preselection`, `PatchLocation`, low-latency addressing, a `UTCTiming` scheme —
informational), content it has to leave out (encrypted representations, a
skipped Period, segments that expired or were given up on — degraded), a failed
MPD refresh (once per run of failures), a segment it skips with its number, a
`SegmentTimeline` gap between two `S` runs (`TimelineRepaired`, with the media
time the gap covers), and every degradation the MP4 reader inside a segment
reported.

What stays fatal: an MPD that cannot start a presentation, a dynamic MPD with no
availability window or no usable clock, an unsupported presentation type, and a
static presentation that exhausts the caller's segment retry budget.

## Verification

Independent oracles, not this crate's own output:

- Real MPDs and media from ffmpeg 8.1 and GPAC 26.07 (`fixtures/dash/`), with MP4Box `-diso` and ffprobe output next to each: the expanded segment URLs equal the files on disk, `$Time$` equals the `sidx` earliest presentation time (and differs from `tfdt` where the real files do), and every `sidx` byte range starts at a `moof` and tiles the file.
- Real DASH-IF livesim2 MPDs (dynamic, `$Time$` and `$Number$` timelines, two consecutive refreshes): numbering stays stable across the refresh.
- The IOP v4.3 Table 10 worked example and the `xs:dateTime` accept/reject table of the notes.
- The client: every static fixture (ffmpeg and GPAC timelines, `SegmentList`, on-demand `sidx` including GPAC's nonsense `presentationTimeOffset`, multi-Period restart and continuous) plays through a loopback host that serves the real files by URL and byte range, and the delivered samples (payload, pts, dts, duration, flags, count per track) equal what the streaming MP4 stage makes of the init followed by each segment, for four completion orders and window sizes 1 to 8. A failure matrix injects eleven faults (404, 410, 425, 429, 500, 503, transport, timeout, truncated, header-only, garbage 200) transiently and permanently on a segment, an init, the `sidx` and ranged subsegments, MPD included. 48 client mutants are all killed ([mutation tables](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/MUTATION-TABLES.md)); the fuzz target `dash_client_static` drives the whole client with arbitrary MPDs and steered, damaged answers.
- The live client runs in the DESIGN 3.6 `World` simulation (true UTC, a host clock with skew, drift and steps, a fake origin that decides availability from TRUE time): a synthesised origin serving the four real fMP4 segments of the ffmpeg live capture recycled under a rewritten MPD (number, `$Number$` timeline, `$Time$` timeline, multi-Period), the two real ffmpeg live captures played exactly as written (samples equal a direct `Mp4Demux`), and the two real livesim2 MPD refreshes. Cases: host skew +-0.5/5/60 s with and without `UTCTiming`, a skewed `UTCTiming` server, `Date` only, clock steps of +-30 s, six hours at +-100 ppm with re-sync, round trips over the limit, garbage/empty/huge UTC bodies, `HEAD` answered `405`, a UTC timeout falling to the next element and then to the host clock, `direct`, `PreferHost`, a static MPD with no clock. A failure-injection matrix (22 fault kinds x MPD refresh, segment, init and UTC x transient and permanent), a 24-hour bounded-memory run, a 4 000-session randomised soak and the fuzz target `dash_client_live`. Live mutants are in the [mutation tables](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/MUTATION-TABLES.md).
- A hostile corpus (entity expansion, depth, element count, huge `@r`, NUL bytes, invalid UTF-8) and the mutation tables (core, client and live client).

Tripwires: `tests/it/no_clock_guard.rs` (no `now()` outside tests), `workspace-guards/tests/guards/handroll_data.rs`, `workspace-guards/tests/guards/label.rs`, `workspace-guards/tests/guards/non_exhaustive.rs`. Fuzz targets `dash_mpd_parse`, `dash_address`, `dash_client_static` and `dash_client_live` live in the workspace `fuzz/` crate.

## Examples

```bash
cargo run -p dash-runtime --example list_segments
cargo run -p dash-runtime --example live_window
cargo run -p dash-runtime --example play_static -- --mpd fixtures/dash/multiperiod-restart/multiperiod.mpd
cargo run -p dash-runtime --example play_live
cargo run -p dash-runtime --example play_live -- --mpd fixtures/dash/live-timeline/live.mpd --seconds 4 --skew-ms 1500
```

The decision log, including every point where the standard is silent or contradicts itself, is [`docs/dash-runtime/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/dash-runtime/DESIGN.md).
