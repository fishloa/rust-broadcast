# broadcast-client 0.9.0

_Released 2026-12-04._

This release makes a configuration refuse mistakes instead of repairing them, and gives hosts one damage policy and one retry decision across every source. It follows broadcast-client 0.8.0 and adopts the broadcast-core 0.1 and broadcast-net runtime contracts. It is a breaking release: library defaults are gone, configuration structs are built from explicit bounds, and most input methods now take the clock last.

## Highlights

- One `Config::damage_policy` controls every source. HLS, DASH, Smooth, RTSP, SRT, RTP and UDP publish what their readers skipped as `Event::Damage`; with `Fail`, the session ends after the report with `ErrorKind::DamageRefused` (#4243).
- Read-ahead backpressure is available for every pull source. `ReadAhead` bounds how far delivered media runs ahead in media time or accepted bytes; TS-HTTP and interleaved RTSP emit `Action::PauseRead`/`ResumeRead`, while HLS, DASH and Smooth stop scheduling fetches (#4085, #4086). The library chooses no numbers and `Unlimited` never paces.
- A TS-over-HTTP source refuses an invalid configuration at `Session::open`: zero `min_span`, too-small timers, a bad `stall_reconnect` or an unrunnable backoff. `TsHttpConfig::new` now returns `Result`, and `clamped` is deleted (#4702, R6-2, R6-7).
- An SDP-described RTP source demultiplexes by media-section port and then payload type, so two sections sharing a payload type no longer overwrite one another; lost sequence runs are reported once each as damage (R6-4, #4702).
- `mp4_range::RangeReader` is a sans-IO HTTP range driver over the `isobmff` reader: it widens short demands to the caller's `min_fetch`, reports `200` and `416` as typed errors, and now passes `DriverStep::Damage` through to a player.
- The SRT source drives `srt_runtime::CallerLink` instead of its own handshake and ARQ copy, sends Keep-Alives on an idle connection, and reports unparseable datagrams and undecryptable packets once per cause (#4232).

```rust
use broadcast_client::ConnId;

let id = ConnId::new(7);
let n = id.get();
```

## Breaking changes and migration

### Configuration and bounds

- `Config`, `TsHttpConfig`, `UdpConfig`, `PlayoutConfig`, `SrtCallerConfig` and `DashConfig` have no `Default`. Build the plain `bounds` structs (`SessionLimits`, `SessionTimings`, `TsHttpBounds`, `TsHttpTimings`, `UdpReorderLimits`, `SrtTimings`, `DashBounds`, `DashTimings`, `PlayoutLeads`) and pass them; the `DEFAULT_*` constants are no longer library API (#4509). `multimux::client_defaults` holds the numbers that application uses.
- `TsHttpConfig::new` returns `Result<TsHttpConfig, TsHttpConfigError>` and `Config::validate` covers `ts_http`; `max_inflight_segments = 0` and `max_key_failures = 0` are refused (#4702). `TsHttpBounds::max_refused_reason_bytes`, `TsHttpTimings::min_span`, `SessionTimings::tracks_hold_settle` and `SessionLimits::si_gate_capacity` are caller-owned (#4583, #4560).
- `Config::tracks_hold_max_media`/`tracks_hold_max_wall` become `Config::tracks_hold: TracksHold`: `Off` announces as streams resolve, `Bounded { max_media, max_wall }` requires both bounds.
- `bounds::SrtTimings` and `srt::SrtCallerConfig` carry required `drift_window`, `mtu`, `max_flow_window_size`, `handshake_retransmit_after`, `handshake_max_retries` and ARQ bounds (#4702). `SrtCallerConfig::new(timings, udp)` takes `broadcast_net::net::UdpOptions` explicitly (#4664).
- `Config::hls_bounds` carries `hls_runtime::client::ClientBounds` with required `max_segment_failures` and `max_playlist_failures`; a caller that wants retry-forever passes `u32::MAX` (#4243). `Config::smooth` carries `SmoothTuning` (#4489), and `bounds::RtmpPlayBounds` gains `flv_max_resync_bytes` (#4648).
- `Timeouts` and `ReconnectPolicy` have no `Default`, and the failure counter is `broadcast_net::failures` (#4243). `Config::auth_limits`, `healthy_connection`, `max_reorder_ahead`, `max_reported_notices`, `rtsp_limits`, `max_sdp_tracks`, `wake_tick`, `isobmff_limits` and `rtp` bounds are caller-supplied (#4391, #4392, #4390, #4372, #4378).

### Time, verbs and IDs

- Inputs take the clock last: `set_wall_clock(unix, now)`, `select_variant(index, now)`, `on_playback_position(position, now)`, `set_rendered_tracks(tracks, now)`, `hint(hint, now)`, `set_credentials(creds, now)`, `select_audio_rendition(index, now)`. `ConnId` keeps its number private: `new(n)` and `get()`.
- `Action::HttpRequest::byte_range` carries `Option<broadcast_core::range::ByteRange>`; render it with `broadcast_net::range::range_header`. A response to an empty range is refused regardless of status (#4672).
- Wire-contract items come from `broadcast_core`, not `broadcast_common`; runtime modules come from `broadcast_net` (#4403). `WallClock` is `broadcast_net::mono_utc::MonoUtc`.
- Re-exports of other crates' types are deleted: import `Credentials` from `broadcast_auth`, DASH config types from `dash_runtime::client::config`, `ClockSource` from `dash_runtime::timing::clock`, media IR types from `transmux` and buffering types from `buffering_runtime`.
- `ErrorKind::RequestRefused::method` is a `RequestPhase` with `name()`. `TSHTTP` damage policy no longer deserializes. Struct-like error variants are `#[non_exhaustive]`: use `..` in patterns and constructors from other crates.

### Contract

- Follows the broadcast-core 0.1 contract: shared error kinds are `#[non_exhaustive]` with `Kind::new(..)`, bit writes past the end are `OutputBufferTooSmall`, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage reports carry `broadcast_core::ids::TrackId` with `with_*` builders.

## Fixed

- **Configuration:** invalid TS-HTTP timings and zero segment/key counts are refused at open (#4702); Smooth `Retry-After` is covered through the public `Session` for seconds and HTTP-date forms, clamped to `max_retry_after` (#4641); a zero-wait Smooth retry is issued in the same pump (#4462).
- **Requests:** an in-flight request table takes a typed `http::Method`, so an invalid value can no longer be sent as one (#4622); the Smooth source follows redirects and 401 challenges through the shared route helper; one redirect-status table is shared by the HTTP pulls and RTSP source.
- **Damage:** RTP losses are reported with their sequence runs and dropped access units; an MP4 read over ranges reports truncation and `DriverStep::Damage` instead of ending quietly early.
- **Timers:** source microsecond timers round deadlines up to the whole microsecond, so a retry never fires early; with one shared stall-notice schedule, RTSP no longer reports every second for ever (#4433).
- **Tests:** the handshake test that passed with a broken origin was removed; `control_timestamps_count_from_the_start_of_a_slow_handshake` fails without the fix (#4689).

## Full changelog

### Breaking

- `bounds::SrtTimings` and `srt::SrtCallerConfig` carry a required `drift_window` (`NonZeroU32`), the TSBPD drift-sampling window the SRT draft leaves to the caller (#4702).
- A configuration is refused, never repaired (#4702, R6-2, R6-7). `TsHttpConfig::new` returns `Result<TsHttpConfig, TsHttpConfigError>` (the error type is now re-exported at the crate root) and `Config::validate`, which `Session::open` runs, now covers `ts_http`: a zero `min_span` (it made every floor a no-op, so a zero start timeout and zero backoff entries survived and a source could reconnect back to back), a timer below `min_span`, a `stall_reconnect` not at least `min_span` after the notice and a backoff no retry schedule can run are `Error::InvalidConfig(ConfigField::TsHttp(..))`. `TsHttpConfig::clamped` is deleted, and so is the floor `Config::with_timeouts` and `TsHttpConfig::with_timeouts` applied: the timeouts are taken as given and refused when they do not validate. `max_inflight_segments = 0` and `max_key_failures = 0`, which were silently read as 1, are refused (`ConfigField::{MaxInflightSegments, MaxKeyFailures}`).
- An SDP-described RTP source demultiplexes by media section (the `m=` port) and then by payload type within it, instead of by payload type alone: two sections sharing a payload type no longer overwrite one another. A section on a port the source does not receive is not announced and is reported as `DamageKind::TrackDropped`; two sections the bound socket cannot tell apart (one port, one payload type) are refused as `Error::InvalidConfig(UdpSdp)`; a packet for a (port, payload type) no section declares is reported once as damage and counted as malformed, where it was dropped silently (#4702, R6-4).
- `bounds::RtmpPlayBounds` gains `flv_max_resync_bytes`, the bound on the FLV demuxer's scan behind a damaged header (#4648).
- `Action::HttpRequest::byte_range` and the fetch plumbing carry `Option<broadcast_core::range::ByteRange>` (was `broadcast_net::range::ByteSpan`); render the header with `broadcast_net::range::range_header`. A response to an empty range is refused (`HeadVerdict::Refused`), whatever its status (#4672).
- `SrtCallerConfig::new(timings, udp)` takes the socket options as a required `broadcast_net::net::UdpOptions` (new public field `udp`), carried to the host on `Action::UdpConnect` (before, it always carried `UdpOptions::default()`). Pass `UdpOptions::new()` for the system defaults (#4664).
- `Config::tracks_hold_max_media` and `tracks_hold_max_wall` (two `Option<Duration>`, either `None` disabling the hold) are one `Config::tracks_hold: TracksHold` (and `bounds::SessionTimings::tracks_hold`): `TracksHold::Off` announces each stream as it resolves, `TracksHold::Bounded { max_media, max_wall }` holds with both bounds required.
- The `Session` inputs take the clock last, as `Stage::feed` does: `set_wall_clock(unix, now)`, `select_variant(index, now)`, `on_playback_position(position, now)`, `set_rendered_tracks(tracks, now)`, `hint(hint, now)`, `set_credentials(creds, now)`, `select_audio_rendition(index, now)` (was `now` first).
- `ConnId` keeps its number private: `ConnId::new(n)` and `get()` (the public tuple field is gone).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- The sources' microsecond timers round a deadline up to the whole microsecond, so a retry never fires before it.
- `MAX_SERVER_REFUSED_REASON_BYTES` is removed: `bounds::TsHttpBounds::max_refused_reason_bytes` (and `TsHttpConfig::max_refused_reason_bytes`) bounds the `Event::ServerRefused` reason and the RTMP status code. `bounds::TsHttpTimings` gains `min_span` (`TsHttpConfig::min_span`), the floor `with_timeouts` and `clamped` raise timers to; the 1 ms and 2 ms constants are gone (#4583).
- The re-exports of other crates' types are deleted, so a release of one of them is not a release of this crate: import `Credentials` from `broadcast_auth`, `DashBounds`/`DashClockPolicy`/`DashConfig`/`DashTimings` from `dash_runtime::client::config`, `ClockSource` from `dash_runtime::timing::clock`, `TimelineJumpConfig`/`DisplayInfo`/`Sample`/`TrackId`/`TrackSpec`/`AvSync` from `transmux`, and `BufferHint`/`BufferInput`/`InputLog` from `buffering_runtime` (`Hint`, `input_log::Input`, `input_log::InputLog`).
- The live TS-over-HTTP hold's 500 ms settle time and the 65 536-key section-gate capacity are the caller's: `SessionTimings::tracks_hold_settle`, `SessionLimits::si_gate_capacity` (and the `Config` fields of the same names; `ConfigField::TracksHoldSettle` rejects zero). Refs #4560.
- `DashBounds` (re-exported from `dash-runtime`) carries `address` and `utc_max_body_bytes`; the 4 KiB `UTCTiming` body limit the DASH source fixed is the caller's. Refs #4560.
- `bounds::SrtTimings` (and `srt::SrtCallerConfig`) carry `mtu`, `max_flow_window_size`, `handshake_retransmit_after`, `handshake_max_retries` and the `srt_runtime` `arq` bounds the SRT caller advertises and runs on; `bounds::SessionTimings`-style `buffer` configuration is the caller's `buffering_runtime::ControllerConfig`, built with `ControllerConfig::new` (no `Default`).
- The HLS source reports what happened and performs the engine's verdict (#4243): segment and playlist failure counting moved into `hls-runtime`'s `HlsClient::on_failure`. `Config::max_segment_failures` still sets the segment limit; the playlist reload is now counted against `hls_bounds.max_playlist_failures` and gives up with the new fatal `ErrorKind::PlaylistFetchFailed { status }` (`"playlist_fetch_failed"`); a caller that wants the old retry-forever passes `u32::MAX`. `hls_bounds` carries the new required `max_segment_failures` and `max_playlist_failures` (the first is overridden by `Config::max_segment_failures`).
- `Config::smooth` (and `bounds::SourceTuning::smooth`) carries the Smooth engine's `SmoothTuning`; `max_segment_failures` and `max_key_failures` still replace its fragment and manifest give-up counts (#4489, #4243).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The `WallClock` alias is `broadcast_net::mono_utc::MonoUtc`.
- `Timeouts` has no `Default` and `ReconnectPolicy` has no `Default`: the caller names every number. The consecutive-failure counter (`FailureCounter`, `Attempts`, `verdict`) is `broadcast_net::failures`, shared with `dash-runtime` and `smooth-runtime`.
- `tshttp::Config` is serialize-only: `DamagePolicy` no longer deserializes.
- `tshttp::Config` gains `rtp: transmux::RtpStreamLimits` and `rtp_align_held_samples`, used by the RTSP and SDP-described RTP sources; the defaults keep the previous values (4 MiB, 256 units, 16 packets; 256 samples) (#4378).
- `tshttp::Config::max_pes_unit_bytes` and `with_max_pes_unit_bytes` are replaced by `ts_demux: transmux::TsDemuxLimits` and `with_ts_demux`, applied to every TS-carrying source; the caller states every bound, the crate holds no default for it (#4378, #4509).
- The Smooth source paces its own retries from `Config::backoff` and the server's `Retry-After` (the engine emits `Output::Retry`), and a backoff the retry schedule refuses is `Error::InvalidConfig(ConfigField::Backoff)` at `Session::open`, like HLS and DASH, instead of a fatal event after open. A `429`/`503` `Retry-After` on a Smooth fetch now delays the retry.
- `ErrorKind::RequestRefused::method` is a `RequestPhase` (`Describe`/`Setup`/`Play`, `name()` gives the method token) instead of a `&'static str`.
- `avc_access_unit_parameter_sets` now comes from `broadcast-bitstream` and returns that crate's typed parameter-set wrappers; the RTSP path converts them into the `isobmff` newtypes. The NAL/Annex B helpers move there too, and the crate gains the `broadcast-bitstream` dependency.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `Config`, `TsHttpConfig`, `UdpConfig`, `PlayoutConfig`, `SrtCallerConfig` and `DashConfig` have no `Default` (and `Config::default`, `UdpConfig::default` and `PlayoutConfig::default` are deleted): every limit and timing is a required argument built from the plain `bounds` structs (`SessionLimits`, `SessionTimings`, `TsHttpBounds`, `TsHttpTimings`, `UdpReorderLimits`, `SrtTimings`, `DashBounds`, `DashTimings`, `PlayoutLeads`), and `UdpConfig::new(options, reorder)` takes the reorder bounds. The `DEFAULT_*` constants that held the old values are no longer part of the library; `multimux::client_defaults` holds the numbers multimux passes (#4509).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.

### Added

- `Config` carries the bounds the crate fixed: `isobmff_limits`, `rtsp_limits`, `max_sdp_tracks`, `keep_lane_ceiling`, `wake_tick`, `max_unauthenticated_replays`, `max_passes_per_instant`, the DASH engine settings (`DEFAULT_DASH_CONFIG`) and, on `TsHttpConfig`, `max_retry_after`, `stall_notice_repeat`, `stall_notice_growth` and `max_stall_notices_per_poll` (#4391, #4433, #4489).
- `Config::max_reorder_ahead` bounds the pictures the video join tracker holds ahead of the decodable run; past it the run's end advances to the oldest held picture (#4372). `Config::max_reported_notices` bounds the HLS and DASH report-once memories of skipped and dropped tracks, cleared when full (#4374). The caller supplies both (`SessionLimits`); `multimux::client_defaults` holds the numbers multimux passes.
- `Config::hls_bounds` (`hls_runtime::client::ClientBounds`), carried through to the HLS engine; the caller supplies it with `EngineBounds`, and `multimux::client_defaults::DEFAULT_HLS_BOUNDS` holds the values the engine used to fix.
- `SrtCallerConfig::cadence`: the SRT link's protocol cadence, defaulting to `srt_runtime::link::DEFAULT_CADENCE`; the key-refresh entropy is the existing `entropy_seed` (#4390, #4429).
- `Config::auth_limits` and `DEFAULT_AUTH_LIMITS`: the cookie-jar and challenge bounds handed to `broadcast_auth::AuthState` (#4392).
- `Event::attempt_failure` and `AttemptFailure`: the typed class of failure an event reports to a host that owns reconnection (not found, refused, auth required, request refused by phase, connection ended, permanent, fatal). A host maps a class to its own error and retry decision instead of matching events and method strings.
- `Config::healthy_connection` and `TsHttpConfig::healthy_connection` (with `with_healthy_connection`): how long a connection must stay up before its retry series restarts from its first step, defaulting to `events::DEFAULT_HEALTHY_CONNECTION` (30 s). `source::fetch::retry::ReconnectTimer` now drives `broadcast_common::backoff::ConnectionState`, the workspace's one reconnect state, and takes the span.
- An SDP-described RTP source (`udp` / `rtp` with an SDP) reports each lost RTP
  sequence number run as one `Damage` (`MediaUnitDropped`, `Degraded`, located at
  the first lost sequence number) and each access unit the loss dropped as one
  more; both come from the depacketiser's own loss record, which the source
  previously never read. A loss is decided once the depacketiser's reorder window
  is exhausted, or at end of stream: a sender that stops right after a loss is
  reported at the next flush, not on a clock.
- `Config::damage_policy` (with `with_damage_policy`) is one policy for every
  source: each source's engine is configured from it, so HLS, DASH, Smooth,
  RTSP, SRT, RTP and UDP publish what their reader skipped as
  `Event::Damage` and, with `Fail`, end the session at the report with a fatal
  `ErrorKind::DamageRefused` after the report itself.
- The RTP/UDP path reports what its reorder buffer and the TS demuxer gave up
  on, and the SRT path reports every packet run the delivery engine dropped.
- A refused `SETUP` in the RTSP source drops that media section
  (`Event::Damage` `TrackDropped`, plus the existing `TrackDropped` error) and
  the other sections still play; the connection is retried only when no track
  is left. A malformed RTCP datagram and an arrival-time (provisional) A/V
  alignment are reported once per connection.
- The HLS source forwards the client's playlist, delta, media-sequence and
  segment-duration reports, passes the fetch status through as the skip reason
  when it gives up on a segment (404, 410, timeout), and maps a policy refusal
  to a fatal `ErrorKind::DamageRefused` after publishing the report, instead
  of retrying onto the same damage.
- `Event::Damage(broadcast_core::damage::Damage)` (and the session-level
  `tshttp` event of the same name): a player learns every skip its reader
  tolerated, in order with the samples around it.
  `TsHttpConfig::damage_policy` (with `with_damage_policy`) decides what each
  report means: `Report` for everything by default, or `Fail`, which ends the
  session with the typed `transmux::Error::Damage` carrying the same report.
- `mp4_range::RangeReader` yields `DriverStep::Metadata` with the movie's and
  each track's typed metadata (`Metadata` is owned by the driver and borrowed
  by the step), instead of dropping the reader's metadata step.
- `mp4_range::RangeReader`, a sans-IO HTTP range driver over the `isobmff`
  reader: `poll` yields `RangeAction::{Fetch, Step, Done}`, and the caller
  reports each HTTP answer with `on_status`/`on_range`. A demand shorter than
  the caller-supplied `min_fetch` is widened to it and later demands inside
  the window are served from it, so a remote `moov` costs a bounded number of
  requests; the held window is bounded by `min_fetch` plus the reader's
  largest single demand. `200` (a full body) and `416` are the typed
  `RangeError::RangeNotSupported`/`RangeNotSatisfiable`. It is a helper, not
  yet a `Session` source kind. `isobmff` is now a direct dependency.
- Optional read-ahead backpressure for every pull source: `ReadAhead` selects a media-time bound, an accepted-byte bound, both, or `ReadAhead::time_and_bytes(core::time::Duration::from_secs(3600), 1 << 40)`, passed as the required `read_ahead` argument of `tshttp::Config::new` (there is no default). The session measures how far delivered media runs ahead of the playback position, in media time and in bytes of media still ahead of it (accepted bytes attributed to delivered samples in 100 ms presentation slices, so bytes the player has passed stop counting), and stops pulling once either bound is reached, restarting once both fall under half. TS-over-HTTP and RTSP over interleaved TCP emit `Action::PauseRead`/`Action::ResumeRead` so a host stops and restarts reading the socket (TCP flow control then holds a recording's server), and `Session::read_paused` answers the same question; HLS, DASH and Smooth stop scheduling the next segment or fragment request instead, and a request already in flight completes. A DASH session with a limit configured issues one media request per representation at a time, because the runtime otherwise offers a static presentation's whole segment list at once and the gate could only close after the last request. The library chooses no numbers and imposes no maximum or minimum beyond non-zero; `Unlimited` never paces a source, so memory is bounded only by the host's own buffering. A deliberate pause suppresses the stall timers and causes no buffer pause or reconnect (#4085, #4086).

### Changed

- `Config::dash_limits` (and `bounds::EngineBounds::dash_limits`) is the MPD parse bound a DASH source reads under; `Config::max_manifest_bytes` still replaces its `max_bytes`. It was the `broadcast-dash` default (#4489).
- Test support and examples supply hls-runtime's new `ClientBounds::max_outstanding_resource_fetches`. #4368
- The refused-response `Content-Type` check parses the media type with the `mime` crate (now the workspace's one media-type crate in the dependency policy) instead of a hand-written tokenizer, so a `;` inside a quoted parameter no longer starts a new one (#4434).
- TS-over-HTTP, RTMP and RTSP share one stall-notice schedule (`tshttp::notices`): the repeat grows by `stall_notice_growth`, where RTSP used to report every second for ever (#4433). The RTSP engine's replay cap is `RtspLimits::max_auth_retries`; the source keeps no second count (#4427).
- The HLS, DASH and Smooth sources give their engines `Config::max_queued_bytes` as the required output bound, the RTSP and RTP sources give theirs `Config::max_queued_events` as the loss-event cap, and the sources poll again after draining, so a burst larger than the bound resumes (#4367).
- the SI demux gate capacity is now this application's own constant (65 536, unchanged behaviour) since dvb-si no longer defaults it (#4384).
- `Config::healthy_connection` and `Config::ts_http.healthy_connection` share one default constant (`DEFAULT_HEALTHY_CONNECTION`); the TS-HTTP copy is deleted.
- The Smooth source follows redirects and `401` challenges through `fetch::inflight::route_head` like HLS and DASH (one `Routed` trait for the requests it can route) instead of a hand-copied replay.
- ABR selection is `broadcast_common::abr`: `Config::variant_policy` is an
  `abr::Policy`, and the DASH and Smooth sources convert their qualities into
  `abr::Variant` for the one `choose_variant`. The HTTP/RTSP/WHIP AVC
  completion is `transmux::complete_avc_config`, and the HLS, DASH and Smooth
  runtimes it drives demux fMP4 through `transmux::segment_demux::SegmentDemux`
  (issue #4244).
- The datagram ingest's reorder, gap-skip and drain arithmetic is `rtp_packet::ReorderBuffer`, and its aligned-TS check is `rtp_packet::payload::mp2t::is_aligned_ts`; behaviour is unchanged (#4245).
- The RETRY SERIES ONE OWNER (issue #4243): `source::fetch::retry::ReconnectTimer` now drives
  `broadcast_common::backoff::ConnectionState`, the workspace's one reconnect state (attempt
  counter, connection start, the caller's healthy span, the next wait), instead of keeping its
  own copy of the healthy-reset rule. `Config::healthy_connection` and
  `TsHttpConfig::healthy_connection` (with `with_healthy_connection`) are the caller's span,
  defaulting to `DEFAULT_HEALTHY_CONNECTION` (30 s).
- The Smooth Streaming source routes a response head through `source::fetch::inflight::route_head`,
  the same redirect and 401 replay DASH and HLS use, instead of a hand-copied version of it.
- There is one redirect-status table, `redirect::REDIRECT_STATUSES`, shared by the HTTP pulls,
  the session and the RTSP source, instead of a second copy of the same five codes beside it.
- The random-access-point kind a join reports is `broadcast_bitstream::RapKind`
  (the classifier moved there with the NAL parsers), not a `transmux` type.
- The RTSP source completes an in-band AVC config through
  `transmux::complete_avc_config` instead of its own copy of that walk.

### Fixed

- Removed the test `a_handshake_that_took_long_does_not_change_when_the_first_packet_is_released`: it passed with the handshake origin broken (the simulated peer anchors its time base on the first packet, so a constant shift is invisible); `control_timestamps_count_from_the_start_of_a_slow_handshake` fails without the origin (#4689).
- Smooth pull `Retry-After` is now covered through the public `Session`: a fragment and a manifest answering 429/503 are re-requested no sooner than the header says (seconds and HTTP-date forms), clamped to `max_retry_after`, with the first backoff step as the floor (#4641).
- The in-flight request table takes a typed `http::Method` instead of a string it turned into `GET` when it was not a valid method name; a value that is not a method can no longer be sent as one (#4622).
- A Smooth retry whose wait is zero is issued in the same pump instead of waiting for the next one (#4462).
- The `srt://` source drives `srt_runtime::CallerLink` instead of its own copy of the caller
  handshake, ARQ receiver, TSBPD scheduler and payload cipher (#4232). It now also sends
  Keep-Alives on an idle connection, and reports an unparseable datagram, a refused payload and
  an undecryptable packet as `Damage` once per cause.
- An MP4 opened over HTTP ranges now tells the reader the representation's
  total length as soon as the first `Content-Range` states it, so a truncated
  representation is reported as truncated instead of quietly ending early.
- A damaged MP4 read over ranges now reaches the caller as
  `DriverStep::Damage` (the range driver already passed the reader's steps
  through; the reader's channel changed shape), so a player sees what was
  skipped and a `DamagePolicy` that fails stops the read with the report.

---

Published from tag `broadcast-client-v0.9.0`.
