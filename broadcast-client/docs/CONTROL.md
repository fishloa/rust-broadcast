[broadcast-client: control and DASH][control] · [broadcast-client README][crate-readme] · [docs.rs](https://docs.rs/broadcast-client) · Other pages: [sources][sources] · [host contract][host] · [control and DASH][control] · [mutation tables][mutation_tables]

## Read-ahead backpressure

A live source arrives at the rate it plays; a recording over HTTP arrives at network speed. Every
pull source honours one optional, caller-set read-ahead limit (`ReadAhead`, a required argument of
`tshttp::Config::new` with no default): `ReadAhead::Unlimited`, the host's explicit choice, paces nothing, and
`ReadAhead::time`, `ReadAhead::bytes` or `ReadAhead::time_and_bytes` bound how far delivered media
may run ahead of the position reported with `Session::on_playback_position`.

- **TS-over-HTTP** stops host reads: `Action::PauseRead { conn }` is emitted once either bound is
  reached and `Action::ResumeRead { conn }` once both fall under half of it (TCP flow control then
  holds the server). `Session::read_paused(conn)` answers the same question.
- **RTSP over interleaved TCP** does the same for its one connection, and a deliberate pause is not
  a stall: the stall notice, no-data starvation and stall reconnect do not run while reading is
  paused.
- **HLS, DASH, Smooth** stop scheduling the next segment or fragment request while the gate is
  closed, and a request already in flight completes; nothing is emitted for a connection, so
  `Session::read_paused` stays `false`. A DASH session with a limit configured issues one media
  request per representation at a time, because the runtime otherwise offers a static
  presentation's whole segment list at once.

The measure and its hysteresis live in one place (`read_ahead.rs`) for every source: media time is
the latest delivered presentation end minus the playback position, and bytes are the media the player
has not passed yet, segments still arriving included. Playlists, answers and other bytes that are no
media do not count. Unplayed media stays under the byte limit plus the requests or the access unit in
flight, and a reader whose player has nothing left to play is never held: report the position of the
frame on screen, the session asks for a wake (`Action::WakeAt`) if that was the last one. Only audio
and video are measured, so a stream of data tracks alone is not paced. A limit with no bound, or a zero bound, is
`Error::InvalidConfig(ConfigField::ReadAhead)`. UDP, RTP, SRT and RTMP are not paced: a slow host
drops datagrams at the socket and `srt-runtime` bounds what it holds.

## Buffer events

`Event::Buffer(Start|Pause|Resume)` has two engines. Live TS-over-HTTP is driven by
`buffering-runtime` (`Config::buffer`). HLS (live and VOD) and finite TS (a response with
`Content-Length`, `Event::Finite`) use a deterministic playout gate (BC-5, `Config::playout`,
`PlayoutConfig`): `Start { at }` once every rendered track has buffered `start lead` past the
origin (the first sample of the first rendered video track, else audio; the minimum of the
tracks' media ends decides), at the end of the stream if it ends first; `Pause` when the playback
position reported with `Session::on_playback_position` reaches `pause_lead` (default 0) of the
buffered media and the stream has not ended; `Resume` once the lead past the held position reaches
the resume lead, or at once when the stream ends while paused. A position the host reported before
`Start` is discarded at `Start`: report the position again only after applying `Start.at`. `BufferEvent::Pause` carries `reason: PauseReason` (`NoData`, `DataArriving`, `Discontinuity`, `Reprime`): live TS-over-HTTP maps `buffering-runtime::Reason` (a silent source gives `NoData`, a lead that exhausts while chunks still arrive gives `DataArriving`, a baseline reset gives `Discontinuity`, a voluntary re-prime gives `Reprime`); playout pauses report `DataArriving`. `Session::buffer_stats()` returns `BufferStats` (`stalls`, `reprimes`, `discontinuities`, `longest_freeze`) for the live TS-over-HTTP controller.

A `Discontinuity`, `rejoin()`,
variant switch or `reconnect()` resets the gate and `Start` fires again from the new timeline. Leads: `vod_start_lead` 1 s, live HLS
`min(3 x EXT-X-TARGETDURATION, live_start_lead)` with `live_start_lead` 6 s,
`resume_lead` defaults to the start lead and is never less than `pause_lead` plus 1 us (a
smaller value would pause and resume on every update). A `set_rendered_tracks` made before the gate
engages (finite TS) is applied when it does. Separate audio renditions join the minimum.

Offline replay: set `Config::record_buffer_inputs` and drain `Session::drain_buffer_inputs()` (bounded by `max_recorded_buffer_inputs`, drops counted by `dropped_buffer_inputs()`); with `buffer_input_log_config()` and `buffer_input_log_seed()` the inputs form a `buffering_runtime::input_log::InputLog` whose text replays through `InputLog::replay`.

## Timeline jumps

A new timeline that no TS discontinuity flag announces (origin restart, a recorder looping a file, a
channel swap behind one URL) is detected by the session itself (`Config::timeline_jump`,
`TimelineJumpConfig`, on by default; `None` disables it). Per video track, between consecutive kept
samples (`join` not `Drop`), a step below `-backward` (1 s) or above the session-clock time
between the two deliveries plus `forward_slack` (5 s) starts a new timeline; inside one burst the
elapsed time is zero. Audio is watched the same way only for the first rendered audio track of a
stream without video. Before the first sample of the new timeline the session emits
`Event::Discontinuity`, re-arms the join, hints `PcrDiscontinuity` (live TS), and resets the playout
gate, so `Start`/`Resume` follows from the new timeline's media. B-frame reordering stays far inside
the backward threshold. Applies to TS-over-HTTP, HLS (main and audio rendition) and RTSP.

After a detected jump every other track delivers nothing until its first sample lies within
`forward_slack` of the new timeline's first sample (trailing samples of the old timeline queued
behind the late video sample are dropped, counted by `Session::stale_samples_dropped()`). A PCR
discontinuity that coincides with a jump hints and re-arms once. A reconnect, a `Discontinuity`
from a new connection or a jump re-arms the live join and the buffering controller (the reconnected
stream waits for an IDR and `Start`/`Resume` follow from the new timeline). Buffer positions
are the time stamps converted to 27 MHz; a timeline whose first kept sample has a negative time stamp
(a jump whose unrolled timestamps go below zero) is measured from that sample, so `0` is the first
kept sample and positions never clamp to a flat zero.

## Encrypted HLS

`METHOD=AES-128` playlists are decrypted inside the session: the key request is a normal request
(origin-scoped credentials, cookies and `extra_headers`, own redirect budget, `hls_key_timeout`,
`max_key_bytes`, shared retry/backoff) and the key is cached for the session. `Event::Error { kind,
fatal }` reports why playback cannot proceed: `ErrorKind::UnsupportedEncryption` (SAMPLE-AES,
FairPlay/Widevine key formats, ...) is fatal immediately; `KeyFetchFailed`, `BadKey` and
`DecryptFailed` are reported once while the session retries and become fatal after
`Config::max_key_failures` consecutive failures. A failed `EXT-X-MAP` initialization-section fetch (any
status, a transport error, a timeout) is retried the same way, VOD and live alike, and reported as
`ErrorKind::InitFetchFailed { status }`, and an init that arrives but holds no `moov` box as
`ErrorKind::InitDecodeFailed`: once while retrying, fatal after `max_key_failures` consecutive failures
with no decoded samples in between. A fatal error closes all connections and the session
goes silent. 401/403 on a key request stay `AuthRequired`/`AuthRejected`/`Forbidden`.

## Clock, `Retry-After` dates and the DASH knobs

The session never reads a clock. Besides the monotonic `now` every call takes, a host can give it
the UTC time once:

- `Session::set_wall_clock(unix: jiff::Timestamp, now: Instant)`: "at the monotonic instant `now` my UTC clock read
  `unix`" (POSIX time, no leap seconds). Read both clocks back to back. Call it any time and as often as you
  like (after `open` and before the first `poll`, every ten minutes, on a system clock-change notification,
  after a device wakes): the latest call replaces the previous anchor, an earlier `now` than a previous call
  is accepted, no value is rejected.
- What it changes today: an HLS `429`/`503` whose `Retry-After` is an HTTP-date (RFC 9110 5.6.7: IMF-fixdate,
  RFC 850 and asctime forms) waits until that date, counted from the anchor, clamped to 60 s like the
  delta-seconds form, and never shorter than the backoff step. With no anchor the date is counted from the
  response's own `Date` header (the server's clock cancels out); with neither the header is ignored as before.
  A date in the past waits nothing extra; garbage is ignored.
