# dash-runtime: the live-origin engine (`server`, issue #4229)

Status: shipped. `server` holds what an HTTP origin needs to serve a dynamic MPD, moved out of
`multimux/src/output/dash.rs` and `multimux/src/route/mod.rs`, which keep only the axum route. The
MPD bytes are unchanged by the move: every multimux DASH golden and end-to-end test passes as it
was written. Line numbers below are the moved code's new homes.

## 0. Decisions

| # | Question | Decision | Why |
|---|---|---|---|
| D1 | Where the origin lives | New module `dash_runtime::server`, mirroring `hls_runtime::server::HlsOrigin` (the HLS counterpart `multimux` already only adapts) | the engine is DASH, not HTTP: an adapter that owns it cannot be tested without a runtime, and a second origin would drift from the first |
| D2 | What the caller supplies | `DashState::drain` takes the caller's segment-log drain (`SegmentCursorItem`s) plus an init-generation lookup; the presentation `origin` is an argument to every render | no clock read, no `Trunk` construction, no tokio: the state is a value the adapter feeds |
| D3 | Where the MPD is assembled | `render_mpd_at` plans the Periods, renders each through `transmux::DashPackager` and places them in one `broadcast_dash::Mpd` | the packager stays the one per-Period writer; `broadcast-dash` stays the one MPD model |
| D4 | Cache | `DashState::cached_mpd(stamp, flavour, render)` renders once per `MpdStamp` (media publish counter, origin setter epoch, track-spec epoch) and flavour | the same one-render-per-update rule the adapter had (#2526); the counter the test reads stays in the adapter |
| D5 | Lookups beyond one program | `DashServing` trait (`retained_track_specs_at`, `first_period`, `current_init_generation`) | the two lookups answer from different programs (a retained predecessor's state), which one `DashState` cannot see |
| D6 | Wire strings | `availabilityStartTime` and `publishTime` render through `broadcast_dash::xs_datetime::format_xs_datetime`; `format_iso8601` is its whole-second spelling | one `xs:dateTime` codec in the workspace; the multimux `format_iso8601*` pair is deleted |
| D7 | Period identity | `PeriodAnchor`/`PeriodCursor` unchanged, at `dash-runtime/src/server/mod.rs` | a move, not a redesign; the identity rules it encodes are cited on the type |

## 1. Layout

```
dash-runtime/src/server/mod.rs      DashState, DashWindowSegment, PeriodAnchor, PeriodCursor,
                                    PeriodRun/period_runs, PeriodPlan/period_plans, DashServing,
                                    render_mpd_at, render_period_document, assemble_mpd,
                                    PeriodDocument, select_representable_track, DashFlavour,
                                    MpdStamp, PresentationEpoch, format_iso8601, publish_time,
                                    xs_duration_secs, ASSET_ID_SCHEME, FIRST_SEGMENT_NUMBER,
                                    DEFAULT_REPRESENTATION_TRACK
dash-runtime/tests/it/server_engine.rs   the owner-crate tests (cursor, Period split, init
                                    generations, retained program, cache, wire spellings)
```

`multimux/src/output/dash.rs` keeps `DashOutput`, the `manifest.mpd` route, `MpdOrigin` (the
`ServedEgress`), `render_mpd_at`/`render_ll_dash_mpd_at` (the route glue: resolve the program,
take its `DashState` and window, answer `DashServing` from `RouteDash`) and the golden tests.
`multimux/src/route/mod.rs` keeps `ProgramServing::dash` (a `DashState`), the segment drain it feeds
it from (`dash_cursor`, drained at the top of `dash_window_segments`), the track-spec accessors and
the `cached_mpd` wrapper carrying the render counter.

## 2. Behaviour kept where it was decided

- Period split, `@id`/`@start`/`@duration`, `SegmentTemplate@startNumber`,
  `@presentationTimeOffset`, the `AssetIdentifier` of a connected run, the period-connectivity
  descriptor and the SCTE-35 inband event declaration: every rule and citation moved verbatim to
  `render_mpd_at`'s and `render_period_document`'s documentation.
- `publishTime` is the wall clock the newest listed segment became available at, whole
  milliseconds (`origin` plus that segment's end on the program timeline), and the full
  `xs:dateTime` the model writes (a fractional `availabilityStartTime` is reproduced exactly).
- `availabilityStartTime` is the presentation origin rendered whole-second through
  `format_iso8601` (the multimux goldens pin the `...T22:13:20Z` spelling), carried as the text
  `transmux`'s packager field holds; `publishTime` is set as the `jiff::Timestamp` the
  `broadcast-dash` model holds, so the model writes it with its own formatter.
- The low-latency flavour adds `availabilityTimeOffset`, `AvailabilityTimeComplete=false` and a
  part-sized `minimumUpdatePeriod` to the same document, plus `ServiceDescription`/`Latency`.

## 3. Not in this module

No HTTP, no tokio, no axum, no `Trunk`, no metric, no clock: those stay in the adapter. The
segment bytes the MPD names are the adapter's shared resource route.
