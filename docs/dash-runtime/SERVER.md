# dash-runtime: the live-origin engine (`server`, issue #4229)

Status: shipped. `server` holds what an HTTP origin needs to serve a dynamic MPD, moved out of
`multimux/src/output/dash.rs` and `multimux/src/route/mod.rs`, which keep only the axum route. The
move itself changed no MPD byte; #5385 did later (section 2).

## 0. Decisions

| # | Question | Decision | Why |
|---|---|---|---|
| D1 | Where the origin lives | New module `dash_runtime::server`, mirroring `hls_runtime::server::HlsOrigin` (the HLS counterpart `multimux` already only adapts) | the engine is DASH, not HTTP: an adapter that owns it cannot be tested without a runtime, and a second origin would drift from the first |
| D2 | What the caller supplies | `DashState::drain` takes the caller's segment-log drain (`SegmentCursorItem`s) plus an init-generation lookup; the presentation `origin` and the time of the render are fields of every `MpdRequest` | no clock read, no `Trunk` construction, no tokio: the state is a value the adapter feeds |
| D3 | Where the MPD is assembled | `render_mpd_at` plans the Periods, renders each through `transmux::DashPackager` and places them in one `broadcast_dash::Mpd` | the packager stays the one per-Period writer; `broadcast-dash` stays the one MPD model |
| D4 | Cache | `DashState::cached_mpd(stamp, flavour, render)` renders once per `MpdStamp` (media publish counter, origin setter epoch, track-spec epoch) and flavour | the same one-render-per-update rule the adapter had (#2526); the counter the test reads stays in the adapter |
| D5 | Lookups beyond one program | `DashServing` trait (`retained_track_specs_at`, `open_segment`, `serves_tracks`) | a retained predecessor's specs, the segment being cut and the resources served are not in one `DashState` |
| D6 | Wire strings | `availabilityStartTime` and `publishTime` render through `broadcast_dash::xs_datetime::format_xs_datetime`; `format_iso8601` is its whole-second spelling | one `xs:dateTime` codec in the workspace; the multimux `format_iso8601*` pair is deleted |
| D7 | Period identity | `PeriodAnchor`/`PeriodCursor` unchanged, at `dash-runtime/src/server/mod.rs` | a move, not a redesign; the identity rules it encodes are cited on the type |

## 1. Layout

```
dash-runtime/src/server/mod.rs      DashState, DashWindowSegment, SegmentPlace, PeriodAnchor,
                                    PeriodCursor, DashServing, OpenSegment, MpdRequest,
                                    render_mpd_at, select_representable_track, DashFlavour,
                                    MpdStamp, PresentationEpoch, format_iso8601,
                                    xs_duration_secs, ASSET_ID_SCHEME, FIRST_SEGMENT_NUMBER,
                                    DEFAULT_REPRESENTATION_TRACK
dash-runtime/src/server/rates.rs    TrackRates: Representation@bandwidth
dash-runtime/src/server/tracks.rs   one AdaptationSet per track, @presentationTimeOffset
dash-runtime/tests/it/server_engine.rs   the owner-crate tests (cursor, Period split, init
                                    generations, retained program, cache, wire spellings)
```

`multimux/src/output/dash.rs` keeps `DashOutput`, the `manifest.mpd` route, `MpdOrigin` (the
`ServedEgress`), `render_mpd_at`/`render_ll_dash_mpd_at` (the route glue: resolve the program,
take its `DashState` and window, answer `DashServing` from `RouteDash`) and the golden tests.
`multimux/src/route/mod.rs` keeps `ProgramServing::dash` (a `DashState`), the segment drain it feeds
it from (`dash_cursor`, drained at the top of `dash_window_segments`), the track-spec accessors and
the `cached_mpd` wrapper carrying the render counter.

## 2. What the MPD states

- Period split, `@id`/`@start`/`@duration`, `SegmentTemplate@startNumber`,
  `@presentationTimeOffset`, the `AssetIdentifier` of a connected run, the period-connectivity
  descriptor and the SCTE-35 inband event declaration: every rule and citation is in `render_mpd_at`'s
  documentation.
- Each closed segment as it is, in a `SegmentTimeline` (`S@t` the earliest presentation time, `S@d`
  the segment's own duration); the low-latency flavour lists the segment being cut last. A Period
  without a closed segment states nothing.
- `publishTime` is the time of the render, as the caller gives it (`MpdRequest::published`).
- `timeShiftBufferDepth` is the span of the listed segments; until the window has filled once, at
  least its capacity in target durations; never less than the `suggestedPresentationDelay`.
- `availabilityStartTime` is the presentation origin (`MpdRequest::origin`). The `broadcast-dash`
  model writes both instants with its own formatter.
- The low-latency flavour adds `availabilityTimeOffset`, `availabilityTimeComplete="false"`, a
  part-sized `minimumUpdatePeriod` (the standard one states `PT0S`), a `suggestedPresentationDelay`
  and `ServiceDescription`/`Latency`.

## 3. Not in this module

No HTTP, no tokio, no axum, no `Trunk`, no metric, no clock: those stay in the adapter. The
segment bytes the MPD names are the adapter's shared resource route.