- DASH uses the anchor for dynamic MPDs only (segment availability and the live edge are defined on UTC); a
  static MPD and every other source need no clock. The anchor is the second rung of the clock ladder: a
  measured `UTCTiming` comes first (it is the packager's own time authority, sampled by the session through
  its own requests), then `set_wall_clock`, then the MPD response's `Date` header; with `DashClockPolicy::PreferHost`
  the host clock comes first and no `UTCTiming` request is made. A dynamic MPD with no source at all is the
  fatal `ErrorKind::ClockUnavailable`. Call `set_wall_clock` between `Session::open` (which performs no I/O)
  and the first `poll`; calling it later or again is fine and a step is detected and followed.
- `Event::ClockSynced { source: ClockSource, uncertainty_us }` is emitted by the DASH source when it first has
  a UTC clock and when the clock's source changes (not on a re-sync from the same source), before the first
  sample that depends on it. `ClockSource` is `UtcTiming`, `Host` or `MpdDate`; `uncertainty_us` is the
  half-width of the error bar.
- `Action::HttpRequest::method` is an `http::Method`, `GET` or `HEAD` (the DASH `http-head` clock method issues
  `HEAD` for a `UTCTiming` element): pass `method` through and do not assume GET. A `HEAD` response has no
  body; the session ignores its `Content-Length`.
