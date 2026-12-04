//! The `broadcast_core::Profile` presets of this crate's bounds. Every number is
//! a documented constant used only by a `for_profile` body; the caller replaces
//! any field through its typed `with_*` setter.

use core::num::{NonZeroU32, NonZeroUsize};
use core::time::Duration;

use crate::Config;
use crate::bounds::{
    EngineBounds, PlayoutLeads, RetryBounds, RtmpPlayBounds, SessionLimits, SessionTimings,
    SourceTuning, SrtTimings, TsHttpBounds, TsHttpTimings, UdpReorderLimits,
};
use crate::events::ReadAhead;
use broadcast_core::Profile;
use broadcast_net::backoff::{BackoffSteps, RetryLimit};
use broadcast_net::timeouts::Timeouts;

/// `n` as a [`NonZeroUsize`], or the smallest one for `0`, so a preset
/// constant is written as a plain count.
const fn non_zero_usize(n: usize) -> NonZeroUsize {
    match NonZeroUsize::new(n) {
        Some(n) => n,
        None => NonZeroUsize::MIN,
    }
}

/// `n` as a [`NonZeroU32`], or the smallest one for `0`.
const fn non_zero_u32(n: u32) -> NonZeroU32 {
    match NonZeroU32::new(n) {
        Some(n) => n,
        None => NonZeroU32::MIN,
    }
}

/// Embedded: 4 redirects, a CDN hop, a token redirect and a regional edge. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_REDIRECTS_EMBEDDED: u32 = 4;
/// Device: 5 redirects, as many as a real CDN chain takes.
const SESSION_MAX_REDIRECTS_DEVICE: u32 = 5;
/// Server: 5 redirects, the value the origin always used.
const SESSION_MAX_REDIRECTS_SERVER: u32 = 5;
/// Headend: 8 redirects through a chain of edge and origin CDNs.
const SESSION_MAX_REDIRECTS_HEADEND: u32 = 8;
/// Embedded: 2 MiB, a multi-hour VOD playlist with tokenised URLs. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_MANIFEST_BYTES_EMBEDDED: usize = 2 << 20;
/// Device: 4 MiB, the largest real VOD playlist or MPD a player meets.
const SESSION_MAX_MANIFEST_BYTES_DEVICE: usize = 4 << 20;
/// Server: 4 MiB, the value the origin always used.
const SESSION_MAX_MANIFEST_BYTES_SERVER: usize = 4 << 20;
/// Headend: 16 MiB, a manifest describing many programmes.
const SESSION_MAX_MANIFEST_BYTES_HEADEND: usize = 16 << 20;
/// Embedded: 32 MiB, a 10 s 1080p segment several times over. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_SEGMENT_BYTES_EMBEDDED: usize = 32 << 20;
/// Device: 64 MiB, a 10 s 4K segment at 50 Mbit/s.
const SESSION_MAX_SEGMENT_BYTES_DEVICE: usize = 64 << 20;
/// Server: 64 MiB, the value the origin always used.
const SESSION_MAX_SEGMENT_BYTES_SERVER: usize = 64 << 20;
/// Headend: 256 MiB, a long mezzanine-rate contribution segment.
const SESSION_MAX_SEGMENT_BYTES_HEADEND: usize = 256 << 20;
/// Embedded: 4 KiB, far above a 16-byte AES-128 key response. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_KEY_BYTES_EMBEDDED: usize = 4096;
/// Device: 4 KiB, far above a 16-byte AES-128 key response.
const SESSION_MAX_KEY_BYTES_DEVICE: usize = 4096;
/// Server: 4 KiB, the value the origin always used.
const SESSION_MAX_KEY_BYTES_SERVER: usize = 4096;
/// Headend: 16 KiB for key servers that wrap the key in a JSON envelope.
const SESSION_MAX_KEY_BYTES_HEADEND: usize = 16_384;
/// Embedded: 2 segment or part requests in flight, one ahead of playback. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_INFLIGHT_SEGMENTS_EMBEDDED: usize = 2;
/// Device: 4 segment or part requests in flight, enough for LL-HLS part prefetch.
const SESSION_MAX_INFLIGHT_SEGMENTS_DEVICE: usize = 4;
/// Server: 4 in flight, the value the origin always used.
const SESSION_MAX_INFLIGHT_SEGMENTS_SERVER: usize = 4;
/// Headend: 8 in flight for many renditions at once.
const SESSION_MAX_INFLIGHT_SEGMENTS_HEADEND: usize = 8;
/// Embedded: 4096 events between host polls. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_QUEUED_EVENTS_EMBEDDED: usize = 4096;
/// Device: 16 384 events between host polls.
const SESSION_MAX_QUEUED_EVENTS_DEVICE: usize = 16_384;
/// Server: 100 000 events, the value the origin always used.
const SESSION_MAX_QUEUED_EVENTS_SERVER: usize = 100_000;
/// Headend: 100 000 events between host polls.
const SESSION_MAX_QUEUED_EVENTS_HEADEND: usize = 100_000;
/// Embedded: 32 MiB of queued sample bytes, one largest segment. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_QUEUED_BYTES_EMBEDDED: usize = 32 << 20;
/// Device: 64 MiB of queued sample bytes, one largest segment.
const SESSION_MAX_QUEUED_BYTES_DEVICE: usize = 64 << 20;
/// Server: 256 MiB, the value the origin always used.
const SESSION_MAX_QUEUED_BYTES_SERVER: usize = 256 << 20;
/// Headend: 512 MiB of queued sample bytes across a multiplex.
const SESSION_MAX_QUEUED_BYTES_HEADEND: usize = 512 << 20;
/// Embedded: 65 536 recorded buffering inputs, minutes of a debug trace. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_RECORDED_BUFFER_INPUTS_EMBEDDED: usize = 65_536;
/// Device: 262 144 recorded buffering inputs.
const SESSION_MAX_RECORDED_BUFFER_INPUTS_DEVICE: usize = 262_144;
/// Server: 1 000 000, the value the origin always used.
const SESSION_MAX_RECORDED_BUFFER_INPUTS_SERVER: usize = 1_000_000;
/// Headend: 1 000 000 recorded buffering inputs.
const SESSION_MAX_RECORDED_BUFFER_INPUTS_HEADEND: usize = 1_000_000;
/// Embedded: 256 samples per keep lane. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_KEEP_LANE_CEILING_EMBEDDED: usize = 256;
/// Device: 512 samples per keep lane.
const SESSION_KEEP_LANE_CEILING_DEVICE: usize = 512;
/// Server: 1024, the value the origin always used.
const SESSION_KEEP_LANE_CEILING_SERVER: usize = 1024;
/// Headend: 2048 samples per keep lane.
const SESSION_KEEP_LANE_CEILING_HEADEND: usize = 2048;
/// Embedded: 256 samples held for reordering. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_REORDER_AHEAD_EMBEDDED: usize = 256;
/// Device: 512 samples held for reordering.
const SESSION_MAX_REORDER_AHEAD_DEVICE: usize = 512;
/// Server: 1024, the value the origin always used.
const SESSION_MAX_REORDER_AHEAD_SERVER: usize = 1024;
/// Headend: 2048 samples held for reordering.
const SESSION_MAX_REORDER_AHEAD_HEADEND: usize = 2048;
/// Embedded: 256 notices reported per kind. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_REPORTED_NOTICES_EMBEDDED: usize = 256;
/// Device: 512 notices reported per kind.
const SESSION_MAX_REPORTED_NOTICES_DEVICE: usize = 512;
/// Server: 1024, the value the origin always used.
const SESSION_MAX_REPORTED_NOTICES_SERVER: usize = 1024;
/// Headend: 4096 notices reported per kind.
const SESSION_MAX_REPORTED_NOTICES_HEADEND: usize = 4096;
/// Embedded: 8 SDP media sections, video, audio and metadata. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_SDP_TRACKS_EMBEDDED: usize = 8;
/// Device: 16 SDP media sections.
const SESSION_MAX_SDP_TRACKS_DEVICE: usize = 16;
/// Server: 16, the value the origin always used.
const SESSION_MAX_SDP_TRACKS_SERVER: usize = 16;
/// Headend: 64 SDP media sections from a multi-camera encoder.
const SESSION_MAX_SDP_TRACKS_HEADEND: usize = 64;
/// Embedded: 2 parked prefix buffers. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_MAX_PARKED_PREFIXES_EMBEDDED: usize = 2;
/// Device: 4 parked prefix buffers.
const SESSION_MAX_PARKED_PREFIXES_DEVICE: usize = 4;
/// Server: 8, the value the origin always used.
const SESSION_MAX_PARKED_PREFIXES_SERVER: usize = 8;
/// Headend: 16 parked prefix buffers.
const SESSION_MAX_PARKED_PREFIXES_HEADEND: usize = 16;
/// Embedded: 1 parked segment. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_PARKED_SEGMENTS_EMBEDDED: usize = 1;
/// Device: 2 parked segments.
const SESSION_PARKED_SEGMENTS_DEVICE: usize = 2;
/// Server: 2, the value the origin always used.
const SESSION_PARKED_SEGMENTS_SERVER: usize = 2;
/// Headend: 4 parked segments.
const SESSION_PARKED_SEGMENTS_HEADEND: usize = 4;
/// Embedded: 1 MiB of input held while the first track set resolves. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_TRACKS_HOLD_MAX_INPUT_BYTES_EMBEDDED: usize = 1 << 20;
/// Device: 2 MiB of input held while the first track set resolves.
const SESSION_TRACKS_HOLD_MAX_INPUT_BYTES_DEVICE: usize = 2 << 20;
/// Server: 4 MiB, the value the origin always used.
const SESSION_TRACKS_HOLD_MAX_INPUT_BYTES_SERVER: usize = 4 << 20;
/// Headend: 16 MiB, a multiplex's many PIDs resolving.
const SESSION_TRACKS_HOLD_MAX_INPUT_BYTES_HEADEND: usize = 16 << 20;
/// Embedded: 128 KiB without a stream resolving ends the hold. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES_EMBEDDED: usize = 128 << 10;
/// Device: 256 KiB without a stream resolving ends the hold.
const SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES_DEVICE: usize = 256 << 10;
/// Server: 512 KiB, the value the origin always used.
const SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES_SERVER: usize = 512 << 10;
/// Headend: 1 MiB without a stream resolving ends the hold.
const SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES_HEADEND: usize = 1 << 20;
/// Embedded: 4096 SI gate entries. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_SI_GATE_CAPACITY_EMBEDDED: NonZeroUsize = non_zero_usize(4096);
/// Device: 16 384 SI gate entries.
const SESSION_SI_GATE_CAPACITY_DEVICE: NonZeroUsize = non_zero_usize(16_384);
/// Server: 65 536, the value the origin always used.
const SESSION_SI_GATE_CAPACITY_SERVER: NonZeroUsize = non_zero_usize(65_536);
/// Headend: 65 536 SI gate entries.
const SESSION_SI_GATE_CAPACITY_HEADEND: NonZeroUsize = non_zero_usize(65_536);

/// Embedded: 10 s for a manifest request on a nearby network. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_REQUEST_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(10);
/// Device: 15 s for a manifest request on a mobile network.
const SESSION_REQUEST_TIMEOUT_DEVICE: Duration = Duration::from_secs(15);
/// Server: 20 s, the value the origin always used.
const SESSION_REQUEST_TIMEOUT_SERVER: Duration = Duration::from_secs(20);
/// Headend: 30 s for a manifest across a long-haul link.
const SESSION_REQUEST_TIMEOUT_HEADEND: Duration = Duration::from_secs(30);
/// Embedded: 30 s for a whole media request. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_SEGMENT_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(30);
/// Device: 45 s for a whole media request on a slow link.
const SESSION_SEGMENT_TIMEOUT_DEVICE: Duration = Duration::from_secs(45);
/// Server: 60 s, the value the origin always used.
const SESSION_SEGMENT_TIMEOUT_SERVER: Duration = Duration::from_secs(60);
/// Headend: 120 s for a mezzanine-rate segment.
const SESSION_SEGMENT_TIMEOUT_HEADEND: Duration = Duration::from_secs(120);
/// Embedded: 10 s without a byte: a 6 s target duration plus a just-in-time origin's first-byte wait. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_SEGMENT_INACTIVITY_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(10);
/// Device: 10 s without a byte: a 6 s target duration plus a just-in-time origin's first-byte wait.
const SESSION_SEGMENT_INACTIVITY_TIMEOUT_DEVICE: Duration = Duration::from_secs(10);
/// Server: 10 s, the value the origin always used.
const SESSION_SEGMENT_INACTIVITY_TIMEOUT_SERVER: Duration = Duration::from_secs(10);
/// Headend: 20 s without a byte on a long-haul contribution pull.
const SESSION_SEGMENT_INACTIVITY_TIMEOUT_HEADEND: Duration = Duration::from_secs(20);
/// Embedded: 10 s for a key request. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_HLS_KEY_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(10);
/// Device: 15 s for a key request.
const SESSION_HLS_KEY_TIMEOUT_DEVICE: Duration = Duration::from_secs(15);
/// Server: 20 s, the value the origin always used.
const SESSION_HLS_KEY_TIMEOUT_SERVER: Duration = Duration::from_secs(20);
/// Headend: 30 s for a key request.
const SESSION_HLS_KEY_TIMEOUT_HEADEND: Duration = Duration::from_secs(30);
/// Embedded: a 2 s wake tick spares a small device's CPU. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_WAKE_TICK_EMBEDDED: Duration = Duration::from_secs(2);
/// Device: a 1 s wake tick.
const SESSION_WAKE_TICK_DEVICE: Duration = Duration::from_secs(1);
/// Server: 1 s, the value the origin always used.
const SESSION_WAKE_TICK_SERVER: Duration = Duration::from_secs(1);
/// Headend: a 500 ms wake tick for a multiplex's many timers.
const SESSION_WAKE_TICK_HEADEND: Duration = Duration::from_millis(500);
/// Embedded: 500 ms held after a leader track goes silent. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_TRACK_SILENCE_MARGIN_EMBEDDED: Duration = Duration::from_millis(500);
/// Device: 500 ms held after a leader track goes silent.
const SESSION_TRACK_SILENCE_MARGIN_DEVICE: Duration = Duration::from_millis(500);
/// Server: 500 ms, the value the origin always used.
const SESSION_TRACK_SILENCE_MARGIN_SERVER: Duration = Duration::from_millis(500);
/// Headend: 1 s held after a leader track goes silent.
const SESSION_TRACK_SILENCE_MARGIN_HEADEND: Duration = Duration::from_secs(1);
/// Every profile: 1.5 s for a PMT-declared track to resolve, three times the worst measured audio skew, so no start drops a declared stream.
const SESSION_START_PENDING_TRACK_WAIT: Duration = Duration::from_millis(1_500);
/// Every profile: 4 s at most waiting for a declared track that never delivers.
const SESSION_START_PENDING_TRACK_HARD_CAP: Duration = Duration::from_secs(4);
/// Every profile: 500 ms for the first track set to settle before it is announced.
const SESSION_TRACKS_HOLD_SETTLE: Duration = Duration::from_millis(500);
/// Embedded: 1 s of media held while the first track set resolves. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_TRACKS_HOLD_MAX_MEDIA_EMBEDDED: Duration = Duration::from_secs(1);
/// Device: 1 s of media held while the first track set resolves.
const SESSION_TRACKS_HOLD_MAX_MEDIA_DEVICE: Duration = Duration::from_secs(1);
/// Server: 1 s, the value the origin always used.
const SESSION_TRACKS_HOLD_MAX_MEDIA_SERVER: Duration = Duration::from_secs(1);
/// Headend: 2 s of media held while a multiplex's track set resolves.
const SESSION_TRACKS_HOLD_MAX_MEDIA_HEADEND: Duration = Duration::from_secs(2);
/// Embedded: 1 s of session time held while the first track set resolves. Provisional until measured on armv7/wasm32 (#4766).
const SESSION_TRACKS_HOLD_MAX_WALL_EMBEDDED: Duration = Duration::from_secs(1);
/// Device: 1 s of session time held while the first track set resolves.
const SESSION_TRACKS_HOLD_MAX_WALL_DEVICE: Duration = Duration::from_secs(1);
/// Server: 1 s, the value the origin always used.
const SESSION_TRACKS_HOLD_MAX_WALL_SERVER: Duration = Duration::from_secs(1);
/// Headend: 2 s of session time held while a multiplex's track set resolves.
const SESSION_TRACKS_HOLD_MAX_WALL_HEADEND: Duration = Duration::from_secs(2);

