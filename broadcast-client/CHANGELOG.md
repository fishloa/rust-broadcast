# Changelog

All notable changes to `broadcast-client` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Breaking

- `bounds::SrtTimings` (and `srt::SrtCallerConfig`) carry `mtu`, `max_flow_window_size` and the `srt_runtime` `arq` bounds the SRT caller advertises and runs on; `bounds::SessionTimings`-style `buffer` configuration is the caller's `buffering_runtime::ControllerConfig`, built with `ControllerConfig::new` (no `Default`).

### Breaking

- RTMP pull limits are the caller's: `bounds::EngineBounds::rtmp_play` / `Config::rtmp_play` (`bounds::RtmpPlayBounds`: the `rtmp_runtime` client limits, chunk size, window and play buffer) replace `RtmpClientConfig::default()`. `TsHttpConfig::max_reconnect_attempts` is a `broadcast_net::backoff::RetryLimit` (`Forever` or `AtMost`), carried in `bounds::TsHttpBounds`, instead of an `Option<u32>` whose `None` meant for ever; `ReadAhead::Unlimited` stays as the caller's explicit choice.

### Changed

- `Config::dash_limits` (and `bounds::EngineBounds::dash_limits`) is the MPD parse bound a DASH source reads under; `Config::max_manifest_bytes` still replaces its `max_bytes`. It was the `broadcast-dash` default (#4489).
- Test support and examples supply hls-runtime's new `ClientBounds::max_outstanding_resource_fetches`. #4368

- The refused-response `Content-Type` check parses the media type with the `mime` crate (now the workspace's one media-type crate in the dependency policy) instead of a hand-written tokenizer, so a `;` inside a quoted parameter no longer starts a new one (#4434).

### Added

- `Config` carries the bounds the crate fixed: `isobmff_limits`, `rtsp_limits`, `max_sdp_tracks`, `keep_lane_ceiling`, `wake_tick`, `max_unauthenticated_replays`, `max_passes_per_instant`, the DASH engine settings (`DEFAULT_DASH_CONFIG`) and, on `TsHttpConfig`, `max_retry_after`, `stall_notice_repeat`, `stall_notice_growth` and `max_stall_notices_per_poll` (#4391, #4433, #4489).
- `Config::max_reorder_ahead` bounds the pictures the video join tracker holds ahead of the decodable run; past it the run's end advances to the oldest held picture (#4372). `Config::max_reported_notices` bounds the HLS and DASH report-once memories of skipped and dropped tracks, cleared when full (#4374). `DEFAULT_MAX_REORDER_AHEAD` and `DEFAULT_MAX_REPORTED_NOTICES` are the values `Config::default` carries.
- `Config::hls_bounds` (`hls_runtime::client::ClientBounds`), carried through to the HLS engine; `DEFAULT_HLS_BOUNDS` holds the values the engine used to fix.

### Added

- `SrtCallerConfig::cadence`: the SRT link's protocol cadence, defaulting to `srt_runtime::link::DEFAULT_CADENCE`; the key-refresh entropy is the existing `entropy_seed` (#4390, #4429).


### Added

- `Config::auth_limits` and `DEFAULT_AUTH_LIMITS`: the cookie-jar and challenge bounds handed to `broadcast_auth::AuthState` (#4392).


### Breaking

- The HLS source reports what happened and performs the engine's verdict (#4243): segment and playlist failure counting moved into `hls-runtime`'s `HlsClient::on_failure`. `Config::max_segment_failures` still sets the segment limit; the playlist reload is now counted against `hls_bounds.max_playlist_failures` and gives up with the new fatal `ErrorKind::PlaylistFetchFailed { status }` (`"playlist_fetch_failed"`); a caller that wants the old retry-forever passes `u32::MAX`. `hls_bounds` carries the new required `max_segment_failures` and `max_playlist_failures` (the first is overridden by `Config::max_segment_failures`).
- `Config::smooth` (and `bounds::SourceTuning::smooth`) carries the Smooth engine's `SmoothTuning`; `max_segment_failures` and `max_key_failures` still replace its fragment and manifest give-up counts (#4489, #4243).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The `WallClock` alias is `broadcast_net::mono_utc::MonoUtc`.
- `Timeouts` has no `Default` and `ReconnectPolicy` has no `Default`: the caller names every number. The consecutive-failure counter (`FailureCounter`, `Attempts`, `verdict`) is `broadcast_net::failures`, shared with `dash-runtime` and `smooth-runtime`.
- `tshttp::Config` is serialize-only: `DamagePolicy` no longer deserializes.
- `tshttp::Config` gains `rtp: transmux::RtpStreamLimits` and `rtp_align_held_samples`, used by the RTSP and SDP-described RTP sources; the defaults keep the previous values (4 MiB, 256 units, 16 packets; 256 samples) (#4378).
- `tshttp::Config::max_pes_unit_bytes` and `with_max_pes_unit_bytes` are replaced by `ts_demux: transmux::TsDemuxLimits` and `with_ts_demux`, applied to every TS-carrying source; the default keeps the values the demuxer used before (no PES ceiling, 4 MiB per PID, no total, 4 MiB unattributed) (#4378).
- The Smooth source paces its own retries from `Config::backoff` and the server's `Retry-After` (the engine emits `Output::Retry`), and a backoff the retry schedule refuses is `Error::InvalidConfig(ConfigField::Backoff)` at `Session::open`, like HLS and DASH, instead of a fatal event after open. A `429`/`503` `Retry-After` on a Smooth fetch now delays the retry.
- `ErrorKind::RequestRefused::method` is a `RequestPhase` (`Describe`/`Setup`/`Play`, `name()` gives the method token) instead of a `&'static str`.

### Changed

- TS-over-HTTP, RTMP and RTSP share one stall-notice schedule (`tshttp::notices`): the repeat grows by `stall_notice_growth`, where RTSP used to report every second for ever (#4433). The RTSP engine's replay cap is `RtspLimits::max_auth_retries`; the source keeps no second count (#4427).
- The HLS, DASH and Smooth sources give their engines `Config::max_queued_bytes` as the required output bound, the RTSP and RTP sources give theirs `Config::max_queued_events` as the loss-event cap, and the sources poll again after draining, so a burst larger than the bound resumes (#4367).
- the SI demux gate capacity is now this application's own constant (65 536, unchanged behaviour) since dvb-si no longer defaults it (#4384).

- `Config::healthy_connection` and `Config::ts_http.healthy_connection` share one default constant (`DEFAULT_HEALTHY_CONNECTION`); the TS-HTTP copy is deleted.
- The Smooth source follows redirects and `401` challenges through `fetch::inflight::route_head` like HLS and DASH (one `Routed` trait for the requests it can route) instead of a hand-copied replay.

### Added

- `Event::attempt_failure` and `AttemptFailure`: the typed class of failure an event reports to a host that owns reconnection (not found, refused, auth required, request refused by phase, connection ended, permanent, fatal). A host maps a class to its own error and retry decision instead of matching events and method strings.

### Changed

- ABR selection is `broadcast_common::abr`: `Config::variant_policy` is an
  `abr::Policy`, and the DASH and Smooth sources convert their qualities into
  `abr::Variant` for the one `choose_variant`. The HTTP/RTSP/WHIP AVC
  completion is `transmux::complete_avc_config`, and the HLS, DASH and Smooth
  runtimes it drives demux fMP4 through `transmux::segment_demux::SegmentDemux`
  (issue #4244).

### Added

- `Config::healthy_connection` and `TsHttpConfig::healthy_connection` (with `with_healthy_connection`): how long a connection must stay up before its retry series restarts from its first step, defaulting to `events::DEFAULT_HEALTHY_CONNECTION` (30 s). `source::fetch::retry::ReconnectTimer` now drives `broadcast_common::backoff::ConnectionState`, the workspace's one reconnect state, and takes the span.

### Changed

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

### Added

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

### Added

- `Event::Damage(broadcast_core::damage::Damage)` (and the session-level
  `tshttp` event of the same name): a player learns every skip its reader
  tolerated, in order with the samples around it.
  `TsHttpConfig::damage_policy` (with `with_damage_policy`) decides what each
  report means: `Report` for everything by default, or `Fail`, which ends the
  session with the typed `transmux::Error::Damage` carrying the same report.

### Breaking

- `avc_access_unit_parameter_sets` now comes from `broadcast-bitstream` and returns that crate's typed parameter-set wrappers; the RTSP path converts them into the `isobmff` newtypes. The NAL/Annex B helpers move there too, and the crate gains the `broadcast-bitstream` dependency.
- The wire-format contract types now come from `broadcast-core`.
### Added

- `TsHttpConfig::max_pes_unit_bytes` (with `with_max_pes_unit_bytes`) is the
  caller-supplied ceiling on one PID's in-progress PES buffer for every
  TS-carrying source (TS-over-HTTP, SRT, UDP) and for HLS's classic-TS
  segments, passed through to `transmux`'s streaming TS demux. `None`, the
  default, is unlimited; a caller whose input is a network stream supplies the
  bound it wants and receives the demux's `DiscontinuityKind::BudgetExceeded`
  event for an access unit above it.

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
- Optional read-ahead backpressure for every pull source: `ReadAhead` selects a media-time bound, an accepted-byte bound, both, or `ReadAhead::Unlimited` (the default), set with `TsHttpConfig::with_read_ahead`. The session measures how far delivered media runs ahead of the playback position, in media time and in bytes of media still ahead of it (accepted bytes attributed to delivered samples in 100 ms presentation slices, so bytes the player has passed stop counting), and stops pulling once either bound is reached, restarting once both fall under half. TS-over-HTTP and RTSP over interleaved TCP emit `Action::PauseRead`/`Action::ResumeRead` so a host stops and restarts reading the socket (TCP flow control then holds a recording's server), and `Session::read_paused` answers the same question; HLS, DASH and Smooth stop scheduling the next segment or fragment request instead, and a request already in flight completes. A DASH session with a limit configured issues one media request per representation at a time, because the runtime otherwise offers a static presentation's whole segment list at once and the gate could only close after the last request. The library chooses no numbers and imposes no maximum or minimum beyond non-zero; the default `Unlimited` never paces a source, so memory is bounded only by the host's own buffering. A deliberate pause suppresses the stall timers and causes no buffer pause or reconnect (#4085, #4086).

## [0.8.0] - 2026-11-22
### Breaking

- **BREAKING:** `jiff` 0.2 -> 1.0. `Session::set_wall_clock` takes a jiff 1.x `Timestamp`.
- **BREAKING:** builds against new caret epochs of workspace siblings (`broadcast-auth` 0.8 -> 0.9, `broadcast-common` 13 -> 14, `broadcast-dash` 0.2 -> 0.3, `broadcast-hls` 0.8 -> 0.9, `buffering-runtime` 0.4 -> 0.5, `dash-runtime` 0.6 -> 0.7, `dvb-si` 15 -> 16, `hls-runtime` 0.15 -> 0.16, `mpeg-ts` 0.9 -> 0.10, `rtmp-runtime` 0.11 -> 0.12, `rtp-packet` 0.8 -> 0.9, `rtsp-runtime` 0.13 -> 0.14, `smooth-runtime` 0.3 -> 0.4, `srt-runtime` 0.11 -> 0.12, `transmux` 0.32 -> 0.33). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; consumers must resolve a single copy of each at the jiff 1.0 epoch.

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).
- An RTSP 401 with credentials configured is treated as a rejection: the unreachable replay arm is gone, so the source waits for host-supplied credentials and reconnects instead of replaying a request whose credentials the server already refused (#3634).

### Fixed

- An HLS VOD whose encrypted init fails to decrypt when its key arrives now plays and ends after the init refetch: the segments queued behind that key are decrypted (via `hls-runtime`'s `on_key` fix) instead of the session stalling (#3951).
- A starved runtime that wakes the SRT caller once, several retransmit periods late, now counts that wake as one retransmit instead of synthesizing one per missed 250 ms period. A single late poll used to spend the whole 12-retry budget at once and time out a handshake whose wall-clock budget was still open, leaving the connection without ever publishing a `Trunk` (#3847).
- An AES-128 encrypted HLS init segment that failed to decrypt (or decrypted to something that is not an init) was never fetched again: the VOD session stalled with neither `Status::Ended` nor a fatal error. It is now retried on the init's own schedule, whether the key was already held or arrived after the init (audit 23 finding 38, #3289).
- `Session::select_audio_rendition` on a Smooth session returned `Ok(())` and did nothing; it now returns `Error::NotHls`, as its documentation states for any session that is neither HLS nor DASH (audit 23 finding 52, #3303).

### Tests

- `Event` equality is compared field by field (samples, display changes, finite lengths, auth/refusal bodies, audio renditions and errors), every public label literal and the `ends_connection` truth table are asserted, `Config::relay` keeps its three overrides, the tracks-hold boundary accepts a max equal to the quiet threshold, the playout gate's resume hysteresis and video-first origin are pinned, and event-queue coalescing, terminal statuses, lane bookkeeping, marker re-discovery and tombstone compaction are asserted (audit 23 findings 20-27).
- The DASH and HLS sources refuse to issue requests while waiting for credentials, ignore a selection after the end, treat a transport error before the body ends as a failure, fall back from a resumed 416 to one full request and treat a first 416 as a refusal, close in-flight requests on reconnect, flush a captured refusal, map the DASH error kinds, report a damaged fragment once, and strip only credential headers from a `UTCTiming` request (audit 23 findings 28-37).
- The DER client-certificate boundary, every spec label, the secret `Debug` redaction, the UDP reorder defaults and largest window, the `Last-Modified` resume validator, the parked-prefix byte budget, the restart-time clears, the refused-reason truncation, the retry jitter seed, the non-HTTP `on_response` guard, the dead `live_conn`, the UDP/SDP and malformed-RTP counters, the replay/seed/stall accessors, the HLS adaptive switch/render/discontinuity paths and the https default-port identity are pinned (audit 23 findings 2-18).
- The TS-over-HTTP engine's unit suite (`tests/it/tshttp/`, 84 tests) compiles again as `src/tshttp/tests/` modules; it had been inert since the engine was made `pub(crate)`, so its policy-level assertions again pin the TS policy's transitions, timeouts and body accounting (audit 23 finding 1, #3150).
- A `workspace-guards` tripwire fails when a `.rs` file under a `tests/<bin>/` directory is unreachable from that binary's `main.rs`; it found and revived `mpeg-pes/tests/it/reproductions_2747.rs`, which had never compiled since it was written (audit 23 finding 1, #3150).
- The TS reconnect wake is pinned at the session surface: a failed connect arms exactly one `WakeAt` at the next backoff, a second poll does not re-arm it, and an earlier deadline replaces an outstanding one (audit 23 finding 19, #3168).
- The buffer feeder's A/V join bookkeeping is pinned by value tests: the reorder-end half-slot rule, the lowest-id primary track, `has_video`/`rendered_explicit`, the pending-track wait boundary, the forgotten video join when no rendered video track is left, the audio end at the join point, the second-join-point and pre-join `Keep` guards, the finite-connection flush gate and the buffering-runtime `Reprime` pause mapping (audit 22 finding 63).
- The libsrt wire oracle and the B-frame RTSP a/v-sync oracle gate their external tools through `test_fixtures::process::require_tool_probed`, so `SRT_REQUIRE_LIBSRT`/`REQUIRE_MEDIAMTX_E2E` (or a global `REQUIRE_EXTERNAL_TOOLS=1`) fails the run instead of skipping it (audit 21 finding 60).
- Every pull golden refuses to re-record under `CI=true` (the Smooth switch gained the refusal and a regression test; the RTSP and SDP switches already had one), and each golden's PROVENANCE now names its independent oracle (audit 21 finding 62).
- The HLS per-track join bookkeeping is pinned: a re-announced video track keeps the join it had, a dropped one is forgotten, and `rejoin` makes the next sample wait for a random access point again (audit 23 finding 40, #3291).
- The RTSP redirect credential scope, the auth replay cap and stale re-challenge, the stale-connection guards, the starved-data notice, the AVC config gate and the keepalive wake are pinned (audit 23 findings 42-46, #3293-#3297).
- The RTMP stale-connection and ended-stream guards, the wake dedupe and past-deadline rules, and the pending-track, display-change and give-up event mappings are pinned (audit 23 findings 47-49, #3298-#3300).
- The Smooth error mapping for an encrypted or oversized fragment, a dropped live manifest and an unresolvable fragment URL, the request inactivity deadline measured from the last byte, the parked-request resume, the stale challenge replay and the 200-then-transport-error retry are pinned (audit 23 findings 50-52, #3301-#3302).
- The SRT caller socket id and initial sequence number are pinned to the seed-derived literals and to their specification ranges; a control packet's timestamp is the low 32 bits of the clock, and a DROPREQ removes the staged packets inside its range (audit 23 findings 53-54, #3304-#3305).
- A manually chosen audio rendition is matched by both name and language in the new variant's group after a variant switch, at whatever index that rendition now has (audit 23 finding 39, #3290).
- The PAT-listed programs must all have a PMT before the track hold can end (audit 23 finding 55, #3306).
- A reconnect with the fMP4 init in flight fetches the init again (audit 23 finding 38, #3289).
- The RTP reorder state is pinned: a sequence restart releases the new run without a gap, a packet exactly the window behind is late while one past it resyncs, a second SSRC must prove `SSRC_PROBATION` consecutive sequence numbers, `reset` forgets the source and its held packets, and `srt://host:0/` is refused (audit 23 finding 41, #3292).

## [0.7.0] - 2026-11-17
### Added
- `Config::hls_limits` (`broadcast_hls::limits::Limits`) is passed to the HLS engine, and a playlist the parser refuses for exceeding one is a permanent failure: it ends the session at once as `ErrorKind::PlaylistParse { reason: "too_large" }` instead of being fetched and re-parsed forever (audit 20 finding 41, #2852).
- `UdpConfig::reorder_bytes` (default `DEFAULT_REORDER_BYTES`, 4 MiB) bounds the RTP reorder buffer in bytes next to `reorder_packets`. The sender chooses a payload's size, so the packet window alone let it hold `reorder_packets` payloads of 64 KiB; reaching the byte budget gives up on every held packet, counts the gaps lost and delivers the packet that would have overrun it. `UdpConfig::validate` rejects a zero budget as `ConfigField::UdpReorderBytes` (#2846).
- `TsHttpConfig::max_reconnect_attempts` (`Option<u32>`, default `None`) ends the session with one fatal `Event::Error` (`ErrorKind::ReconnectAttemptsExhausted`) once that many reconnects in a row failed without media in between, instead of retrying a dead URL forever; it applies to TS-over-HTTP, RTMP and RTSP. `TsHttpConfig::with_max_reconnect_attempts` sets it (#2864).

### Fixed
- A response whose declared `Content-Length` (or the length its `Content-Range` names) is already past `max_segment_bytes`/`max_manifest_bytes` is closed at the head, with one non-fatal `ErrorKind::BodyTooLarge`, instead of being downloaded until the cap trips. The parked-prefix stash also holds at most two segment bodies together, evicting the oldest, so a host that stalls every request in flight keeps `max_segment_bytes` x 2 parked rather than x 8 (#2847).
- A host that can send UDP to the bound port can no longer reset playback with one datagram: a new SSRC is adopted only after `SSRC_PROBATION` consecutive in-order packets (until then its packets are dropped and counted `DatagramStats::late`), a `Event::Discontinuity` queued right behind another coalesces into it, and the kept events a player can resync past (`Event::Discontinuity`, `Event::AvSync`) are capped at 1024, so a stalled host's queue no longer grows without bound and a draining host's playout is no longer reset per spoofed packet (#2854).
- `UdpConfig::reorder_packets` is exercised just past its limit: `MAX_REORDER_PACKETS + 1` is rejected as `ConfigField::UdpReorderPackets` rather than only the zero case, so removing the upper-bound check no longer passes the suite (#2865).
- A jar of 50 near-cap cookies now has a test that drives the emitted `Cookie` header past its 16 KiB cap and asserts both the cap and that the longest-path cookies are the ones kept, so removing the cap no longer passes the suite. The 1 KiB `Path` cap already had one (`audit_1484::cookie_path_longer_than_cap_is_rejected`) (#2869).

## [0.6.0] - 2026-11-15
### Changed
- BREAKING: `Error::InvalidConfig { field: &'static str }` is `Error::InvalidConfig(ConfigField)` — a typed `ConfigField` enum (`Backoff`/`ClientIdentity`/`SrtEntropySeed`/`SrtHandshakeTimeout`/`SrtReadIdleTimeout`/`SrtPassphrase`/`TracksHold*`/`Udp*`/`Max*`/`RequestTimeout`/`SegmentTimeout`/`SegmentInactivityTimeout`/`HlsKeyTimeout`/`Buffer`/`TimelineJump*`/`Dash*`) with `name()` returning the dotted field path, re-exported at the crate root. A caller matches the field by variant rather than the message text (#2739).
- BREAKING: every time span on `Config`, `PlayoutConfig`, `UdpConfig` and `BufferStats` is a `Duration` (or an `Option<Duration>` where `None` means "off"), so `0` no longer stands for both "disabled" and "invalid" and `u64::MAX` is no longer "forever" (#2729). `Config::tracks_hold_max_media` and `tracks_hold_max_wall` are `Option<Duration>` (`None` announces each stream as it resolves; `Some` must be at least one microsecond), `Config::start_pending_track_wait` and `start_pending_track_hard_cap` are `Duration` (`Duration::ZERO` does not wait, `Duration::MAX` waits until the first `Start`), `PlayoutConfig::vod_start_lead`/`live_start_lead`/`resume_lead`/`pause_lead` are `Duration`/`Option<Duration>`, `UdpConfig::reorder_wait` is a `Duration` that `validate` rejects when zero, and `BufferStats::longest_freeze` is a `Duration`. The constants follow (`DEFAULT_TRACKS_HOLD_MAX_MEDIA`, `DEFAULT_START_PENDING_TRACK_WAIT`, `DEFAULT_VOD_START_LEAD`, `DEFAULT_REORDER_WAIT`, ...) and so do the setters (`with_vod_start_lead`) and the `InvalidConfig` field name `udp.reorder_wait`. Migration: `c.tracks_hold_max_wall_us = 0` becomes `c.tracks_hold_max_wall = None`, `c.start_pending_track_hard_cap_us = 0` becomes `c.start_pending_track_hard_cap = Duration::ZERO`, and every other microsecond value becomes `Duration::from_micros(..)`.
- The playout gate reads its leads as `playout::LeadTicks`, a span on the 27 MHz playback clock the `BufferEvent` positions use (`LeadTicks::position()`), so a lead longer than that clock (only `Duration::MAX` is) holds the gate closed instead of wrapping onto a short one; a gate whose media lies inside the last second of the clock still starts.
- BREAKING: the retry schedule is a `Duration` table end to end: a `Config::backoff` (`BackoffSteps`) is handed to the one `broadcast_common::backoff::RetrySchedule` as configured, so a sub-millisecond step keeps its microseconds instead of being truncated to whole milliseconds and re-raised to 1 ms, and a configured zero is taken as a zero, never raised to 1 ms (a zero still issues one retry per pass, never a burst at one instant). A schedule no retry schedule can run with (a cap above `MAX_FLOOR`) is now reported as `Error::InvalidConfig { field: "backoff" }` from `Session::open` instead of being silently repaired into a zero-delay schedule (HLS and DASH) or a clamped one (RTSP), and the private zero-cap schedule that called itself on failure is gone. `Config::clamped` caps `backoff.cap` at `MAX_FLOOR`, so a TS-over-HTTP policy built from a clamped config always yields a schedule (one clamped to an impossible ceiling falls back to the new `broadcast_common::backoff::RetrySchedule::no_delay`, never to a self-recursive zero-cap). `fetch::retry_after` returns `Option<Duration>` (was `fetch::retry_after_us` returning `u64`), where `None` is what `0` meant: no server-requested wait, so the schedule's own step applies and a `Retry-After: 0` no longer re-issues a request at the same instant. The private `fetch::retry::Backoff` is a lower-case `pub(crate)` (it was not constructible outside the crate), its delay is a `Duration`, and `fetch::retry::RetryGate` holds a `broadcast_common::stage::Timestamp` rather than a raw microsecond count (#2727, #2735). `Event::ServerRefused::retry_after` is unchanged (`Option<Duration>`).
- The buffer feeder follows `buffering-runtime`'s shared time types (`broadcast-common` #2694): the recorded `BufferInput`/`InputLog` timestamps and positions keep their log units (whole microseconds and 27 MHz ticks), so a recorded log is unchanged, while the internal controller calls carry a `Duration` and a `Clock27`.
- A reconnect or SRT handshake retransmit deadline that would land past the end of the clock (or an overflowing backoff) is now "never fires" rather than a saturated instant that reads as due immediately, so a clock at its last representable value no longer triggers an early reconnect/re-handshake. `broadcast_common::stage::Timestamp`'s field is also private now (`timescale`-style privacy), hence this crate's own uses went through `from_micros` (`broadcast-common` #2704).
- BREAKING: `Session::on_response` takes `status: http::StatusCode` and `headers: &http::HeaderMap` (was `u16` and `&[(String, String)]`), the same types `Action::HttpRequest` already carries. `Event::AuthRejected`, `Event::Forbidden` and `Event::ServerRefused` carry `status: http::StatusCode`, `ErrorKind::{KeyFetchFailed, InitFetchFailed, SegmentFetchFailed}` carry `status: Option<http::StatusCode>`, and `ErrorKind::refusal_status()` returns `Option<http::StatusCode>`; `fetch::retry_after_us` takes `status: http::StatusCode` and `headers: &http::HeaderMap`. Migration: pass the status and headers the host already has (`resp.status()`, `resp.headers()`); compare a status with `http::StatusCode::NOT_FOUND` or `status.as_u16() == 404`, never the bare integer. `Session::cookies()` keeps its `Vec<(String, String)>` (a cookie pair is not an HTTP header) (#2692).
- BREAKING: an attempt count is a `u32` everywhere, the width `ReconnectTimer::attempts`, `FailureClass::Retry::attempt`, `dash-runtime`'s and `media-plane`'s attempt counters and multimux's `max_attempts` already use: `Status::Reconnecting::attempt` is `u32` (was `u64`), which removes the `u64::from(..)` widening each source did at its emission site. Migration: a host that collected the count into a `u64` collects it into a `u32`; the counter saturates at `u32::MAX` (2^32 consecutive failures) instead of wrapping to `0`, which would announce a reconnect after a played connection (#2705).
- Follows the HLS sequence-number types (#2699): a `hls_runtime::client::ResourceId` the HLS source stashes is built from `broadcast_hls::MediaSequence`/`PartIndex`.
- Follows the RTSP config change (#2698): the RTSP source builds its client session with `rtsp_runtime::ClientSession::default()` and reads the negotiated id as a typed `rtsp_runtime::SessionId`.
- BREAKING: `ErrorKind::TrackIdReserved`, `ErrorKind::TrackDropped` and `ErrorKind::UnknownRenderedTrack` carry their id as `transmux::TrackId` (was `u32`), the type `Session::set_rendered_tracks` and the rest of the crate already take, so an event consumer no longer converts and `0` is a documented `TrackId::new(0)` (the unnamed fMP4 track), not a bare sentinel. Migration: wrap a construction with `TrackId::new(id)` and read a matched id back with `.value()`; compare against `TrackId::new(..)` rather than an integer (#2651).
- BREAKING: `Action::UdpBind` is split into `UdpBind { conn, addr: SocketAddr, options }` (a literal local/multicast receive address) and `UdpConnect { conn, host: url::Host, port, options }` (an SRT peer the host resolves first), so the session never resolves a name and a receive bind always carries a `SocketAddr`; the `mode` field is gone (the variant names the mode). A UDP/RTP URL whose host is a name rather than a literal IP is the new typed `Error::DatagramHostNotIp { scheme, host }` at open (was a stringly `InvalidUrl`). Migration: match `UdpBind` for a receive bind (`addr.ip()`/`addr.port()` in place of `host`/`port`, drop the `mode` arm) and `UdpConnect` for the SRT caller (its `host` is a `url::Host`), and a host that read `mode` reads the variant instead. `UdpConfig::validate` no longer rejects a zero receive buffer: `UdpOptions::recv_buffer_bytes` is now `Option<NonZeroU32>` (see `broadcast-common`), so the zero request is unrepresentable (#2654 B5).
- BREAKING: `Action::HttpRequest::byte_range` is `Option<broadcast_common::range::ByteSpan>` (offset + non-zero length; `range_header()` is the `Range` field value) instead of `Option<(u64, u64)>` documented as (offset, length) (#2655 C1). The DASH and HLS sources follow the HLS/DASH client action changes (`url::Url` URLs, `ByteSpan` ranges).
- BREAKING: `Session::open` and `Session::open_with_memory` take `url: url::Url` (was `&str`): the session no longer parses the URL, so `Error::InvalidUrl` now only ever carries a validation failure from a part it trusted the caller to parse. `Error::UnsupportedScheme(String)` is `Error::UnsupportedScheme { scheme }` (a named field). Migration: `Session::open(url, ..)` becomes `Session::open(Url::parse(url)?, ..)` (or an already-parsed `Url`), and `UnsupportedScheme(s)` becomes `UnsupportedScheme { scheme: s }` (#2654).
- BREAKING: `Action::HttpRequest` carries `method: http::Method`, `url: url::Url` and `headers: http::HeaderMap` (was `String`, `String` and a `Vec<(String, String)>`). Migration: `Action::HttpRequest { method, url, headers, .. }` now binds `method.as_str()`, a `Url` (use `.to_string()`/`.path()`/…) and a `HeaderMap` (iterate `.iter()`; a value reads via `v.to_str()`); a host constructing the action uses `http::Method::GET`, an existing `Url`, and a `HeaderMap` (#2654).
- BREAKING: `ConnId` is a `#[repr(transparent)]` newtype over `u32` (was `pub type ConnId = u32`), with `new`/`get`/`Display`. Every action `conn`, and `Session::on_response`/`on_data`/`on_closed`/`on_connected``conn`, now takes `ConnId`, so a connection id cannot be passed where a track id or another `u32` belongs. Migration: wrap a host-side id with `ConnId::new(id)` and read it back with `.0`/`get()` (#2654).
- BREAKING: `TransportError` is an enum (`Refused`, `Reset`, `TimedOut`, `Dns { host }`, `Tls { reason }`, `Eof`, `Other { reason }`, `#[non_exhaustive]`, `name()`/`reason()`/`Display`) instead of `String`, so `Session::on_closed`'s error and the host's metrics can tell a TLS failure from a reset without matching on text. Migration: `session.on_closed(conn, Some(e.to_string()), now)` becomes `session.on_closed(conn, Some(TransportError::from(e.to_string())), now)` (or `TransportError::Reset` for a known kind); a `None` is unchanged. The session itself only asks whether an error is present, so behaviour is unchanged (#2654).
### Removed
- BREAKING: the `fetch` module (`retry_after_us`, `HEALTHY_CONNECTION_US`, `ReconnectTimer`) is no longer public surface — it was an implementation detail whose only external user was a duplicate backoff. The workspace's reconnect schedule is `broadcast_common::backoff::RetrySchedule`/`ReconnectPolicy`; migration is to those (#2706, #2690).
- BREAKING: the `tshttp` module (with `TsHttpClient`, `TsHttpPolicy`, `Action`, `Event` and `ConfigError`) and `TsHttpSource` are no longer public: TS over HTTP has one public entry point, `Session`. Its configuration stays nameable because `Config::ts_http` is that type; it is re-exported as `broadcast_client::TsHttpConfig`, and `StarveKind` (carried by `Event::Starved`) stays re-exported at the crate root. Migration: drive TS over HTTP through `Session` with `Config { kind: SourceKind::TsHttp, .. }`, and type the stall policy as `TsHttpConfig`. The internal engine's integration tests moved into the crate's own test modules (same assertions), the two `tshttp` examples, which exercised the engine directly, are deleted, and the `tshttp_runtime` fuzz target's loop now drives a `Session` (the former target would have had to call crate-private types) (#2665).
- The TS-over-HTTP engine's internal `Event::NotFound { status }` is `Event::NotFound`: nothing read its status (the session reports the public `Status::NotFound`), so the field went with the type. Not a public change now that the engine is crate-private (#2665).
- BREAKING: the `Hint` alias for `buffering_runtime::Hint`; the one name is `BufferHint`, matching `BufferInput`, `BufferEvent` and `BufferStats`. Migration: rename every `Hint` import and match to `BufferHint` (#2665).
- BREAKING: the SRT caller's two millisecond timeout fields, `SrtConfig::handshake_timeout_ms` and `SrtConfig::peer_idle_timeout_ms`, and the `SrtConfig::timeouts()`/`with_timeouts` converters that translated them to and from `broadcast_common::timeouts::Timeouts`. One `timeouts: Timeouts` field now holds both bounds (`handshake` the handshake, `read_idle` the peer idle), as `srt_runtime::io::SocketConfig` does, so the value has one representation and one unit. Migration: `c.srt.handshake_timeout_ms = 1_000` -> `c.srt.timeouts = c.srt.timeouts.with_handshake(Duration::from_secs(1))` (likewise `read_idle` for the peer idle), and the `DEFAULT_HANDSHAKE_TIMEOUT_MS`/`DEFAULT_PEER_IDLE_TIMEOUT_MS` constants are `DEFAULT_HANDSHAKE_TIMEOUT`/`DEFAULT_PEER_IDLE_TIMEOUT`, now `Duration`s. A zero bound used to be raised to one millisecond; it is now `Error::InvalidConfig { field: "srt.timeouts.handshake" }` (or `srt.timeouts.read_idle`), the same for every other zero timeout in `Config` (#2660).
### Fixed
- A deadline that does not fit the clock is no deadline, not the last representable instant: RTSP, SRT, UDP/RTP and TS-over-HTTP source timers and the session's TS wake are computed with `Timestamp::checked_add`, so a session started near the end of its clock goes idle instead of waking on every poll forever (#2653).
- A header value the server put in its own `Set-Cookie` lines (a DEL byte parses as a cookie but is not an HTTP field value) no longer panics the session when the next request is built: the header `http` cannot represent is dropped and the request goes out without it (#2689).
- A DASH Representation's `@bandwidth` is reported in `Event::Variants` as parsed, not clamped to `u32::MAX` (the shared variant list carries a `u64`), and a Smooth quality's variant reports `uri: None` (it has no URI of its own) instead of the empty string that stood in for one. A DASH Representation whose Initialization Segment URL cannot be parsed is left out of the list rather than listed with no URI (#2702).
- A retry backoff whose cap a `broadcast_common::backoff::RetrySchedule` refuses (above `broadcast_common::backoff::MAX_FLOOR`) no longer needs a panic: `ReconnectTimer::new` clamps it to the ceiling and the internal schedules fall back to a zero cap (#2701).
### Changed
- BREAKING: `playout::PlayoutConfig` and `tshttp::Config` are now `#[non_exhaustive]`; build them with `Default::default()` + `with_*` (e.g. `with_vod_start_lead_us`, `with_stall_reconnect_ms`, `with_backoff_ms`) instead of struct literals (#2664).
- BREAKING: every "now" the session takes is a `broadcast_common::stage::Timestamp` (monotonic microseconds from the host's own epoch, the type `media-plane` and `smooth-runtime` already take) instead of `now_us: u64` microseconds: `Session::open`, `open_with_memory`, `poll`, `on_response`, `on_data`, `on_closed`, `reconnect`, `on_playback_position`, `set_rendered_tracks` and `set_wall_clock`, and the TS-over-HTTP `TsHttpClient`/`TsHttpPolicy` entry points (whose own clock is milliseconds, so `next_deadline` returns a `Timestamp` too). Migration: `Session::open(url, config, now_us)` becomes `Session::open(url, config, Timestamp::from_micros(now_us))` (or `Timestamp::from_nanos`/`from_millis` if that is what the host has: `from_nanos` truncates to the microsecond); one clock now drives HLS, DASH, Smooth, RTSP and TS-over-HTTP.
- BREAKING: `Action::WakeAt(u64)` carries a `Timestamp`: compare it with the host's clock directly instead of a `u64` of microseconds.
- BREAKING: `Config::request_timeout_us`, `segment_timeout_us`, `segment_inactivity_timeout_us` and `hls_key_timeout_us` are `Duration` fields (`request_timeout`, `segment_timeout`, `segment_inactivity_timeout`, `hls_key_timeout`), as are the `DEFAULT_*_TIMEOUT_US` constants (`DEFAULT_REQUEST_TIMEOUT` etc.).
- BREAKING: `Config::backoff_ms: Vec<u64>` and `Config::backoff_cap_ms: u64` are one `broadcast_common::backoff::BackoffSteps` (`steps: Vec<Duration>`, `cap: Duration`) field, `Config::backoff`; `DEFAULT_BACKOFF_MS`/`DEFAULT_BACKOFF_CAP_MS` become `DEFAULT_BACKOFF_STEPS`/`DEFAULT_BACKOFF_CAP`. An empty step table is the cap from the first attempt, and an entry of zero is no longer raised to one millisecond (a zero step is a zero delay, as `RetrySchedule::from_steps` has always documented).
- `tshttp::Config` fields are `Duration` too (`start_timeout`, `stall_notice`, `stall_reconnect`, `backoff: BackoffSteps`, `min_reconnect_interval`), replacing the `_ms` fields.
- Dev-dependency `rtsp-types` 0.1 to 0.2, following `rtsp-runtime`.
- BREAKING: `broadcast_client::SrtConfig` is `broadcast_client::SrtCallerConfig`: it configures the sans-IO SRT caller only (what it sends and how long it waits), and it no longer shares a name with `srt_runtime::io::SrtSocketConfig` (the tokio adapter's socket settings), which `multimux` imports alongside it. Migration: every `SrtConfig` becomes `SrtCallerConfig`, including `Config::srt`'s type (#2660).
- BREAKING: `Config::with_timeouts` stores SRT's `Timeouts` verbatim instead of flooring each bound at one millisecond; a zero bound is rejected by `Config::validate`/`Session::open`.
- BREAKING: `UdpConfig`'s `interface`, `interface_index`, `source` and `recv_buffer_bytes` fields are replaced by one `options: broadcast_common::net::UdpOptions`, and `MulticastJoin` is now the shared `broadcast_common::net::MulticastJoin` (`group`, `interface: MulticastInterface`, `source`). The session fills the join's group from the URL, so `interface` + `interface_index` "never set together" is unrepresentable. Migration: `cfg.udp.interface = Some(ip); cfg.udp.source = Some(src);` becomes `cfg.udp.options = cfg.udp.options.with_join(MulticastJoin::new(group).with_interface(MulticastInterface::V4(ip)).with_source(src));`, `cfg.udp.interface_index = Some(i)` becomes `.with_interface(MulticastInterface::V6Index(i))` (set on `options.join`), and `cfg.udp.recv_buffer_bytes = Some(n)` becomes `cfg.udp.options = cfg.udp.options.with_recv_buffer_bytes(n)`. `broadcast_client::MulticastJoin` is no longer re-exported from the crate root.
- BREAKING: `Action::UdpBind` carries `options: broadcast_common::net::UdpOptions` (the `multicast` and `recv_buffer_bytes` fields are gone): a host applies `options` as one unit, so `SO_REUSEADDR`/`SO_REUSEPORT` ride along with the join (multimux now does).
- The config-error fields name the new shape: a join interface of the wrong family is `udp.options.join.interface`, a bad source is `udp.options.join.source`, a join on a unicast URL is `udp.options.join` (#2663).
### Changed
- BREAKING: `Session::set_credentials`, `select_variant`, `select_audio_rendition`, `hint`, `rejoin` and `close` take `now: broadcast_common::stage::Timestamp`, as every other input already did: the requests and timers those calls start (an RTSP re-authentication, an HLS resume, a TS reconnect, a buffer hint) are stamped with the instant of the call, not with the last instant the session happened to see. Migration: pass the host's current `Timestamp` (`session.set_credentials(now, creds)`, `session.close(now)`, ...); a host that idled no longer schedules its next request in the past. The session's TS wake is also emitted only when the pending deadline moves, so polling at one instant drains to `None` (#2691).
### Fixed
- Every deadline the TS-over-HTTP source arms is `Timestamp::checked_add`, never a saturating one, and its policy now runs on `Timestamp`/`Duration` end to end (it kept a private millisecond clock under the migrated public API). An in-flight request's `WakeAt` and its bookkeeping deadline come from one computation (they were two, one saturating and one checked); a reconnect, a stall notice, a start timeout and a session wake whose instant does not fit the clock arm nothing, because a saturated deadline reads as due now on every poll forever, and a reconnect whose backoff would end past the end of the clock enters `Ended` (it never reopens and arms no wake). BREAKING: the crate-private `tshttp::Action::Reconnect` carries `after: Duration` (`after_ms: u64` before); `broadcast_client::fetch::{retry_after_us, HEALTHY_CONNECTION_US, ReconnectTimer}` are unchanged (#2685).
- The crate's 27 MHz arithmetic reads `broadcast_common::clock33::PCR_HZ`/`PCR_TIMESCALE` instead of a private copy of the constants (a `core::unreachable!()` const fallback in the buffer's clock and a `27_000_000` in the join lead), so there is one 27 MHz clock rate in the workspace and no panic site for a constant that cannot fail (#2700).
- A malformed multicast join (an interface of the other family, a source that is not a unicast address of the group's family) is a typed config error at `Session::open` rather than reaching the host (#2663).
- `Config::with_timeouts` maps SRT exactly as `SrtConfig::with_timeouts` does (`handshake` to the handshake bound, `read_idle` to the peer-idle bound; it used `connect` for the handshake), and under the default `SourceKind::Auto` applies every protocol's mapping so the one the URL resolves to takes effect, instead of only the TS-over-HTTP stall policy (#2639).


### Removed
- Removed the unused `cookie`, `cookie_store` and `percent-encoding` dependencies; the cookie jar lives in `broadcast-auth`.

## [0.5.0] - 2026-11-14
### Removed
- BREAKING: `Session` is no longer `UnwindSafe` or `RefUnwindSafe`, and `tshttp::{TsHttpClient, TsHttpPolicy, TsHttpSource}` are no longer `RefUnwindSafe` (they now hold state that is not unwind-safe, such as the shared `RetrySchedule`'s jitter `Cell`); code that moves them across `std::panic::catch_unwind` must wrap them in `AssertUnwindSafe`.
- BREAKING: `broadcast_client::auth`'s own `AuthState`, `AuthDecision`, `AuthEvent` and `carries_credentials` definitions — they live in `broadcast-auth` now, and this module re-exports them, so the paths keep working but the types are `broadcast_auth`'s.

### Changed
- Smooth sessions jitter their fragment and manifest retries like every other source: the session passes its jitter seed to the engine (`SmoothConfig::jitter_seed`); the first retry still waits exactly its step (#2589).
- URL userinfo is read with `broadcast_auth::credentials_from_url` and removed with `strip_userinfo`; the private duplicate (`take_userinfo`) is deleted. Behaviour is unchanged for `user:pass@`; the control-character check still applies (#2587).
- `Session::payload_bytes()` also counts every response body byte of an HLS, DASH or Smooth session.
- An RTSP session announces its `Event::Tracks` (from the DESCRIBE SDP) when PLAY is answered instead of with the first access unit, so a host sees the programme before any media arrives.
- `SrtConfig::latency_ms` accepts any value: a latency below 120 ms is no longer an `InvalidConfig` (the negotiated latency is the larger of the two peers' values).
- `Retry-After` HTTP-date parsing now uses `broadcast-common::http_date::parse_http_date`.
- `AuthState` now comes from `broadcast-auth`; `broadcast-client` keeps no copy.
- RTSP keepalive now uses `rtsp_runtime::ClientSession`'s schedule (half the declared `Session;timeout=`, the RFC 2326 §12.37 60 s default when none is declared) instead of a local timer with its own default and ceiling, and its method is the one the server advertises.
- RTP sequence validity now uses `rtp_packet::SeqValidity` instead of a local delta/resync heuristic.
- `source::fetch::wall::MonoUtc` is `broadcast_common::time::MonoUtc` (the shared `time::MonoUtc` anchor mapping) rather than a second copy of the same arithmetic; `Session::set_wall_clock` and the `Retry-After` reading are unchanged.
- RTSP pull uses rtsp-runtime's `MAX_TRACKS` cap instead of a local constant.
- RTSP pull skips an SDP media section whose `m=` format is not a numeric RTP payload type (RFC 4566 §5.14) instead of playing it, matching multimux; the skip is reported in `skipped`.
- Timeline-jump detection now uses the detector moved to `transmux` (re-exported). `Config::timeline_jump` is now `Option<transmux::TimelineJumpConfig>`; the `broadcast_client::TimelineJumpConfig` re-export remains, but the type path changed (breaking for users naming `broadcast_client::timeline::TimelineJumpConfig`). `timeline::DEFAULT_JUMP_BACKWARD_US` and `DEFAULT_JUMP_FORWARD_SLACK_US` are removed from broadcast-client; they are `transmux::timeline::DEFAULT_JUMP_BACKWARD_US` / `DEFAULT_JUMP_FORWARD_SLACK_US` (#2469).
- The RTSP source reads each DESCRIBE media section through `transmux::sdp_track`; its own `parse_tracks`/`supported_payload` interpreter is deleted (output unchanged, pinned by `fixtures/golden/sdp-tracks/broadcast-client.txt`).
- The Smooth source builds `smooth_runtime::FetchFailure` with its new `retry_after_us` field left at `0` (#2393).
- The RTSP track aligner (Sender Report / `RTP-Info` / provisional placement) is `transmux::TrackAligner`, shared with multimux's RTSP pull; `AvSync` is now `transmux::AvSync`, re-exported unchanged from `broadcast_client` (#2380).
- BREAKING: the Smooth source is an adapter over the new `smooth-runtime` engine (#2370); the chunk planner, refresh, retry and track logic it carried are gone. Visible changes: the audio track is announced with its own id (`Event::Tracks` is `[1, 2]`, not `[1, 1]`, and audio samples carry track 2); a live manifest refresh no longer re-fetches the last fragment; a fragment that fails to demux is retried like any failed fetch instead of being dropped silently; the live refresh wait is half the last fragment's duration in microseconds, clamped to 0.5 s-5 s.
- The RTSP source plans its `SETUP`/`PLAY` through `rtsp_runtime::PlayPlan` (control resolution against `Content-Base`, channel pairs, the RTP/RTCP collision check) instead of its own copy; the wire behaviour is unchanged (#2372).
- BREAKING: the Smooth source parses the client Manifest with `broadcast-smooth`'s `SmoothManifest` instead of `transmux`'s removed `smooth_parse` module (#2356); `transmux::track_spec_from_quality_level` still builds the track spec.
- The test-only feature is renamed `__test-seams` -> `test-seams`, the one spelling the workspace uses for test seams (c6 C6-09).

### Added
- `skills/broadcast-client-basics/SKILL.md`: a Symposium agent skill shipped in the published package, so an AI coding agent working in a project that depends on `broadcast-client` gets usage guidance covering the host loop over `Session`, `Config`, source selection, auth/cookies/retry, the event queue limits, features and the common pitfalls.
- `Config::with_timeouts(Timeouts)` and `tshttp::Config::with_timeouts`: one `Timeouts` mapped onto the session's bounds by `Config::kind`, with the per-protocol meaning documented once (HLS: `read_idle` bounds playlist/segment/key requests; DASH and Smooth: manifest and segment requests; SRT: `connect` is the handshake bound; every other kind: `connect` is the stall policy's start timeout and `read_idle` its reconnect threshold). Every bound is floored at 1 ms (#2590).
- `fetch::ReconnectTimer` (`new(steps_ms, cap_ms, seed)`, `on_connected`, `on_disconnected`, `attempts`, `reset`) and `fetch::HEALTHY_CONNECTION_US` (30 s): the sans-IO reconnect timer, driven by the caller's clock, that broadcast-client and multimux share; the backoff and attempt counter restart only after a connection lasted at least `HEALTHY_CONNECTION_US` (#2471, #2474).
- `SrtConfig::timeouts` and `SrtConfig::with_timeouts`: the SRT handshake and peer-idle bounds read and set as `broadcast_common::timeouts::Timeouts` (`handshake`, `read_idle`), so a host maps its own timeouts once instead of converting to the `_ms` fields (#2514).
- `Config::max_queued_bytes` (default 256 MiB, `DEFAULT_MAX_QUEUED_BYTES`; `0` is `InvalidConfig`): a byte budget on the queued `Event::Sample` payloads next to `max_queued_events`. A host that does not drain loses the oldest samples (counted by `dropped_events`, each burst leaving one `Event::Discontinuity`) once either bound is exceeded.
- `Config::utc_timing_credentials` (on by default): whether a DASH session sends its credentials to a `UTCTiming` server on the session origin; a relay turns it off.
- `Config::preemptive_basic` (off by default): send `Basic` credentials on the first request to the session origin instead of waiting for a `401` (RFC 7617).
- `ErrorKind::refusal_status()` (the HTTP status behind a failed key, init or segment request) and `ErrorKind::is_permanent()` (content or codec errors a retry cannot fix).
- `UdpConfig::sdp`: an out-of-band SDP (RFC 4566) that switches an `rtp://` session from MPEG-2 TS (payload type 33) to the H.264 (RFC 6184) and AAC (RFC 3640) streams it declares, routed by RTP payload type and depayloaded with `transmux`'s depacketisers. The tracks are announced when the socket is bound, before any packet; a reconnect flushes the access units still held. `datagram_stats()` counts the datagrams and the ones that were not RTP, and `payload_bytes()` the packets routed to a declared stream.
- `ErrorKind::RequestRefused { method, status }` (non-fatal, also `ends_connection()`): an RTSP server's DESCRIBE, SETUP or PLAY answer the session cannot proceed on, with the method and the status as the server sent it.
- `Session::payload_bytes()`: transport-stream payload bytes accepted from the source, excluding control traffic and dropped datagrams, for hosts that measure stalls.
- `ErrorKind::SrtPeerIdle` (non-fatal) when the SRT peer goes silent past `peer_idle_timeout_ms`, and `ErrorKind::ends_connection()` naming the errors that end the connection the session was reading.
- `UdpConfig::interface_index` and `MulticastJoin::interface_index`: join an IPv6 multicast group on an interface named by index (valid only for an IPv6 group, not together with `interface`).
- `Config::relay()`: a preset for a host that forwards samples instead of playing them (no start-pending wait, no timeline-jump screening; the initial-tracks hold stays); `Event::Tracks` specs keep their `program_number`, which a relay uses to split a multi-programme stream.
- `broadcast_client::auth` is public: `AuthState` (origin-scoped credentials, challenge handling, `Clone`, `credentials()`) with `AuthDecision`, and `AuthState::preauthorize_basic` to send Basic on the first request (RFC 7617) instead of after a `401`.
- `broadcast_client::fetch::retry_after_us` is public sans-IO retry/backoff policy (RFC 9110 §10.2.3), for use by other pull hosts.

### Fixed
- RTMP URLs are parsed by `rtmp_runtime::target::RtmpTarget` (the second parser in `source/rtmp.rs` and the duplicated default-port constants are deleted); behaviour follows rtmp-runtime's grammar: `rtmps` default port 443, percent-decoded path (#2588).
- A `206` `Content-Range` is parsed by one RFC 9110 §14.4 parser (`broadcast_common::content_range`) instead of three: `bytes 5-20/10` is refused for a ranged fetch (it was accepted), `bytes 0-9/*` is a finite ts/http body of 10 bytes (it was not), and stray whitespace inside the value is invalid (ts/http accepted it) (#2586).
- A redirect `Location` (HTTP and RTSP) carrying a control character or space is no longer followed: it resolves through `broadcast_common::url_ref::resolve` instead of the raw `Url::join`, which deleted a TAB/CR/LF and followed a different URL than the header names (RFC 3986 §2) (#2585).
- A Smooth quality switch to a level with a different SPS/PPS or resolution now succeeds (it was refused as `NoSuchVariant`): the engine's `Output::TracksChanged` surfaces as a new `Event::Tracks`, the event DASH variant switches already use.
- `Session::rtcp_rejected_count`: the RTSP source's Sender Reports that were unusable (NTP time zero, or a set refused for tracks more than an hour apart in wallclock), which were previously counted nowhere a caller could read.
- The RTSP source flushes its track aligner when a connection ends, drops or is reconnected, so samples held back while waiting for the video anchor are delivered instead of lost (audit 7 A7-4).
- `Session::select_variant` on a Smooth source switches the video `QualityLevel` of the fragments requested afterwards; it used to validate the index and return `Ok` without changing anything.
- A DASH source whose MPD is `MPD@type="list"` (ISO/IEC 23009-1 6th edition) fails with the typed unsupported-addressing error instead of a generic playback-timeline failure (#2340).
- The join-point screen compares audio ends with the video join point wrap-safely (`clock33::pcr_signed_distance`). transmux unrolls each PID's PTS from its own first value, so a 2^33 wrap between the first audio and the first video PES put audio a whole wrap above video, every pre-join audio end passed, and `Start` came up to the audio-behind-video skew early.
- Every sample handed to the host has its end reported to the buffer controller in the same call. Samples released by `on_closed` (the TS demux tail, the RTSP depacketiser flush), `poll` (RTSP/RTMP timers, the TS track hold), `reconnect` and `next_event` used to be reported only at the next `on_data` chunk, so the controller judged the lead short of what the host held.
- An RTSP or RTMP connection loss is hinted to the buffer controller as `SourceEnded` / `SourceError`, as the TS path already did; a starvation right after the close was charged to the stall memory as `DataArriving`, ratcheting the target. The hint is sent only when the source will announce a `Discontinuity` (and so `Reconnected`) before the next connection's media.
- A live connection after a finite (VOD) one starts under the same rules as the first: the new controller keeps the previous controller's stall memory (aged by the time in between) and the pending-track placeholder and the explicit-rendered-set start hold apply again (the session's "started" flag stayed set, and the seed was lost).
- An RTSP connection lost to a protocol error inside `on_data` (no `on_closed` follows) is hinted to the buffer controller as `SourceError`, like a close; it sent no hint, so a starvation right after was charged to the stall memory as `DataArriving`.
- `Session::buffer_input_log_seed` reports the seed the session's current controller was built with (a live connection after a finite one starts from the dropped controller's aged stall memory), not the seed the session was opened with; a log of the later connection replays from the right memory.
- The live video media end reported to the buffer controller is the end of the contiguous presentation-order run, not the highest PTS seen plus a frame: with B-frames the latter ran up to the reorder depth (5 frames on the TF1 capture) ahead of the pictures delivered, so a start or resume was judged on media that had not arrived. A hole in the run is skipped once no later sample can fill it (`pts >= dts` for every picture still to come). The finite (VOD/HLS) path keeps the highest-PTS end.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-auth` 0.6 -> 0.7, `broadcast-common` 11 -> 12, `broadcast-hls` 0.6 -> 0.7, `buffering-runtime` 0.2 -> 0.3, `dash-runtime` 0.3 -> 0.4, `dvb-si` 13 -> 14, `hls-runtime` 0.12 -> 0.13, `mpeg-ts` 0.7 -> 0.8, `rtmp-runtime` 0.9 -> 0.10, `rtp-packet` 0.6 -> 0.7, `rtsp-runtime` 0.10 -> 0.11, `srt-runtime` 0.8 -> 0.9, `transmux` 0.30 -> 0.31.
- New sibling dependencies: `smooth-runtime` 0.1.

## [0.4.0] - 2026-11-08
### Added
- Opt-in buffering input log for offline replay: `Config::record_buffer_inputs` (default off; nothing is recorded or allocated when off) and `Config::max_recorded_buffer_inputs` (default 1 000 000, must be non-zero), `Session::drain_buffer_inputs()`, `Session::dropped_buffer_inputs()`, `Session::buffer_input_log_config()`, `Session::buffer_input_log_seed()` and `Config::controller_config()` (the exact `ControllerConfig` the session's controller is built from). Inputs are `buffering_runtime::input_log::Input` (re-exported as `BufferInput`, with `InputLog`), written and replayed by `buffering-runtime`'s `input_log` module. A full queue drops new inputs, counts them and emits one non-fatal `ErrorKind::BufferInputsDropped`.
### Changed
- BREAKING: `Session::set_rendered_tracks(now_us, tracks)` takes the host clock like every other input. The buffer input log stamps the `register`/`unregister` rows a rendered-set change makes with the time of the call that made it (they carried the last logged time, up to a tick earlier, which misdated the tf-1 field log by 6 ms); `retain`/announce-driven rows carry the session time.
- `BufferInput` was a `doc(hidden)` type behind the `__test-seams` feature; it is now the public `buffering_runtime::input_log::Input`, and its `Register`/`Unregister` variants are struct variants carrying `now_us` and `track`. Not a public break (it was never public).
### Fixed
- A track the host drops from an explicit rendered set before the first `Start` keeps holding the start (it stays registered with the buffer controller and its ends are still reported) until that `Start` or until `Config::start_pending_track_wait_us` (default 1.5 s) after the drop, whichever comes first. A host that declared `[video]` and then `[video, audio]` a few ms later had audio unregistered in between, got a `Start` judged on video alone at the next tick, and audio was re-registered after the fact (tf-1 on tvOS, 2026-11-08: a `DataArriving` pause on audio 0.4 s after the start). A host that really renders video only waits at most that bound for the dropped audio, not the controller's silence timeout; after the first `Start` a dropped track is released at once, as before. `start_pending_track_hard_cap_us` does not apply: it extends the wait only for a PMT-declared audio stream that has no track yet.
### Dependencies
- Sibling crates move to a new epoch: `rtsp-runtime` 0.9 -> 0.10. The `Cargo.toml` requirements name the new version; `rtsp-runtime`'s `Error` carries its source errors and no longer derives `Clone`/`PartialEq` (#1726), which this crate's public API does not expose.

## [0.3.0] - 2026-11-07
### Added
- absorbs the former `tshttp-runtime` crate as module `broadcast_client::tshttp`, so `tshttp_runtime::X` becomes `broadcast_client::tshttp::X` (`TsHttpClient`, `TsHttpPolicy`, `Config`, `Action`, `Event`, `StarveKind`, `DemuxEvent`); the `serde` feature now also enables `Serialize`/`Deserialize` on those types. The module is `std` like the rest of the crate (the standalone `no_std` build is gone).
### Documentation
- README brought to the common section skeleton (what it does, standards, quick start, what is implemented, design notes, related crates, feature flags, MSRV and licence); the licence heading is spelled consistently (c6 C6-10).
### Changed
- Error enums derive `Clone`, `PartialEq` and `Eq` wherever every field allows it (c6 C6-14).
- The tick to microsecond conversions (`timeline::to_us`, RTSP `ticks_to_us`) use `broadcast_common::timescale::to_micros` (c6 F7).
- The DASH and HLS sources share the response head routing (redirect and auth replay), body accumulation with oversize reporting, refusal capture and the stalled-request resume decision in `source::fetch::inflight` (c4 D7).
- The DASH and HLS sources share one in-flight request table (`source::fetch::inflight`: request records, per-class timeouts, deadline/inactivity bookkeeping, `start`) instead of two copies that had drifted (c3 d:S2).
- `raw_27mhz` and the TS-over-HTTP `to_27mhz` rescale through `broadcast_common::timescale`; a zero timescale now counts as 1 instead of yielding 0 / the unscaled value (c3 L1).
- `raw_27mhz` and the TS-over-HTTP `to_27mhz` rescale through `broadcast_common::timescale`; `to_27mhz` with a zero clock now counts it as 1 instead of returning the ticks unscaled, `raw_27mhz` keeps its explicit zero-timescale-is-no-mapping rule (pinned by `pts_to_27mhz_clamps_instead_of_truncating`) (c3 L1).
- RTSP lane alignment rescales through `broadcast_common::timescale` (same rounding) (c2 H6).
- SRT caller uses `srt_runtime::arq::seq::contiguous_runs` instead of a private copy (dedupe D15).
- Dropped the unused direct `serde` dependency (the `serde` feature still forwards to the sibling crates) (c2 TH4).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11, `broadcast-hls` 0.5 -> 0.6, `buffering-runtime` 0.1 -> 0.2, `dash-runtime` 0.2 -> 0.3, `dvb-si` 12 -> 13, `hls-runtime` 0.11 -> 0.12, `mpeg-ts` 0.6 -> 0.7, `rtmp-runtime` 0.8 -> 0.9, `rtp-packet` 0.5 -> 0.6, `rtsp-runtime` 0.8 -> 0.9, `srt-runtime` 0.7 -> 0.8, `transmux` 0.29 -> 0.30. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.2.1] - 2026-11-03
### Fixed
- The `rtmp-runtime` requirement is raised from `0.8` to `0.8.1` (and every other workspace-sibling requirement now names the sibling's full current version). The RTMP pull source uses `rtmp_runtime::client::ClientMode` and the `ClientEvent::Media`/`Playing`/`StreamEnded` variants, which arrived in `rtmp-runtime` 0.8.1; 0.2.0 declared `0.8`, so a lock file holding `rtmp-runtime` 0.8.0 failed to compile `broadcast-client`.

## [0.2.0] - 2026-11-03
### Added

- Client certificates (mutual TLS, #1461): `Config::client_identity` (`ClientIdentity::pem`/`der`/`handle`, key wiped on drop and redacted in `Debug`) and `Config::client_identity_scope` (`ClientIdentityScope::SessionOrigin` default, `AnyHttps`). `Action::HttpRequest` (https URLs) and `Action::TcpConnect` (`tls: true`) carry `identity: Option<Arc<ClientIdentity>>` for the host to present; both actions gained that field. Malformed material fails `Session::open` with `InvalidConfig { field: "client_identity" }`. Verified end to end against a local rustls server that requires client authentication.
- SRT caller source: `srt://host:port` URLs (`SourceKind::Srt`, picked by `Auto`) play MPEG-TS from an SRT listener on `srt-runtime`'s caller handshake, ARQ receiver and TSBPD scheduler, with passphrase encryption (`SrtEncryption`, AES-128/192/256, wrong passphrases refused by the handshake), latency, stream id and handshake/idle timeouts in `Config::srt` (`SrtConfig`). `Action::UdpBind { mode: UdpMode::Connect, .. }` opens a connected datagram socket and `Action::Send` writes one datagram. The session reads no randomness: `SrtEntropySeed` (32 bytes from the host's CSPRNG) is required and every connection attempt derives fresh identifiers and keys from it. New `ErrorKind::SrtRejected { reason }` and `ErrorKind::SrtHandshakeTimeout`; `DatagramStats::undecryptable`. Verified against `srt-runtime`'s listener and libsrt's `srt-live-transmit` (clear, encrypted, wrong passphrase, lossy link).
- UDP and RTP sources: `udp://` and `rtp://` URLs (`SourceKind::Udp`, `SourceKind::Rtp`, picked by `Auto`) play MPEG-TS from unicast or multicast datagrams. `Action::UdpBind { conn, host, port, mode, multicast, recv_buffer_bytes }` asks the host for a datagram socket (`UdpMode::Receive`, with an optional `MulticastJoin { interface, source }` for source-specific multicast); the host reports the bind with `on_connected` and feeds one datagram per `on_data`. `Config::udp` (`UdpConfig`: interface, source, `SO_RCVBUF`, RTP reorder window and wait) and `Session::datagram_stats()` (`DatagramStats`). Plain UDP datagrams must be whole TS packets; RTP is parsed with `rtp-packet`, payload type 33 only, with a bounded reorder buffer (sequence wrap, duplicates, late packets, loss, SSRC change). Silence, start timeout, stall notices and rebind use the TS-over-HTTP policy, so the events are the same as for TS-over-HTTP.
- Smooth Streaming source: `.../Manifest` URLs (or `SourceKind::Smooth`) pull MS-SSTR presentations over HTTP using `transmux`'s client manifest parser, with quality selection via `hls_runtime::client::choose_variant`, `tfxd`-based sample placement, live join/refresh, and fragment retry/give-up semantics.
- RTMP play source: `rtmp://` and `rtmps://` URLs (`SourceKind::Rtmp`, picked by `Auto`) play over a TCP connection the host opens, on `rtmp-runtime`'s sans-IO client in play mode (issue #1460), with FLV tags demuxed by `transmux::StreamingFlvDemux`; start, stall, backoff and reconnect follow the TS-over-HTTP policy.

### Breaking
- `Action::HttpRequest` and `Action::TcpConnect` gained an `identity: Option<Arc<ClientIdentity>>` field for client certificates (issue #1461), so every struct literal must add the field.

### Changed
- The `live_loop` example is now `session_loop`: its name collided with `buffering-runtime`'s `live_loop`, and cargo warned about the clashing output file in a workspace build.

## [0.1.0] - 2026-11-01
### Added

- `Config::segment_inactivity_timeout_us` (default 10 s, validated non-zero), `Status::RequestStalled { resume }` and `ResumeMode`: a media-class request of a segment-pull source (HLS segment, part, initialization section and key; DASH init, index and segment) that receives neither its response head nor a body byte for that long is closed and requested again on the `backoff_ms` schedule, counted as a failure of that resource. When the first response was a `200` with `Accept-Ranges: bytes` or a `206`, with a strong validator (a strong `ETag`, else a `Last-Modified` at least a second older than `Date`) and no `Content-Encoding`, the retry sends `Range` and `If-Range` for the missing bytes (inside the original range for a DASH `mediaRange` or HLS `BYTERANGE`) and a `206` whose `Content-Range` continues the prefix extends it; a `200` replaces the prefix, any other answer falls back to one immediate full request. Playlists, manifests and `UTCTiming` are exempt. A resuming `Action::HttpRequest` carries its own `Range` and `If-Range` headers and a `byte_range` of `None`.
- `Event::ServerRefused { status, retry_after_us, reason }` and `MAX_SERVER_REFUSED_REASON_BYTES`: host notice emitted once per refused (429/503) attempt, alongside `Status::Reconnecting`, for TS-over-HTTP, HLS and DASH, when the connection ends (or when the retry starts if the host never reports `on_closed`). The refused connection is still closed at the response unless its body can become the reason (`text/plain` UTF-8, not declared empty); then it is closed as soon as the body is complete or the reason cap is captured. `reason` is the response body only for `text/plain` (UTF-8 or no charset), control characters stripped, trimmed and capped at `MAX_SERVER_REFUSED_REASON_BYTES`.
- RTSP: when the PLAY response carries an `RTP-Info` `rtptime` for every track, the tracks are placed on the common timeline from it and Sender Reports no longer move the offset; `AvSync::RtpInfo` reports it. Without `RTP-Info` the Sender Report rules are unchanged.

### Fixed

- RTSP: an H.264 track whose SDP has no `a=fmtp` line (RFC 6184 makes every parameter optional) plays, taking its parameter sets in-band like an `fmtp` without `sprop-parameter-sets`; it used to make DESCRIBE fail with nothing playable and reconnect forever.
- RTSP: credentials survive a redirect that only differs by the default port (`rtsp://cam/` to `rtsp://cam:554/`, `rtsps` 322) instead of being dropped and failing with 401.
- RTSP: the keepalive is sent at half the server's session timeout with no 5 s floor, so a `timeout=4` session is polled at 2 s, strictly before expiry; `timeout=0` is treated as undeclared.
- A resumed `206` without `Content-Length`, and any ranged `206` without one, is held to the length its `Content-Range` states, so a clean close that falls short is a failed fetch rather than a truncated segment.
- The received prefix of a stalled segment request is dropped when the segment is given up, leaves the live window or is no longer retried, so parked partial downloads cannot accumulate.
- One typed `Content-Range` parser (the `headers` crate) serves both the byte-range check and the resume logic.
- RTSP H.264 video samples carry a monotonic DTS no later than the PTS when the stream has B-frames (issue #1611; the derivation lives in `transmux::RtpStreamDepacketiser`). They used to carry `dts == pts` in decoding order, so a player releasing frames up to each sample's DTS output them out of order and estimated the frame rate from DTS steps as 6-8 fps instead of 25. Streams without B-frames are unchanged.
- TS-over-HTTP: honour `Retry-After` on 429/503 responses (delta-seconds and HTTP-date, capped at 60 s) via the shared helper, matching HLS and DASH.

### Changed

- Dependency `sdp-types` 0.2 -> 0.3. No public API exposure (used internally and in tests).

Initial release. A generic sans-IO client session for live and on-demand media: the host performs only transport I/O (HTTP requests, or a TCP connection for RTSP) and reports what happened; the session owns auth, redirects, cookies, reconnect/retry, demuxing and buffering decisions. Time is a caller-supplied monotonic `now_us`. Design: `docs/broadcast-client/DESIGN.md`.

### Added

- `AvSync` (`Provisional`, `SenderReport`) and `Event::AvSync`: how an RTSP session places its tracks on the common timeline, reported before the first sample and again when the Sender Report mapping takes over.

### Fixed

- RTSP: tracks carry unrelated RTP clock bases (RFC 3550 5.1), so the sample pts of audio and video were on unrelated timelines and a host could not sync them. Every track's sample pts and dts are now on one common timeline, the video track's own (video times are unchanged): from the first sample of each track until RTCP Sender Reports (RFC 3550 6.4.1) are known for the tracks, then from the Sender Reports' NTP to RTP mapping. The switch never moves a track backwards (a forward step is applied at once, a backward step is slewed) and a correction above 100 ms is reported as one `Event::Discontinuity`. This replaces the buffer-only first-arrival shift, which is removed.
- HLS segment failure counts (`seg_failures`) are cleared on every `Output::Discontinuity`, including a stream restart that reuses a media sequence number, so a still-failing MSN that an origin reuses starts counting again from zero instead of carrying over its previous failure count.

- RTSP: `CodecConfig::Avc` width/height are filled from the SPS with the TS rule (`transmux::avc_sps_dimensions`, cropped output size): from `sprop-parameter-sets` at DESCRIBE, else from the first in-band SPS, which re-announces `Tracks` once with the dimensions. H.265 is not an RTSP codec here, so there is no HEVC counterpart.
- RTSP: the buffering controller is now driven (`on_chunk`, tracks, join decision and `on_sample`) through the same private helpers as the TS source, so `BufferEvent::Start` is emitted for RTSP sessions; before, `Session::on_data` returned before feeding the controller.
- RTSP: AAC samples from a packet that carries several access units no longer share one `pts` with duration 0 (fixed in `transmux`, see its changelog).
- RTSP: an H.264 SDP without `sprop-parameter-sets` no longer drops the video track; the avcC (SPS, PPS, profile/level, dimensions) is built from the first in-band SPS+PPS, the track is announced only once that config is complete, and samples before it are dropped. Existing behaviour when `sprop-parameter-sets` is present is unchanged.
- RTSP: a live join mid-GOP on a B-frame stream, and a stall/reconnect early in a track, no longer emit zero-duration samples (fixed in `transmux`, see its changelog); pinned by `tests/rtsp_zero_duration.rs`.

### Added

- `Session`: `open`/`open_with_memory`, `poll`/`next_event`, `on_response`/`on_data`/`on_closed`/`on_connected`, `on_playback_position`, `set_credentials`, `cookies`, `reconnect`, `rejoin`, `select_variant`, `select_audio_rendition`, `set_rendered_tracks`/`default_rendered_tracks`, `hint`, `stall_memory`, `close`, and the counters `rtp_loss_count`, `rtp_malformed_count`, `rtcp_packet_count`, `stale_samples_dropped`, `dropped_events`.
- Four sources behind one API, chosen by `Config::kind` (`SourceKind::{Auto, TsHttp, Hls, Dash, Rtsp}`; `Auto` picks RTSP for `rtsp://`/`rtsps://`, HLS for a `.m3u8`/`.m3u` path, DASH for a `.mpd` path, TS-over-HTTP otherwise):
  - TS-over-HTTP over `tshttp-runtime`: reconnect/backoff, start and stall timers, finite (`Content-Length`) detection, and a track-announcement hold that releases the first media behind ONE `Event::Tracks` (`tracks_hold_*`, `start_pending_track_wait_us`).
  - HLS over `hls-runtime`: media and master playlists, variant selection (`VariantPolicy`, `Event::Variants`, `select_variant`), separate audio renditions (`auto_select_audio`, `preferred_audio_language`, `select_audio_rendition`, `Event::AudioRendition`, ids offset by `AUDIO_TRACK_ID_OFFSET`), TS and fMP4 segments, VOD (`Status::Ended`) and live blocking reload, byte ranges, `AES-128` segment decryption with a cached key, `Retry-After` (seconds form), per-segment retry accounting, a bounded number of in-flight segment requests, and a per-run `EXT-X-MAP` init.
  - RTSP over `rtsp-runtime` (SAT>IP tuners, IP cameras): DESCRIBE, one SETUP per SDP media, PLAY, RTP/RTCP interleaved over the RTSP TCP connection (`rtsp`/`rtsps` via `Action::TcpConnect { tls }`), H.264 video and AAC audio, keepalive at half the server `Session` timeout, redirects, `TEARDOWN` on close.
  - DASH over `dash-runtime`: see the DASH source entry below.
- Auth layer over `broadcast-auth` (Basic, Digest, Bearer): `Event::AuthRequired` / `AuthRejected` / `Forbidden`, `Status::WaitingForCredentials`, credentials in URL userinfo (percent-decoded, stripped from request URIs), origin-scoped credentials, stale-Digest replay once, `Error::InvalidCredentials` on control characters.
- Redirects (`Config::max_redirects`): followed to `http`/`https` (`rtsp`/`rtsps` for RTSP) only, never downgraded, credentials dropped across authorities, Digest `uri=` per RFC 7616 section 3.4.
- Cookie jar (`Config::initial_cookies`, `Session::cookies`, `private/specs-verified/ietf/broadcast-client/cookies.md`) scoped to the session origin with `Path`, `Secure`, `Max-Age`, `__Secure-`/`__Host-` rules and size caps; `Config::extra_headers` validated at open (`Error::InvalidHeader`, `Error::ReservedHeader`).
- `Event::Buffer(Start|Pause|Resume)` from two engines: live TS-over-HTTP by `buffering-runtime` (`Config::buffer`), and HLS plus finite TS by a deterministic playout gate (`Config::playout`, `PlayoutConfig`: `vod_start_lead_us`, `live_start_lead_us`, `resume_lead_us`, `pause_lead_us`). `BufferEvent::Pause` now carries `reason: PauseReason` (`NoData`, `DataArriving`, `Discontinuity`, `Reprime`), mapped from `buffering_runtime::Reason`; playout pauses report `DataArriving`. `Session::buffer_stats()` exposes `BufferStats` (`stalls`, `reprimes`, `discontinuities`, `longest_freeze_us`).
- Timeline-jump detection (`Config::timeline_jump`, `TimelineJumpConfig { backward_us, forward_slack_us }`, on by default): a new timeline that no discontinuity flag announces emits `Event::Discontinuity`, re-arms the join and resets the gate; stale samples of other tracks are dropped and counted.
- Join decisions on video samples (`JoinPoint` at the first random-access point, `Drop` before it, `Keep` after), NAL-aware for AVC/HEVC/VVC and sync-sample based for other video codecs.
- `Event` surface: `Tracks`, `Sample { track, sample, join }`, `DisplayChanged`, `Discontinuity`, `Finite`, `Status`, `Starved`, `Buffer`, `AuthRequired`, `AuthRejected`, `Forbidden`, `Variants`, `AudioRendition`, `Error { kind, fatal }`. `Status`: `Establishing`, `Live`, `Stalled`, `Reconnecting`, `NotFound`, `WaitingForCredentials`, `AwaitingTracks`, `Ended`.
- `ErrorKind` (every drop or failure is a typed, labelled `Event::Error`, never silent): `UnsupportedEncryption`, `KeyFetchFailed`, `InitFetchFailed`, `InitDecodeFailed`, `SegmentFetchFailed`, `BadKey`, `DecryptFailed`, `UnsupportedCodec`, `TrackIdReserved`, `TrackDropped`, `UnsupportedContainer`, `BodyTooLarge`, `UnknownRenderedTrack`, `PendingTrackUnresolved { kind: StreamKind }` (non-fatal, one-shot: the first `Start` went ahead without a PMT-declared audio stream). `StreamKind` (`Video`, `Audio`) is public with `name()` and `Display`.
- `Action` surface: `HttpRequest { conn, method, url, headers, byte_range }` (`byte_range` is `(offset, length)`), `TcpConnect`, `Send`, `Close`, `WakeAt`. `Debug` never prints header values or `Send` payloads.
- `Config` knobs (all with documented defaults, validated by `Session::open` -> `Error::InvalidConfig`): `kind`, `ts_http`, `max_redirects`, `extra_headers`, `initial_cookies`, `buffer`, `playout`, `variant_policy`, `max_manifest_bytes` (4 MiB), `max_segment_bytes` (64 MiB), `request_timeout_us` (20 s), `segment_timeout_us` (60 s), `backoff_ms` (2/4/8 s), `backoff_cap_ms` (10 s), `max_inflight_segments` (4), `hls_key_timeout_us` (20 s), `max_key_bytes` (4096), `max_key_failures` (8), `max_segment_failures` (8), `preferred_audio_language`, `auto_select_audio`, `max_queued_events` (100 000), `timeline_jump`, `tracks_hold_max_input_bytes` (4 MiB), `tracks_hold_quiet_input_bytes` (512 KiB), `tracks_hold_max_media_us` (1 s), `tracks_hold_max_wall_us` (1 s), `start_pending_track_wait_us` (1.5 s), `start_pending_track_hard_cap_us` (4 s).
- DASH source over `dash-runtime` (design `docs/dash-runtime/DESIGN.md` 6; `docs/dash-runtime/DESIGN.md` 12.2 records the decisions the design left open): `SourceKind::Dash`, and `SourceKind::Auto` picks it for a `.mpd` URL path. Static and dynamic MPDs, `Event::Variants`/`AudioRendition`/`ClockSynced`/`Tracks`/`Sample`/`Discontinuity` and the `Status` rules mapped from the core's outputs, `select_variant`/`select_audio_rendition` for DASH (manual choices survive a Period change), automatic audio-language selection, `Session::set_wall_clock` forwarded to the core, conditional MPD refresh (`If-None-Match`/`If-Modified-Since`, `304`), `HEAD` for `http-head` `UTCTiming`, byte-range init/index/subsegment requests, origin-scoped cookies, credentials and headers on every request class (a `UTCTiming` server or CDN on another origin gets none), per-resource backoff with `Retry-After`, bounded bodies, and typed non-fatal/fatal errors with once-per-kind reporting. `Session` now drives HLS and DASH through one internal interface.
- DASH clock and configuration surface (design `docs/dash-runtime/DESIGN.md` 3.5, 6.3, 6.4): `Session::set_wall_clock(now_us, unix_us)`, `Config::dash: DashConfig` (re-exported with `DashClockPolicy`, validated as `dash.<field>`), `ClockSource` (from `dash-runtime`), `Event::ClockSynced { source, uncertainty_us }`, and the `ErrorKind`s `MpdParse`, `MpdInvalid`, `UnsupportedAddressing`, `UnsupportedFeature`, `LiveEdgeLost`, `ClockUnavailable`. New dependency on `dash-runtime`.
- `Retry-After` in HTTP-date form (RFC 9110 5.6.7, all three forms) is honoured, counted from the `set_wall_clock` anchor, else from the response's `Date` header, clamped to 60 s; a delta-seconds value beyond `u64` is now clamped instead of ignored, and a signed value (`+5`) is no longer accepted as delta-seconds.
- Chunking invariance: the `Sample` sequence and the position of every `Discontinuity` are identical for every read size.
- Bounded event queue: transient `Status`/`Starved` coalesce, then the oldest `Sample`s are dropped (counted, each burst leaving one `Discontinuity`); tracks, errors, buffer events and terminal statuses are never dropped.
- Optional `serde` feature (`broadcast-common`, `transmux`, `tshttp-runtime`, `buffering-runtime`); `__test-seams` feature for the in-tree tests (not public API; excluded from the docs.rs feature set).
- Examples `live_loop` and `auth_wait`; lexical no-hand-roll guard, label-coverage drift guard and `#[non_exhaustive]` coverage guard.
- DASH verification (design step W-g): a table-driven fault matrix (`tests/dash_matrix.rs`) of 45 fault kinds over six request classes (MPD, MPD refresh, MPD at a Period boundary, UTCTiming, init, `sidx` index, media segment) and eight presentation shapes (static timeline, template, list and on-demand `sidx`; live `$Number$`, timeline, `HEAD` UTC and multi-Period), transient and permanent, each cell asserting the fault was applied, plus host-clock skew and step faults and an alternate-BaseURL refusal; an exhaustiveness guard that fails when a fault kind or request class has no row; the fuzz target `dash_session` (a whole `Session` over DASH); `tests/no_clock_guard.rs` (no clock reads in the DASH path, `broadcast-client` and `dash-runtime` sources); and `tests/e2e_livesim2.rs`, 30 s of live DASH from DASH-IF livesim2 (pinned v1.15.2) over real HTTP in six shapes. The end-to-end skips loudly when livesim2 is absent and fails under `REQUIRE_LIVESIM2=1`, which the `dash-e2e` CI job sets.

### Known limits

- RTSP carries H.264 video and AAC audio only; H.265 over RTP needs an RFC 7798 depayloader in `transmux` (not present), so an SDP whose only media is H.265 fails with one fatal `ErrorKind::UnsupportedCodec`. UDP RTP is not supported.
- SRT, Smooth Streaming and RTMP pull sources are not included. DASH plays fMP4/CMAF only, at segment granularity (no chunk-level low-latency delivery), without seeking or automatic bitrate adaptation; see the README table.
- HLS subtitle renditions are listed in `Event::Variants` but never fetched; CENC/CBCS and SAMPLE-AES are never decrypted (`ErrorKind::UnsupportedEncryption`).
- A `Retry-After` HTTP-date with neither a `set_wall_clock` anchor nor a response `Date` header is ignored.
- Live TS-over-HTTP: a declared audio stream that resolves later than the effective pending-track wait (the larger of `start_pending_track_wait_us` and `start_pending_track_hard_cap_us`, default 4 s, measured from the first media) still produces a `Start` on video followed by a `Pause`. While the first `Start` is held `Status::AwaitingTracks` is emitted once, and when the wait expires with audio still unresolved a one-shot `ErrorKind::PendingTrackUnresolved { kind: StreamKind::Audio }` is emitted. The controller's `track_silence_timeout_us` is raised to at least that wait plus 500 ms (a registered track silent for 3 s to 4.5 s is now dropped from the lead computation later than before).
- An HLS audio rendition is a separate client, so audio and video are aligned by the player on PTS, not at the transport level.
