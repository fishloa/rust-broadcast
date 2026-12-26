# dash-runtime

Sans-IO MPEG-DASH (ISO/IEC 23009-1): the MPD model and parser, segment addressing, the UTC clock and the live-edge arithmetic a DASH client is built on, `DashClient`, a client state machine that plays static (VOD) and dynamic (live) presentations to ordered `Mp4Demux` samples, and `server`, the live-origin engine that plans the Periods of a dynamic MPD and assembles it. No I/O, no threads, no clock reads.

[![crates.io](https://img.shields.io/crates/v/dash-runtime.svg)](https://crates.io/crates/dash-runtime)
[![docs.rs](https://docs.rs/dash-runtime/badge.svg)](https://docs.rs/dash-runtime)

Use it to build a DASH player or repackager without taking a dependency on an HTTP stack, an async runtime or a media pipeline: the host performs the HTTP requests this crate asks for, tells it the time, and gets back ordered, demuxed samples with the clock, availability, refresh, Period and failure handling already decided. `broadcast-client` plays DASH through it (`SourceKind::Dash`), and `multimux`'s `dash_pull` is built on it, keeping its own tokio loop and pinning `DashConfig::cross_origin_urls` to `false` unless a route opts in. The [crate-root guide](https://docs.rs/dash-runtime) has the quickstart, the `How do I...` task index, the module map, feature flags and spec citations. Design notes, including every decision where the standard is silent or contradicts itself, are in [`docs/dash-runtime/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/dash-runtime/DESIGN.md).

## What it does / what it does not

**Does.**
- Parses an MPD (static or dynamic) into a typed, consume-only model with hostile-input bounds: input size, nesting depth, element count, attribute length and count, Periods, AdaptationSets, Representations, timeline entries and `BaseURL` alternates all have named limits and typed errors. DOCTYPE declarations are refused, so no entity can be declared.
- Resolves Segment information down Period > AdaptationSet > Representation (lower level wins attribute by attribute) and turns it into a lazy Segment plan: `SegmentTemplate` with width tags and `$$`, `SegmentTimeline` with negative `@r` and `@n`, `SegmentList`, and `SegmentBase` with a `sidx`.
- Computes, from instants you pass in, the availability window of every segment, the newest complete segment, the oldest one still in the time-shift window, the presentation delay and the segment to join.
- Maps your monotonic clock to UTC (`UtcClock`) from `UTCTiming` measurements, with a trust-ordered replacement rule and clock-step detection.
- Resolves URLs by RFC 3986 through `BaseURL` alternates ordered by DVB priority, and applies Annex I URL parameters (2014 queries, and the extended 2016/2025 query and header parameters) to segment requests. `@headerParamSource` is not implemented: it is a typed refusal, not a silently empty request.
- Chooses AdaptationSets and Representations by role, language, codec and bandwidth, and switches them while playing: `select_representation` for video, `select_audio` for the audio AdaptationSet (or `None` to stop requesting audio, and a later `Some` to start it again), each continuing from the segment that contains the next unrequested media time.
- Plays a static MPD (`DashClient`): fetches inits (one per distinct URL and range, concurrently) and `sidx` indexes, plans and requests segments inside a bounded in-flight window, demuxes each Representation's init once and then each of its segments with `transmux::mp4_demux::Mp4Demux`, delivers samples in order per track whatever order the responses arrive in, and plays multiple Periods back to back with `period-continuity` honoured (no discontinuity, no second init) and every other boundary announced as a `Discontinuity`.
- Plays a dynamic MPD (live): finds UTC through a ladder (`UTCTiming` sampled through the client's own requests, `set_wall_clock`, or the MPD response `Date`), joins near the live edge at the presentation delay, never requests a segment before it exists, refreshes the MPD (conditional requests, `minimumUpdatePeriod` floored at one second, stale `publishTime` ignored, `Location` and redirects followed), follows Periods as they are added and expire, handles MPD Reset and the dynamic-to-static transition, and tells an early segment (`425`, or `404`/`410` inside the grace window) from an expired one and from a missing one.
- Classifies failures for the caller (`FailureClass`): retry with the attempt count, give up after `max_segment_failures` consecutive failures (fatal for a static presentation, the `broadcast-client` rule; a lost segment with a `Discontinuity` for a live one), not-yet-available, expired, or the missing tail of a Period. The backoff arithmetic stays with the caller; the early-request cadence is the client's.
- Executes ISO/IEC 23009-1:2026 Alternative MPD insertion and replacement events (5.16): fetches the alternative MPD (`Action::FetchAlternativeMpd`), plays it in place of the main presentation and returns at the return time, with `@clip`, `@returnOffset`, `@executeOnce` and `@noJump`; a decode-only lead-in after a switch or seek is announced with `Output::PresentFrom`. Non-linear selections (Annex L) and supplementary video Preselections (5.8.5.16) are surfaced once each as `Output` values.
- Seeks a static or dynamic presentation (`DashClient::seek_to`, clipped to the live window) and reports the playhead.
- Resolves `MPD@type="list"` presentations (5.3.2.6): each Linked Period is fetched with `Action::FetchImportedMpd` at its earliest resolution time and merged per 5.3.2.6.3 step 3, falling back to the Linked Period on failure.
- Sends CMCD version 2 (CTA-5004-B, module `cmcd`) as the MPD's `ClientDataReporting` signals it (Annex K.3.7), as query or headers; the host supplies the session id and the values only it knows.
- Refuses what it cannot play instead of misplaying it: encrypted, MPEG-2 TS, WebM, subtitle and trick-mode sets are `TrackDropped`, a progressive MP4 served as a segment is fatal, and with `cross_origin_urls = false` no URL the MPD derives may leave the MPD's origin.

**Does not.**
- Fetch anything, read a clock, or decide when to retry: the caller owns I/O and time.
- Deliver low-latency DASH at chunk granularity: an LL-DASH MPD plays at segment granularity with `Notice::LowLatencyIgnored`; `DashConfig::use_availability_time_offset` requests early but still delivers whole segments.
- Adapt automatically (the caller picks with `select_representation` and `select_audio`), decrypt, or surface `EventStream` messages of schemes other than Alternative MPD and non-linear selection.
- Serialize an MPD. The model is consume-only; the round-trip invariant is met by a differential against `transmux`'s DASH generator (see Verification).
- Demultiplex media, decrypt, or handle MPEG-2 TS / WebM segments, subtitles, trick modes, MPD patch or xlink resolution (xlink `resolve-to-zero` is honoured, other remote elements are reported).
- Implement `data:` addresses, open-ended byte ranges or hierarchical `sidx`: each is a typed `Unsupported` error that drops the Representation instead of misreading it.

**Segment sequences (5.3.9.7) are supported.** Tested on real livesim2 snapshots: `SegmentTemplate@k` with `$SubNumber$`, `S@k` with `$Time$`, and `SegmentSequenceProperties`. Built from the published edition and marked **spec-only** (no real file exists): `S@ssp` with `Pattern`/`P@k`, and `@endSubNumber`. **Refused: spec contradiction**: a `Pattern` of Patterns (`P@ssp`, 5.3.9.7.1 case 3 against Table 25) is a typed `Unsupported` error that drops the Representation (open upstream as https://github.com/MPEGGroup/DASHSchema/issues/175). See `docs/COVERAGE.md`.

## Standards supported

The verified standard/edition/scope table is in [`docs/COVERAGE.md`](docs/COVERAGE.md).

## Quick start

```rust
use dash_runtime::address::{PlanOptions, plan_representation};
use broadcast_dash::limits::Limits;
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use dash_runtime::selection::RepRef;

let xml = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static"
                  mediaPresentationDuration="PT6S">
  <Period><AdaptationSet mimeType="video/mp4">
    <SegmentTemplate timescale="1000" duration="2000" startNumber="0"
                     media="$RepresentationID$/$Number%03d$.m4s"/>
    <Representation id="v1" bandwidth="500000"/>
  </AdaptationSet></Period>
</MPD>"#;
let limits = Limits::for_profile(broadcast_core::Profile::Server)
    .with_max_bytes(4 << 20)
    .with_max_depth(32)
    .with_max_elements(100_000)
    .with_max_attribute_bytes(8 * 1024)
    .with_max_attributes(256)
    .with_max_periods(1_000)
    .with_max_adaptation_sets(1_000)
    .with_max_representations(1_000)
    .with_max_timeline_entries(100_000)
    .with_max_base_urls(64)
    .with_max_segment_urls(100_000);
let mpd = Mpd::parse_with(xml.as_bytes(), &limits).unwrap();
let planned = plan_representation(&mpd, RepRef::at(0, 0, 0), &PlanOptions::new(dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Server)
    .with_max_timeline_segments(1_000_000)
    .with_max_base_candidates(64))).unwrap();
for seg in planned.plan.iter() {
    println!("{} {}", seg.number, seg.reference);
}
```

Playing a static MPD (the host performs the I/O):

```rust
use broadcast_core::stage::Instant;
use dash_runtime::client::{Action, DashClient, DashClientConfig};
use url::Url;
use core::time::Duration;
// The caller supplies every bound: the library holds no default.
let dash = dash_runtime::client::DashConfig::new(dash_runtime::client::DashTimings::for_profile(broadcast_core::Profile::Server)
    .with_utc_timeout(Duration::from_secs(2))
    .with_utc_wait(Duration::from_secs(5))
    .with_utc_max_rtt(Duration::from_secs(2))
    .with_utc_resync(Some(Duration::from_secs(600)))
    .with_host_clock_uncertainty(Duration::from_millis(500))
    .with_availability_margin(Duration::ZERO)
    .with_early_retry(Duration::from_millis(250))
    .with_early_retry_cap(Duration::from_secs(1))
    .with_early_grace(Duration::from_secs(1))
    .with_min_mpd_refresh(Duration::from_secs(1))
    .with_missing_tail_max(Duration::from_millis(50))
    .with_forced_resync_min_gap(Duration::from_secs(30))
    .with_http_ntp_resolution(Duration::from_millis(1)), dash_runtime::client::DashBounds::for_profile(broadcast_core::Profile::Server)
        .with_rotate_after_failures(2)
        .with_max_remembered_done(4096)
        .with_address(dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Server)
            .with_max_timeline_segments(1_000_000)
            .with_max_base_candidates(64))
        .with_utc_max_body_bytes(4096));
let limits = dash_runtime::client::PullLimits::for_profile(broadcast_core::Profile::Server)
    .with_policy(broadcast_net::abr::Policy::default())
    .with_preferred_audio_language(None)
    .with_limits(broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000))
    .with_isobmff_limits(isobmff::Limits::for_profile(broadcast_core::Profile::Server)
        .with_max_depth(16)
        .with_max_moov_bytes(1 << 20)
        .with_max_samples_per_track(1 << 20)
        .with_max_sample_bytes(1 << 20)
        .with_max_fragment_bytes(1 << 20)
        .with_max_metadata_item_bytes(1 << 20)
        .with_max_items(1 << 12)
        .with_max_properties(1 << 12)
        .with_max_references(1 << 12)
        .with_max_fragment_samples(1 << 20)
        .with_max_item_ranges(1 << 12)
        .with_max_zero_width_trun_samples(1 << 16)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(1 << 20)
        .with_max_mdat_ranges_per_fragment(1 << 10)
        .with_max_top_level_boxes(1 << 16))
    .with_max_segment_bytes(64 << 20)
    .with_max_inflight_segments(4)
    .with_max_segment_failures(8)
    .with_max_init_failures(8);


// Every instant is the host's own monotonic clock (`Instant` is nanosecond-based; this example builds one from microseconds).
let at = |us: u64| Instant::from_micros(us);
let mut client = DashClient::new(DashClientConfig::new(Url::parse("https://origin.example/vod/manifest.mpd").unwrap(), dash, limits));
let Some(Action::FetchMpd { url, .. }) = client.poll(at(0)) else { unreachable!() };
assert_eq!(url.as_str(), "https://origin.example/vod/manifest.mpd");
// GET it, then client.on_mpd(&body, now); poll() now yields FetchInit / FetchIndex /
// FetchSegment actions, each answered with on_init / on_index / on_segment (or
// on_failure), and next_output() yields Manifest, Tracks, Samples ... EndOfStream.
```

Playing a live MPD (the host performs the I/O and tells the client the time):

```rust
use broadcast_core::stage::Instant;
use dash_runtime::client::{Action, DashClient, DashClientConfig};
use url::Url;
use core::time::Duration;
// The caller supplies every bound: the library holds no default.
let dash = dash_runtime::client::DashConfig::new(dash_runtime::client::DashTimings::for_profile(broadcast_core::Profile::Server)
    .with_utc_timeout(Duration::from_secs(2))
    .with_utc_wait(Duration::from_secs(5))
    .with_utc_max_rtt(Duration::from_secs(2))
    .with_utc_resync(Some(Duration::from_secs(600)))
    .with_host_clock_uncertainty(Duration::from_millis(500))
    .with_availability_margin(Duration::ZERO)
    .with_early_retry(Duration::from_millis(250))
    .with_early_retry_cap(Duration::from_secs(1))
    .with_early_grace(Duration::from_secs(1))
    .with_min_mpd_refresh(Duration::from_secs(1))
    .with_missing_tail_max(Duration::from_millis(50))
    .with_forced_resync_min_gap(Duration::from_secs(30))
    .with_http_ntp_resolution(Duration::from_millis(1)), dash_runtime::client::DashBounds::for_profile(broadcast_core::Profile::Server)
        .with_rotate_after_failures(2)
        .with_max_remembered_done(4096)
        .with_address(dash_runtime::limits::AddressBounds::for_profile(broadcast_core::Profile::Server)
            .with_max_timeline_segments(1_000_000)
            .with_max_base_candidates(64))
        .with_utc_max_body_bytes(4096));
let limits = dash_runtime::client::PullLimits::for_profile(broadcast_core::Profile::Server)
    .with_policy(broadcast_net::abr::Policy::default())
    .with_preferred_audio_language(None)
    .with_limits(broadcast_dash::limits::Limits::for_profile(broadcast_core::Profile::Server)
        .with_max_bytes(4 << 20)
        .with_max_depth(32)
        .with_max_elements(100_000)
        .with_max_attribute_bytes(8 * 1024)
        .with_max_attributes(256)
        .with_max_periods(1_000)
        .with_max_adaptation_sets(1_000)
        .with_max_representations(1_000)
        .with_max_timeline_entries(100_000)
        .with_max_base_urls(64)
        .with_max_segment_urls(100_000))
    .with_isobmff_limits(isobmff::Limits::for_profile(broadcast_core::Profile::Server)
        .with_max_depth(16)
        .with_max_moov_bytes(1 << 20)
        .with_max_samples_per_track(1 << 20)
        .with_max_sample_bytes(1 << 20)
        .with_max_fragment_bytes(1 << 20)
        .with_max_metadata_item_bytes(1 << 20)
        .with_max_items(1 << 12)
        .with_max_properties(1 << 12)
        .with_max_references(1 << 12)
        .with_max_fragment_samples(1 << 20)
        .with_max_item_ranges(1 << 12)
        .with_max_zero_width_trun_samples(1 << 16)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(1 << 20)
        .with_max_mdat_ranges_per_fragment(1 << 10)
        .with_max_top_level_boxes(1 << 16))
    .with_max_segment_bytes(64 << 20)
    .with_max_inflight_segments(4)
    .with_max_segment_failures(8)
    .with_max_init_failures(8);


let at = |us: u64| Instant::from_micros(us);
let mut client = DashClient::new(DashClientConfig::new(Url::parse("https://origin.example/live/manifest.mpd").unwrap(), dash, limits));
// Optional: the host's UTC clock, read back to back with the monotonic clock. Without it
// (and without a UTCTiming element) the client falls back to the MPD response's Date.
client.set_wall_clock(jiff::Timestamp::from_microsecond(1_788_000_000_000_000).unwrap(), at(0));
let Some(Action::FetchMpd { .. }) = client.poll(at(0)) else { unreachable!() };
// After on_mpd_with(&body, &ResponseMeta::new(sent, received).with_date(date), now), poll()
// yields FetchUtcTiming (answer with on_utc_response), FetchInit and FetchSegment
// actions; call poll() again whenever a response arrives or next_deadline() passes.
```

Examples (fixtures read through `std::fs` at run time):

```bash
cargo run -p dash-runtime --example list_segments
cargo run -p dash-runtime --example live_window
cargo run -p dash-runtime --example play_static -- --mpd fixtures/dash/multiperiod-restart/multiperiod.mpd
cargo run -p dash-runtime --example play_live
cargo run -p dash-runtime --example play_live -- --mpd fixtures/dash/live-timeline/live.mpd --seconds 4 --skew-ms 1500
```

## What is implemented

- The MPD parser and consume-only model, bounded against hostile input.
- Lazy segment plans for `SegmentTemplate`, `SegmentTimeline`, `SegmentList` and `SegmentBase` with `sidx`, including availability windows.
- The UTC clock (`UTCTiming`, host clock, response `Date`) and live-edge arithmetic.
- `DashClient`, playing static and dynamic MPDs to ordered `Mp4Demux` samples with typed failure classes.
- `ingest`: the DASH-IF Live Media Ingest (Interface-1) sans-IO engine: request classification (`classify`), MPD manifest grouping, the §5.3 status mapping and, behind the `server` feature, the per-track header/segment state machine (`DashifIngestSession` with `DashifIngestConfig` limits) and `ingest::takeover`, which decides when a source that started again with other settings replaces the running session.
- `ingest::interface2`: DASH-IF Live Media Ingest Interface-2 (DASH and HLS ingest), both ends: the receiving entity (`receiver::Receiver`: request admission with the §5.3 statuses, Table 6 extensions and media types, overwrite, DELETE, the §7.3.4 order report, a bounded store) and the ingest source (`sender::Sender`: an HLS presentation of CMAF segments uploaded in the §7.3.4 order with the §7.1.3 retry, give-up and discontinuity rules, redirects, the `403` stop and window deletes). The sender also uploads a DASH MPD (#4880), and the receiver serves an object while its upload arrives (#4881). Checked against FFmpeg 8's recorded Interface-2 sessions, replayed byte for byte.
- `ingest::cmaf_sender` and `ingest::cmaf_source`: the DASH-IF Interface-1 (CMAF ingest) source (#4882) and its producer (one CMAF muxer per track, sync-sample starts, `slat` filler or a visible `tfdt` jump for lost media, epoch-anchored media time, `lmsg` at the end), checked against this crate's Interface-1 receiving core, FFmpeg's decoder and livesim2's `cmaf-ingest-receiver`. The push defaults to `Streams(<id>.<ext>)` naming (§6.2 items 2 and 9); under a manifest every AdaptationSet carries the one `$RepresentationID$/init.mp4` and `$RepresentationID$/$Number$.m4s` pair (items 16b-c), which the strict receiver enforces byte for byte. livesim2 v1.15.3 does not accept that manifest form with video and audio together: it reads the media type from the `.cmf?` extension.
- `server` (feature `server`, off by default): the live-origin engine an HTTP origin serves a dynamic MPD from. `DashState` is one program's window of closed segments (drained from the caller's segment log), its track-spec log, its `PeriodCursor` and its rendered-MPD cache (`cached_mpd` renders once per `MpdStamp`); `period_plans`/`period_runs`/`PeriodAnchor` split that window into the MPD's Periods; `render_mpd_at` assembles the MPD over `broadcast-dash` (per-init-generation `initialization` URLs, `startNumber`, `@presentationTimeOffset`, the period-continuity/connectivity descriptors of a resumed program, an `AssetIdentifier` for a run of connected Periods, the SCTE-35 inband event declaration) and the low-latency flavour adds `availabilityTimeOffset`, `ServiceDescription`/`Latency` and a part-sized `minimumUpdatePeriod` to the same document. `select_representable_track` skips an opaque (data/subtitle) track ahead of the first one with a derivable RFC 6381 codec string. Nothing reads a clock: the presentation `origin` is an argument, and `format_iso8601`/`publish_time` render the wire strings through `broadcast-dash`'s `xs:dateTime` codec. `multimux`'s DASH routes are a thin HTTP adapter over it.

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

## Verification

Independent oracles, not this crate's own output:

- Real MPDs and media from ffmpeg 8.1 and GPAC 26.07 (`fixtures/dash/`), with MP4Box `-diso` and ffprobe output next to each: the expanded segment URLs equal the files on disk, `$Time$` equals the `sidx` earliest presentation time (and differs from `tfdt` where the real files do), and every `sidx` byte range starts at a `moof` and tiles the file.
- Real DASH-IF livesim2 MPDs (dynamic, `$Time$` and `$Number$` timelines, two consecutive refreshes): numbering stays stable across the refresh.
- The IOP v4.3 Table 10 worked example and the `xs:dateTime` accept/reject table of the notes.
- A hostile corpus (entity expansion, depth, element count, huge `@r`, NUL bytes, invalid UTF-8) and a mutation table (`docs/mutation-table.md`).
- The client: every static fixture (ffmpeg and GPAC timelines, `SegmentList`, on-demand `sidx` including GPAC's nonsense `presentationTimeOffset`, multi-Period restart and continuous) plays through a loopback host that serves the real files by URL and byte range, and the delivered samples (payload, pts, dts, duration, flags, count per track) equal what the streaming MP4 stage makes of the init followed by each segment, for four completion orders and window sizes 1 to 8. A failure matrix injects eleven faults (404, 410, 425, 429, 500, 503, transport, timeout, truncated, header-only, garbage 200) transiently and permanently on a segment, an init, the `sidx` and ranged subsegments, MPD included. 48 client mutants are all killed (`docs/mutation-table-client.md`); the fuzz target `dash_client_static` drives the whole client with arbitrary MPDs and steered, damaged answers.

- The live client runs in the DESIGN 3.6 `World` simulation (true UTC, a host clock with skew, drift and steps, a fake origin that decides availability from TRUE time): a synthesised origin serving the four real fMP4 segments of the ffmpeg live capture recycled under a rewritten MPD (number, `$Number$` timeline, `$Time$` timeline, multi-Period), the two real ffmpeg live captures played exactly as written (samples equal a direct `Mp4Demux`), and the two real livesim2 MPD refreshes. Cases: host skew +-0.5/5/60 s with and without `UTCTiming`, a skewed `UTCTiming` server, `Date` only, clock steps of +-30 s, six hours at +-100 ppm with re-sync, round trips over the limit, garbage/empty/huge UTC bodies, `HEAD` answered `405`, a UTC timeout falling to the next element and then to the host clock, `direct`, `PreferHost`, a static MPD with no clock. A failure-injection matrix (22 fault kinds x MPD refresh, segment, init and UTC x transient and permanent), a 24-hour bounded-memory run, a 4 000-session randomised soak and the fuzz target `dash_client_live`. Live mutants are in `docs/mutation-table-live.md`.

Tripwires: `tests/it/no_clock_guard.rs` (no `now()` outside tests), `workspace-guards/tests/guards/handroll_data.rs`, `workspace-guards/tests/guards/label.rs`, `workspace-guards/tests/guards/non_exhaustive.rs`. Fuzz targets `dash_mpd_parse`, `dash_address`, `dash_client_static` and `dash_client_live` live in the workspace `fuzz/` crate.

## Design notes

The decision log, including every point where the standard is silent or contradicts itself, is [`docs/dash-runtime/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/dash-runtime/DESIGN.md). The crate performs no I/O and reads no clock; `tests/it/no_clock_guard.rs` and `tests/it/no_handroll_guard.rs` enforce both.

## Feature flags

`server` (default off): the live-origin engine and `ingest::session`; implies `media-plane`. The core is `std` (the XML reader, `quick-xml`, needs it).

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

## Related crates

`transmux` (the DASH generator this crate is tested against, `Mp4Demux`, `sidx` and duration parsers it reuses, and the `DashPackager` the origin engine renders each Period through), `container-probe` (the structural "is this body a media segment" check), `hls-runtime` (the HLS counterpart, whose `server::HlsOrigin` the origin engine mirrors), `media-plane` (the `Trunk` segment ring the origin state is drained from), `broadcast-client` (the client session that drives this client).

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