/// Embedded: retries at 0.5 s then 1 s recover a short drop quickly. Provisional until measured on armv7/wasm32 (#4766).
const RETRY_BACKOFF_STEPS_EMBEDDED: &[Duration] = &[Duration::from_millis(500), Duration::from_secs(1)];
/// Device: retries at 1, 2 and 4 s.
const RETRY_BACKOFF_STEPS_DEVICE: &[Duration] = &[Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)];
/// Server: retries at 2, 4 and 8 s, the schedule the origin always used.
const RETRY_BACKOFF_STEPS_SERVER: &[Duration] = &[Duration::from_secs(2), Duration::from_secs(4), Duration::from_secs(8)];
/// Headend: retries at 2, 4, 8 and 16 s spare a failed contribution upstream.
const RETRY_BACKOFF_STEPS_HEADEND: &[Duration] = &[Duration::from_secs(2), Duration::from_secs(4), Duration::from_secs(8), Duration::from_secs(16)];
/// Embedded: 5 s between retries once the steps are used. Provisional until measured on armv7/wasm32 (#4766).
const RETRY_BACKOFF_CAP_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: 8 s between retries once the steps are used.
const RETRY_BACKOFF_CAP_DEVICE: Duration = Duration::from_secs(8);
/// Server: 10 s, the value the origin always used.
const RETRY_BACKOFF_CAP_SERVER: Duration = Duration::from_secs(10);
/// Headend: 20 s between retries once the steps are used.
const RETRY_BACKOFF_CAP_HEADEND: Duration = Duration::from_secs(20);
/// Embedded: 15 s connected resets the retry series. Provisional until measured on armv7/wasm32 (#4766).
const RETRY_HEALTHY_CONNECTION_EMBEDDED: Duration = Duration::from_secs(15);
/// Device: 20 s connected resets the retry series.
const RETRY_HEALTHY_CONNECTION_DEVICE: Duration = Duration::from_secs(20);
/// Server: 30 s, the value the origin always used.
const RETRY_HEALTHY_CONNECTION_SERVER: Duration = Duration::from_secs(30);
/// Headend: 30 s connected resets the retry series.
const RETRY_HEALTHY_CONNECTION_HEADEND: Duration = Duration::from_secs(30);
/// Embedded: 4 consecutive key failures end the session. Provisional until measured on armv7/wasm32 (#4766).
const RETRY_MAX_KEY_FAILURES_EMBEDDED: u32 = 4;
/// Device: 8 consecutive key failures end the session.
const RETRY_MAX_KEY_FAILURES_DEVICE: u32 = 8;
/// Server: 8, the value the origin always used.
const RETRY_MAX_KEY_FAILURES_SERVER: u32 = 8;
/// Headend: 16 consecutive key failures end the session.
const RETRY_MAX_KEY_FAILURES_HEADEND: u32 = 16;
/// Embedded: 4 consecutive failures of one segment skip or end it. Provisional until measured on armv7/wasm32 (#4766).
const RETRY_MAX_SEGMENT_FAILURES_EMBEDDED: u32 = 4;
/// Device: 8 consecutive failures of one segment skip or end it.
const RETRY_MAX_SEGMENT_FAILURES_DEVICE: u32 = 8;
/// Server: 8, the value the origin always used.
const RETRY_MAX_SEGMENT_FAILURES_SERVER: u32 = 8;
/// Headend: 16 consecutive failures of one segment skip or end it.
const RETRY_MAX_SEGMENT_FAILURES_HEADEND: u32 = 16;
/// Embedded: 1 unauthenticated replay per request. Provisional until measured on armv7/wasm32 (#4766).
const RETRY_MAX_UNAUTHENTICATED_REPLAYS_EMBEDDED: u32 = 1;
/// Device: 2 unauthenticated replays per request.
const RETRY_MAX_UNAUTHENTICATED_REPLAYS_DEVICE: u32 = 2;
/// Server: 2, the value the origin always used.
const RETRY_MAX_UNAUTHENTICATED_REPLAYS_SERVER: u32 = 2;
/// Headend: 4 unauthenticated replays per request.
const RETRY_MAX_UNAUTHENTICATED_REPLAYS_HEADEND: u32 = 4;
/// Embedded: 4 engine passes per instant. Provisional until measured on armv7/wasm32 (#4766).
const RETRY_MAX_PASSES_PER_INSTANT_EMBEDDED: u32 = 4;
/// Device: 8 engine passes per instant.
const RETRY_MAX_PASSES_PER_INSTANT_DEVICE: u32 = 8;
/// Server: 8, the value the origin always used.
const RETRY_MAX_PASSES_PER_INSTANT_SERVER: u32 = 8;
/// Headend: 16 engine passes per instant.
const RETRY_MAX_PASSES_PER_INSTANT_HEADEND: u32 = 16;

/// Embedded: 10 s for the first media of a pull. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_START_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(10);
/// Device: 12 s for the first media of a pull on a mobile network.
const TS_HTTP_START_TIMEOUT_DEVICE: Duration = Duration::from_secs(12);
/// Server: 15 s, the value the origin always used.
const TS_HTTP_START_TIMEOUT_SERVER: Duration = Duration::from_secs(15);
/// Headend: 30 s for the first media across a long-haul link.
const TS_HTTP_START_TIMEOUT_HEADEND: Duration = Duration::from_secs(30);
/// Embedded: 3 s without progress reports a stall. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_STALL_NOTICE_EMBEDDED: Duration = Duration::from_secs(3);
/// Device: 4 s without progress reports a stall.
const TS_HTTP_STALL_NOTICE_DEVICE: Duration = Duration::from_secs(4);
/// Server: 5 s, the value the origin always used.
const TS_HTTP_STALL_NOTICE_SERVER: Duration = Duration::from_secs(5);
/// Headend: 10 s without progress reports a stall on a sparse feed.
const TS_HTTP_STALL_NOTICE_HEADEND: Duration = Duration::from_secs(10);
/// Embedded: 15 s stalled reconnects. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_STALL_RECONNECT_EMBEDDED: Duration = Duration::from_secs(15);
/// Device: 20 s stalled reconnects.
const TS_HTTP_STALL_RECONNECT_DEVICE: Duration = Duration::from_secs(20);
/// Server: 30 s, the value the origin always used.
const TS_HTTP_STALL_RECONNECT_SERVER: Duration = Duration::from_secs(30);
/// Headend: 60 s stalled reconnects on a sparse feed.
const TS_HTTP_STALL_RECONNECT_HEADEND: Duration = Duration::from_secs(60);
/// Embedded: 500 ms between reconnect attempts. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_MIN_RECONNECT_INTERVAL_EMBEDDED: Duration = Duration::from_millis(500);
/// Device: 800 ms between reconnect attempts.
const TS_HTTP_MIN_RECONNECT_INTERVAL_DEVICE: Duration = Duration::from_millis(800);
/// Server: 1 s, the value the origin always used.
const TS_HTTP_MIN_RECONNECT_INTERVAL_SERVER: Duration = Duration::from_secs(1);
/// Headend: 1 s between reconnect attempts.
const TS_HTTP_MIN_RECONNECT_INTERVAL_HEADEND: Duration = Duration::from_secs(1);
/// Embedded: a server's Retry-After is honoured up to 30 s. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_MAX_RETRY_AFTER_EMBEDDED: Duration = Duration::from_secs(30);
/// Device: a server's Retry-After is honoured up to 45 s.
const TS_HTTP_MAX_RETRY_AFTER_DEVICE: Duration = Duration::from_secs(45);
/// Server: 60 s, the value the origin always used.
const TS_HTTP_MAX_RETRY_AFTER_SERVER: Duration = Duration::from_secs(60);
/// Headend: a server's Retry-After is honoured up to 120 s.
const TS_HTTP_MAX_RETRY_AFTER_HEADEND: Duration = Duration::from_secs(120);
/// Embedded: a stalled stream reports every 2 s, then backs off. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_STALL_NOTICE_REPEAT_EMBEDDED: Duration = Duration::from_secs(2);
/// Device: a stalled stream reports every second, then backs off.
const TS_HTTP_STALL_NOTICE_REPEAT_DEVICE: Duration = Duration::from_secs(1);
/// Server: 1 s, the value the origin always used.
const TS_HTTP_STALL_NOTICE_REPEAT_SERVER: Duration = Duration::from_secs(1);
/// Headend: a stalled stream reports every 500 ms, then backs off.
const TS_HTTP_STALL_NOTICE_REPEAT_HEADEND: Duration = Duration::from_millis(500);
/// Embedded: 50 ms read-ahead slices. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_READ_AHEAD_SLICE_EMBEDDED: Duration = Duration::from_millis(50);
/// Device: 80 ms read-ahead slices.
const TS_HTTP_READ_AHEAD_SLICE_DEVICE: Duration = Duration::from_millis(80);
/// Server: 100 ms, the value the origin always used.
const TS_HTTP_READ_AHEAD_SLICE_SERVER: Duration = Duration::from_millis(100);
/// Headend: 100 ms read-ahead slices.
const TS_HTTP_READ_AHEAD_SLICE_HEADEND: Duration = Duration::from_millis(100);
/// Every profile: 1 ms, the floor under every timer and backoff step.
const TS_HTTP_MIN_SPAN: Duration = Duration::from_millis(1);

/// Embedded: reconnects at 0.5 s then 1 s. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_BACKOFF_STEPS_EMBEDDED: &[Duration] = &[Duration::from_millis(500), Duration::from_secs(1)];
/// Device: reconnects at 1, 2 and 4 s.
const TS_HTTP_BACKOFF_STEPS_DEVICE: &[Duration] = &[Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)];
/// Server: reconnects at 2, 4 and 8 s, the schedule the origin always used.
const TS_HTTP_BACKOFF_STEPS_SERVER: &[Duration] = &[Duration::from_secs(2), Duration::from_secs(4), Duration::from_secs(8)];
/// Headend: reconnects at 2, 4, 8 and 16 s.
const TS_HTTP_BACKOFF_STEPS_HEADEND: &[Duration] = &[Duration::from_secs(2), Duration::from_secs(4), Duration::from_secs(8), Duration::from_secs(16)];
/// Embedded: 5 s between reconnects once the steps are used. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_BACKOFF_CAP_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: 8 s between reconnects once the steps are used.
const TS_HTTP_BACKOFF_CAP_DEVICE: Duration = Duration::from_secs(8);
/// Server: 10 s, the value the origin always used.
const TS_HTTP_BACKOFF_CAP_SERVER: Duration = Duration::from_secs(10);
/// Headend: 20 s between reconnects once the steps are used.
const TS_HTTP_BACKOFF_CAP_HEADEND: Duration = Duration::from_secs(20);
/// Embedded: 15 s connected resets the reconnect series. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_HEALTHY_CONNECTION_EMBEDDED: Duration = Duration::from_secs(15);
/// Device: 20 s connected resets the reconnect series.
const TS_HTTP_HEALTHY_CONNECTION_DEVICE: Duration = Duration::from_secs(20);
/// Server: 30 s, the value the origin always used.
const TS_HTTP_HEALTHY_CONNECTION_SERVER: Duration = Duration::from_secs(30);
/// Headend: 30 s connected resets the reconnect series.
const TS_HTTP_HEALTHY_CONNECTION_HEADEND: Duration = Duration::from_secs(30);
/// Embedded: 64 samples held for RTCP A/V alignment. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_RTP_ALIGN_HELD_SAMPLES_EMBEDDED: usize = 64;
/// Device: 128 samples held for RTCP A/V alignment.
const TS_HTTP_RTP_ALIGN_HELD_SAMPLES_DEVICE: usize = 128;
/// Server: 256, the value the origin always used.
const TS_HTTP_RTP_ALIGN_HELD_SAMPLES_SERVER: usize = 256;
/// Headend: 1024 samples held for RTCP A/V alignment.
const TS_HTTP_RTP_ALIGN_HELD_SAMPLES_HEADEND: usize = 1024;
/// Embedded: 1024 slices, over 50 s of 50 ms slices. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_MAX_READ_AHEAD_SLICES_EMBEDDED: usize = 1024;
/// Device: 2048 slices, over 160 s of 80 ms slices.
const TS_HTTP_MAX_READ_AHEAD_SLICES_DEVICE: usize = 2048;
/// Server: 4096, the value the origin always used.
const TS_HTTP_MAX_READ_AHEAD_SLICES_SERVER: usize = 4096;
/// Headend: 16 384 read-ahead slices.
const TS_HTTP_MAX_READ_AHEAD_SLICES_HEADEND: usize = 16_384;
/// Every profile: each stall notice repeat waits twice as long as the last.
const TS_HTTP_STALL_NOTICE_GROWTH: u32 = 2;
/// Embedded: 16 stall notices per poll. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_MAX_STALL_NOTICES_PER_POLL_EMBEDDED: u32 = 16;
/// Device: 32 stall notices per poll.
const TS_HTTP_MAX_STALL_NOTICES_PER_POLL_DEVICE: u32 = 32;
/// Server: 64, the value the origin always used.
const TS_HTTP_MAX_STALL_NOTICES_PER_POLL_SERVER: u32 = 64;
/// Headend: 256 stall notices per poll.
const TS_HTTP_MAX_STALL_NOTICES_PER_POLL_HEADEND: u32 = 256;
/// Every profile: a pulled stream reconnects for as long as the source runs.
const TS_HTTP_MAX_RECONNECT_ATTEMPTS: RetryLimit = RetryLimit::Forever;
/// Embedded: 128 bytes of a refusal reason. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_MAX_REFUSED_REASON_BYTES_EMBEDDED: usize = 128;
/// Device: 256 bytes of a refusal reason.
const TS_HTTP_MAX_REFUSED_REASON_BYTES_DEVICE: usize = 256;
/// Server: 256, the value the origin always used.
const TS_HTTP_MAX_REFUSED_REASON_BYTES_SERVER: usize = 256;
/// Headend: 1024 bytes of a refusal reason.
const TS_HTTP_MAX_REFUSED_REASON_BYTES_HEADEND: usize = 1024;
/// Embedded: 10 s of media read ahead, under a 64 MiB cap. Provisional until measured on armv7/wasm32 (#4766).
const TS_HTTP_READ_AHEAD_EMBEDDED: ReadAhead = ReadAhead::time_and_bytes(Duration::from_secs(10), 64 << 20);
/// Device: 30 s of media read ahead, under a 512 MiB cap, a player's buffer.
const TS_HTTP_READ_AHEAD_DEVICE: ReadAhead = ReadAhead::time_and_bytes(Duration::from_secs(30), 512 << 20);
/// Server: no pacing: an origin relays as fast as its upstream delivers, as it always did.
const TS_HTTP_READ_AHEAD_SERVER: ReadAhead = ReadAhead::Unlimited;
/// Headend: no pacing: a headend relays as fast as its upstream delivers.
const TS_HTTP_READ_AHEAD_HEADEND: ReadAhead = ReadAhead::Unlimited;

/// Embedded: 32 packets held for reordering on a LAN. Provisional until measured on armv7/wasm32 (#4766).
const UDP_REORDER_PACKETS_EMBEDDED: usize = 32;
/// Device: 64 packets held for reordering.
const UDP_REORDER_PACKETS_DEVICE: usize = 64;
/// Server: 128, about 190 ms of a 10 Mbit/s stream, the value the origin always used.
const UDP_REORDER_PACKETS_SERVER: usize = 128;
/// Headend: 256 packets held for reordering.
const UDP_REORDER_PACKETS_HEADEND: usize = 256;
/// Embedded: 1 MiB held for reordering. Provisional until measured on armv7/wasm32 (#4766).
const UDP_REORDER_BYTES_EMBEDDED: usize = 1 << 20;
/// Device: 2 MiB held for reordering.
const UDP_REORDER_BYTES_DEVICE: usize = 2 << 20;
/// Server: 4 MiB, the value the origin always used.
const UDP_REORDER_BYTES_SERVER: usize = 4 << 20;
/// Headend: 16 MiB held for reordering.
const UDP_REORDER_BYTES_HEADEND: usize = 16 << 20;
/// Embedded: 50 ms for a missing packet. Provisional until measured on armv7/wasm32 (#4766).
const UDP_REORDER_WAIT_EMBEDDED: Duration = Duration::from_millis(50);
/// Device: 80 ms for a missing packet.
const UDP_REORDER_WAIT_DEVICE: Duration = Duration::from_millis(80);
/// Server: 100 ms, the value the origin always used.
const UDP_REORDER_WAIT_SERVER: Duration = Duration::from_millis(100);
/// Headend: 100 ms for a missing packet.
const UDP_REORDER_WAIT_HEADEND: Duration = Duration::from_millis(100);

