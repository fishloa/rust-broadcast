# dash-runtime

[![crates.io](https://img.shields.io/crates/v/dash-runtime.svg)](https://crates.io/crates/dash-runtime)
[![docs.rs](https://img.shields.io/docsrs/dash-runtime)](https://docs.rs/dash-runtime)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Sans-IO MPEG-DASH (ISO/IEC 23009-1:2026): a bounded MPD parser over `broadcast-dash`'s model, lazy segment plans, the UTC clock and live-edge arithmetic, `DashClient` (static and dynamic presentations to ordered `Mp4Demux` samples), and the DASH-IF Live Media Ingest engines. No I/O, no threads, no clock reads.

```toml
[dependencies]
dash-runtime = "0.10"
broadcast-core = "0.1"
broadcast-dash = "0.5"
broadcast-net = "0.2"
```

Use it to build a DASH player or repackager without an HTTP stack, an async runtime or a media pipeline: the host performs the HTTP requests this crate asks for, tells it the time, and gets back ordered, demuxed samples with the clock, availability, refresh, Period and failure handling already decided. `broadcast-client` plays DASH through it (`SourceKind::Dash`), and `multimux`'s `dash_pull` keeps its own tokio loop over it. The [crate-root guide](https://docs.rs/dash-runtime) has the quickstart, the `How do I...` task index, the module map and spec citations.

## Quick start

Parse an MPD under caller-supplied bounds and list the segments of one representation:

```rust
use broadcast_core::ParseWith;
use broadcast_dash::Mpd;
use broadcast_dash::limits::Limits;
use dash_runtime::address::{PlanOptions, plan_representation};
use dash_runtime::limits::AddressBounds;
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
let planned = plan_representation(&mpd, RepRef::at(0, 0, 0), &PlanOptions::new(AddressBounds::for_profile(broadcast_core::Profile::Server)
    .with_max_timeline_segments(1_000_000)
    .with_max_base_candidates(64))).unwrap();
assert_eq!(planned.plan.len(), Some(3));
```

Playing needs a host: `DashClient::poll` yields an `Action` to perform (`FetchMpd`, then `FetchInit` / `FetchIndex` / `FetchSegment` / `FetchUtcTiming`), each `on_*` reports what arrived with the host's monotonic `Instant`, and `next_output` yields `Manifest`, `Tracks`, `Samples` and `EndOfStream`. `examples/play_static.rs` and `examples/play_live.rs` are complete host loops.

## What it does

- Parses an MPD (static or dynamic) into a typed, consume-only model with hostile-input bounds: input size, nesting depth, element count, attribute length and count, Periods, AdaptationSets, Representations, timeline entries and `BaseURL` alternates all have named limits and typed errors. DOCTYPE declarations are refused, so no entity can be declared.
- Resolves Segment information down Period > AdaptationSet > Representation (lower level wins attribute by attribute) into a lazy plan: `SegmentTemplate` with width tags and `$$`, `SegmentTimeline` with negative `@r` and `@n`, `SegmentList`, `SegmentBase` with a `sidx`, and Segment sequences (5.3.9.7). Computes, from instants the caller passes in, availability windows, the newest complete segment, the oldest one in the time-shift window, the presentation delay and the segment to join.
- Maps the monotonic clock to UTC (`UtcClock`) from `UTCTiming` measurements, with a trust-ordered replacement rule and clock-step detection. Resolves URLs by RFC 3986 through `BaseURL` alternates ordered by DVB priority, and applies Annex I URL parameters (2014 queries, and the extended 2016/2025 query and header parameters) to segment requests; `@headerParamSource` is a typed refusal, not a silently empty request.
- Chooses AdaptationSets and Representations by role, language, codec and bandwidth, and switches them while playing: `select_representation` for video, `select_audio` for the audio AdaptationSet (`None` stops audio, a later `Some` restarts it).
- `DashClient` plays a static presentation (inits, `sidx` indexes, a bounded in-flight window, per-track order whatever order responses arrive in, Periods back to back with `period-continuity` honoured) and a live one (live edge, never early, conditional refresh, Periods added and expired, MPD Reset, dynamic-to-static), seeks (`DashClient::seek_to`), plays Alternative MPD events (5.16) and `MPD@type="list"` Linked Periods (5.3.2.6), and sends CMCD version 2 (`cmcd`) as the MPD's `ClientDataReporting` signals it.
- Classifies every failure (`FailureClass`: `Retry`, `GiveUp`, `NotYetAvailable`, `Expired`, `SegmentSkipped`, `EndTail`), and reports every skip as a `Damage` report: the [client page](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/CLIENT.md) says what is reported and what stays fatal.
- `ingest`: the DASH-IF Live Media Ingest sans-IO engines: Interface-1 request classification (`classify`), MPD manifest grouping and the 5.3 status mapping, `DashifIngestSession` and `ingest::takeover` behind `server`, both ends of Interface-2 (`ingest::interface2`: receiver and sender) checked against FFmpeg 8's recorded sessions, and the Interface-1 source and producer (`ingest::cmaf_source`, `ingest::cmaf_sender`).
- `server` (feature `server`, off by default): the live-origin engine an HTTP origin serves a dynamic MPD from (`DashState`, `render_mpd_at` over `broadcast-dash`, the low-latency flavour). `multimux`'s DASH routes are a thin HTTP adapter over it.

## What it does not do

- Fetch anything, read a clock, or decide when to retry: the caller owns I/O and time.
- Deliver low-latency DASH at chunk granularity: an LL-DASH MPD plays at segment granularity with `Notice::LowLatencyIgnored`; `DashConfig::use_availability_time_offset` requests early but still delivers whole segments.
- Adapt automatically (the caller picks with `select_representation` and `select_audio`), decrypt, or surface `EventStream` messages of schemes other than Alternative MPD and non-linear selection.
- Serialize an MPD. The model is consume-only; the round-trip invariant is met by a differential against `transmux`'s DASH generator (see [the client page](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/CLIENT.md)).
- Demultiplex media, decrypt, or play encrypted, MPEG-2 TS, WebM, subtitle or trick-mode sets (`TrackDropped`); a progressive MP4 served as a segment is fatal. It does not resolve MPD patch or xlink (xlink `resolve-to-zero` is honoured, other remote elements are reported), and implements no `data:` address, open-ended byte range or hierarchical `sidx`: each is a typed `Unsupported` error that drops the Representation instead of misreading it. With `cross_origin_urls = false` no URL the MPD derives may leave the MPD's origin.

## Standards supported

The standard, edition and scope table is in [COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/COVERAGE.md). Segment sequences (5.3.9.7) rest on real livesim2 snapshots except `S@ssp` with `Pattern`/`P@k` and `@endSubNumber`, built from the edition and marked spec-only; a `Pattern` of Patterns is a typed `Unsupported` refusal.

## Pages

- [the client](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/CLIENT.md): how `DashClient` plays static and live presentations, damage reports, verification, examples
- [standards and coverage](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/COVERAGE.md): the per-clause table
- [mutation tables](https://github.com/fishloa/rust-broadcast/blob/main/dash-runtime/docs/MUTATION-TABLES.md): the core, the static client and the live client

Examples (fixtures read through `std::fs` at run time):

```bash
cargo run -p dash-runtime --example list_segments
cargo run -p dash-runtime --example live_window
cargo run -p dash-runtime --example play_static -- --mpd fixtures/dash/multiperiod-restart/multiperiod.mpd
cargo run -p dash-runtime --example play_live
cargo run -p dash-runtime --example play_live -- --mpd fixtures/dash/live-timeline/live.mpd --seconds 4 --skew-ms 1500
```

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `server` | no | The live-origin engine and `ingest::session`; implies `media-plane` | implies `std` |

The core is `std` (the XML reader, `quick-xml`, needs it). No limit struct has a `Default`: each starts from `for_profile(broadcast_core::Profile)` and a `with_*` setter.

## Design notes

The decision log, including every point where the standard is silent or contradicts itself, is [`docs/dash-runtime/DESIGN.md`](https://github.com/fishloa/rust-broadcast/blob/main/docs/dash-runtime/DESIGN.md). The crate performs no I/O and reads no clock; `tests/it/no_clock_guard.rs` and `tests/it/no_handroll_guard.rs` enforce both.

## Related crates

`broadcast-dash` (the MPD model and parser), `transmux` (the DASH generator, `Mp4Demux`, `sidx` and duration parsers, the `DashPackager` the origin renders through), `container-probe`, `isobmff`, `broadcast-net`, `broadcast-hls`, `timed-metadata`, optional `media-plane`. `broadcast-client` and `multimux` build their DASH paths on it. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. Needs `std`.

## Licence

MIT OR Apache-2.0, at your option.
