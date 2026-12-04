# multimux 0.22.0

_Released 2026-12-04._

This release follows `multimux` 0.21.0 and is breaking for API users; existing JSON configuration keeps its behaviour because this application now owns the numbers its libraries no longer choose. It adds damage reporting and per-route damage policy, fixes DVR catch-up and restart behaviour, brings WHIP/WHEP offers in line with real clients, and streams every file input in bounded memory. Upgrade for the new route policy fields and check any code that used the removed re-exports or test seams.

## Highlights

- **Damage is visible.** Every report from a pulled input reaches the route log and `multimux_source_damage_total` (now with a `source` label); `Route::damage_policy` can fail only that input, which the supervisor restarts like any other failure. `Config::damaged_units` chooses `"drop"` or `"deliver-flagged"` for TS units.
- **DVR catch-up repairs.** A restart over a damaged newest period serves live-tail segments from the trunk, logs the rebuilt sequence floor, and answers with `500` only for numbers the damaged period may hold; absent or evicted periods still answer `404`. Catch-up reads period by period instead of scanning the whole archive.
- **WebRTC interop.** WHIP/WHEP offers with `m=audio` beside `m=video` get the audio section declined instead of a 400; `a=setup:passive` is answered with `active`; `201 Created` `Location` is a relative path, so mediamtx and ffmpeg can DELETE sessions.
- **Bounded file inputs.** TS, FLV, MP4, PS and Matroska stream from disk; looping re-probes the file and reports a changed container instead of reading it whole.
- **Explicit application defaults.** `client_defaults` and `defaults` hold the reconnect, RTMP, SRT, DVR, HLS and parse numbers that used to live in libraries, so an omitted config field behaves as before.

```json
{ "damaged_units": "deliver-flagged", "routes": [{ "damage_policy": { "degraded": "fail" } }] }
```

## Breaking changes and migration