/// Embedded: 5 s to reach an SRT listener. Provisional until measured on armv7/wasm32 (#4766).
const SRT_CONNECT_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: 8 s to reach an SRT listener.
const SRT_CONNECT_TIMEOUT_DEVICE: Duration = Duration::from_secs(8);
/// Server: 10 s, the value the origin always used.
const SRT_CONNECT_TIMEOUT_SERVER: Duration = Duration::from_secs(10);
/// Headend: 10 s to reach an SRT listener.
const SRT_CONNECT_TIMEOUT_HEADEND: Duration = Duration::from_secs(10);
/// Embedded: 2 s for the handshake. Provisional until measured on armv7/wasm32 (#4766).
const SRT_HANDSHAKE_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(2);
/// Device: 3 s, libsrt's connect timeout.
const SRT_HANDSHAKE_TIMEOUT_DEVICE: Duration = Duration::from_secs(3);
/// Server: 3 s, libsrt's connect timeout.
const SRT_HANDSHAKE_TIMEOUT_SERVER: Duration = Duration::from_secs(3);
/// Headend: 5 s for a long-haul handshake.
const SRT_HANDSHAKE_TIMEOUT_HEADEND: Duration = Duration::from_secs(5);
/// Embedded: 5 s, libsrt's peer idle timeout. Provisional until measured on armv7/wasm32 (#4766).
const SRT_PEER_IDLE_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: 5 s, libsrt's peer idle timeout.
const SRT_PEER_IDLE_TIMEOUT_DEVICE: Duration = Duration::from_secs(5);
/// Server: 5 s, libsrt's peer idle timeout.
const SRT_PEER_IDLE_TIMEOUT_SERVER: Duration = Duration::from_secs(5);
/// Headend: 10 s idle on a sparse contribution link.
const SRT_PEER_IDLE_TIMEOUT_HEADEND: Duration = Duration::from_secs(10);
/// Embedded: 5 s for a send. Provisional until measured on armv7/wasm32 (#4766).
const SRT_WRITE_TIMEOUT_EMBEDDED: Duration = Duration::from_secs(5);
/// Device: 8 s for a send.
const SRT_WRITE_TIMEOUT_DEVICE: Duration = Duration::from_secs(8);
/// Server: 10 s, the value the origin always used.
const SRT_WRITE_TIMEOUT_SERVER: Duration = Duration::from_secs(10);
/// Headend: 10 s for a send.
const SRT_WRITE_TIMEOUT_HEADEND: Duration = Duration::from_secs(10);
/// Every profile: a 250 ms handshake retransmit on the link.
const SRT_CADENCE_HANDSHAKE_RETRANSMIT: Duration = Duration::from_millis(250);
/// Every profile: a 1 s Keep-Alive, libsrt's.
const SRT_CADENCE_KEEPALIVE: Duration = Duration::from_secs(1);
/// Every profile: a 500 ms key-material resend.
const SRT_CADENCE_KM_RESEND: Duration = Duration::from_millis(500);
/// Every profile: a 100 ms floor between KMREQs.
const SRT_CADENCE_KMREQ_MIN_INTERVAL: Duration = Duration::from_millis(100);
/// Embedded: 256 packets per drift-sampling window. Provisional until measured on armv7/wasm32 (#4766).
const SRT_DRIFT_WINDOW_EMBEDDED: NonZeroU32 = non_zero_u32(256);
/// Device: 512 packets per drift-sampling window.
const SRT_DRIFT_WINDOW_DEVICE: NonZeroU32 = non_zero_u32(512);
/// Server: 1000, the value the origin always used.
const SRT_DRIFT_WINDOW_SERVER: NonZeroU32 = non_zero_u32(1000);
/// Headend: 2000 packets per drift-sampling window.
const SRT_DRIFT_WINDOW_HEADEND: NonZeroU32 = non_zero_u32(2000);

/// Every profile: announce a 4096-byte chunk size, as encoders do.
const RTMP_CHUNK_SIZE: u32 = 4096;
/// Every profile: announce a 2 500 000-byte acknowledgement window.
const RTMP_WINDOW_ACK_SIZE: u32 = 2_500_000;
/// Embedded: announce a 500 ms play buffer. Provisional until measured on armv7/wasm32 (#4766).
const RTMP_PLAY_BUFFER_EMBEDDED: Duration = Duration::from_millis(500);
/// Device: announce a 1 s play buffer.
const RTMP_PLAY_BUFFER_DEVICE: Duration = Duration::from_secs(1);
/// Server: 3 s, the value the origin always used.
const RTMP_PLAY_BUFFER_SERVER: Duration = Duration::from_secs(3);
/// Headend: announce a 3 s play buffer.
const RTMP_PLAY_BUFFER_HEADEND: Duration = Duration::from_secs(3);

/// Embedded: start VOD with 500 ms buffered. Provisional until measured on armv7/wasm32 (#4766).
const PLAYOUT_VOD_START_LEAD_EMBEDDED: Duration = Duration::from_millis(500);
/// Device: start VOD with 500 ms buffered.
const PLAYOUT_VOD_START_LEAD_DEVICE: Duration = Duration::from_millis(500);
/// Server: 1 s, the value the origin always used.
const PLAYOUT_VOD_START_LEAD_SERVER: Duration = Duration::from_secs(1);
/// Headend: start VOD with 1 s buffered.
const PLAYOUT_VOD_START_LEAD_HEADEND: Duration = Duration::from_secs(1);
/// Embedded: start live with 2 s buffered. Provisional until measured on armv7/wasm32 (#4766).
const PLAYOUT_LIVE_START_LEAD_EMBEDDED: Duration = Duration::from_secs(2);
/// Device: start live with 4 s buffered.
const PLAYOUT_LIVE_START_LEAD_DEVICE: Duration = Duration::from_secs(4);
/// Server: 6 s, the value the origin always used.
const PLAYOUT_LIVE_START_LEAD_SERVER: Duration = Duration::from_secs(6);
/// Headend: start live with 6 s buffered.
const PLAYOUT_LIVE_START_LEAD_HEADEND: Duration = Duration::from_secs(6);
/// Every profile: a started gate pauses only when nothing is buffered.
const PLAYOUT_PAUSE_LEAD: Duration = Duration::ZERO;

/// Embedded: 4096 bytes, the cookie size RFC 6265 section 6.1 asks every user agent to accept. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_COOKIE_BYTES_EMBEDDED: usize = 4096;
/// Device: 4096 bytes, RFC 6265 section 6.1.
const AUTH_MAX_COOKIE_BYTES_DEVICE: usize = 4096;
/// Server: 4096 bytes, RFC 6265 section 6.1, the value the origin always used.
const AUTH_MAX_COOKIE_BYTES_SERVER: usize = 4096;
/// Headend: 16 KiB per cookie.
const AUTH_MAX_COOKIE_BYTES_HEADEND: usize = 16_384;
/// Embedded: 50 cookies, the count RFC 6265 section 6.1 asks every user agent to accept. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_COOKIES_EMBEDDED: usize = 50;
/// Device: 50 cookies, RFC 6265 section 6.1.
const AUTH_MAX_COOKIES_DEVICE: usize = 50;
/// Server: 50 cookies, RFC 6265 section 6.1, the value the origin always used.
const AUTH_MAX_COOKIES_SERVER: usize = 50;
/// Headend: 200 cookies.
const AUTH_MAX_COOKIES_HEADEND: usize = 200;
/// Embedded: 1024-byte cookie path. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_PATH_BYTES_EMBEDDED: usize = 1024;
/// Device: 1024-byte cookie path.
const AUTH_MAX_PATH_BYTES_DEVICE: usize = 1024;
/// Server: 1024 bytes, the value the origin always used.
const AUTH_MAX_PATH_BYTES_SERVER: usize = 1024;
/// Headend: 4096-byte cookie path.
const AUTH_MAX_PATH_BYTES_HEADEND: usize = 4096;
/// Embedded: 16 KiB Cookie header. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_HEADER_BYTES_EMBEDDED: usize = 16_384;
/// Device: 16 KiB Cookie header.
const AUTH_MAX_HEADER_BYTES_DEVICE: usize = 16_384;
/// Server: 16 KiB, the value the origin always used.
const AUTH_MAX_HEADER_BYTES_SERVER: usize = 16_384;
/// Headend: 64 KiB Cookie header.
const AUTH_MAX_HEADER_BYTES_HEADEND: usize = 65_536;
/// Embedded: 16 challenges per response. Provisional until measured on armv7/wasm32 (#4766).
const AUTH_MAX_CHALLENGES_EMBEDDED: usize = 16;
/// Device: 16 challenges per response.
const AUTH_MAX_CHALLENGES_DEVICE: usize = 16;
/// Server: 16, the value the origin always used.
const AUTH_MAX_CHALLENGES_SERVER: usize = 16;
/// Headend: 64 challenges per response.
const AUTH_MAX_CHALLENGES_HEADEND: usize = 64;

/// Embedded: 32 MiB awaiting a key, one largest segment. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_PENDING_KEYED_BYTES_EMBEDDED: usize = 32 << 20;
/// Device: 64 MiB awaiting a key, one 4K segment.
const HLS_MAX_PENDING_KEYED_BYTES_DEVICE: usize = 64 << 20;
/// Server: 64 MiB, the value the origin always used.
const HLS_MAX_PENDING_KEYED_BYTES_SERVER: usize = 64 << 20;
/// Headend: 256 MiB awaiting a key.
const HLS_MAX_PENDING_KEYED_BYTES_HEADEND: usize = 256 << 20;
/// Embedded: 32 MiB awaiting the demuxer, one largest segment. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_PENDING_DEMUX_BYTES_EMBEDDED: usize = 32 << 20;
/// Device: 64 MiB awaiting the demuxer, one 4K segment.
const HLS_MAX_PENDING_DEMUX_BYTES_DEVICE: usize = 64 << 20;
/// Server: 64 MiB, the value the origin always used.
const HLS_MAX_PENDING_DEMUX_BYTES_SERVER: usize = 64 << 20;
/// Headend: 256 MiB awaiting the demuxer.
const HLS_MAX_PENDING_DEMUX_BYTES_HEADEND: usize = 256 << 20;
/// Embedded: 64 pending errors. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_PENDING_ERRORS_EMBEDDED: usize = 64;
/// Device: 128 pending errors.
const HLS_MAX_PENDING_ERRORS_DEVICE: usize = 128;
/// Server: 256, the value the origin always used.
const HLS_MAX_PENDING_ERRORS_SERVER: usize = 256;
/// Headend: 1024 pending errors.
const HLS_MAX_PENDING_ERRORS_HEADEND: usize = 1024;
/// Embedded: 16 init segments kept. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_INIT_SLOTS_EMBEDDED: usize = 16;
/// Device: 32 init segments kept.
const HLS_MAX_INIT_SLOTS_DEVICE: usize = 32;
/// Server: 64, the value the origin always used.
const HLS_MAX_INIT_SLOTS_SERVER: usize = 64;
/// Headend: 256 init segments kept.
const HLS_MAX_INIT_SLOTS_HEADEND: usize = 256;
/// Embedded: 4 MiB of init segments. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_INIT_BYTES_EMBEDDED: usize = 4 << 20;
/// Device: 16 MiB of init segments.
const HLS_MAX_INIT_BYTES_DEVICE: usize = 16 << 20;
/// Server: 64 MiB, the value the origin always used.
const HLS_MAX_INIT_BYTES_SERVER: usize = 64 << 20;
/// Headend: 64 MiB of init segments.
const HLS_MAX_INIT_BYTES_HEADEND: usize = 64 << 20;
/// Embedded: 1024 diagnostics reported. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_REPORTED_DIAGNOSTICS_EMBEDDED: usize = 1024;
/// Device: 2048 diagnostics reported.
const HLS_MAX_REPORTED_DIAGNOSTICS_DEVICE: usize = 2048;
/// Server: 4096, the value the origin always used.
const HLS_MAX_REPORTED_DIAGNOSTICS_SERVER: usize = 4096;
/// Headend: 16 384 diagnostics reported.
const HLS_MAX_REPORTED_DIAGNOSTICS_HEADEND: usize = 16_384;
/// Embedded: a reload waits at most 30 s. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_RELOAD_WAIT_EMBEDDED: Duration = Duration::from_secs(30);
/// Device: a reload waits at most 45 s.
const HLS_MAX_RELOAD_WAIT_DEVICE: Duration = Duration::from_secs(45);
/// Server: 60 s, the value the origin always used.
const HLS_MAX_RELOAD_WAIT_SERVER: Duration = Duration::from_secs(60);
/// Headend: a reload waits at most 120 s.
const HLS_MAX_RELOAD_WAIT_HEADEND: Duration = Duration::from_secs(120);
/// Embedded: a player reloads once per target duration (RFC 8216 section 6.3.4). Provisional until measured on armv7/wasm32 (#4766).
const HLS_RELOAD_DIVISOR_EMBEDDED: NonZeroU32 = non_zero_u32(1);
/// Device: a player reloads once per target duration (RFC 8216 section 6.3.4).
const HLS_RELOAD_DIVISOR_DEVICE: NonZeroU32 = non_zero_u32(1);
/// Server: an origin reloads every half target duration to relay fresh segments, as it always did.
const HLS_RELOAD_DIVISOR_SERVER: NonZeroU32 = non_zero_u32(2);
/// Headend: a headend reloads every half target duration to relay fresh segments.
const HLS_RELOAD_DIVISOR_HEADEND: NonZeroU32 = non_zero_u32(2);
/// Embedded: 16 KiB per demux feed. Provisional until measured on armv7/wasm32 (#4766).
const HLS_DEMUX_FEED_BYTES_EMBEDDED: NonZeroUsize = non_zero_usize(16 << 10);
/// Device: 32 KiB per demux feed.
const HLS_DEMUX_FEED_BYTES_DEVICE: NonZeroUsize = non_zero_usize(32 << 10);
/// Server: 64 KiB, the value the origin always used.
const HLS_DEMUX_FEED_BYTES_SERVER: NonZeroUsize = non_zero_usize(64 << 10);
/// Headend: 256 KiB per demux feed.
const HLS_DEMUX_FEED_BYTES_HEADEND: NonZeroUsize = non_zero_usize(256 << 10);
/// Embedded: 8 outstanding part or segment fetches. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_OUTSTANDING_FETCHES_EMBEDDED: NonZeroUsize = non_zero_usize(8);
/// Device: 16 outstanding part or segment fetches.
const HLS_MAX_OUTSTANDING_FETCHES_DEVICE: NonZeroUsize = non_zero_usize(16);
/// Server: 32, the value the origin always used.
const HLS_MAX_OUTSTANDING_FETCHES_SERVER: NonZeroUsize = non_zero_usize(32);
/// Headend: 128 outstanding part or segment fetches.
const HLS_MAX_OUTSTANDING_FETCHES_HEADEND: NonZeroUsize = non_zero_usize(128);
/// Embedded: 4 consecutive failures of one segment (`Config::max_segment_failures` replaces it). Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_SEGMENT_FAILURES_EMBEDDED: u32 = 4;
/// Device: 8 consecutive failures of one segment (`Config::max_segment_failures` replaces it).
const HLS_MAX_SEGMENT_FAILURES_DEVICE: u32 = 8;
/// Server: 8, the value the origin always used.
const HLS_MAX_SEGMENT_FAILURES_SERVER: u32 = 8;
/// Headend: 16 consecutive failures of one segment.
const HLS_MAX_SEGMENT_FAILURES_HEADEND: u32 = 16;
/// Embedded: 16 consecutive failed reloads end the session, about a minute at the 5 s cap. Provisional until measured on armv7/wasm32 (#4766).
const HLS_MAX_PLAYLIST_FAILURES_EMBEDDED: u32 = 16;
/// Device: 32 consecutive failed reloads end the session, about four minutes at the 8 s cap.
const HLS_MAX_PLAYLIST_FAILURES_DEVICE: u32 = 32;
/// Server: 8640 consecutive failed reloads, a day at the 10 s cap, before the session ends.
const HLS_MAX_PLAYLIST_FAILURES_SERVER: u32 = 8640;
/// Headend: 8640 consecutive failed reloads, over a day at the 20 s cap, before the session ends.
const HLS_MAX_PLAYLIST_FAILURES_HEADEND: u32 = 8640;