- `Config::dash: DashConfig` holds the DASH-only knobs (`clock_policy`, `utc_timeout` 2 s, `utc_wait`
  5 s, `utc_max_rtt` 2 s, `utc_resync` `Some(600 s)`, `host_clock_uncertainty` 500 ms, `live_delay: Option<Duration>`,
  `availability_margin`, `early_retry` 250 ms, `early_retry_cap`, `early_grace` 1 s, `min_mpd_refresh` 1 s,
  `missing_tail_max`, `forced_resync_min_gap`, `http_ntp_resolution`, `live_delay`,
  `use_availability_time_offset`, `cross_origin_urls`), every span a `Duration`. `Session::open` rejects, as
  `Error::InvalidConfig { field: "dash.<name>" }`, a zero `utc_timeout`, `utc_wait`, `utc_max_rtt`,
  `utc_resync` (`Some(Duration::ZERO)`), `early_retry` or `min_mpd_refresh`, and a `utc_wait` shorter than
  `utc_timeout`; it does so for every source kind, because a config is a value, not a promise to play DASH.
  `utc_resync: None` never re-syncs on age; any `Duration` is accepted, zero excepted, and zero is accepted
  for `host_clock_uncertainty`, `availability_margin`, `early_grace` and `live_delay`.

## DASH

`SourceKind::Dash` plays an MPD through `dash-runtime`: static (VOD) and dynamic (live) presentations,
`SegmentTemplate` (`$Number$`, `$Time$`), `SegmentTimeline`, `SegmentList` and `SegmentBase` with a `sidx`
(on-demand profile), multiple Periods, fMP4/CMAF segments. The host makes the requests the session asks for
and answers them exactly as for HLS; what differs is below.

**Host contract.**
- `set_wall_clock` between `open` and the first `poll` (see the clock section): without it a dynamic MPD with
  neither `UTCTiming` nor a `Date` header is fatal. Static MPDs need nothing.
- Pass `Action::HttpRequest::method` through (`HEAD` occurs) and honour `byte_range` (`(offset, length)`):
  init segments, `sidx` indexes and on-demand subsegments are byte-range requests. A server that ignores `Range`
  and answers `200` with the whole file is handled (the range is cut out); a `206` must carry an exact
  `Content-Range`.