**Configuration and policy.** `Config::damaged_units` defaults to `"drop"` and `Route::damage_policy` is a `config::DamagePolicyConfig` mapped by `DamagePolicyConfig::policy`. `Config` gains `reconnect_first_wait`, `reconnect_max_wait` and `reconnect_growth`, `blocking_wait_timeout_secs`, `healthy_connection_secs` and the `dvr` fields `store_retries`, `index_cache_entries`, `index_cache_segments`, `lock_retry_first_ms`, `lock_retry_max_ms`, `final_poll_attempts`, `catchup_concurrent_scans` and `max_queued_inits`; each default matches the old fixed value (#4711, #4702, #4362). `client_defaults` holds the timeouts, SRT handshake/ARQ/channel values, RTMP session config, HLS/MPD limits and Smooth bounds. `DEFAULT_HLS_BOUNDS::max_playlist_failures` remains `HLS_PLAYLIST_RETRIES_FOREVER`.

**Sockets and signed URLs.** `InputSpec::Srt` and `OutputKind::SrtPush` gain a flattened `socket: UdpSocketSpec`; a config omitting it keeps system defaults, but constructors and exhaustive patterns need the field. The SRT caller applies `UdpOptions` from `UdpConnect`, and the SRT origin supplies `SrtTimings::drift_window` through `client_defaults::SRT_DRIFT_SAMPLE_COUNT`. `output_auth` signed URLs now cover method, path and full query: re-mint tokens with every parameter the client sends (see `broadcast_auth::SignedUrlKeySet::sign`). The `tls` feature uses `rtsp_runtime::tls` instead of `tokio-rustls` (#4664, #4702, #4711).

**Public API and test seams.** `multimux::broadcast_auth`, `config::ReconnectPolicy`, `TsHlsIdrStatus` and `route::DashWindowSegment` are no longer re-exported: import them from their owning crates. `ProgramEpoch` is deleted; `RouteHandle::epoch` returns `dash_runtime::server::PresentationEpoch`, and an epoch that cannot continue is logged and not published. `config::TsHlsIdrFallback` and `TsHlsIdrStatus` are again this crate's own types mapped to `media-plane`'s, with `TsHlsCutPolicy` kept. `FileReaderConfig::max_file_bytes`, `PushTransport::{encode_media, send_media}`, `PushTransportEgress::send` and `MultimuxError::ArchiveScan`'s `JoinError` cause are gone; `MultimuxError` now carries the file-route errors. `MediaMuxer::discontinuity` makes a cursor hand-off a typed break for each transport. `origin::limit`, its test app and `PreboundListeners` are behind `test-seams`; WHEP and WHIP test hooks are behind `test-hooks`. `ConnectionState` is the one reconnect state (#4243, #4441, #4439).

**Shared contract.** `Parse`, `Serialize`, `stage::Instant` (nanoseconds), damage and error kinds follow `broadcast-core` 0.1; `DamagePolicyConfig`, NAL/Annex B helpers and `avc_access_unit_parameter_sets` come from their owning crates, and struct-like error variants need `..` in a pattern (#4485, #4513, #4245).

## Fixed

- **DVR and catch-up (#4711, #4637, #4638, #4622, #4626, #4442, #4443, #4455):** in-progress segments and SCTE-35 events use Trunk sequence; damaged periods and canonical segment names behave correctly; programme archives are selected by the same rule on read and write; backlog uses the init each segment closed under.
- **WebRTC (#4610, #4444, #4447, #4345):** an unsupported DTLS curve is named and counted; offers use `webrtc_runtime::offer::ParsedOffer`; the DTLS role follows RFC 8842; the RTP input honours `Config::prebound`.
- **File and HTTP (#4450, #4469, #4468, #4063, #4057, #4072):** ranged reads grow without zero-filling, replies slice shared `Bytes`, request-controlled names are not printed, half-closed DASH-IF uploads get their response, refused requests drain the body, and oracle tests use per-process scratch directories.
- **Routing and metrics (#4440, #4445, #4446, #4469):** cache classes, subtitle rendition names and ring config come from one owner; damage counters and metric labels are bounded.

## Full changelog


- The DASH SCTE 35 scheme citation names ANSI/SCTE 214-1:2024 §7.7.3 (`private/specs-verified/scte/dash/scte-214-1-2024.md`).

### Added

- `Config::damaged_units` (`"drop"` by default, `"deliver-flagged"`; `with_damaged_units`), and `with_damaged_units` on the TS UDP, SRT and pull routes: what every TS demuxer does with an access unit that lost packets or ended short of its declared length. A config without the key behaves as before (#4717).
- `blocking_wait_timeout_secs` (`Config::blocking_wait`, `RouteConfig::with_blocking_wait`, default 5 s in `defaults`) replaces the fixed 5 s wait of every playlist, part, segment, DASH and Smooth wait; `request_timeout_secs` must exceed it (R11-k, #4711). The catch-up playlists carry the archive's persisted Discontinuity Sequence Number (R11-a).- A WHIP publisher or WHEP viewer whose DTLS certificate key is on a curve the DTLS library cannot verify (a GnuTLS-built ffmpeg offers P-224) is logged with the curve's name, its session ends, and `multimux_webrtc_dtls_refused_total{protocol,reason="unsupported_certificate_curve",curve}` counts it (#4610).
- A WHIP publisher or WHEP viewer whose DTLS certificate key is on a curve the DTLS library cannot verify (a GnuTLS-built ffmpeg offers P-224) is logged with the curve's name, its session ends, and `multimux_webrtc_dtls_refused_total{protocol,reason="unsupported_certificate_curve",curve}` counts it (#4610).
- Config fields `signalling_max_pending_requests` (256), `signalling_max_body_bytes` (64 KiB) and `signalling_read_timeout_secs` (10) bound every WHIP and WHEP signalling listener (`Config::signalling_limits`, `webrtc_session::SignallingLimits`, `WhipRoute::with_signalling_limits`, `WhepRoute::with_signalling_limits`); a config without them behaves as before (#4381).
- Config fields `max_http_body_bytes` (64 MiB), `max_inflight_fetches` (8) and `live_event_queue_bytes` (32 MiB), with the documented defaults, bounding every pull input's response bodies, concurrent fetches and queued samples (`source::PullLimits`, `Config::pull_limits`); a config without them behaves as before. `source::{MAX_HTTP_BODY_BYTES, MAX_INFLIGHT_FETCHES}` are now `DEFAULT_*` (#4381).
- `DvrConfig` takes the DVR recorder's policy numbers from configuration,
  each defaulting to the value the library used to choose:
  `store_retries` (3), `index_cache_entries` (4096), `index_cache_segments`
  (65 536), `lock_retry_first_ms` (250) and `lock_retry_max_ms` (30 000),
  `final_poll_attempts` (2) and `catchup_concurrent_scans` (4, at least 1;
  formerly a fixed per-route pool). Their defaults are the new
  `dvr::DEFAULT_*` constants; `validate` rejects a zero scan pool and a lock
  retry maximum below its first wait. A config file without them behaves as
  before.
- `Route::damage_policy` (JSON, default-report): what each damage report from
  that route's input means. `{"degraded": "fail"}` ends *that input's* run at
  the report, and the supervisor restarts it exactly as it restarts any failed
  input — the origin and its other routes are untouched. Carried today by the
  pull-family inputs (`hls_pull`, `dash_pull`, `smooth_pull`).
- `multimux_source_damage_total` gains a `source` label: the input kind token
  the report came from (`hls_pull`, `rtmp`, ...), the admin API's fixed token
  set, so cardinality stays bounded. A test drives every input kind through a
  route and checks the label.
- `RouteHandle::with_input_kind`/`input_kind`, and the supervisor's restart of
  an input whose run ended at a refused report.
- Every damage report an input publishes is forwarded to the route's log and
  the Prometheus facade as the new `multimux_source_damage_total` counter
  (labels `route`, `kind`, `severity`). No protocol knowledge is added: the
  report's own kind and severity are the labels.

### Breaking

- The SRT origin supplies its TSBPD drift-sampling window through `client_defaults::SRT_DRIFT_SAMPLE_COUNT` and `SrtTimings::drift_window`; the library no longer chooses one (#4702).
- `output_auth` signed URLs cover the method, path and whole query (broadcast-auth, #4711): tokens minted before this release stop verifying and must be re-minted with every parameter the client sends (see `broadcast_auth::SignedUrlKeySet::sign`).
- `InputSpec::Srt` and `OutputKind::SrtPush` gain a `socket: UdpSocketSpec` field (flattened, so the JSON keys `recv_buffer_bytes`, `reuse_address` and `reuse_port` sit beside the others); a config that omits them leaves every socket option at the system's value, as before. `multicast_interface` is refused on an SRT socket. A constructor or exhaustive pattern for either variant needs the new field. `SrtRoute::with_udp_options` and `SrtTransportConfig::with_udp` carry it. `ConfigField::RoutesOutputsRecvBufferBytes` names the push key in an error. The listener and the push log the receive buffer requested and the one the kernel granted when they bind (#4664).
- The SRT caller input now applies its socket options: the datagram socket a broadcast-client session asks for with `UdpConnect` is bound through `broadcast_net::udp_bind` with the session's `UdpOptions`, merged over the route's (before, `UdpConnect`'s options were ignored). `UdpSocketSpec` is `Serialize` (#4664).
- The `tls` feature no longer depends on `tokio-rustls` directly: `rtsps://` sources use `rtsp_runtime::tls`.
- `output::whep::{run_whep_with_tracker, run_whep_on_probed_with_limits}` are crate-private; `run_whep_on`, `run_whep_on_probed`, `WhepProbes`, `IceCounters`, `WhepLimits` and `source::whip::WhipRouteShared` exist only under the non-default `test-hooks` feature. `ingest_golden`, `test_seam` and every `*_for_test` function were already behind `test-seams`/`test-hooks`.
- `multimux::broadcast_auth` is no longer re-exported: a crate that registers an `AuthFactory` depends on `broadcast-auth` itself.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `MultimuxError::ArchiveScan` carries the reason as text (`ArchiveScan { reason }`, `#[non_exhaustive]`) instead of a `tokio::task::JoinError`.
- `TsHlsIdrStatus` and `route::DashWindowSegment` are no longer re-exported from `media-plane` and `dash-runtime`: import them from there.
- The default public API carries no test seam: `origin::limit` (with `Budget` and `classify`), `origin::limit_budget_test_app` and `origin::PreboundListeners` are visible only with the non-default `test-seams` feature (or crate-private); `render_mpd_at` and `render_ll_dash_mpd_at` are crate-private.
- `config::ReconnectPolicy` is no longer re-exported; use `broadcast_net::backoff::ReconnectPolicy` (#4560).
- `client_defaults` names `DEFAULT_SMOOTH_MAX_CHUNK_RUN` (100 000) and `DEFAULT_SMOOTH_MAX_CODEC_PRIVATE_DATA_HEX_LEN` (65 536), the values the Smooth library used to choose, and `MPD@minBufferTime` is 2 s in `output::dash` (#4560).
- `config::TsHlsIdrFallback` is multimux's own type again (same JSON: `"auto"`, `"never"`, `{"targets": N}`), mapped to `media-plane`'s `After`/`Never` with the unchanged numbers (3 targets, 6 s floor, held here as `IDR_FALLBACK_TARGETS`/`IDR_FALLBACK_MIN`); the segmenter and client timeline-jump thresholds (1 s back, 5 s forward slack) are held in `client_defaults::TIMELINE_JUMP`; `media-plane`'s `serde` feature is no longer enabled (#4560).
- `client_defaults` holds the DASH addressing bounds (1 000 000 timeline segments, 64 BaseURL candidates), the 4 KiB `UTCTiming` body limit and the DASH-IF ingest's 64 buffered samples and 65 536-byte read as named constants, so existing configuration behaves as before. Refs #4560.
- `client_defaults` also holds the TS-over-HTTP hold settle (500 ms) and section-gate capacity (65 536).
- RTMP, reconnect and FLV numbers live in `client_defaults` (`RTMP_CHUNK_LIMITS`, `RTMP_AMF0_LIMITS`, `RTMP_MAX_COMMAND_LEN`, `RTMP_MAX_FAILED_PUBLISH_ATTEMPTS`, `RTMP_CHUNK_SIZE`, `RTMP_WINDOW_ACK_SIZE`, `RTMP_PEER_BANDWIDTH`, `RTMP_PLAY_BUFFER`, `rtmp_server_session_config()`, `rtmp_client_session_config()`, `RTMP_PLAY_BOUNDS`) with today's values, so behaviour and config files are unchanged; the SRT handshake, ARQ bounds and channel capacities are `client_defaults::{srt_handshake_config, SRT_ARQ_BOUNDS, SRT_RX_CHANNEL_CAPACITY, SRT_UNROUTED_CHANNEL_CAPACITY}`; the pull sessions' buffering configuration (`ControllerConfig`, queue and track caps 16) is built in `client_defaults` instead of `Default`; `default_push_reconnect()` states `RetryLimit::Forever` explicitly.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `DEFAULT_HLS_BOUNDS` carries `max_playlist_failures: HLS_PLAYLIST_RETRIES_FOREVER` (`u32::MAX`): a pulled live playlist is retried for as long as the source runs, as before (#4243).
- `dvr.max_playlist_bytes` (default 4 MiB) is the DVR period-playlist ceiling that used to be `broadcast_hls`'s `MAX_PLAYLIST_BYTES`; an existing config file behaves as before. `client_defaults` gains `DEFAULT_HLS_LIMITS` and `DEFAULT_MPD_LIMITS` for the playlist and MPD parse bounds (#4489).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). The application now holds the numbers `Timeouts::default()` and `ReconnectPolicy::default()` used to supply: `source::default_timeouts()` (10 s connect, 10 s handshake, 30 s read idle, 10 s write) and `config::default_push_reconnect()` (1 s doubling to a 30 s cap, retried for ever), so a config file behaves as before.
- `Route::damage_policy` is a `config::DamagePolicyConfig` (same JSON), mapped to `broadcast_core::damage::DamagePolicy` by `DamagePolicyConfig::policy`.
- `ProgramEpoch` is deleted: `RouteHandle::epoch` returns `dash_runtime::server::PresentationEpoch`. The continuation arithmetic is `hls_runtime::server::HlsContinuation` and `PresentationEpoch::successor`; a numbering either cannot continue is logged and the program is not published, where it was clamped (#4441).
- `RtspProtocolError::Packetise` wraps `rtp_packet::Error`, and the RTSP push packetiser is `rtp_packet::payload::mp2t::Packetiser` (#4245).
- The reconnect state (attempt counter, the instant the current connection came up, and the rule that only a connection that stayed up for a healthy span restarts the series) is now `broadcast_common::backoff::ConnectionState`, the workspace's one such type, and the three state machines this crate kept are gone: `push::ReconnectEngine`, `origin::supervisor::Backoff` and the file reader each drive the shared type. `push::HEALTHY_CONNECTION` is deleted; the span is `Config::healthy_connection` (`healthy_connection_secs`, default `config::DEFAULT_HEALTHY_CONNECTION`, 30 s). `origin::Backoff::new`/`with_seed`/`production_default` take that span as an argument, and `Backoff` gains `mark_connected`. Migration: pass `config.healthy_connection` where a `Backoff` is built, and read `push::ReconnectEngine::attempts()` where the private attempt counter was inspected.
- `Config` gains `reconnect_first_wait`, `reconnect_max_wait` and `reconnect_growth` (JSON `reconnect_first_wait_secs`, `reconnect_max_wait_secs`, `reconnect_growth`; `with_reconnect_backoff`): a pull route's supervisor reconnect pacing, which the library chose before. The defaults are the values it used to hard-code (`source::DEFAULT_RECONNECT_FIRST_WAIT` 500 ms, `DEFAULT_RECONNECT_MAX_WAIT` 30 s, `DEFAULT_RECONNECT_GROWTH` 2.0).
- `avc_access_unit_parameter_sets` now comes from `broadcast-bitstream` and returns that crate's typed parameter-set wrappers; the WHIP path converts them into the `isobmff` newtypes. `NalCodec`, `access_unit_is_idr` and the other NAL/Annex B helpers move there too, and the crate gains the `broadcast-bitstream` dependency.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `source::srt::SrtDialer` is no longer a unit struct: build it with
  `SrtDialer::new(max_pes_unit_bytes)` (`SrtDialer::default()` is unlimited),
  and `source::srt::drive_socket` takes that ceiling as its third argument.
  Both carry the route's `Config::max_ingest_pes_unit_bytes`.
- `FileReaderConfig::max_file_bytes`, `with_max_file_bytes` and
  `DEFAULT_MAX_FILE_BYTES` are deleted: every container streams from disk in
  bounded memory, so the whole-file cap applied to nothing.
- `PushTransport::encode_media` and `PushTransport::send_media` are deleted,
  along with the track batch `PushTransportEgress::send` built. Every transport
  frames sample by sample through its per-connection `media_muxer`; a transport
  with no muxer is refused with `MuxError::NoMuxer`.
- `MediaMuxer` gained `discontinuity`: a cursor hand-off is a break the
  transport's own muxer must frame (a TS `discontinuity_indicator`, an RTMP
  timestamp rebase). A third-party transport now states what it does with a
  break instead of dropping it.
- `MultimuxError` gains the file route's own failures: `FileRead`, `FileWriterUnavailable`, `FileNotRegular` (built directly, no constructor), `FileChangedContainer` and `FileReaderCancelled`, which `media_plane::file_source::FileReaderError` no longer carries; its probe, demux and playout failures stay `MultimuxError::FileRoute`. `FileReader::run` and `SpawnedReader::handle` return `MultimuxError`.

### Fixed

- An in-progress LL-DASH segment and a segment's SCTE-35 events are looked up by the Trunk sequence, not the public number, so they work after a reconnect or a DVR restart (R11-h); waits for a not-yet-produced part or segment run in the route's blocking pool and are shed with `503` past it (R11-b); WHEP output auth sees the real peer or none (R11-n); the `output_auth` doc says `/metrics` is gated (R11-j) (#4711).
- After a restart over a damaged newest archive period, a catch-up request for a live-tail segment is served from the live trunk again (it answered `500` for every such request); a number the damaged period may hold answers `500`, logged and counted in the new `multimux_dvr_archive_read_errors_total` (#4637).
- `GET /catchup/init-p{N}.mp4` and `GET /vod/p{N}.m3u8` answer `500` (logged, counted) when the period's playlist exists but cannot be read or is rejected; only an absent or evicted period is `404` (#4638).
- A catch-up segment name has one spelling: `seg-+5.m4s` and `seg-005.m4s` are `404`, no longer aliases of `seg-5.m4s` (#4622).
- A route restarts over an archive whose newest period playlist is damaged: the sequence floor is rebuilt by `dvr-runtime` and logged (`DVR archive's newest playlist is damaged`) instead of failing the route (#4626).
- The catch-up live tail no longer passes `dvr-runtime` a segment start built from 90 kHz ticks read as nanoseconds; `LiveSegment` carries no start (see `dvr-runtime`'s changelog).
- The `whip_ffmpeg` publisher test requires an OpenSSL-built ffmpeg with the `whip` muxer: a GnuTLS build (Homebrew `ffmpeg-full`) publishes a P-224 DTLS certificate that rtc-dtls cannot verify (`ErrKeySignatureMismatch`), which showed as a 40 s "route never closed enough segments" timeout. Such a build is now a loud skip, and a hard failure under `REQUIRE_FFMPEG_WHIP` (set by `tools/run-oracles.sh local`), naming the cause.
- The DASH availability citation names ISO/IEC 23009-1:2026.
- The WHIP and WHEP `201 Created` `Location` is the path `/whip/session/{id}` (`/whep/session/{id}`), a relative reference (RFC 9110 section 10.2.2, RFC 9725 section 4.2), instead of an absolute URL on the unresolvable host `whip.invalid`; mediamtx's WHEP source PATCHed that host and dropped the session, and ffmpeg's `whip` muxer could not delete it. `fixtures/golden/webrtc/whip-response-headers.golden` is re-pinned for the `Location` line (reason in its PROVENANCE).
- A WHIP or WHEP offer that carries an `m=audio` beside its `m=video` is answered with the audio section declined (port zero) instead of being refused with a 400, so mediamtx and browsers that offer both now connect and receive the video; the WHEP answer announces the sender's SSRC with `a=ssrc` so a receiver can attribute the stream across sections.
- The WHIP input answers an offer that says `a=setup:passive` with `a=setup:active` and takes the DTLS client role, as RFC 8842 section 4.1 requires, instead of always answering `passive`; before, two passive ends never started DTLS and ffmpeg's `whip` muxer (which offers `passive`) timed out (found by the ffmpeg WHIP publisher test).
- The `rtp` input now takes the UDP socket a `test-seams` caller registered in `Config::prebound` for its address, as `ts_udp` already did; before, it ignored the hand-in and tried to bind the address again (found by the ffmpeg RTP route test, which now covers the input against an outside sender).
- The file source's ranged read grows its buffer as bytes arrive instead of zero-filling the demanded size first (#4450).
- The cache class and metric kind of a media resource, and the token-less segment and current-init names the catch-up and Smooth paths build, come from `hls_runtime::server::ResourceFile`/`SegmentFile::legacy_name`/`InitFile`; the field-counting classifier and the hand-built names are gone (#4440).
- WHIP and WHEP read their offers through `webrtc_runtime::offer::ParsedOffer::parse` and choose the DTLS role through `negotiate_setup`; the two near-identical parsers, the SDP helpers in `webrtc_session` and the doubled token-size constants are gone (#4444).
- Subtitle rendition names, `AUTOSELECT` and playlist URIs come from `hls_runtime::server::SubtitleRenditionDecl::for_pages`/`playlist_uri`, and the route registry names the primary playlist through `DEFAULT_PLAYLIST_NAME` (#4445).
- The segmenter, audio-follower and pending-publish bounds, and the container-probe prefix cap, are this crate's documented constants, as `media-plane` supplies none; behaviour is unchanged (#4380).
- The TS pre-programme hold (65 536 samples, 64 MiB) and the silent-PID settle (1 s) are this crate's documented constants (`source::{held_limits, ts_session_limits}`), as `media-plane` supplies none (#4380).
- The route registry and every driver-backed input size a program's `Trunk` rings through the one `source::live_trunk_config`; the four constant sets spelled in `route.rs` and `source/mod.rs` are one (#4446).
- `config::TsHlsIdrFallback` and `TsHlsIdrStatus` are `media-plane`'s types (re-exported), so the default and the bound exist once; the copies and the hand conversions are gone. `TsHlsCutPolicy` stays: its default (`idr_only`) deliberately differs from `transmux::SegmentCutPolicy`'s (#4439).
- A file route builds its `FileStreamLimits` from this crate's own documented constants (`file_stream_limits`), as `media-plane` supplies no default; the stale whole-file path documentation is gone (#4353, #4380).
- The RTSP push uses `rtsp_runtime::RTSP_DEFAULT_PORT`, and the DASH-IF ingest reads `Content-Length` and `Transfer-Encoding` through `headers` (#4447).
- Catch-up resolves `?program=N` to the archive the recorder writes through the same `dvr_runtime::layout::ProgramArchive::select`, with the route's multi-program flag, so a one-programme MPTS without a service id is read from the archive it was recorded into (#4442).
- The archive init file name is parsed by `dvr_runtime::layout::parse_init_file_name` (#4443).
- `dvr.max_queued_inits` (default 64) bounds the init generations a recorder's feed queues (#4362).
- A range reply slices the source `Bytes` instead of copying the span (#4469).
- The in-progress segment path no longer prints a request-controlled name to stderr, and a guard bans `eprintln!` in production code (#4468).
- A program moved to its own archive archives its backlog against the init each segment was closed under (#4455).
- A `Range` reply slices the shared body (`Bytes::slice_ref`) instead of copying the range (#4363).
- `GET catchup.m3u8` without `window_secs` streamed no longer materialises the whole archive several times: it reads period by period (two passes, the second streaming the body), so a request holds one period plus the response chunk; reads still go through the route's `catchup_concurrent_scans` permits. A sequence number claimed by an out-of-order later period is dropped as a conflict (#4358).
- The WHIP source drains the depacketiser's loss signals after every packet and logs the loss, and caps what it keeps (#4345).
- Removing a recording route (and shutting multimux down) now finishes its DVR
  recorders: each archives what it had closed but not archived and ends its
  open period with `#EXT-X-ENDLIST`, so `/vod/pN.m3u8` serves it as closed. A
  removal waits for an archive poll in flight rather than racing it.
- Archives no recorder writes any more were never pruned: the default archive
  after an MPTS move, a `<route>@<n>` archive of a service that left the mux,
  and every archive of a removed route kept all their periods. Such an archive
  is now pruned to the route's retention limits when it is left behind (a
  move, a service gone after a replace, a route removed) and, for every
  archive of a route that no recorder holds, when the route starts.
- A DVR recorder that could not take its archive directory's lock (a second
  multimux on the same `archive_root`, or a removed route's recorder still
  alive) kept a pinned Trunk cursor, so under `overrun: "stall"` live segment
  publication stalled until the media plane force-expired the pin. A waiting
  recorder now pins nothing: once it holds the lock it archives what the live
  ring still holds, and what the ring evicted meanwhile is counted in
  `multimux_dvr_gap_segments_total`. A recorder finished before it ever started
  counts every segment it saw there too.
- An EIT programme change on an SRT, UDP or HTTP-pull TS ingest no longer
  closes the DVR period (its `#EXT-X-ENDLIST` append and `fsync`) on the async
  ingest task while the route's programs lock is held: the ingest path only
  queues the bytes on the recorder's feed, and the roll runs in the next archive
  poll on the blocking pool. A failed roll is counted in
  `multimux_dvr_si_errors_total` per poll that retries it.
- EIT bytes that arrived while an archive poll held the recorder were dropped,
  so a programme roll and its `EXT-X-DATERANGE` started late; they are queued
  now.
- A recorder that started late (its archive lock still held by the previous
  run, or a slow predecessor flush) dated every archived segment late by the
  delay, the newest backlog segment in the future; segments are now dated from
  the end of the newest closed segment at the recorder's first poll.
- A catch-up period view (`/vod/pN.m3u8`) is closed (`VOD`, `#EXT-X-ENDLIST`)
  when the period's playlist ends with `#EXT-X-ENDLIST`, the archive's own
  notion of closed. A period the recorder closed on a duration or programme
  roll was served as `EVENT` until the next period had a segment, and for ever
  if the route stopped.
- A catch-up playlist, period view, init or segment request reads only the
  archive periods it answers from (one period for a period view and an init,
  the newest ones covering the window for `/catchup.m3u8?window_secs=`), where
  each ran a whole-archive scan; archive readers take no outer lock, so a
  segment request does not queue behind a playlist request.
- Every damage report a pulled input's session publishes (`Event::Damage`) now
  reaches the route's log and the `multimux_source_damage_total` counter. The
  session host consumed the event without feeding it to the driver, so the
  pull-family inputs reported nothing. The run that a route's `damage_policy`
  ends at a report also keeps that report: a failed step's events are handed to
  the route before its publisher slot is released.
- The oracle tests that write a playlist/segment tree and run `mediastreamvalidator` or `ffprobe` over it use a scratch directory unique to the process and to the call (`test_fixtures::process::scratch_dir`), instead of a fixed `target/<tag>` path. Two suites running at once in one checkout (two loops, or a local gate beside CI's) deleted and rewrote each other's tree mid-run, which the oracle then reported as a stale playlist or a missing media file (#4072).
- Every optional feature builds on its own with `RUSTFLAGS="-D warnings"`. `--features whip` no longer imports the test-seam-only `RouteConfig`, the test-seam helper `register_session_for_test` is gated on `whip` as well as `test-seams` (it is only ever called from `whip`'s `from_spec`), and `test-hooks` declares `whip`, whose signalling seams it re-exports (#4083).
- TS and FLV `file` inputs stream from disk in bounded memory instead of being read whole, so a large slate/filler/loop asset no longer makes the origin's memory grow with the file. Each loop pass re-opens and re-identifies the file: a longer file simply plays longer, while a file replaced by a different container fails with `FileReaderError::FileChangedContainer` (#4057).
- A DASH-IF ingest client that half-closes its write side once its request is sent still receives the answer. The origin serves HTTP/1 with half-close enabled, where hyper otherwise read the peer's FIN before the response was written and dropped the pending answer as an unexpected EOF, so the publisher lost the status code of its upload (#4063).
- A request the ingest route refuses before reading its body (a path outside the publishing point, an unsupported method, an oversized declared length, a refused `Begin` or chunk, an oversized or over-budget body) is answered before the connection closes: the remaining body is drained first, bounded in bytes and time, so the answer is followed by an orderly close instead of a reset that discarded it (#4063).

### Changed

- WebRTC transports are built with a 1024-packet SRTP/SRTCP replay window and drop an association after 16 undecodable DTLS records in a row (`MediaTransportBounds::{replay_window, max_consecutive_bad_dtls_records}`, #4707).
- TS inputs (live and file) pass the demuxer's new totals: 512 programmes, 2048 elementary PIDs and 64 MiB of in-progress PES buffers across all PIDs.
- `client_defaults::SRT_CHANNELS` replaces `SRT_RX_CHANNEL_CAPACITY`, `SRT_UNROUTED_CHANNEL_CAPACITY` and `SRT_SEND_CHANNEL_CAPACITY`, and adds the delivery (4096) and accept (64) capacities the SRT adapter used to choose; the values behave as before (#4702).
- `client_defaults::SRT_MAX_BW` (1 Gbit/s, the value the SRT adapter used to choose) is the LiveCC cap passed to every SRT connection (#4679).
- An HTTP pull whose action names an empty byte range fails the request with a typed error instead of sending a `Range` header (#4672).
- Push sessions and TS-HLS segments fill at most 10 s of PCR gap with PCR-only packets; a larger gap is marked discontinuous and reported as segmenter damage, where it used to ask for output in proportion to the jump (#4668).
- The TS-HLS catch-up hold (1 s, the value the library used to choose) is the origin's own `TS_CATCH_UP_HOLD` and is passed through `SegmenterLimits::ts_catch_up_hold`.
- README and test comments describe CMAF output as accepted by Apple's `mediastreamvalidator` and read back by GPAC, Bento4 and FFmpeg, with constraints from DASH-IF IOP v4.3 and CTA-5001-E, and cite no ISO/IEC 23000-19 clause (#4649).
- A VP8 track is named `vp08.PP.LL.DD` (`vp08.00.00.08` for WebM input) in the DASH, LL-DASH and HLS manifests instead of the bare `vp8`, matching the `vp08` entry transmux now writes; the origin header golden's master playlist `content-length` is 84 to 94 for the same reason.
- The file source's ranged read uses `isobmff_tokio::read_up_to` instead of its own copy (#4450).
- The DVR recorder's fault handling (panic fail-closed, locked directory, programme-roll and creation failures, predecessor handover and archive release, orphan pruning) is decided by `dvr_runtime::lifecycle`; the route only drops a stopped slot and logs and counts the events it returns (#4277).
- The origin supervisor's default backoff takes its values from `source::DEFAULT_RECONNECT_*` instead of repeating them. #4447
- The HLS pull client's `ClientBounds` carries `max_outstanding_resource_fetches` (32, `HLS_MAX_OUTSTANDING_FETCHES`); a live playlist never has that many segments, so live behaviour is unchanged. #4368
- The Smooth origin passes its advertised-bitrate estimate (64 to 320 kbit/s audio, 0.5 to 20 Mbit/s video, 4 bits per pixel, 1280x720 and 48 kHz stereo assumed) as a documented constant, unchanged in effect. #4489
- Adapts to media-plane's caller-supplied `SegmenterTargets`, `TsSessionLimits::read_bytes` and `ArchiveOverrun` without `Default`; the values are the ones in effect before. #4489
- The retry-after, trunk wake cap, push flush timeout, subtitle rendition slots, spliced segments kept and WHEP inbound silence numbers live in one `defaults` module, each documented with what it bounds. #4381
- `config::validate_host_port` delegates to `srt_runtime::SrtUrl::parse_endpoint` instead of building a throwaway `srt://` URL. #4447
- The hand-over and track-change log bounds, the stalled-publish wait, the leader-duration history and the file route's per-drain sample bound are named constants passed to `media-plane` (#4380).
- The trunk ring bounds and the per-session program bound are named constants (`BASE_TRUNK_LIMITS`, 64 programs), passed to `media-plane`'s now-required `TrunkConfig::new(TrunkLimits { .. })` and `IngestConfig::new` (#4380).
- The un-cut hold of every segmenter (7200 samples, 512 MiB per track) is a named constant, `PENDING_LIMITS`, passed through `media-plane`'s `SegmenterLimits` and `AudioFollowerLimits` (#4379).
- Call sites follow the caller-supplied bounds of `hls-runtime`, `smooth-runtime`, `dash-runtime`, `rtsp-runtime` and `srt-runtime`: the origin, the RTSP push and the SRT sockets hold their own numbers (#4388, #4389, #4390, #4489).
- The file-input Matroska stage reads under the origin's own stated caps; `broadcast-matroska` no longer supplies any (#4385).
- The MP4 file source holds the ISO BMFF caps itself (`ISOBMFF_LIMITS`, today's values) now that `isobmff` supplies none (#4377).
- WebRTC transports are built with a clock origin read once and the recommended 100 remote candidates (`webrtc_session::transport_bounds`), as `webrtc-runtime` now takes both from the caller (#4432, #4393).
- Digest verifiers are built with `config::DEFAULT_DIGEST_LIMITS` (one hour nonce lifetime, 65 536 replay pairs: the values the library used to fix), as `broadcast-auth` now takes them from the caller (#4392).
- programme tracking passes its own documented bounds (65 536 gate keys; five sync bytes, all strides) to `dvr-runtime`; behaviour unchanged (#4384, #4399).
- dependencies only tests/examples use moved to dev-dependencies (#4414).
- Every TS-carrying input (TS-UDP, TS-HTTP, SRT, HLS pull) bounds the probe backlog of all its PIDs together at 64 MiB, beside the 4 MiB per PID and the route's PES ceiling, so a hostile PMT cannot multiply the per-PID bound (#4338).
- Every `broadcast-client` pull session (HLS, DASH, Smooth, TS-HTTP, RTSP) is configured with the route's `healthy_connection` span (`ReconnectPacing`), so the client's retry series restarts after the span the multimux configuration names; the default is unchanged (30 s).
- The pull-session verdict maps `broadcast_client::AttemptFailure` to a `MultimuxError`; the event matching and the `"DESCRIBE"`/`"SETUP"`/`"PLAY"` string matching are gone.
- The protocol pieces the origin and push adapters hand-rolled now come from
  their owners: resource filenames and in-progress-segment serving from
  `hls_runtime::server::{resource, HlsOrigin::stream_in_progress_segment}`, the
  inband SCTE-35 `emsg` splice from `hls_runtime::server::event` (built through
  `timed_metadata::convert::event_emsg`), program archive naming from
  `dvr_runtime::layout::ProgramArchive`, catch-up playlist rendering from
  `dvr_runtime::read::render_catchup_playlist`, HTTP Range selection from
  `dvr_runtime::layout::ProgramArchive` and the archive family listing and
  sequence floors from `dvr_runtime::fs::family_seq_floors`, catch-up playlist rendering from
  `dvr_runtime::read::render_catchup` and the live tail's archive numbering from
  `dvr_runtime::read::LiveSegment::from_trunk`, HTTP Range selection from
  `broadcast_common::range_request`, the RFC 2250 row batching and 90 kHz RTP
  timestamp from `transmux::rtp`, and the MP2T announce media section from
  `rtsp_runtime::sdp::MediaDescription`. Behaviour and every golden are
  unchanged.
  A catch-up playlist names an archived init only when the archive keeps one
  (`dvr_runtime::layout::init_file_name`), and the init route answers the
  same question the same way: no invented `init-p{N}.mp4` for an archive
  that has none.
- `source::sdp::parse_tracks_multimux` and `source::TrackInit` are deleted: no
  non-test caller existed and both sources read SDP media sections through
  `transmux::sdp_track`. The shared SDP golden loses its `multimux.txt` row.
- The RTMP push opening sequence and the publish URL split come from
  `rtmp-runtime`: `rtmp_runtime::flv::publish_open` plans the messages and
  `rtmp_runtime::flv::PublishTarget::parse` names the `app` and stream key
  (`origin`'s `rtmp_app_and_stream_key` is deleted). The bytes written and the
  RTMP push wire golden are unchanged. The tracks come from
  `transmux::publish_tracks`: a track whose `avcC` cannot be serialised or whose
  AAC `esds` carries no AudioSpecificConfig now fails the setup with
  `RtmpProtocolError::Flv` instead of publishing an empty sequence header, and
  multimux only frames and writes each planned message.
- The DASH live-origin engine (Period planning, MPD assembly, the per-program
  window/track-spec state and the rendered-MPD cache) moved to
  `dash_runtime::server` (issue #4229); `output::dash`/`output::ll_dash` keep
  only the axum route glue. `output::dash::format_iso8601_for_test` is
  deleted (`dash_runtime::server::format_iso8601` replaces it, which renders
  through `broadcast-dash`'s `xs:dateTime` writer), and the program's DASH
  epoch is handed to `dash_runtime::server::PresentationEpoch::of` from the
  epoch `publish_program` computed (archive floor and carried-over numbering
  included) instead of being re-derived from a fresh presentation.
  `start_number` (the `SegmentTemplate@startNumber` the MPD advertises) is
  `dash_runtime::server::start_number` and reports the same number.
- The RTMP and WHIP ingest sessions announce their programme through
  `media_plane::ts_session::ProgramTracker`'s deferred establishment instead of
  two hand-written copies of that gate; the event sequence is unchanged. WHIP's
  samples held before every track's parameter sets arrive are now bounded by
  the tracker's `MAX_HELD_SAMPLES`/`MAX_HELD_BYTES` (oldest dropped first)
  instead of growing without limit, and its in-band `avcC` is completed by
  `transmux::complete_avc_config`.
- The WebRTC protocol logic a WHIP/WHEP session needs now comes from
  `webrtc-runtime` instead of being re-implemented here: the ICE fragment
  parse/validate/restart plan (`webrtc-runtime::ice_fragment`), the per-viewer
  RTP stamping and liveness classification
  (`webrtc_runtime::whep::viewer::WhepSession`), the transport timer floor
  (`MediaTransport::timer_fire_at`/`timer_due`/`timer_floor`) and the rebuild
  of a decrypted RTP packet (`DecryptedRtp::to_wire`, which replaces this
  crate's private `rebuild_rtp_wire`). No behaviour changes: the same wire
  bytes, the same `200`/`204`/`4xx` answers and the same goldens.
- The DASH and LL-DASH MPDs open a new `Period` at a segment the segmenter
  marked discontinuous (ISO/IEC 23009-1 §5.3.2), and `RouteHandle::add_segment`
  keeps the segment's own discontinuous bit instead of discarding it.
- `PushTransportEgress` forwards `SampleCursorItem::Discontinuity` to the
  connection's muxer; it used to fall through the cursor's catch-all and drop.
- Every network TS ingest route supplies a PES unit ceiling to the streaming
  TS demux, which now defaults to unlimited. The ceiling is the new
  `Config::max_ingest_pes_unit_bytes` (`with_max_ingest_pes_unit_bytes`,
  optional in JSON, `null` for unlimited): its default is
  `DEFAULT_MAX_INGEST_PES_UNIT_BYTES` (4 MiB), the bound TS-over-UDP,
  TS-over-HTTP, SRT (both modes) and HLS-pull applied before, so no deployed
  origin loses it, while a caller may raise it, lower it or remove it. File
  playout keeps the demux's unlimited default.
- A Program Stream file source streams through `media_plane`'s
  `StreamContainer::MpegPs` / `transmux::StreamingPsDemux`, and a Matroska/WebM
  source through `StreamContainer::Matroska` /
  `transmux::MatroskaDemux`; live memory is the session's `FileStreamLimits`,
  never the file's length.
- Push outputs mux one sample at a time through one per-connection muxer:
  `PushTransport::media_muxer()` hands out a `MediaMuxer` (announce the track
  set, feed one drained sample, flush at an idle boundary), and
  `PushTransportEgress` is its one driver — no push path builds a `Media` per
  batch or per sample any more. The SRT and RTSP transports keep a
  `transmux::TsMuxStage` (one interleave window, flushed once per drain pass
  by `PushTransportEgress::flush_mux`, so an idle-or-ended stream does not
  leave its last frames queued); RTMP frames each sample through
  `transmux::RtmpMuxStage` through the same hook, so publishing no longer
  materialises the media IR. `MuxError::Rtmp` carries that muxer's own errors.
  The WHEP output packetises one sample with
  `transmux::packetise_video_sample`, without building a `Track` (#1024,
  Phase 4).
- The live DASH/LL-DASH MPD renders from track specs and a segment-summary log
  instead of building an empty-sample `Media`, so a manifest refresh never
  materialises the IR.
- The RTMP push transport frames each sample through `transmux::RtmpMuxStage`
  instead of building a one-sample `transmux::Media` per sample, so a push no
  longer materialises the media IR to publish. `PushTransport` gained
  `media_muxer()`, the per-sample hook `PushTransportEgress` feeds directly,
  and `MuxError::Rtmp` for that muxer's own errors. The WHEP output packetises
  one sample with `transmux::packetise_video_sample`, without building a
  `Track`.
- Every file input streams from disk and is no longer capped or refused for its size: `FileReaderConfig::max_file_bytes` applies to nothing (#4057; Matroska joins in Phase 5 slice 4). MP4 playout reads the byte ranges `Mp4Demux::seekable` asks for (one bounded seek-and-read each), so an MP4 of any size plays, loops, and re-creates the stage per pass.

---

Published from tag `multimux-v0.22.0`.