/// Every profile: 2 s for a UTCTiming request.
const DASH_UTC_TIMEOUT: Duration = Duration::from_secs(2);
/// Every profile: 5 s waiting for the UTC clock before the host clock is used.
const DASH_UTC_WAIT: Duration = Duration::from_secs(5);
/// Every profile: a UTCTiming answer with a round trip over 2 s is discarded.
const DASH_UTC_MAX_RTT: Duration = Duration::from_secs(2);
/// Every profile: the UTC clock is resynchronised every 10 minutes.
const DASH_UTC_RESYNC: Duration = Duration::from_secs(600);
/// Every profile: the host clock is trusted to 500 ms.
const DASH_HOST_CLOCK_UNCERTAINTY: Duration = Duration::from_millis(500);
/// Every profile: segments are fetched from their availability start.
const DASH_AVAILABILITY_MARGIN: Duration = Duration::ZERO;
/// Every profile: a segment fetched early is retried after 250 ms.
const DASH_EARLY_RETRY: Duration = Duration::from_millis(250);
/// Every profile: an early retry waits at most 1 s.
const DASH_EARLY_RETRY_CAP: Duration = Duration::from_secs(1);
/// Every profile: a segment up to 1 s early is retried, not failed.
const DASH_EARLY_GRACE: Duration = Duration::from_secs(1);
/// Every profile: an MPD is refreshed at most once a second.
const DASH_MIN_MPD_REFRESH: Duration = Duration::from_secs(1);
/// Every profile: a timeline tail missing up to 50 ms is tolerated.
const DASH_MISSING_TAIL_MAX: Duration = Duration::from_millis(50);
/// Every profile: forced clock resyncs at least 30 s apart.
const DASH_FORCED_RESYNC_MIN_GAP: Duration = Duration::from_secs(30);
/// Every profile: an HTTP-NTP answer resolves to 1 ms.
const DASH_HTTP_NTP_RESOLUTION: Duration = Duration::from_millis(1);
/// Every profile: a BaseURL is rotated after 2 failures.
const DASH_ROTATE_AFTER_FAILURES: u32 = 2;
/// Every profile: a UTCTiming body is at most 4 KiB.
const DASH_UTC_MAX_BODY_BYTES: usize = 4096;
/// Embedded: 1024 completed segments remembered. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_REMEMBERED_DONE_EMBEDDED: usize = 1024;
/// Device: 4096 completed segments remembered.
const DASH_MAX_REMEMBERED_DONE_DEVICE: usize = 4096;
/// Server: 4096, the value the origin always used.
const DASH_MAX_REMEMBERED_DONE_SERVER: usize = 4096;
/// Headend: 16 384 completed segments remembered.
const DASH_MAX_REMEMBERED_DONE_HEADEND: usize = 16_384;
/// Embedded: 100 000 addressed segments, over two days of 2 s segments. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_TIMELINE_SEGMENTS_EMBEDDED: u64 = 100_000;
/// Device: 250 000 addressed segments, over five days of 2 s segments.
const DASH_MAX_TIMELINE_SEGMENTS_DEVICE: u64 = 250_000;
/// Server: 1 000 000, the value the origin always used, safe for any live window.
const DASH_MAX_TIMELINE_SEGMENTS_SERVER: u64 = 1_000_000;
/// Headend: 4 000 000 addressed segments for week-long DVR windows.
const DASH_MAX_TIMELINE_SEGMENTS_HEADEND: u64 = 4_000_000;
/// Embedded: 16 BaseURL candidates. Provisional until measured on armv7/wasm32 (#4766).
const DASH_MAX_BASE_CANDIDATES_EMBEDDED: usize = 16;
/// Device: 32 BaseURL candidates.
const DASH_MAX_BASE_CANDIDATES_DEVICE: usize = 32;
/// Server: 64, the value the origin always used.
const DASH_MAX_BASE_CANDIDATES_SERVER: usize = 64;
/// Headend: 256 BaseURL candidates.
const DASH_MAX_BASE_CANDIDATES_HEADEND: usize = 256;

/// Embedded: 2 MiB Smooth manifest. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_MANIFEST_BYTES_EMBEDDED: usize = 2 << 20;
/// Device: 4 MiB Smooth manifest.
const SMOOTH_MAX_MANIFEST_BYTES_DEVICE: usize = 4 << 20;
/// Server: 4 MiB, the value the origin always used.
const SMOOTH_MAX_MANIFEST_BYTES_SERVER: usize = 4 << 20;
/// Headend: 16 MiB Smooth manifest.
const SMOOTH_MAX_MANIFEST_BYTES_HEADEND: usize = 16 << 20;
/// Embedded: 16 levels, several times a Smooth manifest's nesting. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_DEPTH_EMBEDDED: usize = 16;
/// Device: 32 levels.
const SMOOTH_MAX_DEPTH_DEVICE: usize = 32;
/// Server: 32, the value the origin always used.
const SMOOTH_MAX_DEPTH_SERVER: usize = 32;
/// Headend: 64 levels.
const SMOOTH_MAX_DEPTH_HEADEND: usize = 64;
/// Embedded: 25 000 manifest elements. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_ELEMENTS_EMBEDDED: usize = 25_000;
/// Device: 50 000 manifest elements.
const SMOOTH_MAX_ELEMENTS_DEVICE: usize = 50_000;
/// Server: 100 000, the value the origin always used.
const SMOOTH_MAX_ELEMENTS_SERVER: usize = 100_000;
/// Headend: 400 000 manifest elements.
const SMOOTH_MAX_ELEMENTS_HEADEND: usize = 400_000;
/// Every profile: 128 KiB, twice the longest `CodecPrivateData`, so no real manifest is refused.
const SMOOTH_MAX_ATTRIBUTE_BYTES: usize = 128 << 10;
/// Embedded: 64 attributes on one element. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_ATTRIBUTES_EMBEDDED: usize = 64;
/// Device: 128 attributes on one element.
const SMOOTH_MAX_ATTRIBUTES_DEVICE: usize = 128;
/// Server: 256, the value the origin always used.
const SMOOTH_MAX_ATTRIBUTES_SERVER: usize = 256;
/// Headend: 1024 attributes on one element.
const SMOOTH_MAX_ATTRIBUTES_HEADEND: usize = 1024;
/// Embedded: 25 000 chunks from one `c@r` run. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_CHUNK_RUN_EMBEDDED: usize = 25_000;
/// Device: 50 000 chunks from one `c@r` run.
const SMOOTH_MAX_CHUNK_RUN_DEVICE: usize = 50_000;
/// Server: 100 000, the value the origin always used.
const SMOOTH_MAX_CHUNK_RUN_SERVER: usize = 100_000;
/// Headend: 400 000 chunks from one `c@r` run.
const SMOOTH_MAX_CHUNK_RUN_HEADEND: usize = 400_000;
/// Every profile: a 65 536-character `CodecPrivateData`, above any real codec configuration.
const SMOOTH_CODEC_PRIVATE_DATA_HEX_LEN: usize = 65_536;
/// Every profile: a live join starts 2 fragments before the edge.
const SMOOTH_LIVE_JOIN_FRAGMENTS: usize = 2;
/// Embedded: 4 consecutive failures of one fragment. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_FRAGMENT_FAILURES_EMBEDDED: u32 = 4;
/// Device: 8 consecutive failures of one fragment.
const SMOOTH_MAX_FRAGMENT_FAILURES_DEVICE: u32 = 8;
/// Server: 8, the value the origin always used.
const SMOOTH_MAX_FRAGMENT_FAILURES_SERVER: u32 = 8;
/// Headend: 16 consecutive failures of one fragment.
const SMOOTH_MAX_FRAGMENT_FAILURES_HEADEND: u32 = 16;
/// Embedded: 4 consecutive manifest failures. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_MANIFEST_FAILURES_EMBEDDED: u32 = 4;
/// Device: 8 consecutive manifest failures.
const SMOOTH_MAX_MANIFEST_FAILURES_DEVICE: u32 = 8;
/// Server: 8, the value the origin always used.
const SMOOTH_MAX_MANIFEST_FAILURES_SERVER: u32 = 8;
/// Headend: 16 consecutive manifest failures.
const SMOOTH_MAX_MANIFEST_FAILURES_HEADEND: u32 = 16;
/// Every profile: a stream missing from 5 refreshes in a row is abandoned.
const SMOOTH_MAX_REFRESH_MISSES: u32 = 5;
/// Embedded: 16 MiB held until every stream has its track id. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_HELD_BYTES_EMBEDDED: usize = 16 << 20;
/// Device: 32 MiB held until every stream has its track id.
const SMOOTH_MAX_HELD_BYTES_DEVICE: usize = 32 << 20;
/// Server: 32 MiB, the value the origin always used.
const SMOOTH_MAX_HELD_BYTES_SERVER: usize = 32 << 20;
/// Headend: 128 MiB held until every stream has its track id.
const SMOOTH_MAX_HELD_BYTES_HEADEND: usize = 128 << 20;
/// Embedded: 8 MiB fragment, a 2 s 4K fragment. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_FRAGMENT_BYTES_EMBEDDED: usize = 8 << 20;
/// Device: 16 MiB fragment.
const SMOOTH_MAX_FRAGMENT_BYTES_DEVICE: usize = 16 << 20;
/// Server: 16 MiB, the value the origin always used.
const SMOOTH_MAX_FRAGMENT_BYTES_SERVER: usize = 16 << 20;
/// Headend: 64 MiB fragment.
const SMOOTH_MAX_FRAGMENT_BYTES_HEADEND: usize = 64 << 20;
/// Embedded: 2500 chunks per stream plan. Provisional until measured on armv7/wasm32 (#4766).
const SMOOTH_MAX_PLAN_LEN_EMBEDDED: usize = 2500;
/// Device: 5000 chunks per stream plan.
const SMOOTH_MAX_PLAN_LEN_DEVICE: usize = 5000;
/// Server: 10 000, the value the origin always used.
const SMOOTH_MAX_PLAN_LEN_SERVER: usize = 10_000;
/// Headend: 40 000 chunks per stream plan.
const SMOOTH_MAX_PLAN_LEN_HEADEND: usize = 40_000;
/// Every profile: a live manifest refresh waits at least 500 ms.
const SMOOTH_REFRESH_MIN: Duration = Duration::from_millis(500);
/// Every profile: a live manifest refresh waits at most 5 s.
const SMOOTH_REFRESH_MAX: Duration = Duration::from_secs(5);

/// Embedded: 16 KiB RTSP head. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_HEAD_BYTES_EMBEDDED: usize = 16 << 10;
/// Device: 32 KiB RTSP head.
const RTSP_MAX_HEAD_BYTES_DEVICE: usize = 32 << 10;
/// Server: 64 KiB, the value the origin always used.
const RTSP_MAX_HEAD_BYTES_SERVER: usize = 64 << 10;
/// Headend: 256 KiB RTSP head.
const RTSP_MAX_HEAD_BYTES_HEADEND: usize = 256 << 10;
/// Embedded: 512 KiB RTSP message. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_MESSAGE_BYTES_EMBEDDED: usize = 512 << 10;
/// Device: 1 MiB RTSP message.
const RTSP_MAX_MESSAGE_BYTES_DEVICE: usize = 1 << 20;
/// Server: 2 MiB, the value the origin always used.
const RTSP_MAX_MESSAGE_BYTES_SERVER: usize = 2 << 20;
/// Headend: 8 MiB RTSP message.
const RTSP_MAX_MESSAGE_BYTES_HEADEND: usize = 8 << 20;
/// Embedded: 256 KiB unparsed inbound. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_INBOUND_BYTES_EMBEDDED: usize = 256 << 10;
/// Device: 512 KiB unparsed inbound.
const RTSP_MAX_INBOUND_BYTES_DEVICE: usize = 512 << 10;
/// Server: 1 MiB, the value the origin always used.
const RTSP_MAX_INBOUND_BYTES_SERVER: usize = 1 << 20;
/// Headend: 4 MiB unparsed inbound.
const RTSP_MAX_INBOUND_BYTES_HEADEND: usize = 4 << 20;
/// Embedded: 16 pending requests. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_PENDING_REQUESTS_EMBEDDED: usize = 16;
/// Device: 32 pending requests.
const RTSP_MAX_PENDING_REQUESTS_DEVICE: usize = 32;
/// Server: 64, the value the origin always used.
const RTSP_MAX_PENDING_REQUESTS_SERVER: usize = 64;
/// Headend: 256 pending requests.
const RTSP_MAX_PENDING_REQUESTS_HEADEND: usize = 256;
/// Embedded: 8 session warnings. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_SESSION_WARNINGS_EMBEDDED: usize = 8;
/// Device: 16 session warnings.
const RTSP_MAX_SESSION_WARNINGS_DEVICE: usize = 16;
/// Server: 16, the value the origin always used.
const RTSP_MAX_SESSION_WARNINGS_SERVER: usize = 16;
/// Headend: 64 session warnings.
const RTSP_MAX_SESSION_WARNINGS_HEADEND: usize = 64;
/// Every profile: keep-alives at least 1 s apart.
const RTSP_MIN_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(1);
/// Embedded: 256 pending media frames. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_PENDING_MEDIA_FRAMES_EMBEDDED: usize = 256;
/// Device: 512 pending media frames.
const RTSP_MAX_PENDING_MEDIA_FRAMES_DEVICE: usize = 512;
/// Server: 1024, the value the origin always used.
const RTSP_MAX_PENDING_MEDIA_FRAMES_SERVER: usize = 1024;
/// Headend: 4096 pending media frames.
const RTSP_MAX_PENDING_MEDIA_FRAMES_HEADEND: usize = 4096;
/// Embedded: 16 items per drain. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_DRAIN_ITEMS_EMBEDDED: usize = 16;
/// Device: 32 items per drain.
const RTSP_MAX_DRAIN_ITEMS_DEVICE: usize = 32;
/// Server: 64, the value the origin always used.
const RTSP_MAX_DRAIN_ITEMS_SERVER: usize = 64;
/// Headend: 256 items per drain.
const RTSP_MAX_DRAIN_ITEMS_HEADEND: usize = 256;
/// Embedded: 2 authentication retries. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_AUTH_RETRIES_EMBEDDED: u8 = 2;
/// Device: 2 authentication retries.
const RTSP_MAX_AUTH_RETRIES_DEVICE: u8 = 2;
/// Server: 2, the value the origin always used.
const RTSP_MAX_AUTH_RETRIES_SERVER: u8 = 2;
/// Headend: 4 authentication retries.
const RTSP_MAX_AUTH_RETRIES_HEADEND: u8 = 4;
/// Embedded: 8 challenges per response. Provisional until measured on armv7/wasm32 (#4766).
const RTSP_MAX_AUTH_CHALLENGES_EMBEDDED: usize = 8;
/// Device: 16 challenges per response.
const RTSP_MAX_AUTH_CHALLENGES_DEVICE: usize = 16;
/// Server: 16, the value the origin always used.
const RTSP_MAX_AUTH_CHALLENGES_SERVER: usize = 16;
/// Headend: 64 challenges per response.
const RTSP_MAX_AUTH_CHALLENGES_HEADEND: usize = 64;

