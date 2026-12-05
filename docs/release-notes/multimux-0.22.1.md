# multimux 0.22.1

_Released 2026-12-05._

### Changed

- Copied `nz` and `timescale` test helpers now use `test_harness::values`; the `one_test_helper_home` guard pins the one home (#4794).

### Breaking
- `SdpError` and `origin::LocalAddr` keep their fields private: build them with `new` and read them with `get` (#4800).

- Every test seam is deleted from the public API: `Config::prebound`/`PreboundBinds`, `ServeRequest::with_prebound_*`, `origin::serve_hyper_util_with_*`, `output::whep::{WhepRunHarness, run_whep_on, run_whep_on_probed}`, `WhepProbes::live_resources`, `source::whip::{WhipRouteShared::live_resources, from_spec}`, `ingest_golden`, `test_seam` and every `*_for_test` helper are crate-private and `#[cfg(test)]`; the `test-seams` and `test-hooks` features and the self dev-dependency enabling them are removed. The integration tests that used them now run as unit tests (#4799).
- `Config::for_profile` now takes RTSP limits from `rtsp_runtime::RtspLimits::for_profile`: Server changes `max_head_bytes` 64 KiB to 128 KiB, `max_message_bytes` 2 MiB to 4 MiB, `max_inbound_bytes` 1 MiB to 4 MiB, `max_session_warnings` 16 to 128, `max_pending_media_frames` 1024 to 128, `max_drain_items` 64 to 256 and `max_auth_retries` 3 to 4. `max_pending_requests` (64), `min_keepalive_interval` (1 s) and `max_auth_challenges` (16) are unchanged (#4775).
- The public `client_defaults module is deleted with every constant and builder in it. Every client session, SRT socket, RTMP session, FLV demuxer, WHIP depacketiser, WHIP/WHEP signalling listener and MP4/HEIF reader takes the `Profile::Server` preset of its owning crate instead (`broadcast_client::Config::for_profile`, `srt_runtime::io::IoConfig::for_profile`, `rtmp_runtime::server::RtmpServerConfig::for_profile`, `rtmp_runtime::client::RtmpClientConfig::for_profile`, `transmux::FlvDemuxLimits::for_profile`, `transmux::RtpStreamLimits::for_profile`, `isobmff::Limits::for_profile`), and `config::DEFAULT_SIGNALLING_LIMITS` is `config::SignallingLimits::for_profile(Profile::Server)` (#4775, #4766).
- Values that change, every other value being the one multimux always used (#4775, #4766):
  - TS-over-HTTP demuxing: one PES unit is capped at 64 MiB (was unlimited), the probe backlog of one PID at 64 MiB (was 4 MiB) and the probe backlog across all PIDs at 64 MiB (was unlimited); a larger unit is dropped and reported as a discontinuity.
  - Per-unit caps that now accept real 4K media: a Smooth fragment up to 64 MiB (was 16 MiB) with 64 MiB held while track ids resolve (was 32 MiB), and an RTMP message up to 16 MiB on ingest, pull and push (was 8 MiB).
  - MP4 and HEIF reading (client sessions, file inputs, the Smooth output and DASH-IF ingest): items, properties and references are capped at 1 048 576 each (was unlimited), samples per fragment at 16 777 216 (was unlimited), item byte ranges at 1 048 576 (was unlimited), the damaged-box resync scan at 256 MiB (was unlimited), and up to 1 MiB of top-level `free`/`skip`/`uuid`/`meta` boxes is now carried for a byte-exact rewrite (was 0).
- Unchanged and stated by the presets: a pulled HLS playlist retried for as long as the route runs (`RetryLimit::Forever`), the HLS reload every half target duration, the unpaced TS-over-HTTP read-ahead (`ReadAhead::Unlimited`), DASH `max_timeline_segments` of 1 000 000 and `max_remembered_done` of 4096, the buffering event queue and track caps of 16, the SRT handshake (120 ms latency, 1500-byte MTU, 8192-packet flow window, 83.333 ms retransmit, 12 retries), SRT channels and timeouts, and the RTMP chunk, AMF0, FLV and session values.

### Added
- A `motion-imagery-metadata` feature passes transmux's typed KLV sample view through to this origin's pipeline (#4266).

### Changed

- The Program Stream access-unit cap names `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- Server presets inherited from #4809, no value lower than before: `media-plane` IDR hold 32 MiB to 64 MiB, file start window 16 MiB to 64 MiB, push interleave hold 16 MiB to 64 MiB, RTP access unit 4 MiB to 64 MiB, TS unattributed PES 4 MiB to 64 MiB, RTSP head/message/inbound 128 KiB/4 MiB/4 MiB to 512 KiB/16 MiB/16 MiB, XML documents 32 MiB to 128 MiB (#4809).
- RTMP push transports receive a parsed `RtmpTarget` through `RtmpTransportConfig::new`; the transport no longer splits the configured URL a second time. `RtmpTransportConfig::default`, `with_app` and `with_stream_key` are removed, and the `test-seams` `tc_url_for_test` uses the shared parser (#4783).
- RTMP push outputs take `app` and stream key from `RtmpTarget::parse`: the URL's query stays on the key (`key?token=abc`) and percent-encoded path text is decoded (`a%20b` becomes `a b`). The first path segment is the app and every later non-empty segment is part of the key, so `rtmp://h/app/inst/key` publishes to app `app` with key `inst/key`; a URL with only an app keeps that app with the configured default key, and the defaults apply only when the URL names no app (#4783).
- File pacing and segmenter clocks now follow the caller-supplied `broadcast_core::stage::Instant` that already flows through ingest: the file reader converts `next_due` back to a wall deadline for `tokio::time::sleep`, and segmenters read the driver's latest stage instant rather than a host clock (#4801).
- The trunk, ingest, segmenter, pending, publish-queue, audio-follower, pre-programme hold and push-interleave bounds come from the `Profile::Server` presets of `media-plane` and `transmux`; the private `BASE_TRUNK_LIMITS`, `PENDING_LIMITS`, `SEGMENTER_LIMITS` and `PUBLISH_QUEUE_LIMITS` constants are deleted. The values are unchanged (#4766).
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).

### Fixed
- Tests that start an external server spawn it through `test_fixtures::process::spawn_tied_to_parent`: a stdin-EOF watchdog kills the server when a test exits, panics or is SIGKILLed by nextest. All mediamtx and long-lived ffmpeg processes use this one helper (#4812).
- Failure-driven push retirement closes immediately instead of waiting out the SRT linger against a dead peer; clean stops and cancellation still drain (#4819).
- SRT push shutdown drains sent-but-unacknowledged packets before SHUTDOWN, using `srt_runtime::io::CloseTimings::for_profile(Profile::Server)` from the `IoConfig` preset; an expired linger is reported as damage instead of silently losing the tail. `PushTransport::close_gracefully` is the async drain path the push loop awaits (#4819).

- `ts_hls` refuses HEVC as before: the surfaced `UnsupportedCodec` message and `output_error` say HEVC needs an fMP4 route (LL-HLS or CMAF HLS) and cite `private/specs-verified/hls/apple/hls-authoring-spec.md` section 1.5. AV1 stays refused; the codec table in `docs/COVERAGE.md` says the same (#4837).
- The RTSP/ffmpeg UDP sender-report check now matches a captured SR to the RTP SSRC of its negotiated port pair and to the server's RTCP source port. A foreign SR from another sender can land on the same capture port, so comparing every captured SR with one global RTP SSRC was flaky (#4828).
- RTSP push now sends an RFC 3550 sender report on interleaved channel 1 before its first RTP packet and every five seconds thereafter, with the sender's SSRC, cumulative RTP packet and payload-octet counts, and an NTP timestamp paired with the current 90 kHz RTP timestamp (#4752).
- The SRT push test now waits for the source's exact end-of-stream byte count under a generous deadline instead of ending the capture after an idle gap, so a loaded runner cannot truncate the tail. The RTSP/ffmpeg test server sends an RFC 3550 sender report before the first RTP frame, asserts it on the wire, and treats ffmpeg's guessed start-up timestamps and UDP loss explicitly instead of demanding exact frame spacing from the recording (#4776, #4752).
- A push URL with an instance segment (`rtmp://h/app/inst/key`) now publishes to app `app` with key `inst/key`; it used to publish to app `app/inst` with key `key` (#4783).

---

Published from tag `multimux-v0.22.1`.