- The MPD refresh is conditional: the session sets `If-None-Match` / `If-Modified-Since` from the last
  `ETag` / `Last-Modified`, and a `304` is accepted. Report response headers verbatim, `Date`, `ETag`,
  `Last-Modified` and `Set-Cookie` included.
- Cookies, `Config::extra_headers` and credentials ride on every request to the session origin (the MPD's) and on
  no request to another origin: a `UTCTiming` server or a CDN `BaseURL` on another origin gets none. Redirects
  follow `max_redirects` per request; the final URL of an MPD redirect becomes the base of every relative
  reference (ISO/IEC 23009-1 A.11), a `Location` element in the MPD wins over it.
- Samples carry the container media timeline (`tfdt`), not a Period-rebased one. `Event::Discontinuity` marks a
  Period that does not continue the previous one (no `urn:mpeg:dash:period-continuity:2015` signal or a changed
  init), a skipped segment and a live join that fell behind.

**Shared knobs.** `max_redirects`, `extra_headers`, cookies, `variant_policy` (`max_bandwidth`, `max_height`,
`supported_codecs`), `preferred_audio_language`, `auto_select_audio`, `backoff`,
`max_segment_failures`, `max_inflight_segments`, `request_timeout` (MPD, init, index), `segment_timeout`, `segment_inactivity_timeout`,
`max_manifest_bytes` (MPD), `max_segment_bytes`, `max_key_failures` (consecutive init and MPD-parse failures), `DashBounds::address` and `DashBounds::utc_max_body_bytes`,
`playout`, `timeline_jump` and `max_queued_events` apply as for HLS. A `UTCTiming` request is bounded by
`dash.utc_timeout` and its body by `DashBounds::utc_max_body_bytes` (which the host supplies). `Config::hls_key_timeout` and `max_key_bytes` are HLS-only.

**What the host sees.** `Event::Variants` lists the Representations of the video AdaptationSets of the current
Period in MPD order (`VariantInfo::url` is the Representation's initialization URL) and, as `renditions`, the
audio AdaptationSets (`name` is the first `Label`, else `@lang`, else the first Representation's `@id`; `default`
is Role `main`; `url` is the init URL). It is emitted once per Period. `select_variant(i)` takes an index into
those variants, `select_audio_rendition(Some(i))` an index into those renditions (`None` stops audio; it starts
again with a later `Some`). A choice takes effect at the next segment boundary and is kept across Periods by
Representation properties (bandwidth, size, codecs) and by rendition name and language, else the Period's own
pick stands. Automatic audio selection follows `preferred_audio_language` (BCP 47 prefix, ASCII
case-insensitive, never a commentary or description role), then Role `main`, then the first set;
`auto_select_audio = false` plays video only until a rendition is chosen. Track ids are 1-based, video then
audio, session-global and stable across a Representation switch (`AUDIO_TRACK_ID_OFFSET` is HLS-only).
`Status`: `Establishing` at the first successful response, `Live` at the first sample, `NotFound` for a 404/410
of the first MPD, `Reconnecting` from every scheduled retry, `Ended` when every selected segment of a
presentation that ends was delivered. The playout gate runs in VOD mode for a static MPD and in live mode for a
dynamic one, with a start lead of `min(3 x maxSegmentDuration, playout.live_start_lead)`.

**Errors.** `MpdParse { reason }` (`xml`, `invalid_utf8`, `not_mpd`, `invalid`, `too_large`; non-fatal, once per
kind until samples arrive, fatal after `max_key_failures` consecutive bodies with no good MPD between),
`MpdInvalid { reason }` (no Period, no playable Representation, missing `availabilityStartTime`; fatal),
`UnsupportedAddressing { reason }` (an `MPD@type="list"` presentation is fatal, as `presentation_type_list`; a Representation that cannot be addressed
or leaves the MPD origin under `cross_origin_urls = false` is dropped, non-fatal, and fatal only when nothing is
left), `UnsupportedFeature { feature }` (`preselection`, `xlink`, `mpd_patch`, `event_stream`, `low_latency`,
`utc_timing_scheme`, `utc_cross_origin`; once per feature per session, never fatal), `LiveEdgeLost` (the session
fell outside the time-shift window and continued at the oldest segment still there, with a `Discontinuity`),
`ClockUnavailable` (fatal), plus the shared `UnsupportedEncryption`, `TrackDropped` (subtitles, TS and WebM
segments, trick modes, dependent Representations), `UnsupportedContainer` (`non_fragmented_mp4` is fatal),
`SegmentFetchFailed` (fatal for a static MPD at `max_segment_failures`, a skipped segment plus a `Discontinuity`
for a live one), `InitFetchFailed`, `InitDecodeFailed` and `BodyTooLarge`.

**Supported and not.**

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ISO/IEC 23009-1, static MPD | VOD play to `Ended` | client | Seeking |
| ISO/IEC 23009-1, dynamic MPD | Live edge, time-shift window, refresh (needs a clock, see above) | client | none known (not compared with the text) |
| ISO/IEC 23009-1, segment addressing | `SegmentTemplate` (`$Number$`, `$Time$`, `$Bandwidth$`, `$RepresentationID$`, widths), `SegmentTimeline`, `SegmentList`, `SegmentBase` with `sidx` | client | Hierarchical `sidx`, open-ended byte ranges, `data:` URLs, segment sequences, `MPD@type="list"` (typed errors) |
| ISO/IEC 23009-1, Periods | `period-continuity` is honoured; `period-connectivity` is treated as a discontinuity | client | none known (not compared with the text) |
| ISO/IEC 23009-1, `UTCTiming` | `direct`, `http-xsdate`, `http-iso`, `http-ntp`, `http-head` | client | `ntp` and `sntp` (skipped with `UnsupportedFeature`) |
| ISO/IEC 23009-1, `BaseURL` | Alternates and DVB `@priority` | client | `@weight` is not used |
| ISO/IEC 23009-1, Representations | Video and audio Representation switching, audio set switching (`select_variant`, `select_audio_rendition`) | client | Automatic ABR |
| ISO/IEC 23009-1, low latency | Played at segment granularity (`UnsupportedFeature { feature: "low_latency" }`) | client | Part-level low-latency play |
| ISO/IEC 23009-1, events and patches | `EventStream`, `InbandEventStream`, `Preselection`, MPD patch and xlink are reported and not used; xlink `resolve-to-zero` is honoured | client | Using them |
| ISO/IEC 23009-1, tracks | Video and audio in fragmented MP4 | client | Subtitles, WebM, MPEG-2 TS segments and trick modes are dropped (`TrackDropped`) |
| ISO/IEC 23001-7, CENC and CBCS | Encrypted streams are refused (`UnsupportedEncryption`) | client | Decryption |

**Verification.** `tests/it/dash_matrix.rs` injects 45 fault kinds (transport and status faults, `UTCTiming`,
MPD-refresh, Period-churn, `sidx`, `425`/`Retry-After`, container and host-clock faults) into eight presentation
shapes at each request class, once and permanently, and asserts the fault was applied; its exhaustiveness guard
fails when a fault or request class has no row. The `dash_session` fuzz target drives a whole `Session` over DASH.
`tests/e2e_livesim2.rs` plays 30 s of live DASH from DASH-IF livesim2 (pinned) over real HTTP in seven shapes
and asserts samples flow, no segment is requested before it exists (strictly so under an exact host clock),
and no segment is missing or repeated. It skips loudly when livesim2 is not installed and fails under
`REQUIRE_LIVESIM2=1` (the `dash-e2e` CI job). `tests/it/no_clock_guard.rs` bans clock reads in this crate and in
`dash-runtime`.

[control]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/CONTROL.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/README.md
[host]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/HOST.md
[mutation_tables]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/MUTATION-TABLES.md
[sources]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-client/docs/SOURCES.md