impl SessionLimits {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            max_redirects: profile.select(
                SESSION_MAX_REDIRECTS_EMBEDDED,
                SESSION_MAX_REDIRECTS_DEVICE,
                SESSION_MAX_REDIRECTS_SERVER,
                SESSION_MAX_REDIRECTS_HEADEND,
            ),
            max_manifest_bytes: profile.select(
                SESSION_MAX_MANIFEST_BYTES_EMBEDDED,
                SESSION_MAX_MANIFEST_BYTES_DEVICE,
                SESSION_MAX_MANIFEST_BYTES_SERVER,
                SESSION_MAX_MANIFEST_BYTES_HEADEND,
            ),
            max_segment_bytes: profile.select(
                SESSION_MAX_SEGMENT_BYTES_EMBEDDED,
                SESSION_MAX_SEGMENT_BYTES_DEVICE,
                SESSION_MAX_SEGMENT_BYTES_SERVER,
                SESSION_MAX_SEGMENT_BYTES_HEADEND,
            ),
            max_key_bytes: profile.select(
                SESSION_MAX_KEY_BYTES_EMBEDDED,
                SESSION_MAX_KEY_BYTES_DEVICE,
                SESSION_MAX_KEY_BYTES_SERVER,
                SESSION_MAX_KEY_BYTES_HEADEND,
            ),
            max_inflight_segments: profile.select(
                SESSION_MAX_INFLIGHT_SEGMENTS_EMBEDDED,
                SESSION_MAX_INFLIGHT_SEGMENTS_DEVICE,
                SESSION_MAX_INFLIGHT_SEGMENTS_SERVER,
                SESSION_MAX_INFLIGHT_SEGMENTS_HEADEND,
            ),
            max_queued_events: profile.select(
                SESSION_MAX_QUEUED_EVENTS_EMBEDDED,
                SESSION_MAX_QUEUED_EVENTS_DEVICE,
                SESSION_MAX_QUEUED_EVENTS_SERVER,
                SESSION_MAX_QUEUED_EVENTS_HEADEND,
            ),
            max_queued_bytes: profile.select(
                SESSION_MAX_QUEUED_BYTES_EMBEDDED,
                SESSION_MAX_QUEUED_BYTES_DEVICE,
                SESSION_MAX_QUEUED_BYTES_SERVER,
                SESSION_MAX_QUEUED_BYTES_HEADEND,
            ),
            max_recorded_buffer_inputs: profile.select(
                SESSION_MAX_RECORDED_BUFFER_INPUTS_EMBEDDED,
                SESSION_MAX_RECORDED_BUFFER_INPUTS_DEVICE,
                SESSION_MAX_RECORDED_BUFFER_INPUTS_SERVER,
                SESSION_MAX_RECORDED_BUFFER_INPUTS_HEADEND,
            ),
            keep_lane_ceiling: profile.select(
                SESSION_KEEP_LANE_CEILING_EMBEDDED,
                SESSION_KEEP_LANE_CEILING_DEVICE,
                SESSION_KEEP_LANE_CEILING_SERVER,
                SESSION_KEEP_LANE_CEILING_HEADEND,
            ),
            max_reorder_ahead: profile.select(
                SESSION_MAX_REORDER_AHEAD_EMBEDDED,
                SESSION_MAX_REORDER_AHEAD_DEVICE,
                SESSION_MAX_REORDER_AHEAD_SERVER,
                SESSION_MAX_REORDER_AHEAD_HEADEND,
            ),
            max_reported_notices: profile.select(
                SESSION_MAX_REPORTED_NOTICES_EMBEDDED,
                SESSION_MAX_REPORTED_NOTICES_DEVICE,
                SESSION_MAX_REPORTED_NOTICES_SERVER,
                SESSION_MAX_REPORTED_NOTICES_HEADEND,
            ),
            max_sdp_tracks: profile.select(
                SESSION_MAX_SDP_TRACKS_EMBEDDED,
                SESSION_MAX_SDP_TRACKS_DEVICE,
                SESSION_MAX_SDP_TRACKS_SERVER,
                SESSION_MAX_SDP_TRACKS_HEADEND,
            ),
            max_parked_prefixes: profile.select(
                SESSION_MAX_PARKED_PREFIXES_EMBEDDED,
                SESSION_MAX_PARKED_PREFIXES_DEVICE,
                SESSION_MAX_PARKED_PREFIXES_SERVER,
                SESSION_MAX_PARKED_PREFIXES_HEADEND,
            ),
            parked_segments: profile.select(
                SESSION_PARKED_SEGMENTS_EMBEDDED,
                SESSION_PARKED_SEGMENTS_DEVICE,
                SESSION_PARKED_SEGMENTS_SERVER,
                SESSION_PARKED_SEGMENTS_HEADEND,
            ),
            tracks_hold_max_input_bytes: profile.select(
                SESSION_TRACKS_HOLD_MAX_INPUT_BYTES_EMBEDDED,
                SESSION_TRACKS_HOLD_MAX_INPUT_BYTES_DEVICE,
                SESSION_TRACKS_HOLD_MAX_INPUT_BYTES_SERVER,
                SESSION_TRACKS_HOLD_MAX_INPUT_BYTES_HEADEND,
            ),
            tracks_hold_quiet_input_bytes: profile.select(
                SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES_EMBEDDED,
                SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES_DEVICE,
                SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES_SERVER,
                SESSION_TRACKS_HOLD_QUIET_INPUT_BYTES_HEADEND,
            ),
            si_gate_capacity: profile.select(
                SESSION_SI_GATE_CAPACITY_EMBEDDED,
                SESSION_SI_GATE_CAPACITY_DEVICE,
                SESSION_SI_GATE_CAPACITY_SERVER,
                SESSION_SI_GATE_CAPACITY_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_redirects`].
    #[must_use]
    pub fn with_max_redirects(mut self, max_redirects: u32) -> Self {
        self.max_redirects = max_redirects;
        self
    }

    /// Replace [`Self::max_manifest_bytes`].
    #[must_use]
    pub fn with_max_manifest_bytes(mut self, max_manifest_bytes: usize) -> Self {
        self.max_manifest_bytes = max_manifest_bytes;
        self
    }

    /// Replace [`Self::max_segment_bytes`].
    #[must_use]
    pub fn with_max_segment_bytes(mut self, max_segment_bytes: usize) -> Self {
        self.max_segment_bytes = max_segment_bytes;
        self
    }

    /// Replace [`Self::max_key_bytes`].
    #[must_use]
    pub fn with_max_key_bytes(mut self, max_key_bytes: usize) -> Self {
        self.max_key_bytes = max_key_bytes;
        self
    }

    /// Replace [`Self::max_inflight_segments`].
    #[must_use]
    pub fn with_max_inflight_segments(mut self, max_inflight_segments: usize) -> Self {
        self.max_inflight_segments = max_inflight_segments;
        self
    }

    /// Replace [`Self::max_queued_events`].
    #[must_use]
    pub fn with_max_queued_events(mut self, max_queued_events: usize) -> Self {
        self.max_queued_events = max_queued_events;
        self
    }

    /// Replace [`Self::max_queued_bytes`].
    #[must_use]
    pub fn with_max_queued_bytes(mut self, max_queued_bytes: usize) -> Self {
        self.max_queued_bytes = max_queued_bytes;
        self
    }

    /// Replace [`Self::max_recorded_buffer_inputs`].
    #[must_use]
    pub fn with_max_recorded_buffer_inputs(mut self, max_recorded_buffer_inputs: usize) -> Self {
        self.max_recorded_buffer_inputs = max_recorded_buffer_inputs;
        self
    }

    /// Replace [`Self::keep_lane_ceiling`].
    #[must_use]
    pub fn with_keep_lane_ceiling(mut self, keep_lane_ceiling: usize) -> Self {
        self.keep_lane_ceiling = keep_lane_ceiling;
        self
    }

    /// Replace [`Self::max_reorder_ahead`].
    #[must_use]
    pub fn with_max_reorder_ahead(mut self, max_reorder_ahead: usize) -> Self {
        self.max_reorder_ahead = max_reorder_ahead;
        self
    }

    /// Replace [`Self::max_reported_notices`].
    #[must_use]
    pub fn with_max_reported_notices(mut self, max_reported_notices: usize) -> Self {
        self.max_reported_notices = max_reported_notices;
        self
    }

    /// Replace [`Self::max_sdp_tracks`].
    #[must_use]
    pub fn with_max_sdp_tracks(mut self, max_sdp_tracks: usize) -> Self {
        self.max_sdp_tracks = max_sdp_tracks;
        self
    }

    /// Replace [`Self::max_parked_prefixes`].
    #[must_use]
    pub fn with_max_parked_prefixes(mut self, max_parked_prefixes: usize) -> Self {
        self.max_parked_prefixes = max_parked_prefixes;
        self
    }

    /// Replace [`Self::parked_segments`].
    #[must_use]
    pub fn with_parked_segments(mut self, parked_segments: usize) -> Self {
        self.parked_segments = parked_segments;
        self
    }

    /// Replace [`Self::tracks_hold_max_input_bytes`].
    #[must_use]
    pub fn with_tracks_hold_max_input_bytes(mut self, tracks_hold_max_input_bytes: usize) -> Self {
        self.tracks_hold_max_input_bytes = tracks_hold_max_input_bytes;
        self
    }

    /// Replace [`Self::tracks_hold_quiet_input_bytes`].
    #[must_use]
    pub fn with_tracks_hold_quiet_input_bytes(mut self, tracks_hold_quiet_input_bytes: usize) -> Self {
        self.tracks_hold_quiet_input_bytes = tracks_hold_quiet_input_bytes;
        self
    }

    /// Replace [`Self::si_gate_capacity`].
    #[must_use]
    pub fn with_si_gate_capacity(mut self, si_gate_capacity: NonZeroUsize) -> Self {
        self.si_gate_capacity = si_gate_capacity;
        self
    }
}

impl SessionTimings {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            request_timeout: profile.select(
                SESSION_REQUEST_TIMEOUT_EMBEDDED,
                SESSION_REQUEST_TIMEOUT_DEVICE,
                SESSION_REQUEST_TIMEOUT_SERVER,
                SESSION_REQUEST_TIMEOUT_HEADEND,
            ),
            segment_timeout: profile.select(
                SESSION_SEGMENT_TIMEOUT_EMBEDDED,
                SESSION_SEGMENT_TIMEOUT_DEVICE,
                SESSION_SEGMENT_TIMEOUT_SERVER,
                SESSION_SEGMENT_TIMEOUT_HEADEND,
            ),
            segment_inactivity_timeout: profile.select(
                SESSION_SEGMENT_INACTIVITY_TIMEOUT_EMBEDDED,
                SESSION_SEGMENT_INACTIVITY_TIMEOUT_DEVICE,
                SESSION_SEGMENT_INACTIVITY_TIMEOUT_SERVER,
                SESSION_SEGMENT_INACTIVITY_TIMEOUT_HEADEND,
            ),
            hls_key_timeout: profile.select(
                SESSION_HLS_KEY_TIMEOUT_EMBEDDED,
                SESSION_HLS_KEY_TIMEOUT_DEVICE,
                SESSION_HLS_KEY_TIMEOUT_SERVER,
                SESSION_HLS_KEY_TIMEOUT_HEADEND,
            ),
            wake_tick: profile.select(
                SESSION_WAKE_TICK_EMBEDDED,
                SESSION_WAKE_TICK_DEVICE,
                SESSION_WAKE_TICK_SERVER,
                SESSION_WAKE_TICK_HEADEND,
            ),
            track_silence_margin: profile.select(
                SESSION_TRACK_SILENCE_MARGIN_EMBEDDED,
                SESSION_TRACK_SILENCE_MARGIN_DEVICE,
                SESSION_TRACK_SILENCE_MARGIN_SERVER,
                SESSION_TRACK_SILENCE_MARGIN_HEADEND,
            ),
            start_pending_track_wait: SESSION_START_PENDING_TRACK_WAIT,
            start_pending_track_hard_cap: SESSION_START_PENDING_TRACK_HARD_CAP,
            tracks_hold: crate::TracksHold::Bounded {
                max_media: profile.select(
                    SESSION_TRACKS_HOLD_MAX_MEDIA_EMBEDDED,
                    SESSION_TRACKS_HOLD_MAX_MEDIA_DEVICE,
                    SESSION_TRACKS_HOLD_MAX_MEDIA_SERVER,
                    SESSION_TRACKS_HOLD_MAX_MEDIA_HEADEND,
                ),
                max_wall: profile.select(
                    SESSION_TRACKS_HOLD_MAX_WALL_EMBEDDED,
                    SESSION_TRACKS_HOLD_MAX_WALL_DEVICE,
                    SESSION_TRACKS_HOLD_MAX_WALL_SERVER,
                    SESSION_TRACKS_HOLD_MAX_WALL_HEADEND,
                ),
            },
            tracks_hold_settle: SESSION_TRACKS_HOLD_SETTLE,
        }
    }

    /// Replace [`Self::request_timeout`].
    #[must_use]
    pub fn with_request_timeout(mut self, request_timeout: Duration) -> Self {
        self.request_timeout = request_timeout;
        self
    }

    /// Replace [`Self::segment_timeout`].
    #[must_use]
    pub fn with_segment_timeout(mut self, segment_timeout: Duration) -> Self {
        self.segment_timeout = segment_timeout;
        self
    }

    /// Replace [`Self::segment_inactivity_timeout`].
    #[must_use]
    pub fn with_segment_inactivity_timeout(mut self, segment_inactivity_timeout: Duration) -> Self {
        self.segment_inactivity_timeout = segment_inactivity_timeout;
        self
    }

    /// Replace [`Self::hls_key_timeout`].
    #[must_use]
    pub fn with_hls_key_timeout(mut self, hls_key_timeout: Duration) -> Self {
        self.hls_key_timeout = hls_key_timeout;
        self
    }

    /// Replace [`Self::wake_tick`].
    #[must_use]
    pub fn with_wake_tick(mut self, wake_tick: Duration) -> Self {
        self.wake_tick = wake_tick;
        self
    }

    /// Replace [`Self::track_silence_margin`].
    #[must_use]
    pub fn with_track_silence_margin(mut self, track_silence_margin: Duration) -> Self {
        self.track_silence_margin = track_silence_margin;
        self
    }

    /// Replace [`Self::start_pending_track_wait`].
    #[must_use]
    pub fn with_start_pending_track_wait(mut self, start_pending_track_wait: Duration) -> Self {
        self.start_pending_track_wait = start_pending_track_wait;
        self
    }

    /// Replace [`Self::start_pending_track_hard_cap`].
    #[must_use]
    pub fn with_start_pending_track_hard_cap(mut self, start_pending_track_hard_cap: Duration) -> Self {
        self.start_pending_track_hard_cap = start_pending_track_hard_cap;
        self
    }

    /// Replace [`Self::tracks_hold`].
    #[must_use]
    pub fn with_tracks_hold(mut self, tracks_hold: crate::TracksHold) -> Self {
        self.tracks_hold = tracks_hold;
        self
    }

    /// Replace [`Self::tracks_hold_settle`].
    #[must_use]
    pub fn with_tracks_hold_settle(mut self, tracks_hold_settle: Duration) -> Self {
        self.tracks_hold_settle = tracks_hold_settle;
        self
    }
}

impl RetryBounds {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            backoff: BackoffSteps {
                steps: profile.select(
                    RETRY_BACKOFF_STEPS_EMBEDDED,
                    RETRY_BACKOFF_STEPS_DEVICE,
                    RETRY_BACKOFF_STEPS_SERVER,
                    RETRY_BACKOFF_STEPS_HEADEND,
                ).to_vec(),
                cap: profile.select(
                    RETRY_BACKOFF_CAP_EMBEDDED,
                    RETRY_BACKOFF_CAP_DEVICE,
                    RETRY_BACKOFF_CAP_SERVER,
                    RETRY_BACKOFF_CAP_HEADEND,
                ),
            },
            healthy_connection: profile.select(
                RETRY_HEALTHY_CONNECTION_EMBEDDED,
                RETRY_HEALTHY_CONNECTION_DEVICE,
                RETRY_HEALTHY_CONNECTION_SERVER,
                RETRY_HEALTHY_CONNECTION_HEADEND,
            ),
            max_key_failures: profile.select(
                RETRY_MAX_KEY_FAILURES_EMBEDDED,
                RETRY_MAX_KEY_FAILURES_DEVICE,
                RETRY_MAX_KEY_FAILURES_SERVER,
                RETRY_MAX_KEY_FAILURES_HEADEND,
            ),
            max_segment_failures: profile.select(
                RETRY_MAX_SEGMENT_FAILURES_EMBEDDED,
                RETRY_MAX_SEGMENT_FAILURES_DEVICE,
                RETRY_MAX_SEGMENT_FAILURES_SERVER,
                RETRY_MAX_SEGMENT_FAILURES_HEADEND,
            ),
            max_unauthenticated_replays: profile.select(
                RETRY_MAX_UNAUTHENTICATED_REPLAYS_EMBEDDED,
                RETRY_MAX_UNAUTHENTICATED_REPLAYS_DEVICE,
                RETRY_MAX_UNAUTHENTICATED_REPLAYS_SERVER,
                RETRY_MAX_UNAUTHENTICATED_REPLAYS_HEADEND,
            ),
            max_passes_per_instant: profile.select(
                RETRY_MAX_PASSES_PER_INSTANT_EMBEDDED,
                RETRY_MAX_PASSES_PER_INSTANT_DEVICE,
                RETRY_MAX_PASSES_PER_INSTANT_SERVER,
                RETRY_MAX_PASSES_PER_INSTANT_HEADEND,
            ),
        }
    }

    /// Replace [`Self::backoff`].
    #[must_use]
    pub fn with_backoff(mut self, backoff: BackoffSteps) -> Self {
        self.backoff = backoff;
        self
    }

    /// Replace [`Self::healthy_connection`].
    #[must_use]
    pub fn with_healthy_connection(mut self, healthy_connection: Duration) -> Self {
        self.healthy_connection = healthy_connection;
        self
    }

    /// Replace [`Self::max_key_failures`].
    #[must_use]
    pub fn with_max_key_failures(mut self, max_key_failures: u32) -> Self {
        self.max_key_failures = max_key_failures;
        self
    }

    /// Replace [`Self::max_segment_failures`].
    #[must_use]
    pub fn with_max_segment_failures(mut self, max_segment_failures: u32) -> Self {
        self.max_segment_failures = max_segment_failures;
        self
    }

    /// Replace [`Self::max_unauthenticated_replays`].
    #[must_use]
    pub fn with_max_unauthenticated_replays(mut self, max_unauthenticated_replays: u32) -> Self {
        self.max_unauthenticated_replays = max_unauthenticated_replays;
        self
    }

    /// Replace [`Self::max_passes_per_instant`].
    #[must_use]
    pub fn with_max_passes_per_instant(mut self, max_passes_per_instant: u32) -> Self {
        self.max_passes_per_instant = max_passes_per_instant;
        self
    }
}

impl TsHttpTimings {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            start_timeout: profile.select(
                TS_HTTP_START_TIMEOUT_EMBEDDED,
                TS_HTTP_START_TIMEOUT_DEVICE,
                TS_HTTP_START_TIMEOUT_SERVER,
                TS_HTTP_START_TIMEOUT_HEADEND,
            ),
            stall_notice: profile.select(
                TS_HTTP_STALL_NOTICE_EMBEDDED,
                TS_HTTP_STALL_NOTICE_DEVICE,
                TS_HTTP_STALL_NOTICE_SERVER,
                TS_HTTP_STALL_NOTICE_HEADEND,
            ),
            stall_reconnect: profile.select(
                TS_HTTP_STALL_RECONNECT_EMBEDDED,
                TS_HTTP_STALL_RECONNECT_DEVICE,
                TS_HTTP_STALL_RECONNECT_SERVER,
                TS_HTTP_STALL_RECONNECT_HEADEND,
            ),
            min_reconnect_interval: profile.select(
                TS_HTTP_MIN_RECONNECT_INTERVAL_EMBEDDED,
                TS_HTTP_MIN_RECONNECT_INTERVAL_DEVICE,
                TS_HTTP_MIN_RECONNECT_INTERVAL_SERVER,
                TS_HTTP_MIN_RECONNECT_INTERVAL_HEADEND,
            ),
            max_retry_after: profile.select(
                TS_HTTP_MAX_RETRY_AFTER_EMBEDDED,
                TS_HTTP_MAX_RETRY_AFTER_DEVICE,
                TS_HTTP_MAX_RETRY_AFTER_SERVER,
                TS_HTTP_MAX_RETRY_AFTER_HEADEND,
            ),
            stall_notice_repeat: profile.select(
                TS_HTTP_STALL_NOTICE_REPEAT_EMBEDDED,
                TS_HTTP_STALL_NOTICE_REPEAT_DEVICE,
                TS_HTTP_STALL_NOTICE_REPEAT_SERVER,
                TS_HTTP_STALL_NOTICE_REPEAT_HEADEND,
            ),
            read_ahead_slice: profile.select(
                TS_HTTP_READ_AHEAD_SLICE_EMBEDDED,
                TS_HTTP_READ_AHEAD_SLICE_DEVICE,
                TS_HTTP_READ_AHEAD_SLICE_SERVER,
                TS_HTTP_READ_AHEAD_SLICE_HEADEND,
            ),
            min_span: TS_HTTP_MIN_SPAN,
        }
    }

    /// Replace [`Self::start_timeout`].
    #[must_use]
    pub fn with_start_timeout(mut self, start_timeout: Duration) -> Self {
        self.start_timeout = start_timeout;
        self
    }

    /// Replace [`Self::stall_notice`].
    #[must_use]
    pub fn with_stall_notice(mut self, stall_notice: Duration) -> Self {
        self.stall_notice = stall_notice;
        self
    }

    /// Replace [`Self::stall_reconnect`].
    #[must_use]
    pub fn with_stall_reconnect(mut self, stall_reconnect: Duration) -> Self {
        self.stall_reconnect = stall_reconnect;
        self
    }

    /// Replace [`Self::min_reconnect_interval`].
    #[must_use]
    pub fn with_min_reconnect_interval(mut self, min_reconnect_interval: Duration) -> Self {
        self.min_reconnect_interval = min_reconnect_interval;
        self
    }

    /// Replace [`Self::max_retry_after`].
    #[must_use]
    pub fn with_max_retry_after(mut self, max_retry_after: Duration) -> Self {
        self.max_retry_after = max_retry_after;
        self
    }

    /// Replace [`Self::stall_notice_repeat`].
    #[must_use]
    pub fn with_stall_notice_repeat(mut self, stall_notice_repeat: Duration) -> Self {
        self.stall_notice_repeat = stall_notice_repeat;
        self
    }

    /// Replace [`Self::read_ahead_slice`].
    #[must_use]
    pub fn with_read_ahead_slice(mut self, read_ahead_slice: Duration) -> Self {
        self.read_ahead_slice = read_ahead_slice;
        self
    }

    /// Replace [`Self::min_span`].
    #[must_use]
    pub fn with_min_span(mut self, min_span: Duration) -> Self {
        self.min_span = min_span;
        self
    }
}

impl TsHttpBounds {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            backoff: BackoffSteps {
                steps: profile.select(
                    TS_HTTP_BACKOFF_STEPS_EMBEDDED,
                    TS_HTTP_BACKOFF_STEPS_DEVICE,
                    TS_HTTP_BACKOFF_STEPS_SERVER,
                    TS_HTTP_BACKOFF_STEPS_HEADEND,
                ).to_vec(),
                cap: profile.select(
                    TS_HTTP_BACKOFF_CAP_EMBEDDED,
                    TS_HTTP_BACKOFF_CAP_DEVICE,
                    TS_HTTP_BACKOFF_CAP_SERVER,
                    TS_HTTP_BACKOFF_CAP_HEADEND,
                ),
            },
            healthy_connection: profile.select(
                TS_HTTP_HEALTHY_CONNECTION_EMBEDDED,
                TS_HTTP_HEALTHY_CONNECTION_DEVICE,
                TS_HTTP_HEALTHY_CONNECTION_SERVER,
                TS_HTTP_HEALTHY_CONNECTION_HEADEND,
            ),
            ts_demux: transmux::TsDemuxLimits::for_profile(profile),
            rtp: transmux::RtpStreamLimits::for_profile(profile),
            rtp_align_held_samples: profile.select(
                TS_HTTP_RTP_ALIGN_HELD_SAMPLES_EMBEDDED,
                TS_HTTP_RTP_ALIGN_HELD_SAMPLES_DEVICE,
                TS_HTTP_RTP_ALIGN_HELD_SAMPLES_SERVER,
                TS_HTTP_RTP_ALIGN_HELD_SAMPLES_HEADEND,
            ),
            max_read_ahead_slices: profile.select(
                TS_HTTP_MAX_READ_AHEAD_SLICES_EMBEDDED,
                TS_HTTP_MAX_READ_AHEAD_SLICES_DEVICE,
                TS_HTTP_MAX_READ_AHEAD_SLICES_SERVER,
                TS_HTTP_MAX_READ_AHEAD_SLICES_HEADEND,
            ),
            stall_notice_growth: TS_HTTP_STALL_NOTICE_GROWTH,
            max_stall_notices_per_poll: profile.select(
                TS_HTTP_MAX_STALL_NOTICES_PER_POLL_EMBEDDED,
                TS_HTTP_MAX_STALL_NOTICES_PER_POLL_DEVICE,
                TS_HTTP_MAX_STALL_NOTICES_PER_POLL_SERVER,
                TS_HTTP_MAX_STALL_NOTICES_PER_POLL_HEADEND,
            ),
            max_reconnect_attempts: TS_HTTP_MAX_RECONNECT_ATTEMPTS,
            max_refused_reason_bytes: profile.select(
                TS_HTTP_MAX_REFUSED_REASON_BYTES_EMBEDDED,
                TS_HTTP_MAX_REFUSED_REASON_BYTES_DEVICE,
                TS_HTTP_MAX_REFUSED_REASON_BYTES_SERVER,
                TS_HTTP_MAX_REFUSED_REASON_BYTES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::backoff`].
    #[must_use]
    pub fn with_backoff(mut self, backoff: BackoffSteps) -> Self {
        self.backoff = backoff;
        self
    }

