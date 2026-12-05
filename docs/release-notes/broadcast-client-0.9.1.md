# broadcast-client 0.9.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- The buffered-input replay path passes `broadcast_core::stage::Instant` to `buffering-runtime` instead of a `Duration` since the host origin; the session's own clock inputs are unchanged (#4802).
- `Config::for_profile` now takes RTSP limits from `rtsp_runtime::RtspLimits::for_profile`: Server changes `max_head_bytes` 64 KiB to 128 KiB, `max_message_bytes` 2 MiB to 4 MiB, `max_inbound_bytes` 1 MiB to 4 MiB, `max_session_warnings` 16 to 128, `max_pending_media_frames` 1024 to 128, `max_drain_items` 64 to 256 and `max_auth_retries` 3 to 4. `max_pending_requests` (64), `min_keepalive_interval` (1 s) and `max_auth_challenges` (16) are unchanged (#4775).
- `Config::hls_bounds.max_playlist_failures` is `hls-runtime`'s new `broadcast_net::backoff::RetryLimit`: pass `RetryLimit::Forever` where `u32::MAX` was passed to retry forever (#4775).

## Changes

### Added

- Every bound and timing group in `bounds` carries `for_profile(broadcast_core::Profile)`, every value a documented constant, with a typed `with_*` setter per field; `Config::for_profile(profile, source)` builds a complete configuration that passes `Config::validate` for every profile and source kind. The `Device` preset reads ahead 30 s of media under a 512 MiB cap and reloads an HLS playlist once per target duration; every per-unit byte cap is a ceiling, not an allocation, and the same on all four profiles (a 64 MiB segment, Smooth fragment and TS PES unit, a 16 MiB RTMP message, a 4 KiB key, a manifest of at least 4 MiB), so every profile accepts real 4K media; the `Server` preset otherwise carries the values `multimux` always ran with, including an unpaced TS-over-HTTP read-ahead (`ReadAhead::Unlimited`) and a reload every half target duration (#4766, #4775).
- A `motion-imagery-metadata` feature passes transmux's typed KLV sample view through to pulled media (#4266).

### Changed

- SRT wire tests pass the caller's `io::CloseTimings` preset to `IoConfig::new` (#4819).
- Segment and fragment caps now name `broadcast_core::units::UNIT_BYTES_4K` (#4809).
- `Config::for_profile` manifest and Smooth manifest caps are 16 MiB on every profile (was 4/4/4/16 MiB); HLS init bytes 64 MiB (was 4/16/64/64 MiB); auth header caps are this file's former maximum, 16 KiB cookie, 4 KiB path and 64 KiB header (was 4/4/4/16 KiB, 1/1/1/4 KiB and 16/16/16/64 KiB) (#4809). Counts, timings and held capacities still scale.
- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: The buffered-input replay path passes `broadcast_core::stage::Instant` to `buffering-runtime` instead of a `Duration` since the host origin; the session's own clock inputs are unchanged (#4802).
- Technically breaking: `Config::for_profile` now takes RTSP limits from `rtsp_runtime::RtspLimits::for_profile`: Server changes `max_head_bytes` 64 KiB to 128 KiB, `max_message_bytes` 2 MiB to 4 MiB, `max_inbound_bytes` 1 MiB to 4 MiB, `max_session_warnings` 16 to 128, `max_pending_media_frames` 1024 to 128, `max_drain_items` 64 to 256 and `max_auth_retries` 3 to 4. `max_pending_requests` (64), `min_keepalive_interval` (1 s) and `max_auth_challenges` (16) are unchanged (#4775).
- Technically breaking: `Config::hls_bounds.max_playlist_failures` is `hls-runtime`'s new `broadcast_net::backoff::RetryLimit`: pass `RetryLimit::Forever` where `u32::MAX` was passed to retry forever (#4775).