    /// Replace [`Self::healthy_connection`].
    #[must_use]
    pub fn with_healthy_connection(mut self, healthy_connection: Duration) -> Self {
        self.healthy_connection = healthy_connection;
        self
    }

    /// Replace [`Self::ts_demux`].
    #[must_use]
    pub fn with_ts_demux(mut self, ts_demux: transmux::TsDemuxLimits) -> Self {
        self.ts_demux = ts_demux;
        self
    }

    /// Replace [`Self::rtp`].
    #[must_use]
    pub fn with_rtp(mut self, rtp: transmux::RtpStreamLimits) -> Self {
        self.rtp = rtp;
        self
    }

    /// Replace [`Self::rtp_align_held_samples`].
    #[must_use]
    pub fn with_rtp_align_held_samples(mut self, rtp_align_held_samples: usize) -> Self {
        self.rtp_align_held_samples = rtp_align_held_samples;
        self
    }

    /// Replace [`Self::max_read_ahead_slices`].
    #[must_use]
    pub fn with_max_read_ahead_slices(mut self, max_read_ahead_slices: usize) -> Self {
        self.max_read_ahead_slices = max_read_ahead_slices;
        self
    }

    /// Replace [`Self::stall_notice_growth`].
    #[must_use]
    pub fn with_stall_notice_growth(mut self, stall_notice_growth: u32) -> Self {
        self.stall_notice_growth = stall_notice_growth;
        self
    }

    /// Replace [`Self::max_stall_notices_per_poll`].
    #[must_use]
    pub fn with_max_stall_notices_per_poll(mut self, max_stall_notices_per_poll: u32) -> Self {
        self.max_stall_notices_per_poll = max_stall_notices_per_poll;
        self
    }

    /// Replace [`Self::max_reconnect_attempts`].
    #[must_use]
    pub fn with_max_reconnect_attempts(mut self, max_reconnect_attempts: RetryLimit) -> Self {
        self.max_reconnect_attempts = max_reconnect_attempts;
        self
    }

    /// Replace [`Self::max_refused_reason_bytes`].
    #[must_use]
    pub fn with_max_refused_reason_bytes(mut self, max_refused_reason_bytes: usize) -> Self {
        self.max_refused_reason_bytes = max_refused_reason_bytes;
        self
    }
}

impl UdpReorderLimits {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            reorder_packets: profile.select(
                UDP_REORDER_PACKETS_EMBEDDED,
                UDP_REORDER_PACKETS_DEVICE,
                UDP_REORDER_PACKETS_SERVER,
                UDP_REORDER_PACKETS_HEADEND,
            ),
            reorder_bytes: profile.select(
                UDP_REORDER_BYTES_EMBEDDED,
                UDP_REORDER_BYTES_DEVICE,
                UDP_REORDER_BYTES_SERVER,
                UDP_REORDER_BYTES_HEADEND,
            ),
            reorder_wait: profile.select(
                UDP_REORDER_WAIT_EMBEDDED,
                UDP_REORDER_WAIT_DEVICE,
                UDP_REORDER_WAIT_SERVER,
                UDP_REORDER_WAIT_HEADEND,
            ),
        }
    }

    /// Replace [`Self::reorder_packets`].
    #[must_use]
    pub fn with_reorder_packets(mut self, reorder_packets: usize) -> Self {
        self.reorder_packets = reorder_packets;
        self
    }

    /// Replace [`Self::reorder_bytes`].
    #[must_use]
    pub fn with_reorder_bytes(mut self, reorder_bytes: usize) -> Self {
        self.reorder_bytes = reorder_bytes;
        self
    }

    /// Replace [`Self::reorder_wait`].
    #[must_use]
    pub fn with_reorder_wait(mut self, reorder_wait: Duration) -> Self {
        self.reorder_wait = reorder_wait;
        self
    }
}

impl SrtTimings {
    /// The [`Profile`] preset, replaceable through its `with_*` setters. The
    /// handshake values come from [`srt_runtime::HandshakeConfig::for_profile`]
    /// and the ARQ bounds from [`srt_runtime::arq::ArqBounds::for_profile`].
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        let handshake = srt_runtime::HandshakeConfig::for_profile(profile);
        Self {
            latency: handshake.latency,
            timeouts: Timeouts::new(
                profile.select(
                    SRT_CONNECT_TIMEOUT_EMBEDDED,
                    SRT_CONNECT_TIMEOUT_DEVICE,
                    SRT_CONNECT_TIMEOUT_SERVER,
                    SRT_CONNECT_TIMEOUT_HEADEND,
                ),
                profile.select(
                    SRT_HANDSHAKE_TIMEOUT_EMBEDDED,
                    SRT_HANDSHAKE_TIMEOUT_DEVICE,
                    SRT_HANDSHAKE_TIMEOUT_SERVER,
                    SRT_HANDSHAKE_TIMEOUT_HEADEND,
                ),
                profile.select(
                    SRT_PEER_IDLE_TIMEOUT_EMBEDDED,
                    SRT_PEER_IDLE_TIMEOUT_DEVICE,
                    SRT_PEER_IDLE_TIMEOUT_SERVER,
                    SRT_PEER_IDLE_TIMEOUT_HEADEND,
                ),
                profile.select(
                    SRT_WRITE_TIMEOUT_EMBEDDED,
                    SRT_WRITE_TIMEOUT_DEVICE,
                    SRT_WRITE_TIMEOUT_SERVER,
                    SRT_WRITE_TIMEOUT_HEADEND,
                ),
            ),
            cadence: srt_runtime::link::LinkCadence {
                handshake_retransmit: SRT_CADENCE_HANDSHAKE_RETRANSMIT,
                keepalive: SRT_CADENCE_KEEPALIVE,
                km_resend: SRT_CADENCE_KM_RESEND,
                kmreq_min_interval: SRT_CADENCE_KMREQ_MIN_INTERVAL,
            },
            mtu: handshake.mtu,
            max_flow_window_size: handshake.max_flow_window_size,
            handshake_retransmit_after: handshake.retransmit_after,
            handshake_max_retries: handshake.max_retries,
            arq: srt_runtime::arq::ArqBounds::for_profile(profile),
            drift_window: profile.select(
                SRT_DRIFT_WINDOW_EMBEDDED,
                SRT_DRIFT_WINDOW_DEVICE,
                SRT_DRIFT_WINDOW_SERVER,
                SRT_DRIFT_WINDOW_HEADEND,
            ),
        }
    }

    /// Replace [`Self::latency`].
    #[must_use]
    pub fn with_latency(mut self, latency: Duration) -> Self {
        self.latency = latency;
        self
    }

    /// Replace [`Self::timeouts`].
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Replace [`Self::cadence`].
    #[must_use]
    pub fn with_cadence(mut self, cadence: srt_runtime::link::LinkCadence) -> Self {
        self.cadence = cadence;
        self
    }

    /// Replace [`Self::mtu`].
    #[must_use]
    pub fn with_mtu(mut self, mtu: u32) -> Self {
        self.mtu = mtu;
        self
    }

    /// Replace [`Self::max_flow_window_size`].
    #[must_use]
    pub fn with_max_flow_window_size(mut self, max_flow_window_size: u32) -> Self {
        self.max_flow_window_size = max_flow_window_size;
        self
    }

    /// Replace [`Self::handshake_retransmit_after`].
    #[must_use]
    pub fn with_handshake_retransmit_after(mut self, handshake_retransmit_after: Duration) -> Self {
        self.handshake_retransmit_after = handshake_retransmit_after;
        self
    }

    /// Replace [`Self::handshake_max_retries`].
    #[must_use]
    pub fn with_handshake_max_retries(mut self, handshake_max_retries: u32) -> Self {
        self.handshake_max_retries = handshake_max_retries;
        self
    }

    /// Replace [`Self::arq`].
    #[must_use]
    pub fn with_arq(mut self, arq: srt_runtime::arq::ArqBounds) -> Self {
        self.arq = arq;
        self
    }

    /// Replace [`Self::drift_window`].
    #[must_use]
    pub fn with_drift_window(mut self, drift_window: NonZeroU32) -> Self {
        self.drift_window = drift_window;
        self
    }
}

impl RtmpPlayBounds {
    /// The [`Profile`] preset, replaceable through its `with_*` setters. The
    /// session limits come from [`rtmp_runtime::client::ClientLimits::for_profile`]
    /// and the FLV resync scan from [`transmux::FlvDemuxLimits::for_profile`].
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            limits: rtmp_runtime::client::ClientLimits::for_profile(profile),
            chunk_size: RTMP_CHUNK_SIZE,
            window_ack_size: RTMP_WINDOW_ACK_SIZE,
            play_buffer: profile.select(
                RTMP_PLAY_BUFFER_EMBEDDED,
                RTMP_PLAY_BUFFER_DEVICE,
                RTMP_PLAY_BUFFER_SERVER,
                RTMP_PLAY_BUFFER_HEADEND,
            ),
            flv_max_resync_bytes: transmux::FlvDemuxLimits::for_profile(profile).max_resync_bytes,
        }
    }

    /// Replace [`Self::limits`].
    #[must_use]
    pub fn with_limits(mut self, limits: rtmp_runtime::client::ClientLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Replace [`Self::chunk_size`].
    #[must_use]
    pub fn with_chunk_size(mut self, chunk_size: u32) -> Self {
        self.chunk_size = chunk_size;
        self
    }

    /// Replace [`Self::window_ack_size`].
    #[must_use]
    pub fn with_window_ack_size(mut self, window_ack_size: u32) -> Self {
        self.window_ack_size = window_ack_size;
        self
    }

    /// Replace [`Self::play_buffer`].
    #[must_use]
    pub fn with_play_buffer(mut self, play_buffer: Duration) -> Self {
        self.play_buffer = play_buffer;
        self
    }

    /// Replace [`Self::flv_max_resync_bytes`].
    #[must_use]
    pub fn with_flv_max_resync_bytes(mut self, flv_max_resync_bytes: NonZeroUsize) -> Self {
        self.flv_max_resync_bytes = flv_max_resync_bytes;
        self
    }
}

impl PlayoutLeads {
    /// The [`Profile`] preset, replaceable through its `with_*` setters.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            vod_start_lead: profile.select(
                PLAYOUT_VOD_START_LEAD_EMBEDDED,
                PLAYOUT_VOD_START_LEAD_DEVICE,
                PLAYOUT_VOD_START_LEAD_SERVER,
                PLAYOUT_VOD_START_LEAD_HEADEND,
            ),
            live_start_lead: profile.select(
                PLAYOUT_LIVE_START_LEAD_EMBEDDED,
                PLAYOUT_LIVE_START_LEAD_DEVICE,
                PLAYOUT_LIVE_START_LEAD_SERVER,
                PLAYOUT_LIVE_START_LEAD_HEADEND,
            ),
            pause_lead: PLAYOUT_PAUSE_LEAD,
        }
    }

    /// Replace [`Self::vod_start_lead`].
    #[must_use]
    pub fn with_vod_start_lead(mut self, vod_start_lead: Duration) -> Self {
        self.vod_start_lead = vod_start_lead;
        self
    }

    /// Replace [`Self::live_start_lead`].
    #[must_use]
    pub fn with_live_start_lead(mut self, live_start_lead: Duration) -> Self {
        self.live_start_lead = live_start_lead;
        self
    }

    /// Replace [`Self::pause_lead`].
    #[must_use]
    pub fn with_pause_lead(mut self, pause_lead: Duration) -> Self {
        self.pause_lead = pause_lead;
        self
    }
}

impl EngineBounds {
    /// The [`Profile`] preset: every engine's own bounds, through the owning
    /// crate's `for_profile` where it has one.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        Self {
            auth_limits: broadcast_auth::AuthLimits {
                max_cookie_bytes: profile.select(
                    AUTH_MAX_COOKIE_BYTES_EMBEDDED,
                    AUTH_MAX_COOKIE_BYTES_DEVICE,
                    AUTH_MAX_COOKIE_BYTES_SERVER,
                    AUTH_MAX_COOKIE_BYTES_HEADEND,
                ),
                max_cookies: profile.select(
                    AUTH_MAX_COOKIES_EMBEDDED,
                    AUTH_MAX_COOKIES_DEVICE,
                    AUTH_MAX_COOKIES_SERVER,
                    AUTH_MAX_COOKIES_HEADEND,
                ),
                max_path_bytes: profile.select(
                    AUTH_MAX_PATH_BYTES_EMBEDDED,
                    AUTH_MAX_PATH_BYTES_DEVICE,
                    AUTH_MAX_PATH_BYTES_SERVER,
                    AUTH_MAX_PATH_BYTES_HEADEND,
                ),
                max_header_bytes: profile.select(
                    AUTH_MAX_HEADER_BYTES_EMBEDDED,
                    AUTH_MAX_HEADER_BYTES_DEVICE,
                    AUTH_MAX_HEADER_BYTES_SERVER,
                    AUTH_MAX_HEADER_BYTES_HEADEND,
                ),
                max_challenges: profile.select(
                    AUTH_MAX_CHALLENGES_EMBEDDED,
                    AUTH_MAX_CHALLENGES_DEVICE,
                    AUTH_MAX_CHALLENGES_SERVER,
                    AUTH_MAX_CHALLENGES_HEADEND,
                ),
            },
            hls_limits: broadcast_hls::limits::Limits::for_profile(profile),
            dash_limits: broadcast_dash::limits::Limits::for_profile(profile),
            hls_bounds: hls_runtime::client::ClientBounds {
                max_pending_keyed_bytes: profile.select(
                    HLS_MAX_PENDING_KEYED_BYTES_EMBEDDED,
                    HLS_MAX_PENDING_KEYED_BYTES_DEVICE,
                    HLS_MAX_PENDING_KEYED_BYTES_SERVER,
                    HLS_MAX_PENDING_KEYED_BYTES_HEADEND,
                ),
                max_pending_demux_bytes: profile.select(
                    HLS_MAX_PENDING_DEMUX_BYTES_EMBEDDED,
                    HLS_MAX_PENDING_DEMUX_BYTES_DEVICE,
                    HLS_MAX_PENDING_DEMUX_BYTES_SERVER,
                    HLS_MAX_PENDING_DEMUX_BYTES_HEADEND,
                ),
                max_pending_errors: profile.select(
                    HLS_MAX_PENDING_ERRORS_EMBEDDED,
                    HLS_MAX_PENDING_ERRORS_DEVICE,
                    HLS_MAX_PENDING_ERRORS_SERVER,
                    HLS_MAX_PENDING_ERRORS_HEADEND,
                ),
                max_init_slots: profile.select(
                    HLS_MAX_INIT_SLOTS_EMBEDDED,
                    HLS_MAX_INIT_SLOTS_DEVICE,
                    HLS_MAX_INIT_SLOTS_SERVER,
                    HLS_MAX_INIT_SLOTS_HEADEND,
                ),
                max_init_bytes: profile.select(
                    HLS_MAX_INIT_BYTES_EMBEDDED,
                    HLS_MAX_INIT_BYTES_DEVICE,
                    HLS_MAX_INIT_BYTES_SERVER,
                    HLS_MAX_INIT_BYTES_HEADEND,
                ),
                max_reported_diagnostics: profile.select(
                    HLS_MAX_REPORTED_DIAGNOSTICS_EMBEDDED,
                    HLS_MAX_REPORTED_DIAGNOSTICS_DEVICE,
                    HLS_MAX_REPORTED_DIAGNOSTICS_SERVER,
                    HLS_MAX_REPORTED_DIAGNOSTICS_HEADEND,
                ),
                max_reload_wait: profile.select(
                    HLS_MAX_RELOAD_WAIT_EMBEDDED,
                    HLS_MAX_RELOAD_WAIT_DEVICE,
                    HLS_MAX_RELOAD_WAIT_SERVER,
                    HLS_MAX_RELOAD_WAIT_HEADEND,
                ),
                reload_divisor: profile.select(
                    HLS_RELOAD_DIVISOR_EMBEDDED,
                    HLS_RELOAD_DIVISOR_DEVICE,
                    HLS_RELOAD_DIVISOR_SERVER,
                    HLS_RELOAD_DIVISOR_HEADEND,
                ),
                demux_feed_bytes: profile.select(
                    HLS_DEMUX_FEED_BYTES_EMBEDDED,
                    HLS_DEMUX_FEED_BYTES_DEVICE,
                    HLS_DEMUX_FEED_BYTES_SERVER,
                    HLS_DEMUX_FEED_BYTES_HEADEND,
                ),
                max_outstanding_resource_fetches: profile.select(
                    HLS_MAX_OUTSTANDING_FETCHES_EMBEDDED,
                    HLS_MAX_OUTSTANDING_FETCHES_DEVICE,
                    HLS_MAX_OUTSTANDING_FETCHES_SERVER,
                    HLS_MAX_OUTSTANDING_FETCHES_HEADEND,
                ),
                max_segment_failures: profile.select(
                    HLS_MAX_SEGMENT_FAILURES_EMBEDDED,
                    HLS_MAX_SEGMENT_FAILURES_DEVICE,
                    HLS_MAX_SEGMENT_FAILURES_SERVER,
                    HLS_MAX_SEGMENT_FAILURES_HEADEND,
                ),
                max_playlist_failures: profile.select(
                    HLS_MAX_PLAYLIST_FAILURES_EMBEDDED,
                    HLS_MAX_PLAYLIST_FAILURES_DEVICE,
                    HLS_MAX_PLAYLIST_FAILURES_SERVER,
                    HLS_MAX_PLAYLIST_FAILURES_HEADEND,
                ),
            },
            isobmff_limits: isobmff::Limits::for_profile(profile),
            rtsp_limits: rtsp_runtime::RtspLimits {
                max_head_bytes: profile.select(
                    RTSP_MAX_HEAD_BYTES_EMBEDDED,
                    RTSP_MAX_HEAD_BYTES_DEVICE,
                    RTSP_MAX_HEAD_BYTES_SERVER,
                    RTSP_MAX_HEAD_BYTES_HEADEND,
                ),
                max_message_bytes: profile.select(
                    RTSP_MAX_MESSAGE_BYTES_EMBEDDED,
                    RTSP_MAX_MESSAGE_BYTES_DEVICE,
                    RTSP_MAX_MESSAGE_BYTES_SERVER,
                    RTSP_MAX_MESSAGE_BYTES_HEADEND,
                ),
                max_inbound_bytes: profile.select(
                    RTSP_MAX_INBOUND_BYTES_EMBEDDED,
                    RTSP_MAX_INBOUND_BYTES_DEVICE,
                    RTSP_MAX_INBOUND_BYTES_SERVER,
                    RTSP_MAX_INBOUND_BYTES_HEADEND,
                ),
                max_pending_requests: profile.select(
                    RTSP_MAX_PENDING_REQUESTS_EMBEDDED,
                    RTSP_MAX_PENDING_REQUESTS_DEVICE,
                    RTSP_MAX_PENDING_REQUESTS_SERVER,
                    RTSP_MAX_PENDING_REQUESTS_HEADEND,
                ),
                max_session_warnings: profile.select(
                    RTSP_MAX_SESSION_WARNINGS_EMBEDDED,
                    RTSP_MAX_SESSION_WARNINGS_DEVICE,
                    RTSP_MAX_SESSION_WARNINGS_SERVER,
                    RTSP_MAX_SESSION_WARNINGS_HEADEND,
                ),
                min_keepalive_interval: RTSP_MIN_KEEPALIVE_INTERVAL,
                max_pending_media_frames: profile.select(
                    RTSP_MAX_PENDING_MEDIA_FRAMES_EMBEDDED,
                    RTSP_MAX_PENDING_MEDIA_FRAMES_DEVICE,
                    RTSP_MAX_PENDING_MEDIA_FRAMES_SERVER,
                    RTSP_MAX_PENDING_MEDIA_FRAMES_HEADEND,
                ),
                max_drain_items: profile.select(
                    RTSP_MAX_DRAIN_ITEMS_EMBEDDED,
                    RTSP_MAX_DRAIN_ITEMS_DEVICE,
                    RTSP_MAX_DRAIN_ITEMS_SERVER,
                    RTSP_MAX_DRAIN_ITEMS_HEADEND,
                ),
                max_auth_retries: profile.select(
                    RTSP_MAX_AUTH_RETRIES_EMBEDDED,
                    RTSP_MAX_AUTH_RETRIES_DEVICE,
                    RTSP_MAX_AUTH_RETRIES_SERVER,
                    RTSP_MAX_AUTH_RETRIES_HEADEND,
                ),
                max_auth_challenges: profile.select(
                    RTSP_MAX_AUTH_CHALLENGES_EMBEDDED,
                    RTSP_MAX_AUTH_CHALLENGES_DEVICE,
                    RTSP_MAX_AUTH_CHALLENGES_SERVER,
                    RTSP_MAX_AUTH_CHALLENGES_HEADEND,
                ),
            },
            timeline_jump: Some(transmux::TimelineJumpConfig::for_profile(profile)),
            rtmp_play: RtmpPlayBounds::for_profile(profile),
        }
    }

    /// Replace [`Self::auth_limits`].
    #[must_use]
    pub fn with_auth_limits(mut self, auth_limits: broadcast_auth::AuthLimits) -> Self {
        self.auth_limits = auth_limits;
        self
    }

    /// Replace [`Self::hls_limits`].
    #[must_use]
    pub fn with_hls_limits(mut self, hls_limits: broadcast_hls::limits::Limits) -> Self {
        self.hls_limits = hls_limits;
        self
    }

    /// Replace [`Self::dash_limits`].
    #[must_use]
    pub fn with_dash_limits(mut self, dash_limits: broadcast_dash::limits::Limits) -> Self {
        self.dash_limits = dash_limits;
        self
    }

    /// Replace [`Self::hls_bounds`].
    #[must_use]
    pub fn with_hls_bounds(mut self, hls_bounds: hls_runtime::client::ClientBounds) -> Self {
        self.hls_bounds = hls_bounds;
        self
    }

    /// Replace [`Self::isobmff_limits`].
    #[must_use]
    pub fn with_isobmff_limits(mut self, isobmff_limits: isobmff::Limits) -> Self {
        self.isobmff_limits = isobmff_limits;
        self
    }

    /// Replace [`Self::rtsp_limits`].
    #[must_use]
    pub fn with_rtsp_limits(mut self, rtsp_limits: rtsp_runtime::RtspLimits) -> Self {
        self.rtsp_limits = rtsp_limits;
        self
    }

    /// Replace [`Self::timeline_jump`].
    #[must_use]
    pub fn with_timeline_jump(mut self, timeline_jump: Option<transmux::TimelineJumpConfig>) -> Self {
        self.timeline_jump = timeline_jump;
        self
    }

    /// Replace [`Self::rtmp_play`].
    #[must_use]
    pub fn with_rtmp_play(mut self, rtmp_play: RtmpPlayBounds) -> Self {
        self.rtmp_play = rtmp_play;
        self
    }
}

impl SourceTuning {
    /// The [`Profile`] preset: every per-source configuration. The TS-over-HTTP
    /// configuration is built from the presets as given; a test pins that every
    /// one passes `TsHttpConfig::validate`, and nothing is repaired.
    #[must_use]
    pub fn for_profile(profile: Profile) -> Self {
        let timings = TsHttpTimings::for_profile(profile);
        let bounds = TsHttpBounds::for_profile(profile);
        Self {
            ts_http: crate::TsHttpConfig {
                start_timeout: timings.start_timeout,
                stall_notice: timings.stall_notice,
                stall_reconnect: timings.stall_reconnect,
                backoff: bounds.backoff,
                healthy_connection: bounds.healthy_connection,
                min_reconnect_interval: timings.min_reconnect_interval,
                read_ahead: profile.select(
                    TS_HTTP_READ_AHEAD_EMBEDDED,
                    TS_HTTP_READ_AHEAD_DEVICE,
                    TS_HTTP_READ_AHEAD_SERVER,
                    TS_HTTP_READ_AHEAD_HEADEND,
                ),
                ts_demux: bounds.ts_demux,
                rtp: bounds.rtp,
                rtp_align_held_samples: bounds.rtp_align_held_samples,
                damage_policy: broadcast_core::damage::DamagePolicy::default(),
                max_reconnect_attempts: bounds.max_reconnect_attempts,
                max_retry_after: timings.max_retry_after,
                max_refused_reason_bytes: bounds.max_refused_reason_bytes,
                read_ahead_slice: timings.read_ahead_slice,
                min_span: timings.min_span,
                max_read_ahead_slices: bounds.max_read_ahead_slices,
                stall_notice_repeat: timings.stall_notice_repeat,
                stall_notice_growth: bounds.stall_notice_growth,
                max_stall_notices_per_poll: bounds.max_stall_notices_per_poll,
            },
            dash: dash_runtime::client::DashConfig::new(
                dash_runtime::client::config::DashTimings {
                    utc_timeout: DASH_UTC_TIMEOUT,
                    utc_wait: DASH_UTC_WAIT,
                    utc_max_rtt: DASH_UTC_MAX_RTT,
                    utc_resync: Some(DASH_UTC_RESYNC),
                    host_clock_uncertainty: DASH_HOST_CLOCK_UNCERTAINTY,
                    availability_margin: DASH_AVAILABILITY_MARGIN,
                    early_retry: DASH_EARLY_RETRY,
                    early_retry_cap: DASH_EARLY_RETRY_CAP,
                    early_grace: DASH_EARLY_GRACE,
                    min_mpd_refresh: DASH_MIN_MPD_REFRESH,
                    missing_tail_max: DASH_MISSING_TAIL_MAX,
                    forced_resync_min_gap: DASH_FORCED_RESYNC_MIN_GAP,
                    http_ntp_resolution: DASH_HTTP_NTP_RESOLUTION,
                },
                dash_runtime::client::config::DashBounds {
                    rotate_after_failures: DASH_ROTATE_AFTER_FAILURES,
                    max_remembered_done: profile.select(
                        DASH_MAX_REMEMBERED_DONE_EMBEDDED,
                        DASH_MAX_REMEMBERED_DONE_DEVICE,
                        DASH_MAX_REMEMBERED_DONE_SERVER,
                        DASH_MAX_REMEMBERED_DONE_HEADEND,
                    ),
                    address: dash_runtime::limits::AddressBounds {
                        max_timeline_segments: profile.select(
                            DASH_MAX_TIMELINE_SEGMENTS_EMBEDDED,
                            DASH_MAX_TIMELINE_SEGMENTS_DEVICE,
                            DASH_MAX_TIMELINE_SEGMENTS_SERVER,
                            DASH_MAX_TIMELINE_SEGMENTS_HEADEND,
                        ),
                        max_base_candidates: profile.select(
                            DASH_MAX_BASE_CANDIDATES_EMBEDDED,
                            DASH_MAX_BASE_CANDIDATES_DEVICE,
                            DASH_MAX_BASE_CANDIDATES_SERVER,
                            DASH_MAX_BASE_CANDIDATES_HEADEND,
                        ),
                    },
                    utc_max_body_bytes: DASH_UTC_MAX_BODY_BYTES,
                },
            ),
            smooth: smooth_runtime::SmoothTuning {
                manifest: broadcast_smooth::SmoothLimits {
                        xml: broadcast_common::xml_chars::XmlLimits {
                            max_bytes: profile.select(
                                SMOOTH_MAX_MANIFEST_BYTES_EMBEDDED,
                                SMOOTH_MAX_MANIFEST_BYTES_DEVICE,
                                SMOOTH_MAX_MANIFEST_BYTES_SERVER,
                                SMOOTH_MAX_MANIFEST_BYTES_HEADEND,
                            ),
                            max_depth: profile.select(
                                SMOOTH_MAX_DEPTH_EMBEDDED,
                                SMOOTH_MAX_DEPTH_DEVICE,
                                SMOOTH_MAX_DEPTH_SERVER,
                                SMOOTH_MAX_DEPTH_HEADEND,
                            ),
                            max_elements: profile.select(
                                SMOOTH_MAX_ELEMENTS_EMBEDDED,
                                SMOOTH_MAX_ELEMENTS_DEVICE,
                                SMOOTH_MAX_ELEMENTS_SERVER,
                                SMOOTH_MAX_ELEMENTS_HEADEND,
                            ),
                            max_attribute_bytes: SMOOTH_MAX_ATTRIBUTE_BYTES,
                            max_attributes: profile.select(
                                SMOOTH_MAX_ATTRIBUTES_EMBEDDED,
                                SMOOTH_MAX_ATTRIBUTES_DEVICE,
                                SMOOTH_MAX_ATTRIBUTES_SERVER,
                                SMOOTH_MAX_ATTRIBUTES_HEADEND,
                            ),
                        },
                        max_chunk_run: profile.select(
                            SMOOTH_MAX_CHUNK_RUN_EMBEDDED,
                            SMOOTH_MAX_CHUNK_RUN_DEVICE,
                            SMOOTH_MAX_CHUNK_RUN_SERVER,
                            SMOOTH_MAX_CHUNK_RUN_HEADEND,
                        ),
                        max_codec_private_data_hex_len: SMOOTH_CODEC_PRIVATE_DATA_HEX_LEN,
                    },
                live_join_fragments: SMOOTH_LIVE_JOIN_FRAGMENTS,
                max_fragment_failures: profile.select(
                    SMOOTH_MAX_FRAGMENT_FAILURES_EMBEDDED,
                    SMOOTH_MAX_FRAGMENT_FAILURES_DEVICE,
                    SMOOTH_MAX_FRAGMENT_FAILURES_SERVER,
                    SMOOTH_MAX_FRAGMENT_FAILURES_HEADEND,
                ),
                max_manifest_failures: profile.select(
                    SMOOTH_MAX_MANIFEST_FAILURES_EMBEDDED,
                    SMOOTH_MAX_MANIFEST_FAILURES_DEVICE,
                    SMOOTH_MAX_MANIFEST_FAILURES_SERVER,
                    SMOOTH_MAX_MANIFEST_FAILURES_HEADEND,
                ),
                max_refresh_misses: SMOOTH_MAX_REFRESH_MISSES,
                max_held_bytes: profile.select(
                    SMOOTH_MAX_HELD_BYTES_EMBEDDED,
                    SMOOTH_MAX_HELD_BYTES_DEVICE,
                    SMOOTH_MAX_HELD_BYTES_SERVER,
                    SMOOTH_MAX_HELD_BYTES_HEADEND,
                ),
                max_fragment_bytes: profile.select(
                    SMOOTH_MAX_FRAGMENT_BYTES_EMBEDDED,
                    SMOOTH_MAX_FRAGMENT_BYTES_DEVICE,
                    SMOOTH_MAX_FRAGMENT_BYTES_SERVER,
                    SMOOTH_MAX_FRAGMENT_BYTES_HEADEND,
                ),
                max_plan_len: profile.select(
                    SMOOTH_MAX_PLAN_LEN_EMBEDDED,
                    SMOOTH_MAX_PLAN_LEN_DEVICE,
                    SMOOTH_MAX_PLAN_LEN_SERVER,
                    SMOOTH_MAX_PLAN_LEN_HEADEND,
                ),
                refresh_min: SMOOTH_REFRESH_MIN,
                refresh_max: SMOOTH_REFRESH_MAX,
            },
            udp: crate::udp::UdpConfig::new(
                broadcast_net::net::UdpOptions::new(),
                UdpReorderLimits::for_profile(profile),
            ),
            srt: crate::srt::SrtCallerConfig::new(
                SrtTimings::for_profile(profile),
                broadcast_net::net::UdpOptions::new(),
            ),
            playout: crate::PlayoutConfig::new(PlayoutLeads::for_profile(profile)),
        }
    }

    /// Replace [`Self::ts_http`].
    #[must_use]
    pub fn with_ts_http(mut self, ts_http: crate::TsHttpConfig) -> Self {
        self.ts_http = ts_http;
        self
    }

    /// Replace [`Self::dash`].
    #[must_use]
    pub fn with_dash(mut self, dash: dash_runtime::client::DashConfig) -> Self {
        self.dash = dash;
        self
    }

    /// Replace [`Self::smooth`].
    #[must_use]
    pub fn with_smooth(mut self, smooth: smooth_runtime::SmoothTuning) -> Self {
        self.smooth = smooth;
        self
    }

    /// Replace [`Self::udp`].
    #[must_use]
    pub fn with_udp(mut self, udp: crate::udp::UdpConfig) -> Self {
        self.udp = udp;
        self
    }

    /// Replace [`Self::srt`].
    #[must_use]
    pub fn with_srt(mut self, srt: crate::srt::SrtCallerConfig) -> Self {
        self.srt = srt;
        self
    }

    /// Replace [`Self::playout`].
    #[must_use]
    pub fn with_playout(mut self, playout: crate::PlayoutConfig) -> Self {
        self.playout = playout;
        self
    }
}

impl Config {
    /// A complete session configuration for `source` at `profile`. The profile
    /// chooses the sizes and waits; `source` only selects the source kind, so a
    /// caller still replaces any field through the public setters and fields.
    /// Every preset passes the configuration's own validation (pinned by a test
    /// over every profile and source kind), so this returns `Self` and never
    /// repairs a value.
    #[must_use]
    pub fn for_profile(profile: Profile, source: crate::SourceKind) -> Self {
        let mut config = Self::new(
            SessionLimits::for_profile(profile),
            SessionTimings::for_profile(profile),
            RetryBounds::for_profile(profile),
            EngineBounds::for_profile(profile),
            SourceTuning::for_profile(profile),
            buffering_runtime::ControllerConfig::for_profile(profile),
        );
        config.kind = source;
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SourceKind;

    const SOURCES: [SourceKind; 10] = [
        SourceKind::Auto,
        SourceKind::TsHttp,
        SourceKind::Hls,
        SourceKind::Dash,
        SourceKind::Rtsp,
        SourceKind::Udp,
        SourceKind::Rtp,
        SourceKind::Srt,
        SourceKind::Smooth,
        SourceKind::Rtmp,
    ];

    #[test]
    fn every_profile_and_source_validates() {
        for profile in Profile::ALL {
            SourceTuning::for_profile(profile)
                .ts_http
                .validate()
                .unwrap_or_else(|e| panic!("{profile:?} ts_http: {e}"));
            for source in SOURCES {
                let config = Config::for_profile(profile, source);
                assert_eq!(config.kind, source);
                config
                    .validate()
                    .unwrap_or_else(|e| panic!("{profile:?} {source:?}: {e}"));
            }
        }
    }

    #[test]
    fn device_literals_are_pinned() {
        let config = Config::for_profile(Profile::Device, SourceKind::Hls);
        assert_eq!(config.kind, SourceKind::Hls);
        assert_eq!(
            config.ts_http.read_ahead,
            ReadAhead::time_and_bytes(Duration::from_secs(30), 512 << 20)
        );
        assert_eq!(config.ts_http.start_timeout, Duration::from_secs(12));
        assert_eq!(config.ts_http.stall_reconnect, Duration::from_secs(20));
        assert_eq!(config.ts_http.read_ahead_slice, Duration::from_millis(80));
        assert_eq!(config.ts_http.max_read_ahead_slices, 2048);
        assert_eq!(config.max_redirects, 5);
        assert_eq!(config.max_manifest_bytes, 4 << 20);
        assert_eq!(config.max_segment_bytes, 64 << 20);
        assert_eq!(config.max_inflight_segments, 4);
        assert_eq!(config.max_queued_events, 16_384);
        assert_eq!(config.max_queued_bytes, 64 << 20);
        assert_eq!(config.request_timeout, Duration::from_secs(15));
        assert_eq!(config.segment_timeout, Duration::from_secs(45));
        assert_eq!(config.segment_inactivity_timeout, Duration::from_secs(10));
        assert_eq!(config.start_pending_track_wait, Duration::from_millis(1_500));
        assert_eq!(config.start_pending_track_hard_cap, Duration::from_secs(4));
        assert_eq!(
            config.backoff.steps,
            [
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4)
            ]
        );
        assert_eq!(config.backoff.cap, Duration::from_secs(8));
        assert_eq!(config.max_segment_failures, 8);
        assert_eq!(config.max_key_failures, 8);
        assert_eq!(config.hls_bounds.reload_divisor.get(), 1);
        assert_eq!(config.hls_bounds.max_playlist_failures, 32);
        assert_eq!(config.hls_bounds.max_pending_demux_bytes, 64 << 20);
        assert_eq!(config.hls_limits.max_segment_bytes, 64 << 20);
        assert_eq!(config.auth_limits.max_cookie_bytes, 4096);
        assert_eq!(config.auth_limits.max_cookies, 50);
        assert_eq!(config.udp.reorder_packets, 64);
        assert_eq!(config.srt.latency, Duration::from_millis(120));
        assert_eq!(config.srt.mtu, 1500);
        assert_eq!(config.playout.live_start_lead, Duration::from_secs(4));
        assert_eq!(config.smooth.manifest.xml.max_attribute_bytes, 128 << 10);
        assert_eq!(config.buffer.max_tracks, 8);
    }

    #[test]
    fn server_literals_are_the_values_the_origin_always_used() {
        let config = Config::for_profile(Profile::Server, SourceKind::Auto);
        assert_eq!(config.ts_http.read_ahead, ReadAhead::Unlimited);
        assert_eq!(config.ts_http.start_timeout, Duration::from_millis(15_000));
        assert_eq!(config.ts_http.min_span, Duration::from_millis(1));
        assert_eq!(config.ts_http.max_reconnect_attempts, RetryLimit::Forever);
        assert_eq!(config.max_redirects, 5);
        assert_eq!(config.max_manifest_bytes, 4 << 20);
        assert_eq!(config.max_segment_bytes, 64 << 20);
        assert_eq!(config.max_queued_events, 100_000);
        assert_eq!(config.max_queued_bytes, 256 << 20);
        assert_eq!(config.si_gate_capacity.get(), 65_536);
        assert_eq!(config.request_timeout, Duration::from_secs(20));
        assert_eq!(config.segment_timeout, Duration::from_secs(60));
        assert_eq!(config.backoff.cap, Duration::from_secs(10));
        assert_eq!(config.max_key_failures, 8);
        assert_eq!(config.max_segment_failures, 8);
        assert_eq!(config.hls_bounds.reload_divisor.get(), 2);
        assert_eq!(config.hls_bounds.max_pending_keyed_bytes, 64 << 20);
        assert_eq!(config.hls_bounds.max_outstanding_resource_fetches.get(), 32);
        assert_eq!(config.hls_bounds.max_playlist_failures, 8640);
        assert_eq!(config.dash.max_remembered_done, 4096);
        assert_eq!(config.dash.address.max_timeline_segments, 1_000_000);
        assert_eq!(config.smooth.max_plan_len, 10_000);
        assert_eq!(config.udp.reorder_packets, 128);
        assert_eq!(config.srt.handshake_max_retries, 12);
        assert_eq!(config.srt.drift_window.get(), 1000);
        assert_eq!(config.rtmp_play.play_buffer, Duration::from_secs(3));
        assert_eq!(config.rtmp_play.flv_max_resync_bytes.get(), 1 << 20);
        assert_eq!(config.rtsp_limits.max_message_bytes, 2 << 20);
        assert_eq!(config.playout.live_start_lead, Duration::from_secs(6));
        assert_eq!(config.buffer.event_queue_cap, 16);
    }

    #[test]
    fn headend_literals_are_pinned() {
        let config = Config::for_profile(Profile::Headend, SourceKind::Auto);
        assert_eq!(config.max_segment_bytes, 256 << 20);
        assert_eq!(config.dash.address.max_timeline_segments, 4_000_000);
        assert_eq!(config.hls_bounds.max_pending_keyed_bytes, 256 << 20);
        assert_eq!(config.ts_http.read_ahead, ReadAhead::Unlimited);
        assert_eq!(config.rtsp_limits.max_auth_retries, 4);
    }

    #[test]
    fn capacity_fields_grow_with_the_profile() {
        let all = Profile::ALL.map(|p| Config::for_profile(p, SourceKind::Auto));
        let fields: [fn(&Config) -> u64; 12] = [
            |c| c.max_segment_bytes as u64,
            |c| c.max_manifest_bytes as u64,
            |c| c.max_queued_events as u64,
            |c| c.max_queued_bytes as u64,
            |c| c.hls_bounds.max_pending_keyed_bytes as u64,
            |c| c.hls_bounds.max_init_bytes as u64,
            |c| c.dash.address.max_timeline_segments,
            |c| c.dash.max_remembered_done as u64,
            |c| c.smooth.max_fragment_bytes as u64,
            |c| c.udp.reorder_bytes as u64,
            |c| c.ts_http.max_read_ahead_slices as u64,
            |c| c.rtsp_limits.max_inbound_bytes as u64,
        ];
        for (i, field) in fields.iter().enumerate() {
            let v = all.each_ref().map(field);
            assert!(v.windows(2).all(|w| w[0] <= w[1]), "field {i}: {v:?}");
        }
    }
}
